//! Google Drive API v3 `FileSystemSource` adapter.

use crate::common::{
    build_http_client_for_url, join_logical_path, normalize_logical_path, parse_range_response,
    parse_rfc3339_timestamp, send_with_bearer_refresh,
};
use async_trait::async_trait;
use bytes::Bytes;
use core_model::{
    is_supported_image_path, is_supported_media_path, FileSystemSource, RemoteEntry,
    RemoteSyncDelta, SourceError, SourceId, SourceKind, TokenProvider,
};
use reqwest::header::RANGE;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use url::Url;

/// Optional callback invoked when `GoogleDriveSource` discovers new `logical_path -> file_id`
/// mappings so callers can persist them across app restarts.
pub type PathCachePersistCallback = Arc<dyn Fn(HashMap<String, String>) + Send + Sync>;

/// Optional callback invoked when `GoogleDriveSource` updates its persisted `DriveTreeIndex`
/// (folder hierarchy + tracked media/image metadata used by `changes.list` delta sync).
pub type TreeIndexPersistCallback = Arc<dyn Fn(DriveTreeIndex) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveFolderNode {
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveFileNode {
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub mtime: Option<i64>,
    #[serde(default)]
    pub content_type: Option<String>,
}

/// Compact persisted tree index for O(delta) Google Drive `changes.list` incremental sync.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DriveTreeIndex {
    #[serde(default)]
    pub resolved_root_id: Option<String>,
    #[serde(default)]
    pub folders: HashMap<String, DriveFolderNode>,
    #[serde(default)]
    pub files: HashMap<String, DriveFileNode>,
}

/// RAII guard that defers `GoogleDriveSource` path-cache persistence callbacks until dropped
/// (e.g. across an entire multi-directory scan), preventing quadratic O(D*N) serialization writes.
pub struct PathCacheBatchGuard {
    source: Arc<GoogleDriveSource>,
}

impl Drop for PathCacheBatchGuard {
    fn drop(&mut self) {
        if self
            .source
            .batch_persist_depth
            .fetch_sub(1, Ordering::AcqRel)
            == 1
        {
            self.source.flush_path_cache();
        }
    }
}

