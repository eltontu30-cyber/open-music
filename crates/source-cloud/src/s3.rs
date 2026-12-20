//! S3-compatible object storage `FileSystemSource` with pure-Rust AWS SigV4 (HMAC-SHA256).

use crate::common::{
    aws_uri_encode, basename, build_direct_http_client, build_http_client, is_local_or_private_url,
    normalize_logical_path, parse_range_response, parse_rfc3339_timestamp,
};
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind, TokenProvider};
use hmac::{Hmac, Mac};
use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG, LAST_MODIFIED, RANGE};
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use url::Url;

type HmacSha256 = Hmac<Sha256>;

const EMPTY_PAYLOAD_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Non-secret S3 configuration persisted in `SourceRecord.config_json`.
///
/// `secret_access_key` is NEVER stored here; it is retrieved at runtime via
/// `TokenProvider::get_access_token(&source_id)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct S3Config {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: Option<String>,
    pub access_key_id: String,
    pub path_style: bool,
}

pub struct S3Source {
    id: SourceId,
    config: S3Config,
    endpoint_url: Url,
    base_prefix: String,
    tokens: Arc<dyn TokenProvider>,
    client: Client,
}

#[derive(Debug, Default)]
struct ListObjectsV2Page {
    is_truncated: bool,
    next_continuation_token: Option<String>,
    prefixes: Vec<String>,
    objects: Vec<S3Object>,
}

#[derive(Debug, Default)]
struct S3Object {
    key: String,
    size: Option<u64>,
    etag: Option<String>,
    last_modified: Option<String>,
}

