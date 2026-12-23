//! Optional YouTube `CatalogSource` bridge helpers (gated by `youtube-source`).
//!
//! Provides `YouTubeRangeSource` (a `FileSystemSource` adapter over `YouTubeSource`
//! with adaptive bitrate selection, EWMA throughput reporting, automatic stream URL
//! expiry detection, 403/410/404 refresh-and-retry, and consecutive buffering timeout
//! downgrade support) and `import_youtube_playlist` for persisting YouTube playlists
//! into `LibraryDb`.

use crate::network_policy::{NetworkPolicyManager, QualityTier};
use chrono::Utc;
use core_model::{
    CatalogSource, FileSystemSource, Playlist, PlaylistId, RemoteEntry, ResolvedStream,
    SourceError, SourceId, SourceKind, SourceRecord, Track, TrackId,
};
use parking_lot::{Mutex, RwLock};
use source_youtube::{
    is_stream_expired, AdaptiveQualityController, AudioQualityPreference, Bytes, DowngradeAction,
    YouTubeSource, DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD,
};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use storage_db::{LibraryDb, StorageError};
use thiserror::Error;

const STREAM_EXPIRY_SAFETY_MARGIN_SECS: i64 = 30;
const DEFAULT_SLOW_FETCH_THRESHOLD: Duration = Duration::from_secs(4);

#[derive(Debug, Error)]
pub enum YouTubeBridgeError {
    #[error("source error: {0}")]
    Source(#[from] SourceError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
}

/// Summary returned when a YouTube track is automatically downgraded to a lower bitrate tier
/// and resumed at `resume_position_ms`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTubeDowngradeResult {
    pub track_id: TrackId,
    pub from_quality: AudioQualityPreference,
    pub to_quality: AudioQualityPreference,
    pub resume_position_ms: u64,
    pub resolved_url: String,
}

/// Callback invoked when a range fetch times out or exceeds the slow-fetch threshold.
pub type BufferingTimeoutCallback = Arc<dyn Fn(String, u32) + Send + Sync>;

/// Map an effective `QualityTier` from `NetworkPolicyManager` to a YouTube
/// `AudioQualityPreference`.
pub fn quality_tier_to_youtube_preference(tier: QualityTier) -> AudioQualityPreference {
    match tier {
        QualityTier::Lossless | QualityTier::High => AudioQualityPreference::High,
        QualityTier::Standard | QualityTier::Auto => AudioQualityPreference::Standard,
        QualityTier::Low => AudioQualityPreference::Low,
    }
}

/// `FileSystemSource` adapter over a `YouTubeSource` (`CatalogSource`) with
/// quality-aware `ResolvedStream` caching, proactive expiration refresh,
/// transparent 403/410/404 retry, EWMA throughput reporting, and consecutive
/// buffering timeout tracking for adaptive downgrade.
pub struct YouTubeRangeSource {
    youtube: Arc<YouTubeSource>,
    cache: RwLock<HashMap<String, ResolvedStream>>,
    adaptive: Mutex<AdaptiveQualityController>,
    network_policy: Option<Arc<NetworkPolicyManager>>,
    slow_fetch_threshold: RwLock<Duration>,
    on_buffering_timeout: RwLock<Option<BufferingTimeoutCallback>>,
}

impl YouTubeRangeSource {
    pub fn new(youtube: Arc<YouTubeSource>) -> Self {
        Self::with_quality_and_policy(youtube, AudioQualityPreference::High, None)
    }

    pub fn with_quality(youtube: Arc<YouTubeSource>, quality: AudioQualityPreference) -> Self {
        Self::with_quality_and_policy(youtube, quality, None)
    }

    pub fn with_quality_and_policy(
        youtube: Arc<YouTubeSource>,
        quality: AudioQualityPreference,
        network_policy: Option<Arc<NetworkPolicyManager>>,
    ) -> Self {
        Self {
            youtube,
            cache: RwLock::new(HashMap::new()),
            adaptive: Mutex::new(AdaptiveQualityController::with_threshold(
                quality,
                DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD,
            )),
            network_policy,
            slow_fetch_threshold: RwLock::new(DEFAULT_SLOW_FETCH_THRESHOLD),
            on_buffering_timeout: RwLock::new(None),
        }
    }

    pub fn youtube(&self) -> &Arc<YouTubeSource> {
        &self.youtube
    }

    pub fn current_quality(&self) -> AudioQualityPreference {
        self.adaptive.lock().current_quality()
    }

    pub fn set_quality(&self, quality: AudioQualityPreference) {
        self.adaptive.lock().set_quality(quality);
        self.cache.write().clear();
    }

    pub fn consecutive_timeouts(&self) -> u32 {
        self.adaptive.lock().consecutive_timeouts()
    }

    pub fn set_slow_fetch_threshold(&self, threshold: Duration) {
        *self.slow_fetch_threshold.write() = threshold;
    }

    pub fn set_on_buffering_timeout(&self, callback: BufferingTimeoutCallback) {
        *self.on_buffering_timeout.write() = Some(callback);
    }

