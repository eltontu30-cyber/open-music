//! Google Drive API v3 `FileSystemSource` adapter.

use crate::common::{
    build_http_client_for_url, join_logical_path, normalize_logical_path, parse_range_response,
    parse_rfc3339_timestamp, send_with_bearer_refresh,
};
use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind, TokenProvider};
use reqwest::header::RANGE;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use url::Url;

/// Optional callback invoked when `GoogleDriveSource` discovers new `logical_path -> file_id`
/// mappings so callers can persist them across app restarts.
pub type PathCachePersistCallback = Arc<dyn Fn(HashMap<String, String>) + Send + Sync>;

const DEFAULT_GDRIVE_API_BASE: &str = "https://www.googleapis.com/drive/v3";
const FOLDER_MIME_TYPE: &str = "application/vnd.google-apps.folder";

/// Non-secret Google Drive configuration persisted in `SourceRecord.config_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GoogleDriveConfig {
    pub client_id: String,
    pub root_folder_id: Option<String>,
    pub api_base_url: Option<String>,
}

pub struct GoogleDriveSource {
    id: SourceId,
    config: GoogleDriveConfig,
    api_base: String,
    root_folder_id: String,
    tokens: Arc<dyn TokenProvider>,
    client: Client,
    path_cache: RwLock<HashMap<String, String>>,
    path_cache_version: AtomicU64,
    on_path_cache_changed: RwLock<Option<PathCachePersistCallback>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveListResponse {
    #[serde(default)]
    next_page_token: Option<String>,
    #[serde(default)]
    files: Vec<DriveFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveFile {
    id: String,
    name: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_u64")]
    size: Option<u64>,
    #[serde(default)]
    modified_time: Option<String>,
    #[serde(default)]
    md5_checksum: Option<String>,
}

fn deserialize_opt_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrNum {
        Str(String),
        Num(u64),
    }

    let opt = Option::<StringOrNum>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(StringOrNum::Num(n)) => Ok(Some(n)),
        Some(StringOrNum::Str(s)) => {
            if s.trim().is_empty() {
                Ok(None)
            } else {
                s.trim()
                    .parse::<u64>()
                    .map(Some)
                    .map_err(serde::de::Error::custom)
            }
        }
    }
}