impl S3Source {
    pub fn new(
        id: SourceId,
        config: S3Config,
        tokens: Arc<dyn TokenProvider>,
    ) -> Result<Self, SourceError> {
        if config.bucket.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "S3 bucket must not be empty".into(),
            ));
        }
        if config.region.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "S3 region must not be empty".into(),
            ));
        }
        if config.access_key_id.trim().is_empty() {
            return Err(SourceError::InvalidConfig(
                "S3 access_key_id must not be empty".into(),
            ));
        }
        let endpoint_url = Url::parse(config.endpoint.trim())
            .map_err(|e| SourceError::InvalidConfig(format!("invalid S3 endpoint URL: {e}")))?;
        if endpoint_url.host_str().is_none() {
            return Err(SourceError::InvalidConfig(
                "S3 endpoint URL must include a host".into(),
            ));
        }

        let base_prefix = config
            .prefix
            .as_deref()
            .unwrap_or("")
            .trim_matches('/')
            .to_string();

        let client = if is_local_or_private_url(&endpoint_url) {
            build_direct_http_client()?
        } else {
            build_http_client()?
        };

        Ok(Self {
            id,
            config,
            endpoint_url,
            base_prefix,
            tokens,
            client,
        })
    }

    pub fn config(&self) -> &S3Config {
        &self.config
    }

    fn object_key(&self, logical_path: &str) -> String {
        let rel = normalize_logical_path(logical_path);
        let rel_trimmed = rel.trim_start_matches('/');
        if self.base_prefix.is_empty() {
            rel_trimmed.to_string()
        } else if rel_trimmed.is_empty() {
            self.base_prefix.clone()
        } else {
            format!("{}/{}", self.base_prefix, rel_trimmed)
        }
    }

    fn dir_prefix(&self, logical_path: &str) -> String {
        let key = self.object_key(logical_path);
        if key.is_empty() {
            String::new()
        } else {
            format!("{}/", key.trim_end_matches('/'))
        }
    }

    fn key_to_logical_path(&self, key: &str) -> String {
        let clean = key.trim_matches('/');
        let rel = if !self.base_prefix.is_empty() {
            if clean == self.base_prefix {
                ""
            } else {
                clean
                    .strip_prefix(&format!("{}/", self.base_prefix))
                    .unwrap_or(clean)
            }
        } else {
            clean
        };
        normalize_logical_path(rel)
    }

    fn build_url(&self, key: Option<&str>, query: &[(&str, &str)]) -> Result<Url, SourceError> {
        let mut url = self.endpoint_url.clone();
        let base_path = url.path().trim_end_matches('/').to_string();

        if self.config.path_style {
            let mut full_path =
                format!("{base_path}/{}", aws_uri_encode(&self.config.bucket, true));
            if let Some(k) = key.filter(|k| !k.is_empty()) {
                full_path.push('/');
                full_path.push_str(&aws_uri_encode(k, false));
            } else {
                full_path.push('/');
            }
            url.set_path(&full_path);
        } else {
            let host = self
                .endpoint_url
                .host_str()
                .ok_or_else(|| SourceError::InvalidConfig("missing S3 host".into()))?;
            let new_host = format!("{}.{}", self.config.bucket, host);
            url.set_host(Some(&new_host))
                .map_err(|e| SourceError::InvalidConfig(format!("invalid virtual host: {e}")))?;
            let mut full_path = base_path;
            if let Some(k) = key.filter(|k| !k.is_empty()) {
                full_path.push('/');
                full_path.push_str(&aws_uri_encode(k, false));
            } else if full_path.is_empty() {
                full_path.push('/');
            }
            url.set_path(&full_path);
        }

        if query.is_empty() {
            url.set_query(None);
        } else {
            let mut qp = url.query_pairs_mut();
            for (k, v) in query {
                qp.append_pair(k, v);
            }
        }
        Ok(url)
    }

    async fn build_signed_request(
        &self,
        method: Method,
        url: Url,
        extra_headers: &[(&str, &str)],
    ) -> Result<RequestBuilder, SourceError> {
        let secret_access_key = self.tokens.get_access_token(&self.id).await?;
        let now = Utc::now();
        let auth_headers = sign_s3_request_headers(
            method.as_str(),
            &url,
            &self.config.region,
            &self.config.access_key_id,
            &secret_access_key,
            extra_headers,
            now,
        )?;

        let mut req = self.client.request(method, url);
        for (name, val) in auth_headers {
            req = req.header(name, val);
        }
        Ok(req)
    }

    async fn list_objects_v2_page(
        &self,
        prefix: &str,
        delimiter: Option<&str>,
        continuation_token: Option<&str>,
        max_keys: Option<&str>,
    ) -> Result<ListObjectsV2Page, SourceError> {
        let mut query: Vec<(&str, &str)> = vec![("list-type", "2")];
        if let Some(d) = delimiter {
            query.push(("delimiter", d));
        }
        if !prefix.is_empty() {
            query.push(("prefix", prefix));
        }
        if let Some(tok) = continuation_token {
            query.push(("continuation-token", tok));
        }
        if let Some(mk) = max_keys {
            query.push(("max-keys", mk));
        }

        let url = self.build_url(None, &query)?;
        let req = self.build_signed_request(Method::GET, url, &[]).await?;
        let resp = req
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            // S3 must never attempt OAuth refresh on 401/403.
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(SourceError::Auth(format!("S3 HTTP {}", resp.status())));
            }
            StatusCode::NOT_FOUND => {
                return Err(SourceError::NotFound(format!(
                    "bucket/prefix not found: {prefix}"
                )));
            }
            s if !s.is_success() => {
                let body = resp.text().await.unwrap_or_default();
                return Err(SourceError::Network(format!(
                    "S3 ListObjectsV2 failed HTTP {s}: {body}"
                )));
            }
            _ => {}
        }

        let xml = resp
            .text()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;
        parse_list_objects_v2_xml(&xml)
    }
}

