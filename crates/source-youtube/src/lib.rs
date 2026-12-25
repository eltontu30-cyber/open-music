//! Optional isolated YouTube `CatalogSource` plugin.
//!
//! Parses public YouTube playlists and resolves direct audio streams (preferring
//! M4A/AAC over Opus/WebM for Symphonia compatibility), including expiration
//! detection and transparent refresh helpers.

use async_trait::async_trait;
pub use bytes::Bytes;
use chrono::{DateTime, Duration, Utc};
use core_model::{
    CatalogPlaylist, CatalogSource, CatalogTrack, ResolvedStream, SourceError, SourceId, SourceKind,
};
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_LANGUAGE, COOKIE, RANGE, USER_AGENT,
};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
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

const DEFAULT_BASE_URL: &str = "https://www.youtube.com";
const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const DEFAULT_IOS_USER_AGENT: &str =
    "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)";
const DEFAULT_ANDROID_USER_AGENT: &str =
    "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip";
const DEFAULT_CONSENT_COOKIE: &str = "SOCS=CAI";
const MAX_CONTINUATION_PAGES: usize = 50;
pub const DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD: u32 = 2;

/// Target bitrate preference for YouTube adaptive audio stream selection.
/// - `High`: ~160-256 kbps (Wi-Fi / lossless-preferring networks)
/// - `Standard`: ~128 kbps (Cellular default)
/// - `Low`: ~48-64 kbps (Weak network / data saver / post-downgrade)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioQualityPreference {
    #[default]
    High,
    Standard,
    Low,
}

impl AudioQualityPreference {
    /// Return the next lower quality tier, or `None` if already at `Low`.
    pub fn downgrade(self) -> Option<Self> {
        downgrade_quality(self)
    }
}

/// Step down one adaptive audio quality tier (`High` -> `Standard` -> `Low` -> `None`).
pub fn downgrade_quality(current: AudioQualityPreference) -> Option<AudioQualityPreference> {
    match current {
        AudioQualityPreference::High => Some(AudioQualityPreference::Standard),
        AudioQualityPreference::Standard => Some(AudioQualityPreference::Low),
        AudioQualityPreference::Low => None,
    }
}

/// Outcome of an automatic adaptive-bitrate downgrade triggered by consecutive buffering timeouts.
#[derive(Debug, Clone)]
pub struct DowngradeAction {
    pub from_quality: AudioQualityPreference,
    pub to_quality: AudioQualityPreference,
    pub resume_position_ms: u64,
    pub stream: ResolvedStream,
}

/// Stateful controller tracking consecutive buffering timeouts during YouTube playback
/// and coordinating automatic quality downgrade + re-resolution.
#[derive(Debug, Clone)]
pub struct AdaptiveQualityController {
    current_quality: AudioQualityPreference,
    consecutive_timeouts: u32,
    timeout_threshold: u32,
}

impl AdaptiveQualityController {
    pub fn new(initial_quality: AudioQualityPreference) -> Self {
        Self::with_threshold(initial_quality, DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD)
    }

    pub fn with_threshold(initial_quality: AudioQualityPreference, timeout_threshold: u32) -> Self {
        Self {
            current_quality: initial_quality,
            consecutive_timeouts: 0,
            timeout_threshold: timeout_threshold.max(1),
        }
    }

    pub fn current_quality(&self) -> AudioQualityPreference {
        self.current_quality
    }

    pub fn consecutive_timeouts(&self) -> u32 {
        self.consecutive_timeouts
    }

    pub fn timeout_threshold(&self) -> u32 {
        self.timeout_threshold
    }

    pub fn set_quality(&mut self, quality: AudioQualityPreference) {
        self.current_quality = quality;
        self.consecutive_timeouts = 0;
    }

    /// Reset consecutive timeout counter after a healthy range fetch.
    pub fn record_success(&mut self) {
        self.consecutive_timeouts = 0;
    }

    /// Record a buffering timeout / slow fetch. When consecutive timeouts reach
    /// `timeout_threshold` and a lower quality tier exists, returns `Some(next_quality)`
    /// and updates the active quality tier.
    pub fn record_timeout(&mut self) -> Option<AudioQualityPreference> {
        self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
        if self.consecutive_timeouts < self.timeout_threshold {
            return None;
        }
        let next = downgrade_quality(self.current_quality)?;
        self.current_quality = next;
        self.consecutive_timeouts = 0;
        Some(next)
    }

    /// Record a buffering timeout and, if the threshold is reached and a lower tier exists,
    /// re-resolve the lower-bitrate stream for `video_id` so the caller can re-open and seek
    /// to `current_position_ms`.
    pub async fn handle_buffering_timeout(
        &mut self,
        source: &YouTubeSource,
        video_id: &str,
        current_position_ms: u64,
    ) -> Result<Option<DowngradeAction>, SourceError> {
        let next_count = self.consecutive_timeouts.saturating_add(1);
        if next_count < self.timeout_threshold {
            self.consecutive_timeouts = next_count;
            return Ok(None);
        }
        let from_quality = self.current_quality;
        let Some(to_quality) = downgrade_quality(from_quality) else {
            self.consecutive_timeouts = next_count;
            return Ok(None);
        };
        let stream = source
            .resolve_stream_with_quality(video_id, to_quality)
            .await?;
        self.current_quality = to_quality;
        self.consecutive_timeouts = 0;
        Ok(Some(DowngradeAction {
            from_quality,
            to_quality,
            resume_position_ms: current_position_ms,
            stream,
        }))
    }
}

#[derive(Debug, Clone, Copy)]
struct InnerTubeClientProfile {
    client_name: &'static str,
    client_version: &'static str,
    user_agent: &'static str,
    os_name: &'static str,
    os_version: &'static str,
    device_model: Option<&'static str>,
    android_sdk_version: Option<u32>,
}

