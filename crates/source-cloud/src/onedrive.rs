//! Microsoft OneDrive (Microsoft Graph v1.0) `FileSystemSource` adapter.

use crate::common::{
    basename, build_http_client_for_url, encode_uri_segment, join_logical_path,
    normalize_logical_path, parse_range_response, parse_rfc3339_timestamp,
    send_with_bearer_refresh,
};
use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind, TokenProvider};
use reqwest::header::RANGE;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use url::Url;

const DEFAULT_ONEDRIVE_API_BASE: &str = "https://graph.microsoft.com/v1.0";
const ONEDRIVE_LIST_QUERY: &str = "$top=999&$select=id,name,size,eTag,lastModifiedDateTime,folder,file,@microsoft.graph.downloadUrl";
/// Microsoft Graph pre-authenticated `@microsoft.graph.downloadUrl` tokens typically live ~1 hour.
const DOWNLOAD_URL_TTL: Duration = Duration::from_secs(45 * 60);
const MAX_CACHED_DOWNLOAD_URLS: usize = 4096;

/// Non-secret OneDrive configuration persisted in `SourceRecord.config_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OneDriveConfig {
    pub client_id: String,
    pub root_path: Option<String>,
    pub api_base_url: Option<String>,
}

pub struct OneDriveSource {
    id: SourceId,
    config: OneDriveConfig,
    api_base: String,
    root_prefix: String,
    tokens: Arc<dyn TokenProvider>,
    client: Client,
    download_urls: RwLock<HashMap<String, (String, Instant)>>,
}

#[derive(Debug, Deserialize)]
struct GraphListResponse {
    #[serde(default)]
    value: Vec<GraphDriveItem>,
    #[serde(rename = "@odata.nextLink", default)]
    next_link: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphDriveItem {
    name: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    e_tag: Option<String>,
    #[serde(default)]
    last_modified_date_time: Option<String>,
    #[serde(default)]
    folder: Option<serde_json::Value>,
    #[serde(default)]
    file: Option<GraphFileFacet>,
    #[serde(rename = "@microsoft.graph.downloadUrl", default)]
    download_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphFileFacet {
    #[serde(default)]
    mime_type: Option<String>,
}

impl OneDriveSource {
    pub fn new(
        id: SourceId,
        config: OneDriveConfig,
        tokens: Arc<dyn TokenProvider>,
    ) -> Result<Self, SourceError> {
        if config.client_id.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "OneDrive client_id must not be empty".into(),
            ));
        }
        let api_base = config
            .api_base_url
            .as_deref()
            .unwrap_or(DEFAULT_ONEDRIVE_API_BASE)
            .trim()
            .trim_end_matches('/')
            .to_string();
        let _ = Url::parse(&api_base)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid api_base_url: {e}")))?;

        let root_prefix = config
            .root_path
            .as_deref()
            .map(normalize_logical_path)
            .filter(|p| p != "/")
            .unwrap_or_default();

        let client = build_http_client_for_url(&api_base)?;
        Ok(Self {
            id,
            config,
            api_base,
            root_prefix,
            tokens,
            client,
            download_urls: RwLock::new(HashMap::new()),
        })
    }

    pub fn config(&self) -> &OneDriveConfig {
        &self.config
    }

    fn cache_download_url(&self, logical_path: &str, url: Option<String>) {
        let Some(url) = url.filter(|u| !u.trim().is_empty()) else {
            return;
        };
        let norm = normalize_logical_path(logical_path);
        let now = Instant::now();
        let expires_at = now + DOWNLOAD_URL_TTL;
        let mut cache = self
            .download_urls
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHED_DOWNLOAD_URLS {
            cache.retain(|_, (_, exp)| *exp > now);
            if cache.len() >= MAX_CACHED_DOWNLOAD_URLS {
                cache.clear();
            }
        }
        cache.insert(norm, (url, expires_at));
    }

    fn get_cached_download_url(&self, norm_path: &str) -> Option<String> {
        let now = Instant::now();
        let cache = self.download_urls.read().unwrap_or_else(|e| e.into_inner());
        cache
            .get(norm_path)
            .filter(|(_, exp)| *exp > now)
            .map(|(u, _)| u.clone())
    }

    fn invalidate_download_url(&self, norm_path: &str) {
        self.download_urls
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(norm_path);
    }

    fn effective_path(&self, logical_path: &str) -> String {
        let norm = normalize_logical_path(logical_path);
        if self.root_prefix.is_empty() {
            norm
        } else if norm == "/" {
            self.root_prefix.clone()
        } else {
            format!("{}{}", self.root_prefix, norm)
        }
    }

    fn encoded_item_suffix(&self, effective_path: &str) -> String {
        effective_path
            .trim_start_matches('/')
            .split('/')
            .filter(|s| !s.is_empty())
            .map(encode_uri_segment)
            .collect::<Vec<_>>()
            .join("/")
    }

    fn item_url(&self, logical_path: &str) -> String {
        let eff = self.effective_path(logical_path);
        if eff == "/" {
            format!("{}/me/drive/root", self.api_base)
        } else {
            format!(
                "{}/me/drive/root:/{}",
                self.api_base,
                self.encoded_item_suffix(&eff)
            )
        }
    }

    fn children_url(&self, logical_path: &str) -> String {
        let eff = self.effective_path(logical_path);
        if eff == "/" {
            format!(
                "{}/me/drive/root/children?{}",
                self.api_base, ONEDRIVE_LIST_QUERY
            )
        } else {
            format!(
                "{}/me/drive/root:/{}:/children?{}",
                self.api_base,
                self.encoded_item_suffix(&eff),
                ONEDRIVE_LIST_QUERY
            )
        }
    }

    fn content_url(&self, logical_path: &str) -> Result<String, SourceError> {
        let eff = self.effective_path(logical_path);
        if eff == "/" {
            return Err(SourceError::InvalidConfig(
                "cannot read binary content of OneDrive root directory".into(),
            ));
        }
        Ok(format!(
            "{}/me/drive/root:/{}:/content",
            self.api_base,
            self.encoded_item_suffix(&eff)
        ))
    }

    fn item_to_entry(logical_path: String, item: GraphDriveItem) -> RemoteEntry {
        let is_dir = item.folder.is_some();
        let name = if logical_path == "/" {
            String::new()
        } else if item.name.is_empty() {
            basename(&logical_path)
        } else {
            item.name
        };
        RemoteEntry {
            path: logical_path,
            name,
            is_dir,
            size: if is_dir { None } else { item.size },
            etag: item.e_tag,
            mtime: parse_rfc3339_timestamp(item.last_modified_date_time.as_deref()),
            content_type: item.file.and_then(|f| f.mime_type),
        }
    }
}