const DEFAULT_GDRIVE_API_BASE: &str = "https://www.googleapis.com/drive/v3";
const FOLDER_MIME_TYPE: &str = "application/vnd.google-apps.folder";
const MAX_SCOPED_FLAT_SNAPSHOT_PAGES: usize = 25;
const MAX_TREE_WALK_DEPTH: usize = 128;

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
    path_cache_dirty: AtomicBool,
    batch_persist_depth: AtomicUsize,
    on_path_cache_changed: RwLock<Option<PathCachePersistCallback>>,
    tree_index: RwLock<DriveTreeIndex>,
    on_tree_index_changed: RwLock<Option<TreeIndexPersistCallback>>,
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
struct DriveStartPageTokenResponse {
    start_page_token: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveChangesResponse {
    #[serde(default)]
    next_page_token: Option<String>,
    #[serde(default)]
    new_start_page_token: Option<String>,
    #[serde(default)]
    changes: Vec<DriveChange>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveChange {
    file_id: String,
    #[serde(default)]
    removed: bool,
    #[serde(default)]
    file: Option<DriveFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveIdOnly {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveFile {
    id: String,
    name: String,
    #[serde(default)]
    parents: Option<Vec<String>>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_u64")]
    size: Option<u64>,
    #[serde(default)]
    modified_time: Option<String>,
    #[serde(default)]
    md5_checksum: Option<String>,
    #[serde(default)]
    trashed: Option<bool>,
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
            path_cache_dirty: AtomicBool::new(false),
            batch_persist_depth: AtomicUsize::new(0),
            on_path_cache_changed: RwLock::new(None),
            tree_index: RwLock::new(DriveTreeIndex::default()),
            on_tree_index_changed: RwLock::new(None),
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

    /// Hydrate the persisted `DriveTreeIndex` used by `changes.list` delta sync across restarts.
    pub fn seed_tree_index(&self, index: DriveTreeIndex) {
        *self.tree_index.write().unwrap_or_else(|e| e.into_inner()) = index;
    }

    /// Export a snapshot of the current `DriveTreeIndex`.
    pub fn export_tree_index(&self) -> DriveTreeIndex {
        self.tree_index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Register a callback invoked whenever `DriveTreeIndex` changes after a snapshot or delta sync.
    pub fn set_on_tree_index_changed(&self, cb: TreeIndexPersistCallback) {
        *self
            .on_tree_index_changed
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    fn notify_tree_index_changed(&self) {
        let cb = self
            .on_tree_index_changed
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = cb {
            callback(self.export_tree_index());
        }
    }

    pub fn path_cache_version(&self) -> u64 {
        self.path_cache_version.load(Ordering::Relaxed)
    }

    /// Defer path-cache persistence callbacks until the returned guard is dropped.
    pub fn begin_path_cache_batch(self: &Arc<Self>) -> PathCacheBatchGuard {
        self.batch_persist_depth.fetch_add(1, Ordering::AcqRel);
        PathCacheBatchGuard {
            source: Arc::clone(self),
        }
    }

    /// Flush any deferred path-cache updates to the registered persistence callback.
    pub fn flush_path_cache(&self) {
        if !self.path_cache_dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        let cb = self
            .on_path_cache_changed
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = cb {
            callback(self.export_path_cache());
        }
    }

    fn notify_path_cache_changed(&self) {
        self.path_cache_version.fetch_add(1, Ordering::Relaxed);
        if self.batch_persist_depth.load(Ordering::Acquire) > 0 {
            self.path_cache_dirty.store(true, Ordering::Release);
            return;
        }
        self.path_cache_dirty.store(false, Ordering::Release);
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
        let mut any_inserted = false;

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

            {
                let mut cache = self.path_cache.write().unwrap_or_else(|e| e.into_inner());
                if cache.insert(next_path.clone(), found.id.clone()).as_deref()
                    != Some(found.id.as_str())
                {
                    any_inserted = true;
                }
            }
            current_id = found.id;
            current_path = next_path;
        }

        if any_inserted {
            self.notify_path_cache_changed();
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

    fn root_ids_for<'a>(&'a self, resolved_root: &'a str) -> Vec<&'a str> {
        let mut ids = vec![resolved_root];
        if self.root_folder_id != resolved_root {
            ids.push(self.root_folder_id.as_str());
        }
        ids
    }

    fn is_relevant_file_name(name: &str) -> bool {
        is_supported_media_path(name) || is_supported_image_path(name)
    }

    fn file_node_from_drive(file: &DriveFile) -> DriveFileNode {
        DriveFileNode {
            name: file.name.clone(),
            parent_id: file.parents.as_ref().and_then(|p| p.first()).cloned(),
            size: file.size,
            etag: file.md5_checksum.clone(),
            mtime: parse_rfc3339_timestamp(file.modified_time.as_deref()),
            content_type: file.mime_type.clone(),
        }
    }

    fn file_node_to_entry(logical_path: String, node: &DriveFileNode) -> RemoteEntry {
        RemoteEntry {
            path: logical_path,
            name: node.name.clone(),
            is_dir: false,
            size: node.size,
            etag: node.etag.clone(),
            mtime: node.mtime,
            content_type: node.content_type.clone(),
        }
    }

    fn resolve_path_in_folders(
        root_ids: &[&str],
        folders: &HashMap<String, DriveFolderNode>,
        name: &str,
        parent_id: Option<&str>,
    ) -> Option<String> {
        let mut cur_parent = parent_id?;
        let mut segments: Vec<&str> = vec![name];
        let mut visited: HashSet<&str> = HashSet::new();
        for _ in 0..MAX_TREE_WALK_DEPTH {
            if root_ids.contains(&cur_parent) {
                segments.reverse();
                let mut out = String::new();
                for seg in segments {
                    out.push('/');
                    out.push_str(seg.trim_matches('/'));
                }
                return Some(normalize_logical_path(&out));
            }
            if !visited.insert(cur_parent) {
                return None;
            }
            let folder = folders.get(cur_parent)?;
            segments.push(&folder.name);
            cur_parent = folder.parent_id.as_deref()?;
        }
        None
    }

    fn folder_is_in_scope(
        root_ids: &[&str],
        folders: &HashMap<String, DriveFolderNode>,
        folder_id: &str,
    ) -> bool {
        if root_ids.contains(&folder_id) {
            return true;
        }
        let Some(node) = folders.get(folder_id) else {
            return false;
        };
        Self::resolve_path_in_folders(root_ids, folders, &node.name, node.parent_id.as_deref())
            .is_some()
    }

    async fn fetch_start_page_token(&self) -> Result<Option<String>, SourceError> {
        let mut url = Url::parse(&format!("{}/changes/startPageToken", self.api_base))
            .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("supportsAllDrives", "true");

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.get(url.clone()).bearer_auth(token))
        })
        .await?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND | StatusCode::NOT_IMPLEMENTED => Ok(None),
            s if !s.is_success() => {
                let body = resp.text().await.unwrap_or_default();
                Err(SourceError::Network(format!(
                    "Google Drive startPageToken failed HTTP {s}: {body}"
                )))
            }
            _ => {
                let parsed = resp
                    .json::<DriveStartPageTokenResponse>()
                    .await
                    .map_err(|e| {
                        SourceError::Network(format!("invalid startPageToken JSON: {e}"))
                    })?;
                if parsed.start_page_token.trim().is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(parsed.start_page_token))
                }
            }
        }
    }

    async fn resolve_canonical_root_id(&self) -> Result<String, SourceError> {
        if self.root_folder_id != "root" {
            return Ok(self.root_folder_id.clone());
        }
        let mut url = Url::parse(&format!("{}/files/root", self.api_base))
            .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("fields", "id")
            .append_pair("supportsAllDrives", "true");

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.get(url.clone()).bearer_auth(token))
        })
        .await?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            s if s.is_success() => match resp.json::<DriveIdOnly>().await {
                Ok(parsed) if !parsed.id.trim().is_empty() => Ok(parsed.id),
                _ => Ok(self.root_folder_id.clone()),
            },
            // Some mock servers don't expose `/files/root`; fall back to literal `"root"`.
            _ => Ok(self.root_folder_id.clone()),
        }
    }

    /// List direct children of `folder_id` by ID (used when hydrating a moved-in subtree or
    /// when a scoped subfolder skips full-Drive flat pagination).
    async fn list_folder_children_raw(
        &self,
        folder_id: &str,
    ) -> Result<Vec<DriveFile>, SourceError> {
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let q = format!(
                "'{}' in parents and trashed = false",
                Self::escape_query_literal(folder_id)
            );
            let mut url = Url::parse(&format!("{}/files", self.api_base))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
            {
                let mut qp = url.query_pairs_mut();
                qp.append_pair("q", &q)
                    .append_pair("pageSize", "1000")
                    .append_pair(
                        "fields",
                        "nextPageToken,files(id,name,parents,mimeType,size,modifiedTime,md5Checksum)",
                    )
                    .append_pair("supportsAllDrives", "true")
                    .append_pair("includeItemsFromAllDrives", "true");
                if let Some(ref tok) = page_token {
                    qp.append_pair("pageToken", tok);
                }
            }
            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self.client.get(url.clone()).bearer_auth(token))
            })
            .await?;
            let list = Self::parse_list_response(resp, folder_id).await?;
            out.extend(list.files);
            match list.next_page_token.filter(|t| !t.is_empty()) {
                Some(next) => page_token = Some(next),
                None => break,
            }
        }
        Ok(out)
    }

    /// Populate `folders` and `files` for the entire subtree rooted at `start_folder_ids`
    /// using bounded concurrent folder listing. Returns IDs of all newly discovered relevant files.
    async fn populate_subtree_from_folder_ids(
        &self,
        start_folder_ids: Vec<String>,
        folders: &mut HashMap<String, DriveFolderNode>,
        files: &mut HashMap<String, DriveFileNode>,
    ) -> Result<Vec<String>, SourceError> {
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();
        for fid in start_folder_ids {
            if visited.insert(fid.clone()) {
                queue.push_back(fid);
            }
        }
        let mut discovered_file_ids = Vec::new();

        while let Some(folder_id) = queue.pop_front() {
            let children = self.list_folder_children_raw(&folder_id).await?;
            for child in children {
                let is_dir = child.mime_type.as_deref() == Some(FOLDER_MIME_TYPE);
                if is_dir {
                    let cid = child.id.clone();
                    folders.insert(
                        cid.clone(),
                        DriveFolderNode {
                            name: child.name,
                            parent_id: child
                                .parents
                                .and_then(|mut p| {
                                    if p.is_empty() {
                                        None
                                    } else {
                                        Some(p.remove(0))
                                    }
                                })
                                .or_else(|| Some(folder_id.clone())),
                        },
                    );
                    if visited.insert(cid.clone()) {
                        queue.push_back(cid);
                    }
                } else if Self::is_relevant_file_name(&child.name) {
                    let mut node = Self::file_node_from_drive(&child);
                    if node.parent_id.is_none() {
                        node.parent_id = Some(folder_id.clone());
                    }
                    discovered_file_ids.push(child.id.clone());
                    files.insert(child.id, node);
                }
            }
        }
        Ok(discovered_file_ids)
    }

    fn sync_path_cache_from_tree(&self, tree: &DriveTreeIndex, root_ids: &[&str]) {
        let mut new_cache = HashMap::with_capacity(tree.folders.len() + tree.files.len() + 1);
        new_cache.insert("/".to_string(), self.root_folder_id.clone());
        for (fid, fnode) in &tree.folders {
            if let Some(p) = Self::resolve_path_in_folders(
                root_ids,
                &tree.folders,
                &fnode.name,
                fnode.parent_id.as_deref(),
            ) {
                new_cache.insert(p, fid.clone());
            }
        }
        for (fid, node) in &tree.files {
            if let Some(p) = Self::resolve_path_in_folders(
                root_ids,
                &tree.folders,
                &node.name,
                node.parent_id.as_deref(),
            ) {
                new_cache.insert(p, fid.clone());
            }
        }

        let changed = {
            let mut cache = self.path_cache.write().unwrap_or_else(|e| e.into_inner());
            if *cache != new_cache {
                *cache = new_cache;
                true
            } else {
                false
            }
        };
        if changed {
            self.notify_path_cache_changed();
        }
    }

    async fn build_full_snapshot(
        &self,
        start_page_token: String,
    ) -> Result<Option<RemoteSyncDelta>, SourceError> {
        let canonical_root_id = self.resolve_canonical_root_id().await?;
        let root_ids = self.root_ids_for(&canonical_root_id);

        let mut folders: HashMap<String, DriveFolderNode> = HashMap::new();
        let mut all_files: HashMap<String, DriveFileNode> = HashMap::new();
        let mut page_token: Option<String> = None;
        let mut pages_fetched = 0usize;
        let mut flat_capped = false;
        let mut saw_any_item = false;
        let mut saw_any_parent = false;

        let flat_q = "trashed = false and (mimeType = 'application/vnd.google-apps.folder' or not mimeType contains 'application/vnd.google-apps.')";

        loop {
            let mut url = Url::parse(&format!("{}/files", self.api_base))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
            {
                let mut qp = url.query_pairs_mut();
                qp.append_pair("q", flat_q)
                    .append_pair("pageSize", "1000")
                    .append_pair(
                        "fields",
                        "nextPageToken,files(id,name,parents,mimeType,size,modifiedTime,md5Checksum)",
                    )
                    .append_pair("supportsAllDrives", "true")
                    .append_pair("includeItemsFromAllDrives", "true");
                if let Some(ref tok) = page_token {
                    qp.append_pair("pageToken", tok);
                }
            }

            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self.client.get(url.clone()).bearer_auth(token))
            })
            .await?;

            let list = Self::parse_list_response(resp, "/").await?;
            pages_fetched += 1;

            for file in list.files {
                saw_any_item = true;
                if file.parents.as_ref().is_some_and(|p| !p.is_empty()) {
                    saw_any_parent = true;
                }
                let is_dir = file.mime_type.as_deref() == Some(FOLDER_MIME_TYPE);
                if is_dir {
                    folders.insert(
                        file.id,
                        DriveFolderNode {
                            name: file.name,
                            parent_id: file.parents.and_then(|mut p| {
                                if p.is_empty() {
                                    None
                                } else {
                                    Some(p.remove(0))
                                }
                            }),
                        },
                    );
                } else if Self::is_relevant_file_name(&file.name) {
                    let node = Self::file_node_from_drive(&file);
                    all_files.insert(file.id, node);
                }
            }

            match list.next_page_token.filter(|t| !t.is_empty()) {
                Some(next) => {
                    if self.root_folder_id != "root"
                        && pages_fetched >= MAX_SCOPED_FLAT_SNAPSHOT_PAGES
                    {
                        flat_capped = true;
                        break;
                    }
                    page_token = Some(next);
                }
                None => break,
            }
        }

        // If a scoped Drive source exceeded the flat-query cap on a massive Drive,
        // fall back to scoped subfolder traversal while still seeding `DriveTreeIndex` + `start_page_token`.
        if flat_capped {
            folders.clear();
            all_files.clear();
            self.populate_subtree_from_folder_ids(
                vec![canonical_root_id.clone()],
                &mut folders,
                &mut all_files,
            )
            .await?;
        } else if saw_any_item && !saw_any_parent {
            // Server did not return `parents` metadata (e.g. legacy mock server); let caller fall back to `list_dir`.
            return Ok(None);
        }

        // Retain only in-scope files and collect their entries.
        let mut in_scope_files: HashMap<String, DriveFileNode> = HashMap::new();
        let mut entries: Vec<RemoteEntry> = Vec::new();
        for (fid, node) in all_files {
            if let Some(logical_path) = Self::resolve_path_in_folders(
                &root_ids,
                &folders,
                &node.name,
                node.parent_id.as_deref(),
            ) {
                entries.push(Self::file_node_to_entry(logical_path, &node));
                in_scope_files.insert(fid, node);
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));

        let new_tree = DriveTreeIndex {
            resolved_root_id: Some(canonical_root_id.clone()),
            folders,
            files: in_scope_files,
        };
        let root_ids_final = self.root_ids_for(&canonical_root_id);
        self.sync_path_cache_from_tree(&new_tree, &root_ids_final);
        *self.tree_index.write().unwrap_or_else(|e| e.into_inner()) = new_tree;
        self.notify_tree_index_changed();

        Ok(Some(RemoteSyncDelta {
            next_cursor: start_page_token,
            is_full_snapshot: true,
            entries,
            renamed_paths: Vec::new(),
            removed_paths: Vec::new(),
        }))
    }

    async fn fetch_incremental_changes(
        &self,
        cursor: &str,
    ) -> Result<Option<RemoteSyncDelta>, SourceError> {
        let old_tree = self.export_tree_index();
        let Some(canonical_root_id) = old_tree.resolved_root_id.clone() else {
            // Tree index not yet built (e.g. upgraded from Phase 1): run full flat snapshot once.
            return match self.fetch_start_page_token().await? {
                Some(tok) => self.build_full_snapshot(tok).await,
                None => Ok(None),
            };
        };

        let mut all_changes: Vec<DriveChange> = Vec::new();
        let mut page_token = cursor.to_string();
        let new_start_page_token = loop {
            let mut url = Url::parse(&format!("{}/changes", self.api_base))
                .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;
            url.query_pairs_mut()
                .append_pair("pageToken", &page_token)
                .append_pair("pageSize", "1000")
                .append_pair("includeRemoved", "true")
                .append_pair("includeItemsFromAllDrives", "true")
                .append_pair("supportsAllDrives", "true")
                .append_pair(
                    "fields",
                    "nextPageToken,newStartPageToken,changes(fileId,removed,file(id,name,parents,mimeType,size,modifiedTime,md5Checksum,trashed))",
                );

            let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self.client.get(url.clone()).bearer_auth(token))
            })
            .await?;

            match resp.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(SourceError::Auth(format!("HTTP {}", resp.status())));
                }
                // Expired/invalid cursor -> rebuild flat snapshot with a fresh startPageToken.
                StatusCode::BAD_REQUEST | StatusCode::GONE | StatusCode::NOT_FOUND => {
                    tracing::info!(
                        source_id = %self.id,
                        status = %resp.status(),
                        "Google Drive changes cursor expired or unsupported; attempting fresh snapshot"
                    );
                    return match self.fetch_start_page_token().await? {
                        Some(tok) => self.build_full_snapshot(tok).await,
                        None => Ok(None),
                    };
                }
                s if !s.is_success() => {
                    let body = resp.text().await.unwrap_or_default();
                    return Err(SourceError::Network(format!(
                        "Google Drive changes.list failed HTTP {s}: {body}"
                    )));
                }
                _ => {}
            }

            let parsed = resp
                .json::<DriveChangesResponse>()
                .await
                .map_err(|e| SourceError::Network(format!("invalid changes.list JSON: {e}")))?;

            all_changes.extend(parsed.changes);
            if let Some(next) = parsed.next_page_token.filter(|t| !t.is_empty()) {
                page_token = next;
            } else {
                break parsed.new_start_page_token.filter(|t| !t.is_empty());
            }
        };

        let next_cursor = new_start_page_token.unwrap_or_else(|| cursor.to_string());

        // Zero-change fast path: 1 HTTP call, 0 tree rebuilds, 0 cache/SQLite writes!
        if all_changes.is_empty() {
            return Ok(Some(RemoteSyncDelta {
                next_cursor,
                is_full_snapshot: false,
                entries: Vec::new(),
                renamed_paths: Vec::new(),
                removed_paths: Vec::new(),
            }));
        }

        let root_ids = self.root_ids_for(&canonical_root_id);

        // Compute pre-change paths & in-scope folders
        let mut old_file_paths: HashMap<String, String> =
            HashMap::with_capacity(old_tree.files.len());
        for (fid, node) in &old_tree.files {
            if let Some(p) = Self::resolve_path_in_folders(
                &root_ids,
                &old_tree.folders,
                &node.name,
                node.parent_id.as_deref(),
            ) {
                old_file_paths.insert(fid.clone(), p);
            }
        }
        let mut old_in_scope_folders: HashSet<String> = HashSet::new();
        for fid in old_tree.folders.keys() {
            if Self::folder_is_in_scope(&root_ids, &old_tree.folders, fid) {
                old_in_scope_folders.insert(fid.clone());
            }
        }

        let mut new_tree = old_tree.clone();
        let mut touched_folder_ids: Vec<String> = Vec::new();
        let mut changed_file_ids: HashSet<String> = HashSet::new();

        // Pass 1: Apply all folder mutations first so file path resolution sees updated parents.
        for change in &all_changes {
            let is_known_folder = old_tree.folders.contains_key(&change.file_id)
                || new_tree.folders.contains_key(&change.file_id);
            let is_folder_payload =
                change.file.as_ref().and_then(|f| f.mime_type.as_deref()) == Some(FOLDER_MIME_TYPE);

            if !is_known_folder && !is_folder_payload {
                continue;
            }

            let is_deleted = change.removed
                || change.file.is_none()
                || change
                    .file
                    .as_ref()
                    .and_then(|f| f.trashed)
                    .unwrap_or(false);

            if is_deleted {
                new_tree.folders.remove(&change.file_id);
            } else if let Some(ref f) = change.file {
                new_tree.folders.insert(
                    f.id.clone(),
                    DriveFolderNode {
                        name: f.name.clone(),
                        parent_id: f.parents.as_ref().and_then(|p| p.first()).cloned(),
                    },
                );
                touched_folder_ids.push(f.id.clone());
            }
        }

        // Discover children of any folder that moved INTO root scope from outside
        // (Google Drive only emits a change event on the moved folder, not its existing children).
        let newly_in_scope_folders: Vec<String> = touched_folder_ids
            .into_iter()
            .filter(|fid| {
                !old_in_scope_folders.contains(fid)
                    && Self::folder_is_in_scope(&root_ids, &new_tree.folders, fid)
            })
            .collect();
        if !newly_in_scope_folders.is_empty() {
            let discovered = self
                .populate_subtree_from_folder_ids(
                    newly_in_scope_folders,
                    &mut new_tree.folders,
                    &mut new_tree.files,
                )
                .await?;
            for fid in discovered {
                changed_file_ids.insert(fid);
            }
        }

        // Pass 2: Apply all non-folder file mutations.
        for change in all_changes {
            let is_folder = old_tree.folders.contains_key(&change.file_id)
                || new_tree.folders.contains_key(&change.file_id)
                || change.file.as_ref().and_then(|f| f.mime_type.as_deref())
                    == Some(FOLDER_MIME_TYPE);
            if is_folder {
                continue;
            }

            let is_deleted = change.removed
                || change.file.is_none()
                || change
                    .file
                    .as_ref()
                    .and_then(|f| f.trashed)
                    .unwrap_or(false);

            if is_deleted {
                new_tree.files.remove(&change.file_id);
            } else if let Some(f) = change.file {
                if Self::is_relevant_file_name(&f.name) {
                    let node = Self::file_node_from_drive(&f);
                    new_tree.files.insert(f.id.clone(), node);
                    changed_file_ids.insert(f.id);
                } else {
                    new_tree.files.remove(&f.id);
                }
            }
        }

        // Pass 3: Compute post-change paths, prune out-of-scope files, and diff old vs new.
        let mut new_file_paths: HashMap<String, String> =
            HashMap::with_capacity(new_tree.files.len());
        let mut out_of_scope_file_ids: Vec<String> = Vec::new();
        for (fid, node) in &new_tree.files {
            if let Some(p) = Self::resolve_path_in_folders(
                &root_ids,
                &new_tree.folders,
                &node.name,
                node.parent_id.as_deref(),
            ) {
                new_file_paths.insert(fid.clone(), p);
            } else {
                out_of_scope_file_ids.push(fid.clone());
            }
        }
        for fid in out_of_scope_file_ids {
            new_tree.files.remove(&fid);
        }

        let mut entries_by_path: HashMap<String, RemoteEntry> = HashMap::new();
        let mut renamed_paths: Vec<(String, String)> = Vec::new();
        let mut removed_paths: Vec<String> = Vec::new();

        // Check all previously tracked files for removal or rename/move.
        for (fid, old_path) in &old_file_paths {
            match new_file_paths.get(fid) {
                None => {
                    if is_supported_media_path(old_path) {
                        removed_paths.push(old_path.clone());
                    }
                }
                Some(new_path) if new_path != old_path => {
                    if is_supported_media_path(old_path) && is_supported_media_path(new_path) {
                        renamed_paths.push((old_path.clone(), new_path.clone()));
                    } else if is_supported_media_path(old_path) {
                        removed_paths.push(old_path.clone());
                    }
                    // If file content also changed (not just renamed/moved), emit entry for re-probe.
                    let content_changed = match (old_tree.files.get(fid), new_tree.files.get(fid)) {
                        (Some(o), Some(n)) => {
                            o.size != n.size || o.etag != n.etag || o.mtime != n.mtime
                        }
                        _ => true,
                    };
                    if (changed_file_ids.contains(fid) && content_changed)
                        || is_supported_image_path(new_path)
                        || (!is_supported_media_path(old_path) && is_supported_media_path(new_path))
                    {
                        if let Some(node) = new_tree.files.get(fid) {
                            entries_by_path.insert(
                                new_path.clone(),
                                Self::file_node_to_entry(new_path.clone(), node),
                            );
                        }
                    }
                }
                Some(same_path) => {
                    if changed_file_ids.contains(fid) {
                        if let Some(node) = new_tree.files.get(fid) {
                            entries_by_path.insert(
                                same_path.clone(),
                                Self::file_node_to_entry(same_path.clone(), node),
                            );
                        }
                    }
                }
            }
        }

        // Check brand-new files not in `old_file_paths`.
        for (fid, new_path) in &new_file_paths {
            if !old_file_paths.contains_key(fid) {
                if let Some(node) = new_tree.files.get(fid) {
                    entries_by_path.insert(
                        new_path.clone(),
                        Self::file_node_to_entry(new_path.clone(), node),
                    );
                }
            }
        }

        // Pass 4: Sidecar companion enrichment (both directions: new media <-> existing image,
        // and new image <-> existing media in the same folder with matching filename stem).
        if !entries_by_path.is_empty() {
            let mut by_parent_and_stem: HashMap<(String, String), Vec<(String, &DriveFileNode)>> =
                HashMap::new();
            for (fid, path) in &new_file_paths {
                if let Some(node) = new_tree.files.get(fid) {
                    let parent_dir = parent_dir_of(path);
                    let stem = stem_lower(&node.name);
                    if !stem.is_empty() {
                        by_parent_and_stem
                            .entry((parent_dir, stem))
                            .or_default()
                            .push((path.clone(), node));
                    }
                }
            }

            let initial_paths: Vec<(String, String)> = entries_by_path
                .values()
                .map(|e| (parent_dir_of(&e.path), stem_lower(&e.name)))
                .collect();
            for key in initial_paths {
                if let Some(siblings) = by_parent_and_stem.get(&key) {
                    for (sib_path, sib_node) in siblings {
                        entries_by_path.entry(sib_path.clone()).or_insert_with(|| {
                            Self::file_node_to_entry(sib_path.clone(), sib_node)
                        });
                    }
                }
            }
        }

        let mut entries: Vec<RemoteEntry> = entries_by_path.into_values().collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        renamed_paths.sort();
        removed_paths.sort();
        removed_paths.dedup();

        // Commit updated tree + path_cache once.
        let tree_changed = new_tree != old_tree;
        if tree_changed {
            self.sync_path_cache_from_tree(&new_tree, &root_ids);
            *self.tree_index.write().unwrap_or_else(|e| e.into_inner()) = new_tree;
            self.notify_tree_index_changed();
        }

        Ok(Some(RemoteSyncDelta {
            next_cursor,
            is_full_snapshot: false,
            entries,
            renamed_paths,
            removed_paths,
        }))
    }
}