const INNERTUBE_PLAYER_PROFILES: &[InnerTubeClientProfile] = &[
    InnerTubeClientProfile {
        client_name: "IOS",
        client_version: "20.10.4",
        user_agent: DEFAULT_IOS_USER_AGENT,
        os_name: "iOS",
        os_version: "18.3.2.22D82",
        device_model: Some("iPhone16,2"),
        android_sdk_version: None,
    },
    InnerTubeClientProfile {
        client_name: "ANDROID",
        client_version: "20.10.38",
        user_agent: DEFAULT_ANDROID_USER_AGENT,
        os_name: "Android",
        os_version: "14",
        device_model: None,
        android_sdk_version: Some(34),
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct YouTubeConfig {
    pub base_url: Option<String>,
    pub user_agent: Option<String>,
}

impl Default for YouTubeConfig {
    fn default() -> Self {
        Self {
            base_url: Some(DEFAULT_BASE_URL.to_string()),
            user_agent: None,
        }
    }
}

pub struct YouTubeSource {
    id: SourceId,
    config: YouTubeConfig,
    base_url: Url,
    user_agent: String,
    client: Client,
    direct_client: Client,
}

impl YouTubeSource {
    pub fn new(id: SourceId, config: YouTubeConfig) -> Result<Self, SourceError> {
        let raw_base = config
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_BASE_URL);
        let normalized = raw_base.trim_end_matches('/');
        let base_url = Url::parse(normalized)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid YouTube base_url: {e}")))?;
        if base_url.scheme() != "http" && base_url.scheme() != "https" {
            return Err(SourceError::InvalidConfig(
                "YouTube base_url must use http or https".into(),
            ));
        }

        let user_agent = config
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_USER_AGENT)
            .to_string();

        let direct_client = Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(20))
            .tcp_keepalive(std::time::Duration::from_secs(30))
            .pool_idle_timeout(std::time::Duration::from_secs(90))
            .pool_max_idle_per_host(8)
            .no_proxy()
            .build()
            .map_err(|e| SourceError::Network(e.to_string()))?;
        let client = if is_local_or_private_url(&base_url) {
            direct_client.clone()
        } else {
            Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .read_timeout(std::time::Duration::from_secs(20))
                .tcp_keepalive(std::time::Duration::from_secs(30))
                .pool_idle_timeout(std::time::Duration::from_secs(90))
                .pool_max_idle_per_host(8)
                .build()
                .map_err(|e| SourceError::Network(e.to_string()))?
        };

        Ok(Self {
            id,
            config,
            base_url,
            user_agent,
            client,
            direct_client,
        })
    }

    fn client_for_url(&self, raw_url: &str) -> &Client {
        if Url::parse(raw_url.trim())
            .map(|u| is_local_or_private_url(&u))
            .unwrap_or(false)
        {
            &self.direct_client
        } else {
            &self.client
        }
    }

    pub fn config(&self) -> &YouTubeConfig {
        &self.config
    }

    /// Parse a YouTube playlist URL (youtube.com, music.youtube.com, watch?v=...&list=...)
    /// or a raw playlist ID into a canonical playlist ID string.
    pub fn parse_playlist_id(url_or_id: &str) -> Result<String, SourceError> {
        let trimmed = url_or_id.trim();
        if trimmed.is_empty() {
            return Err(SourceError::InvalidConfig(
                "playlist URL or ID cannot be empty".into(),
            ));
        }

        let looks_like_url = trimmed.contains("://")
            || trimmed.contains('?')
            || trimmed.contains('/')
            || trimmed.contains("youtube.com")
            || trimmed.contains("youtu.be");

        if looks_like_url {
            let candidate = if trimmed.contains("://") {
                trimmed.to_string()
            } else {
                format!("https://{trimmed}")
            };
            let parsed = Url::parse(&candidate).map_err(|e| {
                SourceError::InvalidConfig(format!("invalid YouTube playlist URL: {e}"))
            })?;

            if let Some(host) = parsed.host_str() {
                let lower = host.to_ascii_lowercase();
                let allowed_host = lower == "youtube.com"
                    || lower.ends_with(".youtube.com")
                    || lower == "youtu.be"
                    || lower == "localhost"
                    || lower == "127.0.0.1"
                    || lower == "::1";
                if !allowed_host {
                    return Err(SourceError::InvalidConfig(format!(
                        "unsupported YouTube playlist host: {host}"
                    )));
                }
            }

            let list_param = parsed
                .query_pairs()
                .find(|(k, _)| k == "list")
                .map(|(_, v)| v.trim().to_string())
                .filter(|v| !v.is_empty());

            return match list_param {
                Some(id) if is_valid_id(&id) => Ok(id),
                Some(id) => Err(SourceError::InvalidConfig(format!(
                    "invalid playlist ID in URL: {id}"
                ))),
                None => Err(SourceError::InvalidConfig(
                    "YouTube URL does not contain a 'list' playlist parameter".into(),
                )),
            };
        }

        if is_valid_id(trimmed) {
            Ok(trimmed.to_string())
        } else {
            Err(SourceError::InvalidConfig(format!(
                "invalid YouTube playlist ID: {trimmed}"
            )))
        }
    }

    /// Resolve a playable stream, reusing `cached` if it has not expired within `safety_margin_secs`.
    pub async fn resolve_with_refresh(
        &self,
        item_key: &str,
        cached: Option<&ResolvedStream>,
        safety_margin_secs: i64,
    ) -> Result<ResolvedStream, SourceError> {
        self.resolve_with_refresh_and_quality(
            item_key,
            AudioQualityPreference::High,
            cached,
            safety_margin_secs,
        )
        .await
    }

    /// Resolve a playable stream at a target quality tier, reusing `cached` if still fresh.
    pub async fn resolve_with_refresh_and_quality(
        &self,
        item_key: &str,
        quality: AudioQualityPreference,
        cached: Option<&ResolvedStream>,
        safety_margin_secs: i64,
    ) -> Result<ResolvedStream, SourceError> {
        if let Some(stream) = cached {
            if !is_stream_expired(stream, safety_margin_secs) {
                return Ok(stream.clone());
            }
        }
        self.resolve_stream_with_quality(item_key, quality).await
    }

    /// Resolve a direct playable audio stream honoring the requested `AudioQualityPreference`.
    pub async fn resolve_stream_with_quality(
        &self,
        item_key: &str,
        quality: AudioQualityPreference,
    ) -> Result<ResolvedStream, SourceError> {
        let video_id = parse_video_id(item_key)?;
        let watch_url = self.endpoint("watch", &[("v", &video_id), ("hl", "en")])?;

        let watch_resp = self
            .client
            .get(watch_url)
            .header(USER_AGENT, &self.user_agent)
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(COOKIE, DEFAULT_CONSENT_COOKIE)
            .send()
            .await;

        let mut watch_player_json: Option<Value> = None;
        let mut api_key: Option<String> = None;
        let mut visitor_data: Option<String> = None;
        let mut watch_error: Option<SourceError> = None;

        match watch_resp {
            Ok(resp) => match resp.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    watch_error = Some(SourceError::Auth(format!("HTTP {}", resp.status())));
                }
                StatusCode::NOT_FOUND => {
                    watch_error = Some(SourceError::NotFound(video_id.clone()));
                }
                s if s.is_success() => {
                    let body = resp
                        .text()
                        .await
                        .map_err(|e| SourceError::Network(e.to_string()))?;
                    api_key = extract_innertube_api_key(&body);
                    visitor_data = extract_visitor_data(&body);
                    if body.trim_start().starts_with('{') {
                        watch_player_json = serde_json::from_str(&body).ok();
                    } else {
                        watch_player_json = extract_yt_json(&body, "ytInitialPlayerResponse");
                    }
                }
                s => {
                    watch_error = Some(SourceError::Network(format!("watch failed: HTTP {s}")));
                }
            },
            Err(e) => {
                watch_error = Some(SourceError::Network(e.to_string()));
            }
        }

        if let Some(ref player) = watch_player_json {
            if let Some(stream) =
                try_build_resolved_stream_for_quality(player, &self.user_agent, quality)?
            {
                return Ok(stream);
            }
        }

        // Fall back across InnerTube mobile profiles (IOS -> ANDROID) which
        // return direct playable M4A/AAC streams when WEB watch responses omit
        // or cipher direct URLs.
        let mut last_player_json: Option<Value> = None;
        let mut last_innertube_err: Option<SourceError> = None;
        for &profile in INNERTUBE_PLAYER_PROFILES {
            match self
                .fetch_innertube_player(
                    &video_id,
                    api_key.as_deref(),
                    visitor_data.as_deref(),
                    profile,
                )
                .await
            {
                Ok(player) => {
                    let stream_ua = self.effective_stream_user_agent(profile.user_agent);
                    if let Some(stream) =
                        try_build_resolved_stream_for_quality(&player, stream_ua, quality)?
                    {
                        return Ok(stream);
                    }
                    last_player_json = Some(player);
                }
                Err(err) => {
                    last_innertube_err = Some(err);
                }
            }
        }

        if let Some(ref player) = last_player_json {
            check_playability_status(player, &video_id)?;
            return Err(SourceError::NotFound(format!(
                "no direct playable audio format for video {video_id}"
            )));
        }
        if let Some(ref player) = watch_player_json {
            check_playability_status(player, &video_id)?;
        }
        if let Some(err) = watch_error {
            return Err(err);
        }
        Err(last_innertube_err.unwrap_or_else(|| {
            SourceError::NotFound(format!(
                "no direct playable audio format for video {video_id}"
            ))
        }))
    }

    /// Probe content length via HTTP `HEAD` or `GET Range: bytes=0-0` forwarding `stream.headers`.
    pub async fn probe_stream_length(
        &self,
        stream: &ResolvedStream,
    ) -> Result<Option<u64>, SourceError> {
        if let Some(len) = stream.content_length {
            return Ok(Some(len));
        }

        let stream_client = self.client_for_url(&stream.url);
        let headers = build_header_map(&stream.headers, &self.user_agent)?;
        let head_resp = stream_client
            .head(&stream.url)
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match head_resp.status() {
            StatusCode::FORBIDDEN => {
                return Err(SourceError::Auth(format!(
                    "stream HEAD returned HTTP {}",
                    head_resp.status()
                )));
            }
            StatusCode::NOT_FOUND | StatusCode::GONE => {
                return Err(SourceError::NotFound(format!(
                    "stream HEAD returned HTTP {}",
                    head_resp.status()
                )));
            }
            s if s.is_success() => {
                if let Some(len) = parse_content_length(head_resp.headers()) {
                    return Ok(Some(len));
                }
            }
            _ => {}
        }

        // Fall back to GET Range: bytes=0-0 and inspect Content-Range: bytes 0-0/<total>
        let range_resp = stream_client
            .get(&stream.url)
            .headers(headers)
            .header(RANGE, "bytes=0-0")
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match range_resp.status() {
            StatusCode::FORBIDDEN => Err(SourceError::Auth(format!(
                "stream probe returned HTTP {}",
                range_resp.status()
            ))),
            StatusCode::NOT_FOUND | StatusCode::GONE => Err(SourceError::NotFound(format!(
                "stream probe returned HTTP {}",
                range_resp.status()
            ))),
            StatusCode::PARTIAL_CONTENT => Ok(parse_content_range_total(range_resp.headers())
                .or_else(|| parse_content_length(range_resp.headers()))),
            StatusCode::OK => Ok(parse_content_length(range_resp.headers())),
            s => Err(SourceError::Network(format!(
                "stream length probe failed: HTTP {s}"
            ))),
        }
    }

    /// Fetch `[offset, offset + len)` bytes from a resolved stream URL, forwarding `stream.headers`.
    pub async fn fetch_stream_range(
        &self,
        stream: &ResolvedStream,
        offset: u64,
        len: u64,
    ) -> Result<Bytes, SourceError> {
        if len == 0 {
            return Ok(Bytes::new());
        }
        let end = offset.saturating_add(len - 1);
        let headers = build_header_map(&stream.headers, &self.user_agent)?;
        let range_val = HeaderValue::from_str(&format!("bytes={offset}-{end}"))
            .map_err(|e| SourceError::InvalidConfig(e.to_string()))?;

        let resp = self
            .client_for_url(&stream.url)
            .get(&stream.url)
            .headers(headers)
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
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(SourceError::Auth(format!(
                "stream range returned HTTP {}",
                resp.status()
            ))),
            StatusCode::NOT_FOUND | StatusCode::GONE => Err(SourceError::NotFound(format!(
                "stream range returned HTTP {}",
                resp.status()
            ))),
            s => Err(SourceError::Network(format!(
                "stream range GET failed: HTTP {s}"
            ))),
        }
    }

    fn endpoint(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, SourceError> {
        let mut url = self.base_url.clone();
        {
            let mut segs = url
                .path_segments_mut()
                .map_err(|_| SourceError::InvalidConfig("base_url cannot be a base".into()))?;
            segs.pop_if_empty();
            for part in path.trim_start_matches('/').split('/') {
                if !part.is_empty() {
                    segs.push(part);
                }
            }
        }
        if !query.is_empty() {
            let mut qp = url.query_pairs_mut();
            for (k, v) in query {
                qp.append_pair(k, v);
            }
        }
        Ok(url)
    }

    async fn fetch_browse_continuation(
        &self,
        token: &str,
        api_key: Option<&str>,
    ) -> Result<Value, SourceError> {
        let query: Vec<(&str, &str)> = match api_key {
            Some(k) if !k.is_empty() => vec![("key", k)],
            _ => vec![],
        };
        let url = self.endpoint("youtubei/v1/browse", &query)?;
        let body = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20260101.00.00",
                    "hl": "en",
                    "gl": "US"
                }
            },
            "continuation": token
        });

        let resp = self
            .client
            .post(url)
            .header(USER_AGENT, &self.user_agent)
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(COOKIE, DEFAULT_CONSENT_COOKIE)
            .json(&body)
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound("browse continuation".into())),
            s if !s.is_success() => Err(SourceError::Network(format!(
                "browse continuation failed: HTTP {s}"
            ))),
            _ => resp
                .json::<Value>()
                .await
                .map_err(|e| SourceError::Other(format!("invalid browse JSON: {e}"))),
        }
    }

    fn effective_stream_user_agent<'a>(&'a self, fallback: &'a str) -> &'a str {
        match self
            .config
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(custom) => custom,
            None => fallback,
        }
    }

    async fn fetch_innertube_player(
        &self,
        video_id: &str,
        api_key: Option<&str>,
        visitor_data: Option<&str>,
        profile: InnerTubeClientProfile,
    ) -> Result<Value, SourceError> {
        let query: Vec<(&str, &str)> = match api_key {
            Some(k) if !k.is_empty() => vec![("key", k)],
            _ => vec![],
        };
        let url = self.endpoint("youtubei/v1/player", &query)?;
        let mut client_obj = serde_json::Map::new();
        client_obj.insert("clientName".into(), json!(profile.client_name));
        client_obj.insert("clientVersion".into(), json!(profile.client_version));
        client_obj.insert("osName".into(), json!(profile.os_name));
        client_obj.insert("osVersion".into(), json!(profile.os_version));
        client_obj.insert("hl".into(), json!("en"));
        client_obj.insert("gl".into(), json!("US"));
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
            client_obj.insert("visitorData".into(), json!(vd));
        }
        if let Some(model) = profile.device_model {
            client_obj.insert("deviceModel".into(), json!(model));
        }
        if let Some(sdk) = profile.android_sdk_version {
            client_obj.insert("androidSdkVersion".into(), json!(sdk));
        }

        let body = json!({
            "context": {
                "client": Value::Object(client_obj)
            },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true
        });

        let ua = self.effective_stream_user_agent(profile.user_agent);
        let mut req = self
            .client
            .post(url)
            .header(USER_AGENT, ua)
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9");
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
        let resp = req
            .json(&body)
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                Err(SourceError::Auth(format!("HTTP {}", resp.status())))
            }
            StatusCode::NOT_FOUND => Err(SourceError::NotFound(video_id.to_string())),
            s if !s.is_success() => Err(SourceError::Network(format!(
                "player endpoint ({} {}) failed: HTTP {s}",
                profile.client_name, profile.client_version
            ))),
            _ => resp
                .json::<Value>()
                .await
                .map_err(|e| SourceError::Other(format!("invalid player JSON: {e}"))),
        }
    }
}