    pub fn get_cached_stream(&self, video_id: &str) -> Option<ResolvedStream> {
        let key = normalize_video_key(video_id);
        self.cache.read().get(key).cloned()
    }

    pub fn put_cached_stream(&self, video_id: &str, stream: ResolvedStream) {
        let key = normalize_video_key(video_id).to_string();
        self.cache.write().insert(key, stream);
    }

    pub fn cached_track_gain_db(&self, video_id: &str) -> Option<f32> {
        self.get_cached_stream(video_id)
            .and_then(|s| s.rg_track_gain_db)
    }

    /// Record a buffering timeout / slow fetch and, if the threshold is reached and a lower
    /// tier exists, re-resolve the lower-bitrate stream and update the internal stream cache.
    pub async fn handle_buffering_timeout(
        &self,
        video_id: &str,
        current_position_ms: u64,
    ) -> Result<Option<DowngradeAction>, SourceError> {
        let key = normalize_video_key(video_id);
        let candidate = {
            let mut ctrl = self.adaptive.lock();
            let next_count = ctrl.consecutive_timeouts().saturating_add(1);
            if next_count < ctrl.timeout_threshold() {
                let _ = ctrl.record_timeout();
                None
            } else {
                let from = ctrl.current_quality();
                source_youtube::downgrade_quality(from).map(|to| (from, to))
            }
        };

        let Some((from_quality, to_quality)) = candidate else {
            return Ok(None);
        };

        let stream = self
            .youtube
            .resolve_stream_with_quality(key, to_quality)
            .await?;
        self.adaptive.lock().set_quality(to_quality);
        self.cache.write().insert(key.to_string(), stream.clone());

        Ok(Some(DowngradeAction {
            from_quality,
            to_quality,
            resume_position_ms: current_position_ms,
            stream,
        }))
    }

    fn note_fetch_outcome(&self, video_id: &str, is_slow_or_timeout: bool) {
        let streak = {
            let mut ctrl = self.adaptive.lock();
            if is_slow_or_timeout {
                let next = ctrl.consecutive_timeouts().saturating_add(1);
                // Keep controller count synchronized without mutating quality here;
                // actual downgrade + seek is coordinated by the callback / OpenMusicApp.
                if next < ctrl.timeout_threshold() {
                    let _ = ctrl.record_timeout();
                }
                next
            } else {
                ctrl.record_success();
                0
            }
        };

        if is_slow_or_timeout {
            if let Some(cb) = self.on_buffering_timeout.read().clone() {
                cb(video_id.to_string(), streak);
            }
        }
    }

    async fn get_or_refresh_stream(
        &self,
        video_id: &str,
        force_refresh: bool,
    ) -> Result<ResolvedStream, SourceError> {
        if !force_refresh {
            if let Some(cached) = self.cache.read().get(video_id).cloned() {
                if !is_stream_expired(&cached, STREAM_EXPIRY_SAFETY_MARGIN_SECS) {
                    return Ok(cached);
                }
            }
        }

        let quality = self.current_quality();
        let resolved = self
            .youtube
            .resolve_stream_with_quality(video_id, quality)
            .await?;
        self.cache
            .write()
            .insert(video_id.to_string(), resolved.clone());
        Ok(resolved)
    }
}

impl FileSystemSource for YouTubeRangeSource {
    fn source_id(&self) -> &SourceId {
        self.youtube.source_id()
    }

    fn kind(&self) -> SourceKind {
        SourceKind::YouTube
    }

