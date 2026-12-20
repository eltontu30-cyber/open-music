//! Dropbox API v2 `FileSystemSource` adapter.

use crate::common::{
    basename, build_direct_http_client, build_http_client, is_local_or_private_url_str,
    join_logical_path, normalize_logical_path, parse_range_response, parse_rfc3339_timestamp,
    send_with_bearer_refresh,
};
use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind, TokenProvider};
use reqwest::header::RANGE;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use url::Url;

const DEFAULT_DROPBOX_API_BASE: &str = "https://api.dropboxapi.com/2";
const DEFAULT_DROPBOX_CONTENT_BASE: &str = "https://content.dropboxapi.com/2";

/// Non-secret Dropbox configuration persisted in `SourceRecord.config_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DropboxConfig {
    pub client_id: String,
    pub root_path: Option<String>,
    pub api_base_url: Option<String>,
    pub content_base_url: Option<String>,
}

pub struct DropboxSource {
    id: SourceId,
    config: DropboxConfig,
    api_base: String,
    content_base: String,
    root_prefix: String,
    tokens: Arc<dyn TokenProvider>,
    client: Client,
}

#[derive(Debug, Deserialize)]
struct DropboxListFolderResponse {
    #[serde(default)]
    entries: Vec<DropboxMetadata>,
    #[serde(default)]
    cursor: String,
    #[serde(default)]
    has_more: bool,
}

#[derive(Debug, Deserialize)]
struct DropboxMetadata {
    #[serde(rename = ".tag")]
    tag: String,
    name: String,
    #[serde(default)]
    path_display: Option<String>,
    #[serde(default)]
    path_lower: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    rev: Option<String>,
    #[serde(default)]
    content_hash: Option<String>,
    #[serde(default)]
    server_modified: Option<String>,
}

impl DropboxSource {
    pub fn new(
        id: SourceId,
        config: DropboxConfig,
        tokens: Arc<dyn TokenProvider>,
    ) -> Result<Self, SourceError> {
        if config.client_id.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "Dropbox client_id must not be empty".into(),
            ));
        }
        let api_base = config
            .api_base_url
            .as_deref()
            .unwrap_or(DEFAULT_DROPBOX_API_BASE)
            .trim()
            .trim_end_matches('/')
            .to_string();
        let content_base = config
            .content_base_url
            .as_deref()
            .unwrap_or(DEFAULT_DROPBOX_CONTENT_BASE)
            .trim()
            .trim_end_matches('/')
            .to_string();

        let _ = Url::parse(&api_base)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid api_base_url: {e}")))?;
        let _ = Url::parse(&content_base)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid content_base_url: {e}")))?;

        let root_prefix = config
            .root_path
            .as_deref()
            .map(normalize_logical_path)
            .filter(|p| p != "/")
            .unwrap_or_default();

        let client = if is_local_or_private_url_str(&api_base)
            || is_local_or_private_url_str(&content_base)
        {
            build_direct_http_client()?
        } else {
            build_http_client()?
        };

        Ok(Self {
            id,
            config,
            api_base,
            content_base,
            root_prefix,
            tokens,
            client,
        })
    }

    pub fn config(&self) -> &DropboxConfig {
        &self.config
    }

    /// Map logical path to Dropbox API v2 path (`"/"` -> `""` when unprefixed).
    pub fn to_dropbox_path(&self, logical_path: &str) -> String {
        let norm = normalize_logical_path(logical_path);
        if self.root_prefix.is_empty() {
            if norm == "/" {
                String::new()
            } else {
                norm
            }
        } else if norm == "/" {
            self.root_prefix.clone()
        } else {
            format!("{}{}", self.root_prefix, norm)
        }
    }

    fn meta_to_entry(&self, fallback_parent: &str, meta: DropboxMetadata) -> RemoteEntry {
        let is_dir = meta.tag == "folder";
        let raw_path = meta
            .path_display
            .or(meta.path_lower)
            .unwrap_or_else(|| join_logical_path(fallback_parent, &meta.name));

        let logical_path = if !self.root_prefix.is_empty() {
            let lower_raw = raw_path.to_ascii_lowercase();
            let lower_prefix = self.root_prefix.to_ascii_lowercase();
            if lower_raw == lower_prefix {
                "/".to_string()
            } else if lower_raw.starts_with(&format!("{lower_prefix}/")) {
                normalize_logical_path(&raw_path[self.root_prefix.len()..])
            } else {
                normalize_logical_path(&raw_path)
            }
        } else {
            normalize_logical_path(&raw_path)
        };

        let name = if meta.name.is_empty() {
            basename(&logical_path)
        } else {
            meta.name
        };

        RemoteEntry {
            path: logical_path,
            name,
            is_dir,
            size: if is_dir { None } else { meta.size },
            etag: meta.content_hash.or(meta.rev),
            mtime: parse_rfc3339_timestamp(meta.server_modified.as_deref()),
            content_type: None,
        }
    }

    async fn check_error_response(
        resp: reqwest::Response,
        logical_path: &str,
    ) -> Result<reqwest::Response, SourceError> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body = resp.text().await.unwrap_or_default();
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {status}: {body}")))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound(logical_path.to_string())),
            StatusCode::CONFLICT if body.contains("not_found") => {
                Err(SourceError::NotFound(logical_path.to_string()))
            }
            s => Err(SourceError::Network(format!(
                "Dropbox API error HTTP {s}: {body}"
            ))),
        }
    }
}