#[async_trait]
impl CatalogSource for YouTubeSource {
    fn source_id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::YouTube
    }

    async fn fetch_playlist(&self, external_id: &str) -> Result<CatalogPlaylist, SourceError> {
        let playlist_id = Self::parse_playlist_id(external_id)?;
        let url = self.endpoint("playlist", &[("list", &playlist_id), ("hl", "en")])?;

        let resp = self
            .client
            .get(url)
            .header(USER_AGENT, &self.user_agent)
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .header(COOKIE, DEFAULT_CONSENT_COOKIE)
            .send()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(SourceError::Auth(format!("HTTP {}", resp.status())));
            }
            StatusCode::NOT_FOUND => {
                return Err(SourceError::NotFound(format!("playlist {playlist_id}")));
            }
            s if !s.is_success() => {
                return Err(SourceError::Network(format!(
                    "playlist fetch failed: HTTP {s}"
                )));
            }
            _ => {}
        }

        let body = resp
            .text()
            .await
            .map_err(|e| SourceError::Network(e.to_string()))?;

        let initial_data: Value = if body.trim_start().starts_with('{') {
            serde_json::from_str(&body)
                .map_err(|e| SourceError::Other(format!("invalid playlist JSON: {e}")))?
        } else {
            extract_yt_json(&body, "ytInitialData").ok_or_else(|| {
                SourceError::Other("unable to locate ytInitialData in playlist page".into())
            })?
        };

        let api_key = extract_innertube_api_key(&body);
        let mut parsed = parse_playlist_initial_data(&playlist_id, &initial_data)?;

        let mut seen_tokens = HashSet::new();
        let mut pages = 0usize;
        while let Some(token) = parsed.continuation.take() {
            if pages >= MAX_CONTINUATION_PAGES || !seen_tokens.insert(token.clone()) {
                break;
            }
            pages += 1;
            let cont_json = self
                .fetch_browse_continuation(&token, api_key.as_deref())
                .await?;
            let (more_tracks, next_token) = parse_playlist_continuation(&cont_json);
            parsed.playlist.tracks.extend(more_tracks);
            parsed.continuation = next_token;
        }

        if parsed.playlist.tracks.is_empty() {
            if let Some(alert_msg) = extract_error_alert(&initial_data) {
                let lower = alert_msg.to_ascii_lowercase();
                if lower.contains("private") || lower.contains("sign in") {
                    return Err(SourceError::Auth(alert_msg));
                }
                return Err(SourceError::NotFound(alert_msg));
            }
        }

        Ok(parsed.playlist)
    }

    async fn resolve_stream(&self, item_key: &str) -> Result<ResolvedStream, SourceError> {
        self.resolve_stream_with_quality(item_key, AudioQualityPreference::High)
            .await
    }
}

/// Returns `true` if `stream.expires_at` is present and at or before `Utc::now() + safety_margin_secs`.
pub fn is_stream_expired(stream: &ResolvedStream, safety_margin_secs: i64) -> bool {
    match stream.expires_at {
        Some(expires_at) => expires_at <= Utc::now() + Duration::seconds(safety_margin_secs),
        None => false,
    }
}

// ============================================================================
// Parsing & Selection Helpers
// ============================================================================

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_video_id(item_key: &str) -> Result<String, SourceError> {
    let trimmed = item_key.trim();
    if trimmed.is_empty() {
        return Err(SourceError::InvalidConfig("video item_key is empty".into()));
    }
    if trimmed.contains("://") || trimmed.contains('?') {
        let candidate = if trimmed.contains("://") {
            trimmed.to_string()
        } else {
            format!("https://www.youtube.com/{trimmed}")
        };
        if let Ok(url) = Url::parse(&candidate) {
            if let Some((_, v)) = url.query_pairs().find(|(k, _)| k == "v") {
                let vid = v.trim();
                if is_valid_id(vid) {
                    return Ok(vid.to_string());
                }
            }
        }
    }
    if is_valid_id(trimmed) {
        Ok(trimmed.to_string())
    } else {
        Err(SourceError::InvalidConfig(format!(
            "invalid YouTube video ID: {trimmed}"
        )))
    }
}

fn extract_innertube_api_key(html: &str) -> Option<String> {
    extract_quoted_field(html, "\"INNERTUBE_API_KEY\":\"")
}

fn extract_visitor_data(html: &str) -> Option<String> {
    extract_quoted_field(html, "\"VISITOR_DATA\":\"")
        .or_else(|| extract_quoted_field(html, "\"visitorData\":\""))
}

fn extract_quoted_field(html: &str, marker: &str) -> Option<String> {
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let end = rest.find('"')?;
    let val = &rest[..end];
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

fn extract_yt_json(html: &str, var_name: &str) -> Option<Value> {
    let patterns = [
        format!("var {var_name}"),
        format!("window[\"{var_name}\"]"),
        format!("window['{var_name}']"),
        var_name.to_string(),
    ];

    for pat in &patterns {
        let mut search_from = 0usize;
        while let Some(idx) = html[search_from..].find(pat) {
            let after_pat = search_from + idx + pat.len();
            let rest = &html[after_pat..];
            let trimmed = rest.trim_start();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if after_eq.starts_with('{') {
                    if let Some(json_slice) = extract_balanced_json_object(after_eq) {
                        if let Ok(val) = serde_json::from_str::<Value>(json_slice) {
                            return Some(val);
                        }
                    }
                }
            }
            search_from = after_pat;
        }
    }
    None
}

