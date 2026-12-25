//! WebDAV `FileSystemSource` implementation using `reqwest` (`rustls-tls`) and `quick-xml`.

use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind};
use quick_xml::events::Event;
use quick_xml::Reader;
use reqwest::header::{HeaderValue, RANGE};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;
use url::{Host, Url};

fn is_private_or_loopback_v4(ip: Ipv4Addr) -> bool {
    ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
}

fn is_local_or_private_url(url: &Url) -> bool {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebDavConfig {
    pub base_url: String,
    pub username: Option<String>,
    /// Optional password for Phase 1 / dev; production stores secrets via `TokenProvider` / OS vault.
    pub password: Option<String>,
}

pub struct WebDavSource {
    id: SourceId,
    base_url: Url,
    username: Option<String>,
    password: Option<String>,
    client: Client,
}

impl WebDavSource {
    pub fn new(id: SourceId, config: WebDavConfig) -> Result<Self, SourceError> {
        let mut normalized = config.base_url.trim().to_string();
        if !normalized.ends_with('/') {
            normalized.push('/');
        }
        let base_url = Url::parse(&normalized)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid WebDAV URL: {e}")))?;

        let mut builder = Client::builder()
            .user_agent("OpenMusic/0.1")
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(20))
            .tcp_keepalive(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(8)
            .http2_keep_alive_interval(Duration::from_secs(20))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .http2_keep_alive_while_idle(true);
        if is_local_or_private_url(&base_url) {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|e| SourceError::Network(e.to_string()))?;

        Ok(Self {
            id,
            base_url,
            username: config.username,
            password: config.password,
            client,
        })
    }

    fn build_url(&self, logical_path: &str) -> Result<Url, SourceError> {
        let rel = logical_path.trim_start_matches('/');
        if rel.is_empty() {
            return Ok(self.base_url.clone());
        }
        let mut url = self.base_url.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|_| SourceError::InvalidConfig("base_url cannot be a base".into()))?;
            segs.pop_if_empty();
            for part in rel.split('/').filter(|p| !p.is_empty()) {
                segs.push(part);
            }
        }
        Ok(url)
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref user) = self.username {
            req.basic_auth(user, self.password.as_deref())
        } else {
            req
        }
    }

    fn href_to_logical_path(&self, href: &str) -> String {
        // Handle both full URLs and absolute paths returned by WebDAV servers.
        let path_part = if let Ok(u) = Url::parse(href) {
            u.path().to_string()
        } else {
            href.to_string()
        };
        let decoded = percent_decode(&path_part);
        let base_path = percent_decode(self.base_url.path())
            .trim_end_matches('/')
            .to_string();
        let stripped = decoded
            .strip_prefix(&base_path)
            .unwrap_or(&decoded)
            .trim_end_matches('/');
        if stripped.is_empty() {
            "/".to_string()
        } else if stripped.starts_with('/') {
            stripped.to_string()
        } else {
            format!("/{stripped}")
        }
    }

    async fn propfind(&self, path: &str, depth: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let url = self.build_url(path)?;
        let method = Method::from_bytes(b"PROPFIND").unwrap();
        let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:resourcetype/>
    <d:getcontentlength/>
    <d:getetag/>
    <d:getlastmodified/>
    <d:getcontenttype/>
  </d:prop>
</d:propfind>"#;

        let req = self
            .apply_auth(self.client.request(method, url))
            .header("Depth", depth)
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body);

        let resp = req
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(SourceError::Auth(format!("HTTP {}", resp.status())));
            }
            StatusCode::NOT_FOUND => {
                return Err(SourceError::NotFound(path.to_string()));
            }
            s if !(s.is_success() || s == StatusCode::MULTI_STATUS) => {
                return Err(SourceError::Network(format!("PROPFIND failed: HTTP {s}")));
            }
            _ => {}
        }

        let xml = resp
            .text()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        parse_multistatus(&xml, |href| self.href_to_logical_path(href))
    }

    async fn ensure_parent_collections(&self, logical_path: &str) {
        let rel = logical_path.trim_start_matches('/');
        let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() <= 1 {
            return;
        }
        let Ok(mkcol) = Method::from_bytes(b"MKCOL") else {
            return;
        };
        let mut prefix = String::new();
        for dir in &parts[..parts.len() - 1] {
            prefix.push('/');
            prefix.push_str(dir);
            if let Ok(url) = self.build_url(&prefix) {
                let _ = self
                    .apply_auth(self.client.request(mkcol.clone(), url))
                    .send()
                    .await;
            }
        }
    }

    /// Upload raw bytes to `path` via HTTP PUT (best-effort MKCOL for parent collections).
    pub async fn put_bytes(
        &self,
        path: &str,
        bytes: &[u8],
        content_type: Option<&str>,
    ) -> Result<(), SourceError> {
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed == "/" {
            return Err(SourceError::InvalidConfig(
                "WebDAV PUT path must specify a file path".into(),
            ));
        }
        self.ensure_parent_collections(trimmed).await;
        let url = self.build_url(trimmed)?;
        let ct = content_type.unwrap_or("application/octet-stream");
        let resp = self
            .apply_auth(self.client.put(url))
            .header("Content-Type", ct)
            .body(bytes.to_vec())
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            s if s.is_success() => Ok(()),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND | StatusCode::CONFLICT => {
                Err(SourceError::NotFound(trimmed.to_string()))
            }
            s => Err(SourceError::Network(format!("PUT failed: HTTP {s}"))),
        }
    }

    /// Download the complete content of `path` via HTTP GET.
    pub async fn get_bytes(&self, path: &str) -> Result<Bytes, SourceError> {
        let trimmed = path.trim();
        if trimmed.is_empty() || trimmed == "/" {
            return Err(SourceError::InvalidConfig(
                "WebDAV GET path must specify a file path".into(),
            ));
        }
        let url = self.build_url(trimmed)?;
        let resp = self
            .apply_auth(self.client.get(url))
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            s if s.is_success() => resp
                .bytes()
                .await
                .map_err(|e| SourceError::Network(e.to_string())),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound(trimmed.to_string())),
            s => Err(SourceError::Network(format!("GET failed: HTTP {s}"))),
        }
    }
}