    fn test_connection<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { Ok(()) })
    }

    fn list_dir<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _path: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RemoteEntry>, SourceError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move { Ok(Vec::new()) })
    }

    fn stat<'life0, 'life1, 'async_trait>(
        &'life0 self,
        path: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<RemoteEntry, SourceError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let video_id = normalize_video_key(path);
            let mut stream = self.get_or_refresh_stream(video_id, false).await?;

            let size = match stream.content_length {
                Some(len) => Some(len),
                None => match self.youtube.probe_stream_length(&stream).await {
                    Ok(len) => {
                        if let Some(discovered) = len {
                            stream.content_length = Some(discovered);
                            self.cache
                                .write()
                                .insert(video_id.to_string(), stream.clone());
                        }
                        len
                    }
                    Err(err) if is_refreshable_http_error(&err) => {
                        stream = self.get_or_refresh_stream(video_id, true).await?;
                        match stream.content_length {
                            Some(len) => Some(len),
                            None => {
                                let len = self.youtube.probe_stream_length(&stream).await?;
                                if let Some(discovered) = len {
                                    stream.content_length = Some(discovered);
                                    self.cache
                                        .write()
                                        .insert(video_id.to_string(), stream.clone());
                                }
                                len
                            }
                        }
                    }
                    Err(err) => return Err(err),
                },
            };

            Ok(RemoteEntry {
                path: path.to_string(),
                name: video_id.to_string(),
                is_dir: false,
                size,
                etag: None,
                mtime: None,
                content_type: stream.mime_type,
            })
        })
    }

    fn read_range<'life0, 'life1, 'async_trait>(
        &'life0 self,
        path: &'life1 str,
        offset: u64,
        len: u64,
    ) -> Pin<Box<dyn Future<Output = Result<Bytes, SourceError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            if len == 0 {
                return Ok(Bytes::new());
            }
            let video_id = normalize_video_key(path);
            let stream = self.get_or_refresh_stream(video_id, false).await?;
            let started = Instant::now();

            let result = match self.youtube.fetch_stream_range(&stream, offset, len).await {
                Ok(bytes) => Ok(bytes),
                Err(err) if is_refreshable_http_error(&err) => {
                    let refreshed = self.get_or_refresh_stream(video_id, true).await?;
                    self.youtube
                        .fetch_stream_range(&refreshed, offset, len)
                        .await
                }
                Err(err) => Err(err),
            };

            let elapsed = started.elapsed();
            match result {
                Ok(bytes) => {
                    if let Some(ref policy) = self.network_policy {
                        policy.record_throughput(bytes.len() as u64, elapsed);
                    }
                    let slow_threshold = *self.slow_fetch_threshold.read();
                    let is_slow = !slow_threshold.is_zero() && elapsed >= slow_threshold;
                    self.note_fetch_outcome(video_id, is_slow);
                    Ok(bytes)
                }
                Err(err) => {
                    if matches!(err, SourceError::Network(_) | SourceError::Io(_)) {
                        self.note_fetch_outcome(video_id, true);
                    }
                    Err(err)
                }
            }
        })
    }
}

/// Import a public YouTube playlist into `LibraryDb`, persisting the `SourceRecord`,
/// `Playlist`, ordered `Track` entries (`remote_key = video_id`, `codec = Some("AAC")`),
/// and `playlist_tracks` ordering rows.
pub async fn import_youtube_playlist(
    db: &LibraryDb,
    source: &YouTubeSource,
    name: Option<String>,
    url_or_id: &str,
) -> Result<(SourceRecord, Playlist, Vec<Track>), YouTubeBridgeError> {
    let playlist_id_str = source_youtube::YouTubeSource::parse_playlist_id(url_or_id)?;
    let catalog = source.fetch_playlist(&playlist_id_str).await?;

    let now = Utc::now();
    let resolved_name = name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| catalog.name.clone());

    let config_json = serde_json::to_string(source.config())
        .map_err(|e| YouTubeBridgeError::InvalidConfig(e.to_string()))?;

    let existing_source = db.get_source(source.source_id())?;
    let source_record = SourceRecord {
        id: source.source_id().clone(),
        kind: SourceKind::YouTube,
        name: resolved_name.clone(),
        config_json,
        created_at: existing_source
            .as_ref()
            .map(|s| s.created_at)
            .unwrap_or(now),
        last_synced_at: Some(now),
    };
    db.upsert_source(&source_record)?;

    let mut tracks = Vec::with_capacity(catalog.tracks.len());
    let mut track_ids = Vec::with_capacity(catalog.tracks.len());

    for ct in catalog.tracks {
        let track_id = match db.find_track_fingerprint(source.source_id(), &ct.item_key)? {
            Some((existing_id, _, _, _)) => existing_id,
            None => TrackId::new(),
        };

        let track = Track {
            id: track_id.clone(),
            source_id: source.source_id().clone(),
            remote_key: ct.item_key,
            title: ct.title,
            artist: ct.artist,
            album: ct.album,
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: ct.duration_ms,
            codec: Some("AAC".to_string()),
            sample_rate: None,
            bit_depth: None,
            channels: None,
            bitrate_kbps: None,
            file_size: None,
            etag: None,
            mtime: None,
            artwork_hash: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: now,
            updated_at: now,
        };
        db.upsert_track(&track)?;
        track_ids.push(track_id);
        tracks.push(track);
    }

    let existing_playlist = db.list_playlists()?.into_iter().find(|p| {
        p.source_id.as_ref() == Some(source.source_id())
            && p.external_id.as_deref() == Some(catalog.external_id.as_str())
    });

    let playlist = Playlist {
        id: existing_playlist
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_else(PlaylistId::new),
        name: resolved_name,
        description: catalog.description,
        source_id: Some(source.source_id().clone()),
        external_id: Some(catalog.external_id),
        artwork_hash: None,
        created_at: existing_playlist
            .as_ref()
            .map(|p| p.created_at)
            .unwrap_or(now),
        updated_at: now,
    };
    db.upsert_playlist(&playlist)?;
    db.replace_playlist_tracks(&playlist.id, &track_ids)?;

    Ok((source_record, playlist, tracks))
}

fn normalize_video_key(path: &str) -> &str {
    path.trim().trim_start_matches('/')
}

fn is_refreshable_http_error(err: &SourceError) -> bool {
    matches!(err, SourceError::Auth(_) | SourceError::NotFound(_))
}