#[async_trait]
impl FileSystemSource for DropboxSource {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Dropbox
    }

    async fn test_connection(&self) -> Result<(), SourceError> {
        let api_path = self.to_dropbox_path("/");
        let url = format!("{}/files/list_folder", self.api_base);
        let payload = json!({
            "path": api_path,
            "limit": 1
        });

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.post(&url).bearer_auth(token).json(&payload))
        })
        .await?;

        Self::check_error_response(resp, "/").await.map(|_| ())
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let norm = normalize_logical_path(path);
        let api_path = self.to_dropbox_path(&norm);
        let list_url = format!("{}/files/list_folder", self.api_base);
        let payload = json!({
            "path": api_path,
            "recursive": false,
            "include_deleted": false
        });

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self
                .client
                .post(&list_url)
                .bearer_auth(token)
                .json(&payload))
        })
        .await?;

        let resp = Self::check_error_response(resp, &norm).await?;
        let mut page = resp
            .json::<DropboxListFolderResponse>()
            .await
            .map_err(|e| SourceError::Network(format!("invalid Dropbox JSON: {e}")))?;

        let mut entries = Vec::new();
        loop {
            for meta in page.entries {
                entries.push(self.meta_to_entry(&norm, meta));
            }
            if !page.has_more {
                break;
            }
            let continue_url = format!("{}/files/list_folder/continue", self.api_base);
            let cont_payload = json!({ "cursor": page.cursor });
            let cont_resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
                Ok(self
                    .client
                    .post(&continue_url)
                    .bearer_auth(token)
                    .json(&cont_payload))
            })
            .await?;

            let cont_resp = Self::check_error_response(cont_resp, &norm).await?;
            page = cont_resp
                .json::<DropboxListFolderResponse>()
                .await
                .map_err(|e| SourceError::Network(format!("invalid Dropbox JSON: {e}")))?;
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        let norm = normalize_logical_path(path);
        let api_path = self.to_dropbox_path(&norm);
        if api_path.is_empty() {
            return Ok(RemoteEntry {
                path: "/".to_string(),
                name: String::new(),
                is_dir: true,
                size: None,
                etag: None,
                mtime: None,
                content_type: None,
            });
        }

        let url = format!("{}/files/get_metadata", self.api_base);
        let payload = json!({ "path": api_path });
        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self.client.post(&url).bearer_auth(token).json(&payload))
        })
        .await?;

        let resp = Self::check_error_response(resp, &norm).await?;
        let meta = resp
            .json::<DropboxMetadata>()
            .await
            .map_err(|e| SourceError::Network(format!("invalid Dropbox JSON: {e}")))?;
        Ok(self.meta_to_entry("/", meta))
    }

    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if len == 0 {
            return Ok(Bytes::new());
        }
        let norm = normalize_logical_path(path);
        let api_path = self.to_dropbox_path(&norm);
        if api_path.is_empty() {
            return Err(SourceError::InvalidConfig(
                "cannot read binary content of Dropbox root directory".into(),
            ));
        }

        let url = format!("{}/files/download", self.content_base);
        let api_arg = json!({ "path": api_path }).to_string();
        let end = offset.saturating_add(len - 1);
        let range_header = format!("bytes={offset}-{end}");

        let resp = send_with_bearer_refresh(&self.tokens, &self.id, |token| {
            Ok(self
                .client
                .post(&url)
                .bearer_auth(token)
                .header("Dropbox-API-Arg", &api_arg)
                .header(RANGE, &range_header))
        })
        .await?;

        if resp.status() == StatusCode::CONFLICT {
            let body = resp.text().await.unwrap_or_default();
            if body.contains("not_found") {
                return Err(SourceError::NotFound(norm));
            }
            return Err(SourceError::Network(format!(
                "Dropbox download failed HTTP 409: {body}"
            )));
        }

        parse_range_response(resp, &norm, offset, len).await
    }
}