impl GoogleDriveSource {
    pub fn new(
        id: SourceId,
        config: GoogleDriveConfig,
        tokens: Arc<dyn TokenProvider>,
    ) -> Result<Self, SourceError> {
        if config.client_id.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "Google Drive client_id must not be empty".into(),
            ));
        }
        let api_base = config
            .api_base_url
            .as_deref()
            .unwrap_or(DEFAULT_GDRIVE_API_BASE)
            .trim()
            .trim_end_matches('/')
            .to_string();
        let _ = Url::parse(&api_base)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid api_base_url: {e}")))?;

        let root_folder_id = config
            .root_folder_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("root")
            .to_string();

        let mut cache = HashMap::new();
        cache.insert("/".to_string(), root_folder_id.clone());

        let client = build_http_client_for_url(&api_base)?;
        Ok(Self {
            id,
            config,
            api_base,
            root_folder_id,
            tokens,
            client,
            path_cache: RwLock::new(cache),
            path_cache_version: AtomicU64::new(0),
            on_path_cache_changed: RwLock::new(None),
        })
    }

    pub fn config(&self) -> &GoogleDriveConfig {
        &self.config
    }

    /// Pre-populate the in-memory `logical_path -> file_id` cache (e.g. hydrated from SQLite
    /// on cold start so playback needs zero `/files?q=...` directory lookups).
    pub fn seed_path_cache(&self, entries: HashMap<String, String>) {
        if entries.is_empty() {
            return;
        }
        let mut cache = self.path_cache.write().unwrap_or_else(|e| e.into_inner());
        for (raw_path, id) in entries {
            if id.trim().is_empty() {
                continue;
            }
            let norm = normalize_logical_path(&raw_path);
            if norm != "/" {
                cache.insert(norm, id);
            }
        }
    }

    /// Export a snapshot of all cached `logical_path -> file_id` mappings (excluding root `/`).
    pub fn export_path_cache(&self) -> HashMap<String, String> {
        let cache = self.path_cache.read().unwrap_or_else(|e| e.into_inner());
        cache
            .iter()
            .filter(|(k, v)| k.as_str() != "/" && !v.is_empty())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Register a callback invoked whenever new path-to-ID entries are learned.
    pub fn set_on_path_cache_changed(&self, cb: PathCachePersistCallback) {
        *self
            .on_path_cache_changed
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    pub fn path_cache_version(&self) -> u64 {
        self.path_cache_version.load(Ordering::Relaxed)
    }

    fn notify_path_cache_changed(&self) {
        self.path_cache_version.fetch_add(1, Ordering::Relaxed);
        let cb = self
            .on_path_cache_changed
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = cb {
            callback(self.export_path_cache());
        }
    }

    fn invalidate_cached_path(&self, norm: &str) {
        if norm == "/" {
            return;
        }
        let removed = self
            .path_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(norm)
            .is_some();
        if removed {
            self.notify_path_cache_changed();
        }
    }

    fn escape_query_literal(value: &str) -> String {
        value.replace('\\', "\\\\").replace('\'', "\\'")
    }

    fn drive_file_to_entry(logical_path: String, file: &DriveFile) -> RemoteEntry {
        let is_dir = file.mime_type.as_deref() == Some(FOLDER_MIME_TYPE);
        RemoteEntry {
            path: logical_path,
            name: file.name.clone(),
            is_dir,
            size: if is_dir { None } else { file.size },
            etag: file.md5_checksum.clone(),
            mtime: parse_rfc3339_timestamp(file.modified_time.as_deref()),
            content_type: file.mime_type.clone(),
        }
    }

    async fn resolve_file_id(&self, logical_path: &str) -> Result<String, SourceError> {
        let norm = normalize_logical_path(logical_path);
        if norm == "/" {
            return Ok(self.root_folder_id.clone());
        }
        if let Some(id) = self
            .path_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&norm)
            .cloned()
        {
            return Ok(id);
        }

        let mut current_path = "/".to_string();
        let mut current_id = self.root_folder_id.clone();

        for seg in norm.trim_start_matches('/').split('/') {
            let next_path = join_logical_path(&current_path, seg);
            if let Some(cached) = self
                .path_cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&next_path)
                .cloned()
            {
                current_id = cached;
                current_path = next_path;
                continue;
            }

            let q = format!(
                "'{}' in parents and name = '{}' and trashed = false",
                Self::escape_query_literal(&current_id),
                Self::escape_query_literal(seg)
            );
            let mut url = Url::parse(&format!("{}/files", self.api_base))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
            url.query_pairs_mut()
                .append_pair("q", &q)
                .append_pair(
                    "fields",
                    "files(id,name,mimeType,size,modifiedTime,md5Checksum)",
                )
                .append_pair("pageSize", "10")
                .append_pair("supportsAllDrives", "true")
                .append_pair("includeItemsFromAllDrives", "true");

            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self.client.get(url.clone()).bearer_auth(token))
            })
            .await?;

            let list = Self::parse_list_response(resp, &next_path).await?;
            let found = list
                .files
                .into_iter()
                .find(|f| f.name == seg)
                .ok_or_else(|| SourceError::NotFound(norm.clone()))?;

            let inserted = {
                let mut cache = self.path_cache.write().unwrap_or_else(|e| e.into_inner());
                cache.insert(next_path.clone(), found.id.clone()).as_deref()
                    != Some(found.id.as_str())
            };
            if inserted {
                self.notify_path_cache_changed();
            }
            current_id = found.id;
            current_path = next_path;
        }

        Ok(current_id)
    }

    async fn parse_list_response(
        resp: reqwest::Response,
        context_path: &str,
    ) -> Result<DriveListResponse, SourceError> {
        let status = resp.status();
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {status}")))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound(context_path.to_string())),
            s if !s.is_success() => {
                let body = resp.text().await.unwrap_or_default();
                Err(SourceError::Network(format!(
                    "Google Drive API error HTTP {s}: {body}"
                )))
            }
            _ => resp
                .json::<DriveListResponse>()
                .await
                .map_err(|e| SourceError::Network(format!("invalid Google Drive JSON: {e}"))),
        }
    }
}