fn parent_dir_of(logical_path: &str) -> String {
    match logical_path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_string(),
        Some((parent, _)) => parent.to_string(),
    }
}

fn stem_lower(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_ascii_lowercase(),
        _ => name.to_ascii_lowercase(),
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
        let mut any_changed = false;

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
            {
                let mut cache = self.path_cache.write().unwrap_or_else(|e| e.into_inner());
                for file in &list.files {
                    let child_path = join_logical_path(&norm, &file.name);
                    if cache.insert(child_path.clone(), file.id.clone()).as_deref()
                        != Some(file.id.as_str())
                    {
                        any_changed = true;
                    }
                    entries.push(Self::drive_file_to_entry(child_path, file));
                }
            }

            match list.next_page_token.filter(|t| !t.is_empty()) {
                Some(next) => page_token = Some(next),
                None => break,
            }
        }

        if any_changed {
            self.notify_path_cache_changed();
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

    async fn list_changes(
        &self,
        cursor: Option<&str>,
    ) -> Result<Option<RemoteSyncDelta>, SourceError> {
        if let Some(saved_cursor) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            return self.fetch_incremental_changes(saved_cursor).await;
        }
        let Some(start_token) = self.fetch_start_page_token().await? else {
            return Ok(None);
        };
        self.build_full_snapshot(start_token).await
    }
}