fn extract_balanced_json_object(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }

        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&s[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

struct ParsedPlaylistPage {
    playlist: CatalogPlaylist,
    continuation: Option<String>,
}

fn parse_playlist_initial_data(
    playlist_id: &str,
    data: &Value,
) -> Result<ParsedPlaylistPage, SourceError> {
    let name = first_non_empty(&[
        data.pointer("/metadata/playlistMetadataRenderer/title")
            .and_then(extract_text),
        data.pointer("/header/pageHeaderRenderer/pageTitle")
            .and_then(extract_text),
        data.pointer("/header/playlistHeaderRenderer/title")
            .and_then(extract_text),
        data.pointer("/header/musicDetailHeaderRenderer/title")
            .and_then(extract_text),
        data.pointer(
            "/sidebar/playlistSidebarRenderer/items/0/playlistSidebarPrimaryInfoRenderer/title",
        )
        .and_then(extract_text),
        data.pointer("/microformat/microformatDataRenderer/title")
            .and_then(extract_text),
    ])
    .unwrap_or_else(|| format!("YouTube Playlist {playlist_id}"));

    let description = first_non_empty(&[
        data.pointer("/metadata/playlistMetadataRenderer/description")
            .and_then(extract_text),
        data.pointer("/header/playlistHeaderRenderer/descriptionText")
            .and_then(extract_text),
        data.pointer("/header/musicDetailHeaderRenderer/description")
            .and_then(extract_text),
        data.pointer("/microformat/microformatDataRenderer/description")
            .and_then(extract_text),
    ]);

    let thumbnail_url = first_non_empty(&[
        data.pointer("/header/playlistHeaderRenderer/playlistHeaderBanner/heroPlaylistThumbnailRenderer/thumbnail/thumbnails")
            .and_then(extract_best_thumbnail),
        data.pointer("/sidebar/playlistSidebarRenderer/items/0/playlistSidebarPrimaryInfoRenderer/thumbnailRenderer/playlistVideoThumbnailRenderer/thumbnail/thumbnails")
            .and_then(extract_best_thumbnail),
        data.pointer("/header/musicDetailHeaderRenderer/thumbnail/croppedSquareThumbnailRenderer/thumbnail/thumbnails")
            .and_then(extract_best_thumbnail),
        data.pointer("/microformat/microformatDataRenderer/thumbnail/thumbnails")
            .and_then(extract_best_thumbnail),
    ]);

    let mut tracks = Vec::new();
    let mut continuation = None;

    if let Some(items) = find_playlist_items_array(data) {
        parse_playlist_items(items, &mut tracks, &mut continuation);
    }

    Ok(ParsedPlaylistPage {
        playlist: CatalogPlaylist {
            external_id: playlist_id.to_string(),
            name,
            description,
            thumbnail_url,
            tracks,
        },
        continuation,
    })
}

fn find_playlist_items_array(value: &Value) -> Option<&Vec<Value>> {
    find_legacy_playlist_items_array(value).or_else(|| find_lockup_playlist_items_array(value))
}

fn find_legacy_playlist_items_array(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Object(map) => {
            if let Some(renderer) = map.get("playlistVideoListRenderer") {
                if let Some(contents) = renderer.get("contents").and_then(Value::as_array) {
                    return Some(contents);
                }
            }
            if let Some(renderer) = map.get("musicShelfRenderer") {
                if let Some(contents) = renderer.get("contents").and_then(Value::as_array) {
                    return Some(contents);
                }
            }
            if let Some(renderer) = map.get("musicPlaylistShelfRenderer") {
                if let Some(contents) = renderer.get("contents").and_then(Value::as_array) {
                    return Some(contents);
                }
            }
            for child in map.values() {
                if let Some(found) = find_legacy_playlist_items_array(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_legacy_playlist_items_array(child) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn find_lockup_playlist_items_array(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Object(map) => {
            if let Some(renderer) = map.get("itemSectionRenderer") {
                if let Some(contents) = renderer.get("contents").and_then(Value::as_array) {
                    if contents
                        .iter()
                        .any(|item| item.get("lockupViewModel").is_some())
                    {
                        return Some(contents);
                    }
                }
            }
            for child in map.values() {
                if let Some(found) = find_lockup_playlist_items_array(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_lockup_playlist_items_array(child) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn parse_playlist_continuation(data: &Value) -> (Vec<CatalogTrack>, Option<String>) {
    let mut tracks = Vec::new();
    let mut continuation = None;

    if let Some(actions) = data
        .get("onResponseReceivedActions")
        .and_then(Value::as_array)
    {
        for action in actions {
            if let Some(items) = action
                .pointer("/appendContinuationItemsAction/continuationItems")
                .and_then(Value::as_array)
            {
                parse_playlist_items(items, &mut tracks, &mut continuation);
            }
        }
    }

    if tracks.is_empty() {
        if let Some(items) = data
            .pointer("/continuationContents/playlistVideoListContinuation/contents")
            .and_then(Value::as_array)
        {
            parse_playlist_items(items, &mut tracks, &mut continuation);
        }
    }

    (tracks, continuation)
}

fn parse_playlist_items(
    items: &[Value],
    tracks: &mut Vec<CatalogTrack>,
    continuation: &mut Option<String>,
) {
    for item in items {
        if let Some(video) = item.get("playlistVideoRenderer") {
            if let Some(track) = parse_playlist_video_renderer(video) {
                tracks.push(track);
            }
        } else if let Some(lockup) = item.get("lockupViewModel") {
            if let Some(track) = parse_lockup_view_model(lockup) {
                tracks.push(track);
            }
        } else if let Some(music_item) = item.get("musicResponsiveListItemRenderer") {
            if let Some(track) = parse_music_list_item(music_item) {
                tracks.push(track);
            }
        } else if let Some(token) = extract_continuation_token(item) {
            *continuation = Some(token);
        }
    }
}

fn extract_continuation_token(item: &Value) -> Option<String> {
    let candidates = [
        item.pointer("/continuationItemRenderer/continuationEndpoint/continuationCommand/token"),
        item.pointer(
            "/continuationItemViewModel/continuationCommand/innertubeCommand/continuationCommand/token",
        ),
        item.pointer("/continuationItemViewModel/continuationCommand/token"),
    ];
    candidates
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_lockup_view_model(v: &Value) -> Option<CatalogTrack> {
    if let Some(content_type) = v.get("contentType").and_then(Value::as_str) {
        if !content_type.is_empty() && content_type != "LOCKUP_CONTENT_TYPE_VIDEO" {
            return None;
        }
    }

    let video_id = first_non_empty(&[
        v.get("contentId").and_then(extract_text),
        v.pointer("/rendererContext/commandContext/onTap/innertubeCommand/watchEndpoint/videoId")
            .and_then(extract_text),
    ])?;
    if !is_valid_id(&video_id) {
        return None;
    }

    let title = first_non_empty(&[
        v.pointer("/metadata/lockupMetadataViewModel/title")
            .and_then(extract_text),
        v.pointer("/metadata/lockupMetadataViewModel/title/content")
            .and_then(extract_text),
    ])
    .unwrap_or_else(|| video_id.clone());

    let artist = v
        .pointer("/metadata/lockupMetadataViewModel/metadata/contentMetadataViewModel/metadataRows/0/metadataParts/0/text")
        .and_then(extract_text);

    let duration_ms = extract_lockup_duration_ms(v);

    let thumbnail_url = v
        .pointer("/contentImage/thumbnailViewModel/image/sources")
        .and_then(extract_best_thumbnail);

    Some(CatalogTrack {
        item_key: video_id,
        title,
        artist,
        album: None,
        duration_ms,
        thumbnail_url,
    })
}

fn extract_lockup_duration_ms(v: &Value) -> Option<u64> {
    let overlays = v
        .pointer("/contentImage/thumbnailViewModel/overlays")
        .and_then(Value::as_array)?;
    for overlay in overlays {
        if let Some(badges) = overlay
            .pointer("/thumbnailBottomOverlayViewModel/badges")
            .and_then(Value::as_array)
        {
            for badge in badges {
                if let Some(text) = badge
                    .pointer("/thumbnailBadgeViewModel/text")
                    .and_then(extract_text)
                {
                    if let Some(ms) = parse_clock_duration_ms(&text) {
                        return Some(ms);
                    }
                }
            }
        }
    }
    None
}

fn parse_playlist_video_renderer(v: &Value) -> Option<CatalogTrack> {
    let video_id = v.get("videoId").and_then(Value::as_str)?.trim();
    if video_id.is_empty() {
        return None;
    }

    let title = v
        .get("title")
        .and_then(extract_text)
        .unwrap_or_else(|| video_id.to_string());

    let artist = first_non_empty(&[
        v.get("shortBylineText").and_then(extract_text),
        v.get("longBylineText").and_then(extract_text),
    ]);

    let duration_ms = parse_json_u64(v.get("lengthSeconds"))
        .map(|secs| secs * 1000)
        .or_else(|| {
            v.get("lengthText")
                .and_then(extract_text)
                .and_then(|s| parse_clock_duration_ms(&s))
        });

    let thumbnail_url = v
        .pointer("/thumbnail/thumbnails")
        .and_then(extract_best_thumbnail);

    Some(CatalogTrack {
        item_key: video_id.to_string(),
        title,
        artist,
        album: None,
        duration_ms,
        thumbnail_url,
    })
}

fn parse_music_list_item(v: &Value) -> Option<CatalogTrack> {
    let video_id = first_non_empty(&[
        v.pointer("/playlistItemData/videoId").and_then(extract_text),
        v.pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
            .and_then(extract_text),
    ])?;

    let cols = v.get("flexColumns").and_then(Value::as_array);
    let title = cols
        .and_then(|c| c.first())
        .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text"))
        .and_then(extract_text)
        .unwrap_or_else(|| video_id.clone());

    let artist = cols
        .and_then(|c| c.get(1))
        .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text"))
        .and_then(extract_text);

    let thumbnail_url = v
        .pointer("/thumbnail/musicThumbnailRenderer/thumbnail/thumbnails")
        .and_then(extract_best_thumbnail);

    Some(CatalogTrack {
        item_key: video_id,
        title,
        artist,
        album: None,
        duration_ms: None,
        thumbnail_url,
    })
}

fn extract_error_alert(data: &Value) -> Option<String> {
    let alerts = data.get("alerts")?.as_array()?;
    for alert in alerts {
        let renderer = alert.get("alertRenderer")?;
        if renderer.get("type").and_then(Value::as_str) == Some("ERROR") {
            if let Some(msg) = renderer.get("text").and_then(extract_text) {
                return Some(msg);
            }
        }
    }
    None
}

fn extract_text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(s) = v.get("content").and_then(Value::as_str) {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(runs) = v.get("runs").and_then(Value::as_array) {
        let joined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(Value::as_str))
            .collect();
        let t = joined.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

fn extract_best_thumbnail(v: &Value) -> Option<String> {
    let arr = v.as_array()?;
    arr.iter()
        .filter_map(|t| {
            let url = t.get("url").and_then(Value::as_str)?.trim();
            if url.is_empty() {
                return None;
            }
            let width = t.get("width").and_then(Value::as_u64).unwrap_or(0);
            Some((width, url.to_string()))
        })
        .max_by_key(|(w, _)| *w)
        .map(|(_, url)| url)
}

fn first_non_empty(candidates: &[Option<String>]) -> Option<String> {
    candidates.iter().flatten().find(|s| !s.is_empty()).cloned()
}

fn parse_clock_duration_ms(s: &str) -> Option<u64> {
    let parts: Vec<u64> = s
        .trim()
        .split(':')
        .map(|p| p.trim().parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let secs = match parts.as_slice() {
        [m, sec] => m * 60 + sec,
        [h, m, sec] => h * 3600 + m * 60 + sec,
        [sec] => *sec,
        _ => return None,
    };
    Some(secs * 1000)
}

fn parse_json_u64(v: Option<&Value>) -> Option<u64> {
    let v = v?;
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

fn parse_json_i64(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn parse_json_f32(v: Option<&Value>) -> Option<f32> {
    let v = v?;
    v.as_f64()
        .map(|f| f as f32)
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f32>().ok()))
        .filter(|f| f.is_finite())
}

/// Convert YouTube `loudnessDb` (relative to YouTube's -14 LUFS normalization target)
/// into a ReplayGain track gain offset aligned to -14 LUFS.
/// Positive `loudnessDb` means the track is louder than -14 LUFS and must be attenuated.
pub fn youtube_loudness_to_replaygain_db(loudness_db: f32) -> Option<f32> {
    if !loudness_db.is_finite() {
        return None;
    }
    Some((-loudness_db).clamp(-30.0, 24.0))
}

/// Parsed YouTube audio/media format candidate exposed for adaptive bitrate selection & testing.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioFormatCandidate {
    pub itag: u64,
    pub url: String,
    pub mime_raw: String,
    pub base_mime: String,
    pub bitrate: u64,
    pub content_length: Option<u64>,
    pub loudness_db: Option<f32>,
    pub is_audio_only: bool,
    pub has_video: bool,
    pub is_aac_mp4: bool,
    pub is_opus_webm: bool,
}

/// Resolve a `ResolvedStream` directly from a parsed YouTube player JSON payload
/// using the specified `AudioQualityPreference`.
pub fn resolve_stream_from_player_json(
    player: &Value,
    quality: AudioQualityPreference,
    user_agent: &str,
) -> Result<Option<ResolvedStream>, SourceError> {
    try_build_resolved_stream_for_quality(player, user_agent, quality)
}

#[cfg(test)]
fn try_build_resolved_stream(
    player: &Value,
    user_agent: &str,
) -> Result<Option<ResolvedStream>, SourceError> {
    try_build_resolved_stream_for_quality(player, user_agent, AudioQualityPreference::High)
}

fn try_build_resolved_stream_for_quality(
    player: &Value,
    user_agent: &str,
    quality: AudioQualityPreference,
) -> Result<Option<ResolvedStream>, SourceError> {
    let Some(streaming) = player.get("streamingData") else {
        return Ok(None);
    };

    let mut candidates = Vec::new();
    for array_key in ["adaptiveFormats", "formats"] {
        if let Some(arr) = streaming.get(array_key).and_then(Value::as_array) {
            for f in arr {
                if let Some(c) = parse_format_candidate(f) {
                    candidates.push(c);
                }
            }
        }
    }

    let Some(best) = select_audio_format_for_quality(&candidates, quality) else {
        return Ok(None);
    };

    let expires_at = parse_expire_from_url(&best.url).or_else(|| {
        parse_json_i64(streaming.get("expiresInSeconds"))
            .map(|secs| Utc::now() + Duration::seconds(secs))
    });

    let mut headers = HashMap::new();
    headers.insert("User-Agent".to_string(), user_agent.to_string());
    headers.insert("Accept-Language".to_string(), "en-US,en;q=0.9".to_string());

    let loudness_db = best
        .loudness_db
        .or_else(|| parse_json_f32(player.pointer("/playerConfig/audioConfig/loudnessDb")))
        .or_else(|| {
            parse_json_f32(player.pointer("/playerConfig/audioConfig/perceptualLoudnessDb"))
        });
    let rg_track_gain_db = loudness_db.and_then(youtube_loudness_to_replaygain_db);

    Ok(Some(ResolvedStream {
        url: best.url,
        headers,
        content_length: best.content_length,
        mime_type: Some(best.base_mime),
        expires_at,
        supports_range: true,
        loudness_db,
        rg_track_gain_db,
    }))
}

pub fn parse_format_candidate(f: &Value) -> Option<AudioFormatCandidate> {
    let url = f
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let itag = parse_json_u64(f.get("itag")).unwrap_or(0);
    let mime_raw = f
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let lower_mime = mime_raw.to_ascii_lowercase();
    let base_mime = mime_raw
        .split(';')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("audio/mp4")
        .to_ascii_lowercase();

    let has_video =
        lower_mime.starts_with("video/") || f.get("width").is_some() || f.get("height").is_some();
    let is_audio_only = lower_mime.starts_with("audio/") && !has_video;

    let is_aac_mp4 = base_mime == "audio/mp4"
        || lower_mime.contains("mp4a")
        || matches!(itag, 139 | 140 | 141 | 256 | 258);
    let is_opus_webm = base_mime == "audio/webm" || lower_mime.contains("opus");

    let bitrate = parse_json_u64(f.get("bitrate"))
        .or_else(|| parse_json_u64(f.get("averageBitrate")))
        .unwrap_or(0);
    let content_length = parse_json_u64(f.get("contentLength"));
    let loudness_db = parse_json_f32(f.get("loudnessDb"));

    Some(AudioFormatCandidate {
        itag,
        url,
        mime_raw,
        base_mime,
        bitrate,
        content_length,
        loudness_db,
        is_audio_only,
        has_video,
        is_aac_mp4,
        is_opus_webm,
    })
}

fn codec_compatibility_tier(c: &AudioFormatCandidate) -> u8 {
    if c.is_audio_only && c.is_aac_mp4 {
        4
    } else if c.is_audio_only && !c.is_opus_webm {
        3
    } else if c.is_audio_only && c.is_opus_webm {
        2
    } else if !c.has_video || c.is_aac_mp4 || c.mime_raw.contains("mp4a") {
        1
    } else {
        0
    }
}

/// Select the best audio format for the requested `AudioQualityPreference`.
///
/// Prefers Symphonia-compatible audio-only M4A/AAC (`audio/mp4` / `mp4a`) over
/// Opus/WebM (`audio/webm` / `opus`) when M4A candidates are available, and within
/// the best available codec tier chooses:
/// - `High`: highest bitrate (~160–256 kbps or max available)
/// - `Standard`: ~128 kbps (prefers 96–160 kbps band, closest to 128 kbps)
/// - `Low`: ~48–64 kbps (prefers 32–72 kbps band, closest to 56 kbps / lowest bitrate)
pub fn select_audio_format_for_quality(
    candidates: &[AudioFormatCandidate],
    quality: AudioQualityPreference,
) -> Option<AudioFormatCandidate> {
    if candidates.is_empty() {
        return None;
    }

    let best_tier = candidates
        .iter()
        .map(codec_compatibility_tier)
        .max()
        .unwrap_or(0);

    candidates
        .iter()
        .filter(|c| codec_compatibility_tier(c) == best_tier)
        .max_by_key(|c| match quality {
            AudioQualityPreference::High => {
                let itag_bonus: u8 = match c.itag {
                    141 | 258 => 4,
                    256 => 3,
                    140 | 251 => 2,
                    139 | 250 | 249 => 1,
                    _ => 0,
                };
                (0u8, c.bitrate, itag_bonus)
            }
            AudioQualityPreference::Standard => {
                const TARGET_STANDARD_BPS: u64 = 128_000;
                let band_match: u8 = if (96_000..=160_000).contains(&c.bitrate) {
                    2
                } else if c.bitrate > 0 && c.bitrate < 160_000 {
                    1
                } else {
                    0
                };
                let closeness = u64::MAX - c.bitrate.abs_diff(TARGET_STANDARD_BPS);
                let itag_bonus: u8 = match c.itag {
                    140 => 3,
                    251 => 2,
                    _ => 0,
                };
                (band_match, closeness, itag_bonus)
            }
            AudioQualityPreference::Low => {
                const TARGET_LOW_BPS: u64 = 56_000;
                let band_match: u8 = if (32_000..=72_000).contains(&c.bitrate) {
                    2
                } else if c.bitrate > 0 && c.bitrate <= 96_000 {
                    1
                } else {
                    0
                };
                let metric = if band_match == 0 {
                    // Outside low band: prefer the lowest available bitrate.
                    u64::MAX - c.bitrate
                } else {
                    // Inside low band: prefer closest to ~56 kbps (with slight preference for lower bitrate on tie).
                    u64::MAX - c.bitrate.abs_diff(TARGET_LOW_BPS)
                };
                let itag_bonus: u8 = match c.itag {
                    139 | 249 => 3,
                    250 => 2,
                    _ => 0,
                };
                (band_match, metric, itag_bonus)
            }
        })
        .cloned()
}

fn check_playability_status(player: &Value, video_id: &str) -> Result<(), SourceError> {
    let Some(ps) = player.get("playabilityStatus") else {
        return Ok(());
    };
    let status = ps.get("status").and_then(Value::as_str).unwrap_or("");
    let reason = ps
        .get("reason")
        .and_then(Value::as_str)
        .or_else(|| {
            ps.pointer("/errorScreen/playerErrorMessageRenderer/reason")
                .and_then(extract_text)
                .map(|_| "")
        })
        .unwrap_or("video unavailable");
    let full_reason = ps
        .get("reason")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            ps.pointer("/errorScreen/playerErrorMessageRenderer/reason")
                .and_then(extract_text)
        })
        .unwrap_or_else(|| format!("video {video_id} playability status {status}"));

    match status {
        "" | "OK" => Ok(()),
        "LOGIN_REQUIRED" => Err(SourceError::Auth(full_reason)),
        "ERROR" | "UNPLAYABLE" => Err(SourceError::NotFound(if reason.is_empty() {
            full_reason
        } else {
            reason.to_string()
        })),
        _ => Err(SourceError::Other(full_reason)),
    }
}

fn parse_expire_from_url(stream_url: &str) -> Option<DateTime<Utc>> {
    let parsed = Url::parse(stream_url).ok()?;
    let expire_raw = parsed
        .query_pairs()
        .find(|(k, _)| k == "expire")
        .map(|(_, v)| v.into_owned())?;
    let ts = expire_raw.trim().parse::<i64>().ok()?;
    DateTime::from_timestamp(ts, 0)
}

fn build_header_map(
    headers: &HashMap<String, String>,
    default_ua: &str,
) -> Result<HeaderMap, SourceError> {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        let name = HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| SourceError::InvalidConfig(format!("invalid header name '{k}': {e}")))?;
        let val = HeaderValue::from_str(v)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid header value '{k}': {e}")))?;
        map.insert(name, val);
    }
    if !map.contains_key(USER_AGENT) {
        let val = HeaderValue::from_str(default_ua)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid user agent: {e}")))?;
        map.insert(USER_AGENT, val);
    }
    Ok(map)
}

fn parse_content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn parse_content_range_total(headers: &HeaderMap) -> Option<u64> {
    let val = headers
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())?;
    let total_part = val.rsplit('/').next()?.trim();
    if total_part == "*" {
        None
    } else {
        total_part.parse::<u64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Query, Request};
    use axum::http::StatusCode as AxumStatus;
    use axum::response::Response;
    use axum::routing::{get, post};
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[test]
    fn test_parse_playlist_id_formats() {
        assert_eq!(
            YouTubeSource::parse_playlist_id("PLrAXtmErZgOeiKm4sgNOknGvNjby9efdf").unwrap(),
            "PLrAXtmErZgOeiKm4sgNOknGvNjby9efdf"
        );
        assert_eq!(
            YouTubeSource::parse_playlist_id(
                "https://www.youtube.com/playlist?list=PLtest_123-abc"
            )
            .unwrap(),
            "PLtest_123-abc"
        );
        assert_eq!(
            YouTubeSource::parse_playlist_id(
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=RDdQw4w9WgXcQ&index=1"
            )
            .unwrap(),
            "RDdQw4w9WgXcQ"
        );
        assert_eq!(
            YouTubeSource::parse_playlist_id(
                "https://music.youtube.com/playlist?list=OLAK5uy_nTest123"
            )
            .unwrap(),
            "OLAK5uy_nTest123"
        );
        assert_eq!(
            YouTubeSource::parse_playlist_id("music.youtube.com/playlist?list=PLnoScheme").unwrap(),
            "PLnoScheme"
        );

        assert!(YouTubeSource::parse_playlist_id("").is_err());
        assert!(YouTubeSource::parse_playlist_id("https://www.youtube.com/watch?v=abc").is_err());
        assert!(YouTubeSource::parse_playlist_id("https://example.com/playlist?list=PL1").is_err());
    }

    #[test]
    fn test_is_stream_expired_and_margin() {
        let now = Utc::now();
        let fresh = ResolvedStream {
            url: "https://cdn.example/audio".into(),
            headers: HashMap::new(),
            content_length: Some(1024),
            mime_type: Some("audio/mp4".into()),
            expires_at: Some(now + Duration::seconds(120)),
            supports_range: true,
            loudness_db: None,
            rg_track_gain_db: None,
        };
        assert!(!is_stream_expired(&fresh, 30));
        assert!(is_stream_expired(&fresh, 150));

        let expired = ResolvedStream {
            expires_at: Some(now - Duration::seconds(5)),
            ..fresh.clone()
        };
        assert!(is_stream_expired(&expired, 0));

        let no_expiry = ResolvedStream {
            expires_at: None,
            ..fresh
        };
        assert!(!is_stream_expired(&no_expiry, 30));
    }

    #[test]
    fn test_youtube_loudness_db_aligned_to_minus14_lufs() {
        assert_eq!(youtube_loudness_to_replaygain_db(3.5), Some(-3.5));
        assert_eq!(youtube_loudness_to_replaygain_db(-2.0), Some(2.0));
        assert_eq!(youtube_loudness_to_replaygain_db(f32::NAN), None);

        let player_audio_cfg = json!({
            "playerConfig": {
                "audioConfig": {
                    "loudnessDb": 3.5,
                    "perceptualLoudnessDb": -10.5
                }
            },
            "streamingData": {
                "adaptiveFormats": [{
                    "itag": 140,
                    "url": "https://cdn.example/stream?expire=2000000000",
                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                    "bitrate": 128000,
                    "contentLength": "4096"
                }]
            }
        });
        let stream = try_build_resolved_stream(&player_audio_cfg, "UA")
            .unwrap()
            .unwrap();
        assert_eq!(stream.loudness_db, Some(3.5));
        assert_eq!(stream.rg_track_gain_db, Some(-3.5));

        let player_format_level = json!({
            "playerConfig": {
                "audioConfig": { "loudnessDb": 5.0 }
            },
            "streamingData": {
                "adaptiveFormats": [{
                    "itag": 140,
                    "url": "https://cdn.example/stream?expire=2000000000",
                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                    "bitrate": 128000,
                    "loudnessDb": -1.25
                }]
            }
        });
        let stream2 = try_build_resolved_stream(&player_format_level, "UA")
            .unwrap()
            .unwrap();
        assert_eq!(stream2.loudness_db, Some(-1.25));
        assert_eq!(stream2.rg_track_gain_db, Some(1.25));
    }

    #[test]
    fn test_extract_balanced_json_handles_embedded_semicolons() {
        let html = r#"
        <html><head><script>
        var ytInitialData = {"metadata":{"playlistMetadataRenderer":{"title":"Semi;Colon;Test"}},"contents":{"note":"a;b;c"}};
        </script></head></html>
        "#;
        let val = extract_yt_json(html, "ytInitialData").unwrap();
        assert_eq!(
            val.pointer("/metadata/playlistMetadataRenderer/title")
                .and_then(Value::as_str),
            Some("Semi;Colon;Test")
        );
    }

    #[tokio::test]
    async fn test_mock_playlist_continuation_and_m4a_preference_and_refresh() {
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let resolve_calls_clone = resolve_calls.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let base_for_watch = base_url.clone();

        let router = Router::new()
            .route(
                "/playlist",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    let list_id = params.get("list").cloned().unwrap_or_default();
                    if list_id != "PLmock123" {
                        return Response::builder()
                            .status(AxumStatus::NOT_FOUND)
                            .body(axum::body::Body::empty())
                            .unwrap();
                    }
                    let initial_data = json!({
                        "metadata": {
                            "playlistMetadataRenderer": {
                                "title": "Lossless Acoustic Sessions",
                                "description": "Curated mock playlist"
                            }
                        },
                        "header": {
                            "playlistHeaderRenderer": {
                                "playlistHeaderBanner": {
                                    "heroPlaylistThumbnailRenderer": {
                                        "thumbnail": {
                                            "thumbnails": [
                                                { "url": "https://img.example/small.jpg", "width": 160 },
                                                { "url": "https://img.example/large.jpg", "width": 720 }
                                            ]
                                        }
                                    }
                                }
                            }
                        },
                        "contents": {
                            "twoColumnBrowseResultsRenderer": {
                                "tabs": [{
                                    "tabRenderer": {
                                        "content": {
                                            "sectionListRenderer": {
                                                "contents": [{
                                                    "itemSectionRenderer": {
                                                        "contents": [{
                                                            "playlistVideoListRenderer": {
                                                                "contents": [
                                                                    {
                                                                        "playlistVideoRenderer": {
                                                                            "videoId": "vid_001",
                                                                            "title": { "runs": [{ "text": "Track One" }] },
                                                                            "shortBylineText": { "runs": [{ "text": "Artist A" }] },
                                                                            "lengthSeconds": "195",
                                                                            "thumbnail": { "thumbnails": [{ "url": "https://img.example/v1.jpg", "width": 480 }] }
                                                                        }
                                                                    },
                                                                    {
                                                                        "continuationItemRenderer": {
                                                                            "continuationEndpoint": {
                                                                                "continuationCommand": { "token": "CONT_PAGE_2" }
                                                                            }
                                                                        }
                                                                    }
                                                                ]
                                                            }
                                                        }]
                                                    }
                                                }]
                                            }
                                        }
                                    }
                                }]
                            }
                        }
                    });
                    let html = format!(
                        r#"<html><script>ytcfg.set({{"INNERTUBE_API_KEY":"mock_key"}});</script><script>var ytInitialData = {};</script></html>"#,
                        initial_data
                    );
                    Response::builder()
                        .status(AxumStatus::OK)
                        .body(axum::body::Body::from(html))
                        .unwrap()
                }),
            )
            .route(
                "/youtubei/v1/browse",
                post(|_req: Request| async move {
                    let cont = json!({
                        "onResponseReceivedActions": [{
                            "appendContinuationItemsAction": {
                                "continuationItems": [{
                                    "playlistVideoRenderer": {
                                        "videoId": "vid_002",
                                        "title": { "simpleText": "Track Two" },
                                        "shortBylineText": { "runs": [{ "text": "Artist B" }] },
                                        "lengthText": { "simpleText": "4:02" },
                                        "thumbnail": { "thumbnails": [{ "url": "https://img.example/v2.jpg", "width": 480 }] }
                                    }
                                }]
                            }
                        }]
                    });
                    Response::builder()
                        .status(AxumStatus::OK)
                        .header("Content-Type", "application/json")
                        .body(axum::body::Body::from(cont.to_string()))
                        .unwrap()
                }),
            )
            .route(
                "/watch",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let calls = resolve_calls_clone.clone();
                    let base = base_for_watch.clone();
                    async move {
                        let vid = params.get("v").cloned().unwrap_or_default();
                        if vid == "opus_only" {
                            let player = json!({
                                "playabilityStatus": { "status": "OK" },
                                "streamingData": {
                                    "expiresInSeconds": "3600",
                                    "adaptiveFormats": [
                                        {
                                            "itag": 251,
                                            "url": format!("{base}/cdn/opus_only.webm?expire={}", Utc::now().timestamp() + 3600),
                                            "mimeType": "audio/webm; codecs=\"opus\"",
                                            "bitrate": 160000,
                                            "contentLength": "2048000"
                                        }
                                    ]
                                }
                            });
                            let html = format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>");
                            return Response::builder()
                                .status(AxumStatus::OK)
                                .body(axum::body::Body::from(html))
                                .unwrap();
                        }

                        let call_num = calls.fetch_add(1, Ordering::SeqCst);
                        let expire_ts = if call_num == 0 {
                            // Already near expiry so resolve_with_refresh triggers refresh
                            Utc::now().timestamp() + 5
                        } else {
                            Utc::now().timestamp() + 7200
                        };

                        // Put higher-bitrate Opus alongside M4A itag 140/139 to verify M4A preference!
                        let player = json!({
                            "playabilityStatus": { "status": "OK" },
                            "streamingData": {
                                "adaptiveFormats": [
                                    {
                                        "itag": 251,
                                        "url": format!("{base}/cdn/{vid}.webm?expire={expire_ts}"),
                                        "mimeType": "audio/webm; codecs=\"opus\"",
                                        "bitrate": 165000,
                                        "contentLength": "333333"
                                    },
                                    {
                                        "itag": 139,
                                        "url": format!("{base}/cdn/{vid}_low.m4a?expire={expire_ts}"),
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                                        "bitrate": 48000,
                                        "contentLength": "111111"
                                    },
                                    {
                                        "itag": 140,
                                        "url": format!("{base}/cdn/{vid}_140.m4a?expire={expire_ts}&gen={call_num}"),
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                        "bitrate": 129000,
                                        "contentLength": "222222"
                                    }
                                ]
                            }
                        });
                        let html = format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>");
                        Response::builder()
                            .status(AxumStatus::OK)
                            .body(axum::body::Body::from(html))
                            .unwrap()
                    }
                }),
            );

        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let yt = YouTubeSource::new(
            SourceId::new(),
            YouTubeConfig {
                base_url: Some(base_url),
                user_agent: Some("OpenMusicTestUA/1.0".into()),
            },
        )
        .unwrap();

        assert_eq!(yt.kind(), SourceKind::YouTube);

        let playlist = yt
            .fetch_playlist("https://www.youtube.com/playlist?list=PLmock123")
            .await
            .unwrap();
        assert_eq!(playlist.external_id, "PLmock123");
        assert_eq!(playlist.name, "Lossless Acoustic Sessions");
        assert_eq!(
            playlist.description.as_deref(),
            Some("Curated mock playlist")
        );
        assert_eq!(
            playlist.thumbnail_url.as_deref(),
            Some("https://img.example/large.jpg")
        );
        assert_eq!(playlist.tracks.len(), 2);
        assert_eq!(playlist.tracks[0].item_key, "vid_001");
        assert_eq!(playlist.tracks[0].title, "Track One");
        assert_eq!(playlist.tracks[0].artist.as_deref(), Some("Artist A"));
        assert_eq!(playlist.tracks[0].duration_ms, Some(195_000));
        assert_eq!(playlist.tracks[1].item_key, "vid_002");
        assert_eq!(playlist.tracks[1].duration_ms, Some(242_000));

        // 1st resolve returns itag 140 M4A (preferred over higher-bitrate Opus 251) near expiry
        let first = yt.resolve_stream("vid_001").await.unwrap();
        assert!(first.url.contains("vid_001_140.m4a"));
        assert!(first.url.contains("gen=0"));
        assert_eq!(first.mime_type.as_deref(), Some("audio/mp4"));
        assert_eq!(first.content_length, Some(222_222));
        assert!(first.supports_range);
        assert!(first.expires_at.is_some());
        assert_eq!(
            first.headers.get("User-Agent").map(String::as_str),
            Some("OpenMusicTestUA/1.0")
        );
        assert!(is_stream_expired(&first, 30));

        // resolve_with_refresh detects near-expiry (<=30s) and refreshes to gen=1
        let refreshed = yt
            .resolve_with_refresh("vid_001", Some(&first), 30)
            .await
            .unwrap();
        assert!(refreshed.url.contains("gen=1"));
        assert!(!is_stream_expired(&refreshed, 30));
        assert_eq!(resolve_calls.load(Ordering::SeqCst), 2);

        // Subsequent call within safety margin reuses cached stream without HTTP call
        let cached = yt
            .resolve_with_refresh("vid_001", Some(&refreshed), 30)
            .await
            .unwrap();
        assert!(cached.url.contains("gen=1"));
        assert_eq!(resolve_calls.load(Ordering::SeqCst), 2);

        // Fallback to Opus/WebM only when no M4A/AAC stream exists
        let opus_fallback = yt.resolve_stream("opus_only").await.unwrap();
        assert_eq!(opus_fallback.mime_type.as_deref(), Some("audio/webm"));
        assert_eq!(opus_fallback.content_length, Some(2_048_000));
    }

    #[tokio::test]
    async fn test_lockup_view_model_playlist_continuation_and_android_fallback() {
        let player_calls = Arc::new(AtomicUsize::new(0));
        let player_calls_clone = player_calls.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let base_for_player = base_url.clone();

        let app = Router::new()
            .route(
                "/playlist",
                get(|| async move {
                    let initial_data = json!({
                        "header": {
                            "pageHeaderRenderer": {
                                "pageTitle": "Modern Lockup Mix"
                            }
                        },
                        "contents": {
                            "twoColumnBrowseResultsRenderer": {
                                "tabs": [{
                                    "tabRenderer": {
                                        "content": {
                                            "sectionListRenderer": {
                                                "contents": [{
                                                    "itemSectionRenderer": {
                                                        "contents": [
                                                            {
                                                                "lockupViewModel": {
                                                                    "contentId": "kPa7bsKwL-c",
                                                                    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                                                                    "contentImage": {
                                                                        "thumbnailViewModel": {
                                                                            "image": {
                                                                                "sources": [{ "url": "https://img.example/lockup1.jpg", "width": 336 }]
                                                                            },
                                                                            "overlays": [{
                                                                                "thumbnailBottomOverlayViewModel": {
                                                                                    "badges": [{
                                                                                        "thumbnailBadgeViewModel": {
                                                                                            "text": "4:13"
                                                                                        }
                                                                                    }]
                                                                                }
                                                                            }]
                                                                        }
                                                                    },
                                                                    "metadata": {
                                                                        "lockupMetadataViewModel": {
                                                                            "title": { "content": "Die With A Smile" },
                                                                            "metadata": {
                                                                                "contentMetadataViewModel": {
                                                                                    "metadataRows": [{
                                                                                        "metadataParts": [{
                                                                                            "text": { "content": "Lady Gaga" }
                                                                                        }]
                                                                                    }]
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            },
                                                            {
                                                                "continuationItemViewModel": {
                                                                    "continuationCommand": {
                                                                        "innertubeCommand": {
                                                                            "continuationCommand": {
                                                                                "token": "LOCKUP_CONT_2"
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        ]
                                                    }
                                                }]
                                            }
                                        }
                                    }
                                }]
                            }
                        }
                    });
                    format!(
                        r#"<html><script>"INNERTUBE_API_KEY":"mock_key"; var ytInitialData = {initial_data};</script></html>"#
                    )
                }),
            )
            .route(
                "/youtubei/v1/browse",
                post(|axum::Json(payload): axum::Json<Value>| async move {
                    assert_eq!(
                        payload.get("continuation").and_then(Value::as_str),
                        Some("LOCKUP_CONT_2")
                    );
                    axum::Json(json!({
                        "onResponseReceivedActions": [{
                            "appendContinuationItemsAction": {
                                "continuationItems": [{
                                    "lockupViewModel": {
                                        "contentId": "vid_lockup_2",
                                        "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
                                        "metadata": {
                                            "lockupMetadataViewModel": {
                                                "title": { "content": "Second Modern Track" },
                                                "metadata": {
                                                    "contentMetadataViewModel": {
                                                        "metadataRows": [{
                                                            "metadataParts": [{
                                                                "text": { "content": "Artist Two" }
                                                            }]
                                                        }]
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }]
                            }
                        }]
                    }))
                }),
            )
            .route(
                "/watch",
                get(|| async move {
                    // Simulate modern WEB watch page with no direct adaptive URLs
                    let player = json!({
                        "playabilityStatus": { "status": "OK" },
                        "streamingData": { "adaptiveFormats": [] }
                    });
                    format!(
                        r#"<html><script>"INNERTUBE_API_KEY":"mock_key"; var ytInitialPlayerResponse = {player};</script></html>"#
                    )
                }),
            )
            .route(
                "/youtubei/v1/player",
                post(move |axum::Json(payload): axum::Json<Value>| {
                    let calls = player_calls_clone.clone();
                    let base = base_for_player.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let client_name = payload
                            .pointer("/context/client/clientName")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if client_name == "IOS" {
                            // Simulate rejected IOS profile -> must fall back to ANDROID
                            return Response::builder()
                                .status(AxumStatus::BAD_REQUEST)
                                .body(axum::body::Body::from("invalid client"))
                                .unwrap();
                        }
                        assert_eq!(client_name, "ANDROID");
                        let expire = Utc::now().timestamp() + 3600;
                        let body = json!({
                            "playabilityStatus": { "status": "OK" },
                            "streamingData": {
                                "adaptiveFormats": [{
                                    "itag": 140,
                                    "url": format!("{base}/cdn/android_140.m4a?expire={expire}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 129000,
                                    "contentLength": "321000"
                                }]
                            }
                        });
                        Response::builder()
                            .status(AxumStatus::OK)
                            .header("content-type", "application/json")
                            .body(axum::body::Body::from(body.to_string()))
                            .unwrap()
                    }
                }),
            );

        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let yt = YouTubeSource::new(
            SourceId::new(),
            YouTubeConfig {
                base_url: Some(base_url),
                user_agent: None,
            },
        )
        .unwrap();

        let playlist = yt
            .fetch_playlist("https://www.youtube.com/playlist?list=PLmodern123")
            .await
            .unwrap();
        assert_eq!(playlist.name, "Modern Lockup Mix");
        assert_eq!(playlist.tracks.len(), 2);
        assert_eq!(playlist.tracks[0].item_key, "kPa7bsKwL-c");
        assert_eq!(playlist.tracks[0].title, "Die With A Smile");
        assert_eq!(playlist.tracks[0].artist.as_deref(), Some("Lady Gaga"));
        assert_eq!(playlist.tracks[0].duration_ms, Some(253_000));
        assert_eq!(
            playlist.tracks[0].thumbnail_url.as_deref(),
            Some("https://img.example/lockup1.jpg")
        );
        assert_eq!(playlist.tracks[1].item_key, "vid_lockup_2");
        assert_eq!(playlist.tracks[1].title, "Second Modern Track");
        assert_eq!(playlist.tracks[1].artist.as_deref(), Some("Artist Two"));

        let stream = yt.resolve_stream("kPa7bsKwL-c").await.unwrap();
        assert!(stream.url.contains("android_140.m4a"));
        assert_eq!(
            stream.headers.get("User-Agent").map(String::as_str),
            Some(DEFAULT_ANDROID_USER_AGENT)
        );
        assert_eq!(player_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    #[ignore = "requires live YouTube network access"]
    async fn live_youtube_playlist_smoke() {
        let yt = YouTubeSource::new(SourceId::new(), YouTubeConfig::default()).unwrap();
        // Public YouTube playlist can be supplied via OPEN_MUSIC_YT_PLAYLIST or default sample
        let target = std::env::var("OPEN_MUSIC_YT_PLAYLIST")
            .unwrap_or_else(|_| "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI".to_string());
        let playlist = yt.fetch_playlist(&target).await.unwrap();
        assert!(!playlist.tracks.is_empty());
        let first = &playlist.tracks[0];
        let stream = yt.resolve_stream(&first.item_key).await.unwrap();
        assert!(!stream.url.is_empty());
        let sample_bytes = yt.fetch_stream_range(&stream, 0, 16_384).await.unwrap();
        assert!(!sample_bytes.is_empty());
    }

    #[test]
    fn test_select_audio_format_for_quality_and_downgrade() {
        assert_eq!(
            downgrade_quality(AudioQualityPreference::High),
            Some(AudioQualityPreference::Standard)
        );
        assert_eq!(
            downgrade_quality(AudioQualityPreference::Standard),
            Some(AudioQualityPreference::Low)
        );
        assert_eq!(downgrade_quality(AudioQualityPreference::Low), None);

        let m4a_formats = vec![
            parse_format_candidate(&json!({
                "itag": 141,
                "url": "https://cdn.example/high_256.m4a",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 256000
            }))
            .unwrap(),
            parse_format_candidate(&json!({
                "itag": 140,
                "url": "https://cdn.example/std_128.m4a",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                "bitrate": 128000
            }))
            .unwrap(),
            parse_format_candidate(&json!({
                "itag": 139,
                "url": "https://cdn.example/low_48.m4a",
                "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                "bitrate": 48000
            }))
            .unwrap(),
        ];

        assert_eq!(
            select_audio_format_for_quality(&m4a_formats, AudioQualityPreference::High)
                .unwrap()
                .itag,
            141
        );
        assert_eq!(
            select_audio_format_for_quality(&m4a_formats, AudioQualityPreference::Standard)
                .unwrap()
                .itag,
            140
        );
        assert_eq!(
            select_audio_format_for_quality(&m4a_formats, AudioQualityPreference::Low)
                .unwrap()
                .itag,
            139
        );

        // Opus-only fallback set
        let opus_formats = vec![
            parse_format_candidate(&json!({
                "itag": 251,
                "url": "https://cdn.example/high_160.webm",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 160000
            }))
            .unwrap(),
            parse_format_candidate(&json!({
                "itag": 250,
                "url": "https://cdn.example/mid_70.webm",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 70000
            }))
            .unwrap(),
            parse_format_candidate(&json!({
                "itag": 249,
                "url": "https://cdn.example/low_50.webm",
                "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 50000
            }))
            .unwrap(),
        ];
        assert_eq!(
            select_audio_format_for_quality(&opus_formats, AudioQualityPreference::High)
                .unwrap()
                .itag,
            251
        );
        assert_eq!(
            select_audio_format_for_quality(&opus_formats, AudioQualityPreference::Low)
                .unwrap()
                .itag,
            249
        );
    }

    #[tokio::test]
    async fn test_resolve_stream_with_quality_and_adaptive_controller_downgrade() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let base_for_watch = base_url.clone();

        let router = Router::new().route(
            "/watch",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let base = base_for_watch.clone();
                async move {
                    let vid = params.get("v").cloned().unwrap_or_default();
                    let expire = Utc::now().timestamp() + 3600;
                    let player = json!({
                        "playabilityStatus": { "status": "OK" },
                        "streamingData": {
                            "adaptiveFormats": [
                                {
                                    "itag": 141,
                                    "url": format!("{base}/cdn/{vid}_256.m4a?expire={expire}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 256000,
                                    "contentLength": "400000"
                                },
                                {
                                    "itag": 140,
                                    "url": format!("{base}/cdn/{vid}_128.m4a?expire={expire}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 128000,
                                    "contentLength": "200000"
                                },
                                {
                                    "itag": 139,
                                    "url": format!("{base}/cdn/{vid}_48.m4a?expire={expire}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                                    "bitrate": 48000,
                                    "contentLength": "80000"
                                }
                            ]
                        }
                    });
                    format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>")
                }
            }),
        );

        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let yt = YouTubeSource::new(
            SourceId::new(),
            YouTubeConfig {
                base_url: Some(base_url),
                user_agent: Some("OpenMusicABRTest/1.0".into()),
            },
        )
        .unwrap();

        let high = yt
            .resolve_stream_with_quality("abr_vid", AudioQualityPreference::High)
            .await
            .unwrap();
        assert!(high.url.contains("_256.m4a"));

        let std_stream = yt
            .resolve_stream_with_quality("abr_vid", AudioQualityPreference::Standard)
            .await
            .unwrap();
        assert!(std_stream.url.contains("_128.m4a"));

        let low = yt
            .resolve_stream_with_quality("abr_vid", AudioQualityPreference::Low)
            .await
            .unwrap();
        assert!(low.url.contains("_48.m4a"));

        // Consecutive timeout downgrade: 1st timeout does not downgrade, 2nd downgrades High -> Standard
        let mut ctrl = AdaptiveQualityController::new(AudioQualityPreference::High);
        assert!(ctrl
            .handle_buffering_timeout(&yt, "abr_vid", 42_000)
            .await
            .unwrap()
            .is_none());
        let first_drop = ctrl
            .handle_buffering_timeout(&yt, "abr_vid", 42_500)
            .await
            .unwrap()
            .expect("2nd consecutive timeout must downgrade High -> Standard");
        assert_eq!(first_drop.from_quality, AudioQualityPreference::High);
        assert_eq!(first_drop.to_quality, AudioQualityPreference::Standard);
        assert_eq!(first_drop.resume_position_ms, 42_500);
        assert!(first_drop.stream.url.contains("_128.m4a"));

        // Healthy fetch resets streak
        ctrl.record_success();
        assert!(ctrl
            .handle_buffering_timeout(&yt, "abr_vid", 60_000)
            .await
            .unwrap()
            .is_none());
        let second_drop = ctrl
            .handle_buffering_timeout(&yt, "abr_vid", 61_200)
            .await
            .unwrap()
            .expect("2nd consecutive timeout must downgrade Standard -> Low");
        assert_eq!(second_drop.from_quality, AudioQualityPreference::Standard);
        assert_eq!(second_drop.to_quality, AudioQualityPreference::Low);
        assert_eq!(second_drop.resume_position_ms, 61_200);
        assert!(second_drop.stream.url.contains("_48.m4a"));

        // Already at Low: cannot downgrade further
        assert!(ctrl
            .handle_buffering_timeout(&yt, "abr_vid", 70_000)
            .await
            .unwrap()
            .is_none());
        assert!(ctrl
            .handle_buffering_timeout(&yt, "abr_vid", 71_000)
            .await
            .unwrap()
            .is_none());
    }
}