#[async_trait]
impl FileSystemSource for WebDavSource {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::WebDav
    }

    async fn test_connection(&self) -> Result<(), SourceError> {
        self.propfind("/", "0").await.map(|_| ())
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
        let norm_target = normalize_logical(path);
        let mut entries = self.propfind(&norm_target, "1").await?;
        // Filter out the directory itself returned as the first PROPFIND Depth:1 item
        entries.retain(|e| normalize_logical(&e.path) != norm_target);
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        let entries = self.propfind(path, "0").await?;
        entries
            .into_iter()
            .next()
            .ok_or_else(|| SourceError::NotFound(path.to_string()))
    }

    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if len == 0 {
            return Ok(Bytes::new());
        }
        let url = self.build_url(path)?;
        let end = offset.saturating_add(len - 1);
        let range_val = HeaderValue::from_str(&format!("bytes={offset}-{end}"))
            .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;

        let resp = self
            .apply_auth(self.client.get(url))
            .header(RANGE, range_val)
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            StatusCode::PARTIAL_CONTENT => resp
                .bytes()
                .await
                .map_err(|e| SourceError::Network(e.to_string())),
            StatusCode::OK => {
                // Server ignored Range header; slice carefully if small or signal error
                let all = resp
                    .bytes()
                    .await
                    .map_err(|e| SourceError::Network(e.to_string()))?;
                let start = offset as usize;
                if start >= all.len() {
                    return Ok(Bytes::new());
                }
                let stop = (start + len as usize).min(all.len());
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
}

