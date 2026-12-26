//! Shared HTTP, path normalization, and OAuth 401 single-refresh helpers for cloud adapters.

use bytes::Bytes;
use chrono::DateTime;
use core_model::{SourceError, SourceId, TokenProvider};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(20);
const HTTP_TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const HTTP_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const HTTP_POOL_MAX_IDLE_PER_HOST: usize = 16;
const HTTP2_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
const HTTP2_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RATE_LIMIT_RETRIES: usize = 2;
const MAX_RETRY_AFTER_SECS: u64 = 10;

fn is_private_or_loopback_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
}

/// Returns `true` when `url` targets loopback (`localhost`, `127.0.0.0/8`, `::1`)
/// or private RFC1918 / link-local / mDNS LAN addresses (`10/8`, `172.16/12`, `192.168/16`, `*.local`).
pub fn is_local_or_private_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => is_private_or_loopback_v4(ip),
        Some(Host::Ipv6(ip)) => {
            if ip.is_loopback() || ip.is_unspecified() {
                return true;
            }
            if let Some(v4) = ip.to_ipv4_mapped() {
                return is_private_or_loopback_v4(v4);
            }
            let seg0 = ip.segments()[0];
            (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
        Some(Host::Domain(domain)) => {
            let lower = domain.trim_end_matches('.').to_ascii_lowercase();
            if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
                return true;
            }
            match lower.parse::<IpAddr>() {
                Ok(IpAddr::V4(v4)) => is_private_or_loopback_v4(v4),
                Ok(IpAddr::V6(v6)) => {
                    v6.is_loopback()
                        || v6.is_unspecified()
                        || (v6.segments()[0] & 0xfe00) == 0xfc00
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
                Err(_) => false,
            }
        }
        None => false,
    }
}

pub fn is_local_or_private_url_str(raw: &str) -> bool {
    Url::parse(raw.trim())
        .map(|u| is_local_or_private_url(&u))
        .unwrap_or(false)
}

fn configured_client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .user_agent("OpenMusic/0.1")
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .read_timeout(HTTP_READ_TIMEOUT)
        .tcp_keepalive(HTTP_TCP_KEEPALIVE)
        .pool_idle_timeout(HTTP_POOL_IDLE_TIMEOUT)
        .pool_max_idle_per_host(HTTP_POOL_MAX_IDLE_PER_HOST)
        .http2_keep_alive_interval(HTTP2_KEEPALIVE_INTERVAL)
        .http2_keep_alive_timeout(HTTP2_KEEPALIVE_TIMEOUT)
        .http2_keep_alive_while_idle(true)
}

pub fn build_http_client() -> Result<Client, SourceError> {
    configured_client_builder()
        .build()
        .map_err(|e| SourceError::Network(format!("failed to build HTTP client: {e}")))
}

pub fn build_direct_http_client() -> Result<Client, SourceError> {
    configured_client_builder()
        .no_proxy()
        .build()
        .map_err(|e| SourceError::Network(format!("failed to build direct HTTP client: {e}")))
}

pub fn build_http_client_for_url(raw_url: &str) -> Result<Client, SourceError> {
    if is_local_or_private_url_str(raw_url) {
        build_direct_http_client()
    } else {
        build_http_client()
    }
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

/// Parse an HTTP `Retry-After` header (delta-seconds), falling back to short exponential backoff.
pub fn retry_after_delay(headers: &reqwest::header::HeaderMap, attempt: usize) -> Duration {
    if let Some(secs) = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS));
    }
    Duration::from_millis(300u64.saturating_mul(1u64 << attempt.min(4)))
}

/// Execute an HTTP request with Bearer token authentication, refreshing once on `401 Unauthorized`,
/// and politely retrying up to 2 times on `429 Too Many Requests` / `503 Service Unavailable`.
pub async fn send_with_bearer_refresh<F>(
    tokens: &Arc<dyn TokenProvider>,
    source_id: &SourceId,
    mut build_req: F,
) -> Result<Response, SourceError>
where
    F: FnMut(&str) -> Result<RequestBuilder, SourceError>,
{
    let mut token = tokens.get_access_token(source_id).await?;
    let mut refreshed = false;
    let mut rate_limit_retries = 0usize;

    loop {
        let resp = build_req(&token)?
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            if refreshed {
                return Err(SourceError::Auth(format!(
                    "HTTP {status} after token refresh"
                )));
            }
            token = tokens.refresh_access_token(source_id).await?;
            refreshed = true;
            continue;
        }

        if refreshed && status == StatusCode::FORBIDDEN {
            return Err(SourceError::Auth(format!(
                "HTTP {status} after token refresh"
            )));
        }

        if matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        ) && rate_limit_retries < MAX_RATE_LIMIT_RETRIES
        {
            let delay = retry_after_delay(resp.headers(), rate_limit_retries);
            tracing::debug!(
                "cloud API HTTP {status} for source {source_id}; backing off {:?} (retry {}/{})",
                delay,
                rate_limit_retries + 1,
                MAX_RATE_LIMIT_RETRIES
            );
            tokio::time::sleep(delay).await;
            rate_limit_retries += 1;
            continue;
        }

        return Ok(resp);
    }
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