#[async_trait]
impl FileSystemSource for GoogleDriveSource {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::GoogleDrive
    }

    async fn test_connection(&self) -> Result<(), SourceError> {
        let q = format!(
            "'{}' in parents and trashed = false",
            Self::escape_query_literal(&self.root_folder_id)
        );
        let mut url = Url::parse(&format!("{}/files", self.api_base))
            .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("q", &q)
            .append_pair("pageSize", "1")
            .append_pair("fields", "files(id)")
            .append_pair("supportsAllDrives", "true")
            .append_pair("includeItemsFromAllDrives", "true");

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.get(url.clone()).bearer_auth(token))
        })
        .await?;

        Self::parse_list_response(resp, "/").await.map(|_| ())
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let norm = normalize_logical_path(path);
        let folder_id = self.resolve_file_id(&norm).await?;
        let mut entries = Vec::new();
        let mut page_token: Option<String> = None;

        loop {
            let q = format!(
                "'{}' in parents and trashed = false",
                Self::escape_query_literal(&folder_id)
            );
            let mut url = Url::parse(&format!("{}/files", self.api_base))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
            {
                let mut qp = url.query_pairs_mut();
                qp.append_pair("q", &q)
                    .append_pair("pageSize", "1000")
                    .append_pair(
                        "fields",
                        "nextPageToken,files(id,name,mimeType,size,modifiedTime,md5Checksum)",
                    )
                    .append_pair("supportsAllDrives", "true")
                    .append_pair("includeItemsFromAllDrives", "true");
                if let Some(ref token) = page_token {
                    qp.append_pair("pageToken", token);
                }
            }

            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self.client.get(url.clone()).bearer_auth(token))
            })
            .await?;

            let list = Self::parse_list_response(resp, &norm).await?;
            let mut changed = false;
            {
                let mut cache = self.path_cache.write().unwrap_or_else(|e| e.into_inner());
                for file in &list.files {
                    let child_path = join_logical_path(&norm, &file.name);
                    if cache.insert(child_path.clone(), file.id.clone()).as_deref()
                        != Some(file.id.as_str())
                    {
                        changed = true;
                    }
                    entries.push(Self::drive_file_to_entry(child_path, file));
                }
            }
            if changed {
                self.notify_path_cache_changed();
            }

            match list.next_page_token.filter(|t| !t.is_empty()) {
                Some(next) => page_token = Some(next),
                None => break,
            }
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        let norm = normalize_logical_path(path);
        let file_id = self.resolve_file_id(&norm).await?;

        let mut url = Url::parse(&format!("{}/files/{}", self.api_base, file_id))
            .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("fields", "id,name,mimeType,size,modifiedTime,md5Checksum")
            .append_pair("supportsAllDrives", "true");

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.get(url.clone()).bearer_auth(token))
        })
        .await?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound(norm)),
            s if !s.is_success() => Err(SourceError::Network(format!(
                "Google Drive stat failed: HTTP {s}"
            ))),
            _ => {
                let file = resp
                    .json::<DriveFile>()
                    .await
                    .map_err(|e| SourceError::Network(format!("invalid Google Drive JSON: {e}")))?;
                Ok(Self::drive_file_to_entry(norm, &file))
            }
        }
    }

    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if len == 0 {
            return Ok(Bytes::new());
        }
        let norm = normalize_logical_path(path);
        let end = offset.saturating_add(len - 1);
        let range_header = format!("bytes={offset}-{end}");

        for attempt in 0..2 {
            let file_id = self.resolve_file_id(&norm).await?;
            let mut url = Url::parse(&format!("{}/files/{}", self.api_base, file_id))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
            url.query_pairs_mut()
                .append_pair("alt", "media")
                .append_pair("supportsAllDrives", "true");

            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self
                    .client
                    .get(url.clone())
                    .bearer_auth(token)
                    .header(RANGE, &range_header))
            })
            .await?;

            // If a persisted/cached file_id went stale (file moved/re-uploaded), invalidate once and re-resolve.
            if resp.status() == StatusCode::NOT_FOUND && attempt == 0 {
                self.invalidate_cached_path(&norm);
                continue;
            }

            return parse_range_response(resp, &norm, offset, len).await;
        }

        Err(SourceError::NotFound(norm))
    }
}