fn normalize_logical(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn local_name(raw: &[u8]) -> &[u8] {
    raw.rsplit(|&b| b == b':').next().unwrap_or(raw)
}

fn parse_multistatus<F>(xml: &str, map_href: F) -> Result<Vec<RemoteEntry>, SourceError>
where
    F: Fn(&str) -> String,
{
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut entries = Vec::new();
    let mut buf = Vec::new();

    let mut in_response = false;
    let mut current_tag: Option<String> = None;

    let mut href = String::new();
    let mut is_dir = false;
    let mut size: Option<u64> = None;
    let mut etag: Option<String> = None;
    let mut content_type: Option<String> = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name =
                    String::from_utf8_lossy(local_name(e.name().as_ref())).to_ascii_lowercase();
                if name == "response" {
                    in_response = true;
                    href.clear();
                    is_dir = false;
                    size = None;
                    etag = None;
                    content_type = None;
                } else if in_response {
                    if name == "collection" {
                        is_dir = true;
                    }
                    current_tag = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                let name =
                    String::from_utf8_lossy(local_name(e.name().as_ref())).to_ascii_lowercase();
                if in_response && name == "collection" {
                    is_dir = true;
                }
            }
            Ok(Event::Text(t)) => {
                if let Some(ref tag) = current_tag {
                    let val = t.unescape().unwrap_or_default().into_owned();
                    match tag.as_str() {
                        "href" => href.push_str(&val),
                        "getcontentlength" => {
                            if let Ok(n) = val.trim().parse::<u64>() {
                                size = Some(n);
                            }
                        }
                        "getetag" => etag = Some(val),
                        "getcontenttype" => content_type = Some(val),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name =
                    String::from_utf8_lossy(local_name(e.name().as_ref())).to_ascii_lowercase();
                if name == "response" && in_response {
                    in_response = false;
                    if !href.is_empty() {
                        let logical = map_href(&href);
                        let file_name = logical
                            .trim_end_matches('/')
                            .rsplit('/')
                            .next()
                            .unwrap_or("")
                            .to_string();
                        entries.push(RemoteEntry {
                            path: logical,
                            name: file_name,
                            is_dir,
                            size,
                            etag: etag.take(),
                            mtime: None,
                            content_type: content_type.take(),
                        });
                    }
                } else {
                    current_tag = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(SourceError::Other(format!("XML parse error: {e}"))),
            _ => {}
        }
        buf.clear();
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Request;
    use axum::http::{HeaderMap, StatusCode as AxumStatus};
    use axum::response::Response;
    use axum::Router;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn test_webdav_propfind_and_range_get() {
        let flac_bytes = Arc::new((0..10_000u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
        let data_clone = flac_bytes.clone();

        let app = Router::new().fallback(move |req: Request| {
            let data = data_clone.clone();
            async move {
                let method = req.method().as_str().to_string();
                let path = req.uri().path().to_string();
                let headers: HeaderMap = req.headers().clone();

                if method == "PROPFIND" {
                    let xml = format!(
                        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dav/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/01%20Demo.flac</d:href>
    <d:propstat><d:prop>
      <d:resourcetype/>
      <d:getcontentlength>{}</d:getcontentlength>
      <d:getetag>"abc123"</d:getetag>
    </d:prop></d:propstat>
  </d:response>
</d:multistatus>"#,
                        data.len()
                    );
                    return Response::builder()
                        .status(207)
                        .header("Content-Type", "application/xml")
                        .body(axum::body::Body::from(xml))
                        .unwrap();
                }

                if method == "GET" && path == "/dav/01%20Demo.flac" {
                    if let Some(range) = headers.get("range").and_then(|v| v.to_str().ok()) {
                        let range = range.trim_start_matches("bytes=");
                        let mut parts = range.split('-');
                        let start: usize = parts.next().unwrap().parse().unwrap();
                        let end: usize = parts
                            .next()
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()
                            .min(data.len() - 1);
                        let slice = data[start..=end].to_vec();
                        return Response::builder()
                            .status(AxumStatus::PARTIAL_CONTENT)
                            .header(
                                "Content-Range",
                                format!("bytes {start}-{end}/{}", data.len()),
                            )
                            .body(axum::body::Body::from(slice))
                            .unwrap();
                    }
                }

                Response::builder()
                    .status(AxumStatus::NOT_FOUND)
                    .body(axum::body::Body::empty())
                    .unwrap()
            }
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let src = WebDavSource::new(
            SourceId::new(),
            WebDavConfig {
                base_url: format!("http://{addr}/dav"),
                username: None,
                password: None,
            },
        )
        .unwrap();

        src.test_connection().await.unwrap();
        let entries = src.list_dir("/").await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "/01 Demo.flac");
        assert_eq!(entries[0].size, Some(10_000));

        let chunk = src.read_range("/01 Demo.flac", 100, 256).await.unwrap();
        assert_eq!(&chunk[..], &flac_bytes[100..356]);
    }

    #[tokio::test]
    async fn test_webdav_put_and_get_bytes_with_basic_auth() {
        use axum::body::to_bytes;
        use std::collections::HashMap;
        use std::sync::Mutex;

        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let store_clone = store.clone();
        // base64("alice:s3cret") == "YWxpY2U6czNjcmV0"
        let expected_auth = "Basic YWxpY2U6czNjcmV0";

        let app = Router::new().fallback(move |req: Request| {
            let store = store_clone.clone();
            async move {
                let auth_ok = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some(expected_auth);
                if !auth_ok {
                    return Response::builder()
                        .status(AxumStatus::UNAUTHORIZED)
                        .body(axum::body::Body::empty())
                        .unwrap();
                }

                let method = req.method().as_str().to_string();
                let path = req.uri().path().to_string();
                match method.as_str() {
                    "MKCOL" => Response::builder()
                        .status(AxumStatus::CREATED)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                    "PUT" => {
                        let body = to_bytes(req.into_body(), 1024 * 1024).await.unwrap();
                        store.lock().unwrap().insert(path, body.to_vec());
                        Response::builder()
                            .status(AxumStatus::CREATED)
                            .body(axum::body::Body::empty())
                            .unwrap()
                    }
                    "GET" => {
                        if let Some(bytes) = store.lock().unwrap().get(&path).cloned() {
                            Response::builder()
                                .status(AxumStatus::OK)
                                .header("Content-Type", "application/json")
                                .body(axum::body::Body::from(bytes))
                                .unwrap()
                        } else {
                            Response::builder()
                                .status(AxumStatus::NOT_FOUND)
                                .body(axum::body::Body::empty())
                                .unwrap()
                        }
                    }
                    _ => Response::builder()
                        .status(AxumStatus::METHOD_NOT_ALLOWED)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                }
            }
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let src = WebDavSource::new(
            SourceId::new(),
            WebDavConfig {
                base_url: format!("http://{addr}/dav"),
                username: Some("alice".into()),
                password: Some("s3cret".into()),
            },
        )
        .unwrap();

        let payload = br#"{"version":1,"settings":{"dsp.speed":1.25}}"#;
        src.put_bytes("/backups/openmusic.json", payload, Some("application/json"))
            .await
            .unwrap();

        let fetched = src.get_bytes("/backups/openmusic.json").await.unwrap();
        assert_eq!(&fetched[..], payload);

        let missing = src.get_bytes("/backups/missing.json").await.unwrap_err();
        assert!(matches!(missing, SourceError::NotFound(_)));
    }
}