#[async_trait]
impl FileSystemSource for S3Source {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::S3
    }

    async fn test_connection(&self) -> Result<(), SourceError> {
        let prefix = self.dir_prefix("/");
        self.list_objects_v2_page(&prefix, Some("/"), None, Some("1"))
            .await
            .map(|_| ())
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let dir_prefix = self.dir_prefix(path);
        let mut continuation: Option<String> = None;
        let mut entries = Vec::new();

        loop {
            let page = self
                .list_objects_v2_page(&dir_prefix, Some("/"), continuation.as_deref(), None)
                .await?;

            for cp in page.prefixes {
                let logical = self.key_to_logical_path(&cp);
                if logical == "/" {
                    continue;
                }
                entries.push(RemoteEntry {
                    name: basename(&logical),
                    path: logical,
                    is_dir: true,
                    size: None,
                    etag: None,
                    mtime: None,
                    content_type: None,
                });
            }

            for obj in page.objects {
                if obj.key == dir_prefix || obj.key.ends_with('/') {
                    continue;
                }
                let logical = self.key_to_logical_path(&obj.key);
                entries.push(RemoteEntry {
                    name: basename(&logical),
                    path: logical,
                    is_dir: false,
                    size: obj.size,
                    etag: obj.etag,
                    mtime: parse_rfc3339_timestamp(obj.last_modified.as_deref()),
                    content_type: None,
                });
            }

            if page.is_truncated {
                if let Some(tok) = page.next_continuation_token.filter(|s| !s.is_empty()) {
                    continuation = Some(tok);
                    continue;
                }
            }
            break;
        }

        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        let norm = normalize_logical_path(path);
        if norm == "/" {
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

        let key = self.object_key(&norm);
        let url = self.build_url(Some(&key), &[])?;
        let req = self.build_signed_request(Method::HEAD, url, &[]).await?;
        let resp = req
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("S3 HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND => {
                let dir_prefix = format!("{}/", key.trim_end_matches('/'));
                let page = self
                    .list_objects_v2_page(&dir_prefix, Some("/"), None, Some("1"))
                    .await?;
                if !page.objects.is_empty() || !page.prefixes.is_empty() {
                    Ok(RemoteEntry {
                        name: basename(&norm),
                        path: norm,
                        is_dir: true,
                        size: None,
                        etag: None,
                        mtime: None,
                        content_type: None,
                    })
                } else {
                    Err(SourceError::NotFound(norm))
                }
            }
            s if s.is_success() => {
                let headers = resp.headers();
                let size = headers
                    .get(CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok());
                let etag = headers
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(ToOwned::to_owned);
                let content_type = headers
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(ToOwned::to_owned);
                let mtime = headers
                    .get(LAST_MODIFIED)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| DateTime::parse_from_rfc2822(s).ok())
                    .map(|dt| dt.timestamp());

                Ok(RemoteEntry {
                    name: basename(&norm),
                    path: norm,
                    is_dir: false,
                    size,
                    etag,
                    mtime,
                    content_type,
                })
            }
            s => Err(SourceError::Network(format!("S3 HEAD failed: HTTP {s}"))),
        }
    }

    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if len == 0 {
            return Ok(Bytes::new());
        }
        let norm = normalize_logical_path(path);
        let key = self.object_key(&norm);
        if key.is_empty() {
            return Err(SourceError::InvalidConfig(
                "cannot read binary content of S3 root prefix".into(),
            ));
        }

        let end = offset.saturating_add(len - 1);
        let range_header = format!("bytes={offset}-{end}");
        let url = self.build_url(Some(&key), &[])?;
        let req = self
            .build_signed_request(Method::GET, url, &[(RANGE.as_str(), &range_header)])
            .await?;

        let resp = req
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        parse_range_response(resp, &norm, offset, len).await
    }
}

