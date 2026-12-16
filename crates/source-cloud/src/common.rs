//! Shared HTTP, path normalization, and OAuth 401 single-refresh helpers for cloud adapters.

use bytes::Bytes;
use chrono::DateTime;
use core_model::{SourceError, SourceId, TokenProvider};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use std::sync::Arc;

pub fn build_http_client() -> Result<Client, SourceError> {
    Client::builder()
        .user_agent("OpenMusic/0.1")
        .build()
        .map_err(|e| SourceError::Network(format!("failed to build HTTP client: {e}")))
}

/// Normalize a logical filesystem path to always begin with `/` and have no trailing `/` (except `/`).
pub fn normalize_logical_path(path: &str) -> String {
    let parts: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// Join a logical directory path and child name into a normalized logical path.
pub fn join_logical_path(parent: &str, child_name: &str) -> String {
    let clean_parent = normalize_logical_path(parent);
    let clean_child = child_name.trim_matches('/');
    if clean_child.is_empty() {
        return clean_parent;
    }
    if clean_parent == "/" {
        format!("/{clean_child}")
    } else {
        format!("{clean_parent}/{clean_child}")
    }
}

pub fn basename(logical_path: &str) -> String {
    let norm = normalize_logical_path(logical_path);
    if norm == "/" {
        String::new()
    } else {
        norm.rsplit('/').next().unwrap_or("").to_string()
    }
}

pub fn parse_rfc3339_timestamp(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp())
}

/// Execute an HTTP request with Bearer token authentication, refreshing once on `401 Unauthorized`.
pub async fn send_with_bearer_refresh<F>(
    tokens: &Arc<dyn TokenProvider>,
    source_id: &SourceId,
    mut build_req: F,
) -> Result<Response, SourceError>
where
    F: FnMut(&str) -> Result<RequestBuilder, SourceError>,
{
    let initial_token = tokens.get_access_token(source_id).await?;
    let resp = build_req(&initial_token)?
        .send()
        .await
        .map_err(|e| SourceError::Network(e.to_string()))?;

    if resp.status() != StatusCode::UNAUTHORIZED {
        return Ok(resp);
    }

    // Single refresh attempt per logical operation.
    let refreshed_token = tokens.refresh_access_token(source_id).await?;
    let retry_resp = build_req(&refreshed_token)?
        .send()
        .await
        .map_err(|e| SourceError::Network(e.to_string()))?;

    if matches!(
        retry_resp.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        return Err(SourceError::Auth(format!(
            "HTTP {} after token refresh",
            retry_resp.status()
        )));
    }
    Ok(retry_resp)
}

/// Interpret a Range response (`206`, `200`, `416`, `401`/`403`, `404`).
pub async fn parse_range_response(
    resp: Response,
    path: &str,
    offset: u64,
    len: u64,
) -> Result<Bytes, SourceError> {
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => resp
            .bytes()
            .await
            .map_err(|e| SourceError::Network(e.to_string())),
        StatusCode::OK => {
            let all = resp
                .bytes()
                .await
                .map_err(|e| SourceError::Network(e.to_string()))?;
            let start = offset as usize;
            if start >= all.len() {
                return Ok(Bytes::new());
            }
            let stop = start.saturating_add(len as usize).min(all.len());
            Ok(all.slice(start..stop))
        }
        StatusCode::RANGE_NOT_SATISFIABLE => Ok(Bytes::new()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Err(SourceError::Auth(format!("HTTP {}", resp.status())))
        }
        StatusCode::NOT_FOUND => Err(SourceError::NotFound(path.to_string())),
        s => Err(SourceError::Network(format!("Range GET failed: HTTP {s}"))),
    }
}

/// Percent-encode a single URI path segment per RFC 3986 unreserved characters.
pub fn encode_uri_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if is_unreserved(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

/// Percent-encode a URI path or query parameter per AWS SigV4 / RFC 3986 rules.
/// When `encode_slash` is false, `/` is preserved as a path separator.
pub fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if is_unreserved(b) || (!encode_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(hex_upper(b >> 4));
            out.push(hex_upper(b & 0x0f));
        }
    }
    out
}

fn is_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~')
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => unreachable!(),
    }
}