#[async_trait]
impl FileSystemSource for OneDriveSource {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::OneDrive
    }

    async fn test_connection(&self) -> Result<(), SourceError> {
        self.stat("/").await.map(|_| ())
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let norm = normalize_logical_path(path);
        let mut entries = Vec::new();
        let mut next_url = Some(self.children_url(&norm));

        while let Some(url) = next_url {
            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self.client.get(&url).bearer_auth(token))
            })
            .await?;

            match resp.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(SourceError::Auth(format!("HTTP {}", resp.status())));
                }
                StatusCode::NOT_FOUND => return Err(SourceError::NotFound(norm)),
                s if !s.is_success() => {
                    let body = resp.text().await.unwrap_or_default();
                    return Err(SourceError::Network(format!(
                        "OneDrive list_dir failed HTTP {s}: {body}"
                    )));
                }
                _ => {}
            }

            let page = resp
                .json::<GraphListResponse>()
                .await
                .map_err(|e| SourceError::Network(format!("invalid OneDrive JSON: {e}")))?;

            for item in page.value {
                let child_path = join_logical_path(&norm, &item.name);
                if item.folder.is_none() {
                    self.cache_download_url(&child_path, item.download_url.clone());
                }
                entries.push(Self::item_to_entry(child_path, item));
            }
            next_url = page.next_link.filter(|s| !s.is_empty());
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        let norm = normalize_logical_path(path);
        let url = self.item_url(&norm);

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.get(&url).bearer_auth(token))
        })
        .await?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound(norm)),
            s if !s.is_success() => {
                let body = resp.text().await.unwrap_or_default();
                Err(SourceError::Network(format!(
                    "OneDrive stat failed HTTP {s}: {body}"
                )))
            }
            _ => {
                let item = resp
                    .json::<GraphDriveItem>()
                    .await
                    .map_err(|e| SourceError::Network(format!("invalid OneDrive JSON: {e}")))?;
                if item.folder.is_none() {
                    self.cache_download_url(&norm, item.download_url.clone());
                }
                Ok(Self::item_to_entry(norm, item))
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

        // Fast path: hit cached pre-authenticated `@microsoft.graph.downloadUrl` directly,
        // avoiding a Microsoft Graph 302 redirect RTT on every Range request.
        if let Some(direct_url) = self.get_cached_download_url(&norm) {
            match self
                .client
                .get(&direct_url)
                .header(RANGE, &range_header)
                .send()
                .await
            {
                Ok(resp)
                    if matches!(
                        resp.status(),
                        StatusCode::PARTIAL_CONTENT
                            | StatusCode::OK
                            | StatusCode::RANGE_NOT_SATISFIABLE
                    ) =>
                {
                    return parse_range_response(resp, &norm, offset, len).await;
                }
                _ => {
                    // Download URL may have expired or been invalidated; evict and fall back.
                    self.invalidate_download_url(&norm);
                }
            }
        }

        let url = self.content_url(&norm)?;
        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self
                .client
                .get(&url)
                .bearer_auth(token)
                .header(RANGE, &range_header))
        })
        .await?;

        parse_range_response(resp, &norm, offset, len).await
    }
}