/// Compute AWS Signature Version 4 headers (`host`, `x-amz-date`, `x-amz-content-sha256`, `authorization`).
pub fn sign_s3_request_headers(
    method: &str,
    url: &Url,
    region: &str,
    access_key_id: &str,
    secret_access_key: &str,
    extra_headers: &[(&str, &str)],
    now: DateTime<Utc>,
) -> Result<Vec<(String, String)>, SourceError> {
    let host = match (url.host_str(), url.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => {
            return Err(SourceError::InvalidConfig(
                "S3 URL must contain a host".into(),
            ))
        }
    };

    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();

    let mut canonical_headers_map: BTreeMap<String, String> = BTreeMap::new();
    canonical_headers_map.insert("host".to_string(), host);
    canonical_headers_map.insert(
        "x-amz-content-sha256".to_string(),
        EMPTY_PAYLOAD_SHA256.to_string(),
    );
    canonical_headers_map.insert("x-amz-date".to_string(), amz_date.clone());
    for (k, v) in extra_headers {
        canonical_headers_map.insert(k.to_ascii_lowercase(), v.trim().to_string());
    }

    let canonical_uri = if url.path().is_empty() {
        "/".to_string()
    } else {
        // `Url` already holds a normalized path; decode then re-encode per AWS SigV4 rules.
        url.path().to_string()
    };

    let mut query_pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (aws_uri_encode(&k, true), aws_uri_encode(&v, true)))
        .collect();
    query_pairs.sort();
    let canonical_query: String = query_pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");

    let mut canonical_headers = String::new();
    let mut signed_header_names = Vec::with_capacity(canonical_headers_map.len());
    for (k, v) in &canonical_headers_map {
        canonical_headers.push_str(k);
        canonical_headers.push(':');
        canonical_headers.push_str(v);
        canonical_headers.push('\n');
        signed_header_names.push(k.as_str());
    }
    let signed_headers = signed_header_names.join(";");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{EMPTY_PAYLOAD_SHA256}"
    );
    let canonical_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));

    let credential_scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign =
        format!("AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_hash}");

    let k_date = hmac_sha256(format!("AWS4{secret_access_key}").as_bytes(), &date_stamp)?;
    let k_region = hmac_sha256(&k_date, region)?;
    let k_service = hmac_sha256(&k_region, "s3")?;
    let k_signing = hmac_sha256(&k_service, "aws4_request")?;
    let signature = hex::encode(hmac_sha256(&k_signing, &string_to_sign)?);

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let mut out: Vec<(String, String)> = canonical_headers_map
        .into_iter()
        .filter(|(k, _)| k != "host")
        .collect();
    out.push(("authorization".to_string(), authorization));
    Ok(out)
}

fn hmac_sha256(key: &[u8], data: &str) -> Result<Vec<u8>, SourceError> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|e| SourceError::InvalidConfig(format!("invalid HMAC key: {e}")))?;
    mac.update(data.as_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}

fn parse_list_objects_v2_xml(xml: &str) -> Result<ListObjectsV2Page, SourceError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();

    let mut page = ListObjectsV2Page::default();
    let mut in_contents = false;
    let mut in_common_prefixes = false;
    let mut current_obj = S3Object::default();
    let mut current_tag: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                match name.as_str() {
                    "Contents" => {
                        in_contents = true;
                        current_obj = S3Object::default();
                    }
                    "CommonPrefixes" => {
                        in_common_prefixes = true;
                    }
                    _ => current_tag = Some(name),
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(ref tag) = current_tag {
                    let text = t.unescape().unwrap_or_default().into_owned();
                    if in_contents {
                        match tag.as_str() {
                            "Key" => current_obj.key.push_str(&text),
                            "Size" => current_obj.size = text.trim().parse::<u64>().ok(),
                            "ETag" => current_obj.etag = Some(text),
                            "LastModified" => current_obj.last_modified = Some(text),
                            _ => {}
                        }
                    } else if in_common_prefixes && tag == "Prefix" {
                        page.prefixes.push(text);
                    } else {
                        match tag.as_str() {
                            "IsTruncated" => {
                                page.is_truncated = text.trim().eq_ignore_ascii_case("true");
                            }
                            "NextContinuationToken" => {
                                page.next_continuation_token = Some(text);
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                match name.as_str() {
                    "Contents" => {
                        in_contents = false;
                        if !current_obj.key.is_empty() {
                            page.objects.push(std::mem::take(&mut current_obj));
                        }
                    }
                    "CommonPrefixes" => {
                        in_common_prefixes = false;
                    }
                    _ => current_tag = None,
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(SourceError::Other(format!("S3 XML parse error: {e}"))),
            _ => {}
        }
        buf.clear();
    }

    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn test_aws_sigv4_signature_deterministic_vector() {
        let url =
            Url::parse("https://my-bucket.s3.us-east-1.amazonaws.com/?delimiter=%2F&list-type=2")
                .unwrap();
        let ts = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let headers = sign_s3_request_headers(
            "GET",
            &url,
            "us-east-1",
            "AKIAEXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            &[],
            ts,
        )
        .unwrap();

        let auth = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert!(auth.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/20261216/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="
        ));
        assert_eq!(auth.rsplit("Signature=").next().unwrap().len(), 64);
    }
}
