//! High-level facade uniting `storage-db`, `source-local`, `source-webdav`,
//! `metadata-scanner`, `stream-cache`, and `audio-engine`.
//!
//! Designed so `flutter_rust_bridge` exposes thin wrappers over `OpenMusicApp`.

pub mod api;
pub mod backup;
pub mod cache_ops;
pub mod cloud;
mod frb_generated;
pub mod network_policy;
mod secure_store;
#[cfg(feature = "youtube-source")]
pub mod youtube;

pub use backup::{
    AppBackupPayload, BackupImportSummary, BackupPlaylist, BackupPlaylistTrackRef, BackupSource,
    BACKUP_SCHEMA_VERSION,
};
pub use cache_ops::{CacheStats, DEFAULT_CACHE_QUOTA_BYTES, MIN_CACHE_QUOTA_BYTES};
pub use network_policy::{
    NetworkPolicyManager, NetworkPolicySnapshot, NetworkState, QualityTier, StreamingQualityPolicy,
    SETTING_STREAMING_POLICY,
};

use audio_engine::{
    builtin_eq_presets, clamp_speed, AudioDspOptions, AudioEngine, AudioError, EqPreset,
    EqualizerConfig, ReplayGainConfig, EQ_BAND_COUNT, EQ_MAX_DB, EQ_MIN_DB,
};
use chrono::Utc;
use core_model::{
    AudioCommand, FileSystemSource, PlaybackEvent, PlaybackState, Playlist, PlaylistId,
    ScanProgress, SourceError, SourceId, SourceKind, SourceRecord, Track, TrackId,
    TrackPlaybackMeta, SUPPORTED_AUDIO_EXTENSIONS, SUPPORTED_VIDEO_EXTENSIONS,
};
use metadata_scanner::{MetadataScanner, ScanError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use source_local::LocalSource;
use source_webdav::{WebDavConfig, WebDavSource};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use storage_db::{LibraryDb, StorageError, StoredPlaybackSession};
use stream_cache::{
    CacheError, CachedStreamReader, ChunkedStreamCache, NetworkRecoveryGate, RetryPolicy,
    DEFAULT_PREFETCH_CHUNKS, DEFAULT_STREAM_CHUNK_SIZE,
};
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Error)]
pub enum AppError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("source error: {0}")]
    Source(#[from] SourceError),
    #[error("scan error: {0}")]
    Scan(#[from] ScanError),
    #[error("cache error: {0}")]
    Cache(#[from] CacheError),
    #[error("audio error: {0}")]
    Audio(#[from] AudioError),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
    #[error("secure store error: {0}")]
    SecureStore(String),
}

#[cfg(feature = "youtube-source")]
impl From<youtube::YouTubeBridgeError> for AppError {
    fn from(err: youtube::YouTubeBridgeError) -> Self {
        match err {
            youtube::YouTubeBridgeError::Source(e) => Self::Source(e),
            youtube::YouTubeBridgeError::Storage(e) => Self::Storage(e),
            youtube::YouTubeBridgeError::InvalidConfig(msg) => Self::InvalidConfig(msg),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::All => "all",
            Self::One => "one",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "all" => Self::All,
            "one" => Self::One,
            _ => Self::Off,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackContext {
    pub context_type: String,
    pub context_id: String,
    pub context_label: String,
}

#[derive(Debug, Clone, Default)]
pub struct PlaybackQueue {
    pub tracks: Vec<Track>,
    pub current_index: Option<usize>,
    pub shuffle: bool,
    pub repeat_mode: RepeatMode,
    pub context: Option<PlaybackContext>,
    played_indices: HashSet<usize>,
}

#[derive(Debug, Clone)]
pub struct QueueSnapshot {
    pub tracks: Vec<Track>,
    pub current_index: Option<usize>,
    pub shuffle: bool,
    pub repeat_mode: RepeatMode,
    pub context: Option<PlaybackContext>,
}

impl From<&PlaybackQueue> for QueueSnapshot {
    fn from(q: &PlaybackQueue) -> Self {
        Self {
            tracks: q.tracks.clone(),
            current_index: q.current_index,
            shuffle: q.shuffle,
            repeat_mode: q.repeat_mode,
            context: q.context.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioDspSnapshot {
    pub replay_gain: ReplayGainConfig,
    pub equalizer: EqualizerConfig,
    pub speed: f32,
    pub speed_per_track: bool,
    pub options: AudioDspOptions,
    pub active_preset_id: Option<String>,
    pub presets: Vec<EqPreset>,
}

#[derive(Debug, Clone)]
pub struct RestoredPlaybackSession {
    pub queue: QueueSnapshot,
    pub current_track: Option<Track>,
    pub position_ms: u64,
    pub speed: f32,
    pub context: Option<PlaybackContext>,
}

pub(crate) const SETTING_RG_CONFIG: &str = "dsp.replay_gain";
pub(crate) const SETTING_EQ_CONFIG: &str = "dsp.equalizer";
pub(crate) const SETTING_SPEED: &str = "dsp.speed";
pub(crate) const SETTING_SPEED_PER_TRACK: &str = "dsp.speed_per_track";
pub(crate) const SETTING_DSP_OPTIONS: &str = "dsp.options";
pub(crate) const SETTING_ACTIVE_PRESET: &str = "dsp.active_preset_id";
pub(crate) const SETTING_CUSTOM_PRESETS: &str = "dsp.custom_presets";
const SESSION_PERSIST_DEBOUNCE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub enum AppPlaybackEvent {
    Playback(PlaybackEvent),
    QueueUpdated(QueueSnapshot),
    SpeedChanged(f32),
    Notice { code: String, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PkceStartResult {
    pub session_id: String,
    pub authorize_url: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenHydrationEntry {
    pub source_id: String,
    pub token_json: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct LocalConfig {
    root_path: String,
}

#[derive(Debug, Clone)]
struct PendingCloudMeta {
    name: String,
    root_path: Option<String>,
    oauth_config: source_cloud::OAuthConfig,
}

#[cfg(feature = "youtube-source")]
#[derive(Debug, Clone)]
struct ActiveYouTubePlayback {
    track_id: TrackId,
    current_quality: source_youtube::AudioQualityPreference,
    consecutive_timeouts: u32,
    timeout_threshold: u32,
}

#[derive(Clone)]
pub struct OpenMusicApp {
    inner: Arc<OpenMusicAppInner>,
}

type CachedSourceMap = HashMap<SourceId, (String, Arc<dyn FileSystemSource>)>;

struct OpenMusicAppInner {
    db: Arc<LibraryDb>,
    scanner: MetadataScanner,
    audio: Arc<AudioEngine>,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    cache_quota_bytes: AtomicU64,
    active_track_id: Mutex<Option<TrackId>>,
    #[cfg(feature = "youtube-source")]
    active_youtube: Mutex<Option<ActiveYouTubePlayback>>,
    #[cfg(feature = "youtube-source")]
    youtube_downgrade_in_progress: AtomicBool,
    network_policy: Arc<network_policy::NetworkPolicyManager>,
    cache_session_seq: AtomicU64,
    queue: Mutex<PlaybackQueue>,
    last_position_ms: AtomicU64,
    restored_position_ms: AtomicU64,
    last_session_persist: Mutex<Instant>,
    playback_state: Mutex<PlaybackState>,
    speed_per_track: AtomicBool,
    app_events_tx: broadcast::Sender<AppPlaybackEvent>,
    auto_advance_started: AtomicBool,
    token_provider: Arc<cloud::InMemoryTokenProvider>,
    cloud_auth: Arc<cloud::CloudAuthManager>,
    pending_oauth_meta: Mutex<HashMap<String, PendingCloudMeta>>,
    /// Long-lived `FileSystemSource` cache keyed by `SourceId` (preserving HTTP/2 connection pools
    /// and Google Drive `path -> file_id` caches across tracks). Value is `(config_json, source)`.
    source_cache: parking_lot::RwLock<CachedSourceMap>,
    /// Typed references to cached `GoogleDriveSource` instances so scans can batch `path_cache`
    /// persistence once at scan completion instead of serializing on every directory page.
    gdrive_sources: parking_lot::RwLock<HashMap<SourceId, Arc<source_cloud::GoogleDriveSource>>>,
    /// Tracks sources that currently have a background low-priority ReplayGain backfill task running.
    rg_backfill_in_flight: Mutex<HashSet<SourceId>>,
    /// Shared network recovery gate notified whenever connectivity transitions back online.
    network_gate: Arc<NetworkRecoveryGate>,
}

/// Resolve a Symphonia probe extension hint from `remote_key` (only if in
/// `core_model::SUPPORTED_AUDIO_EXTENSIONS` or `SUPPORTED_VIDEO_EXTENSIONS`)
/// or fall back to `track.codec`.
pub fn resolve_extension_hint(remote_key: &str, codec: Option<&str>) -> Option<String> {
    if let Some(ext) = Path::new(remote_key)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        if SUPPORTED_AUDIO_EXTENSIONS
            .iter()
            .chain(SUPPORTED_VIDEO_EXTENSIONS.iter())
            .any(|&supported| supported == ext)
        {
            return Some(ext);
        }
    }

    codec.and_then(|c| match c.trim().to_ascii_uppercase().as_str() {
        "AAC" | "M4A" | "MP4" | "M4V" | "MOV" | "ALAC" => Some("m4a".to_string()),
        "FLAC" => Some("flac".to_string()),
        "WAV" | "PCM" => Some("wav".to_string()),
        "MP3" | "MPEG" => Some("mp3".to_string()),
        "OGG" | "VORBIS" => Some("ogg".to_string()),
        "OPUS" => Some("opus".to_string()),
        "AIFF" | "AIF" => Some("aiff".to_string()),
        "WV" | "WAVPACK" => Some("wv".to_string()),
        _ => None,
    })
}

impl OpenMusicApp {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, AppError> {
        let base = data_dir.as_ref();
        std::fs::create_dir_all(base).map_err(StorageError::Io)?;
        let data_dir = base.to_path_buf();
        let db = Arc::new(LibraryDb::open(
            base.join("library.db"),
            base.join("artwork"),
        )?);
        let cache_dir = base.join("stream_cache");
        std::fs::create_dir_all(&cache_dir).map_err(StorageError::Io)?;
        let scanner = MetadataScanner::new(db.clone());
        let audio = Arc::new(AudioEngine::new());
        let (app_events_tx, _) = broadcast::channel(256);
        let token_provider = Arc::new(cloud::InMemoryTokenProvider::new());
        let cloud_auth = Arc::new(cloud::CloudAuthManager::new(token_provider.clone()));

        let app = Self {
            inner: Arc::new(OpenMusicAppInner {
                db,
                scanner,
                audio,
                data_dir,
                cache_dir,
                cache_quota_bytes: AtomicU64::new(cache_ops::DEFAULT_CACHE_QUOTA_BYTES),
                active_track_id: Mutex::new(None),
                #[cfg(feature = "youtube-source")]
                active_youtube: Mutex::new(None),
                #[cfg(feature = "youtube-source")]
                youtube_downgrade_in_progress: AtomicBool::new(false),
                network_policy: Arc::new(network_policy::NetworkPolicyManager::new()),
                cache_session_seq: AtomicU64::new(0),
                queue: Mutex::new(PlaybackQueue::default()),
                last_position_ms: AtomicU64::new(0),
                restored_position_ms: AtomicU64::new(0),
                last_session_persist: Mutex::new(Instant::now() - SESSION_PERSIST_DEBOUNCE),
                playback_state: Mutex::new(PlaybackState::Idle),
                speed_per_track: AtomicBool::new(false),
                app_events_tx,
                auto_advance_started: AtomicBool::new(false),
                token_provider,
                cloud_auth,
                pending_oauth_meta: Mutex::new(HashMap::new()),
                source_cache: parking_lot::RwLock::new(HashMap::new()),
                gdrive_sources: parking_lot::RwLock::new(HashMap::new()),
                rg_backfill_in_flight: Mutex::new(HashSet::new()),
                network_gate: Arc::new(NetworkRecoveryGate::new()),
            }),
        };

        let weak_inner = Arc::downgrade(&app.inner);
        app.inner
            .token_provider
            .set_on_token_refreshed(Arc::new(move |_source_id, _entry| {
                let Some(inner) = weak_inner.upgrade() else {
                    return;
                };
                match export_source_tokens_with(&inner.db, &inner.token_provider) {
                    Ok(entries) => match serde_json::to_string(&entries) {
                        Ok(json) => {
                            if let Err(err) = secure_store::write_vault(&inner.data_dir, &json) {
                                tracing::warn!("failed to persist refreshed token vault: {err}");
                            }
                        }
                        Err(err) => {
                            tracing::warn!("failed to serialize refreshed token vault: {err}");
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            "failed to export source tokens on refresh persistence: {err}"
                        );
                    }
                }
            }));

        // Hydrate persisted Phase 3A/3B settings, streaming policy, cache quota, and playback session/queue
        app.inner.hydrate_dsp_settings();
        app.inner.hydrate_network_policy();
        app.inner.hydrate_cache_quota_setting();
        if let Err(err) = app.inner.hydrate_playback_session() {
            tracing::warn!("failed to hydrate playback session on open: {err}");
        }

        if let Ok(handle) = Handle::try_current() {
            app.inner.ensure_auto_advance_started(&handle);
        }

        Ok(app)
    }

    pub fn db(&self) -> &Arc<LibraryDb> {
        &self.inner.db
    }

    pub fn token_provider(&self) -> &Arc<cloud::InMemoryTokenProvider> {
        &self.inner.token_provider
    }

    pub fn active_track_id(&self) -> Option<TrackId> {
        self.inner.active_track_id.lock().clone()
    }

    #[cfg(feature = "youtube-source")]
    pub fn active_youtube_quality(&self) -> Option<source_youtube::AudioQualityPreference> {
        self.inner
            .active_youtube
            .lock()
            .as_ref()
            .map(|yt| yt.current_quality)
    }

    /// Record a buffering timeout / slow fetch for the active YouTube track.
    /// Once consecutive timeouts reach the threshold (default: 2) and a lower quality tier
    /// is available, automatically downgrades quality, re-resolves the lower-bitrate stream,
    /// emits `AppPlaybackEvent::Notice { code: "youtube_quality_downgraded", ... }`, and
    /// re-opens playback seeking to the current position (or `position_ms_override`).
    #[cfg(feature = "youtube-source")]
    pub async fn report_youtube_buffering_timeout(
        &self,
        position_ms_override: Option<u64>,
    ) -> Result<Option<youtube::YouTubeDowngradeResult>, AppError> {
        self.inner
            .report_youtube_buffering_timeout(position_ms_override)
            .await
    }

    /// Explicitly downgrade a YouTube track from `current_quality` to the next lower tier,
    /// re-resolve the lower-bitrate stream, emit `youtube_quality_downgraded` notice, and
    /// resume playback at `position_ms`.
    #[cfg(feature = "youtube-source")]
    pub async fn downgrade_youtube_track_at_position(
        &self,
        track_id: &TrackId,
        current_quality: source_youtube::AudioQualityPreference,
        position_ms: u64,
    ) -> Result<Option<youtube::YouTubeDowngradeResult>, AppError> {
        let Some(next_quality) = source_youtube::downgrade_quality(current_quality) else {
            return Ok(None);
        };
        self.inner
            .execute_youtube_downgrade(track_id, current_quality, next_quality, position_ms)
            .await
            .map(Some)
    }

    pub fn build_fs_source(
        &self,
        record: &SourceRecord,
    ) -> Result<Arc<dyn FileSystemSource>, AppError> {
        self.inner.build_fs_source(record)
    }

    pub fn subscribe_playback(&self) -> broadcast::Receiver<PlaybackEvent> {
        self.inner.audio.subscribe()
    }

    pub fn subscribe_app_playback(&self) -> broadcast::Receiver<AppPlaybackEvent> {
        if let Ok(handle) = Handle::try_current() {
            self.inner.ensure_auto_advance_started(&handle);
        }
        self.inner.app_events_tx.subscribe()
    }

    // ========================================================================
    // Source Management
    // ========================================================================

    pub async fn add_local_source(
        &self,
        name: String,
        root_path: String,
    ) -> Result<SourceRecord, AppError> {
        let clean_root = root_path.trim().trim_matches('"').trim().to_string();
        if clean_root.is_empty() {
            return Err(AppError::InvalidConfig(
                "root_path must not be empty".to_string(),
            ));
        }
        let id = SourceId::new();
        let src = LocalSource::new(id.clone(), &clean_root);
        src.test_connection().await?;

        let cfg = serde_json::to_string(&LocalConfig {
            root_path: clean_root,
        })
        .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        let record = SourceRecord {
            id,
            kind: SourceKind::Local,
            name,
            config_json: cfg,
            created_at: Utc::now(),
            last_synced_at: None,
        };
        self.inner.db.upsert_source(&record)?;
        Ok(record)
    }

    pub async fn add_webdav_source(
        &self,
        name: String,
        config: WebDavConfig,
    ) -> Result<SourceRecord, AppError> {
        let id = SourceId::new();
        let src = WebDavSource::new(id.clone(), config.clone())?;
        src.test_connection().await?;

        let cfg =
            serde_json::to_string(&config).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        let record = SourceRecord {
            id,
            kind: SourceKind::WebDav,
            name,
            config_json: cfg,
            created_at: Utc::now(),
            last_synced_at: None,
        };
        self.inner.db.upsert_source(&record)?;
        Ok(record)
    }

    pub fn list_sources(&self) -> Result<Vec<SourceRecord>, AppError> {
        Ok(self.inner.db.list_sources()?)
    }

    pub fn count_tracks_by_source(&self, source_id: &SourceId) -> Result<u64, AppError> {
        Ok(self.inner.db.count_tracks_by_source(source_id)?)
    }

    pub fn delete_source(&self, source_id: &SourceId) -> Result<(), AppError> {
        self.inner.db.delete_source(source_id)?;
        self.inner.token_provider.remove_tokens(source_id);
        self.inner.source_cache.write().remove(source_id);
        self.inner.gdrive_sources.write().remove(source_id);
        let _ = self
            .inner
            .db
            .delete_setting(&gdrive_path_cache_setting_key(source_id));
        let _ = self
            .inner
            .db
            .delete_setting(&gdrive_tree_index_setting_key(source_id));

        // Prune any queued tracks belonging to the deleted source and stop active playback if affected.
        let (stop_active, updated_snap) = {
            let mut q = self.inner.queue.lock();
            let before_len = q.tracks.len();
            let active_track = q.current_index.and_then(|i| q.tracks.get(i)).cloned();
            let active_deleted = active_track
                .as_ref()
                .map(|t| &t.source_id == source_id)
                .unwrap_or(false);

            q.tracks.retain(|t| &t.source_id != source_id);
            let changed = q.tracks.len() != before_len || active_deleted;
            if changed {
                q.current_index = if active_deleted || q.tracks.is_empty() {
                    None
                } else {
                    active_track
                        .as_ref()
                        .and_then(|act| q.tracks.iter().position(|t| t.id == act.id))
                };
                q.played_indices.clear();
                if let Some(idx) = q.current_index {
                    q.played_indices.insert(idx);
                }
                (active_deleted, Some(QueueSnapshot::from(&*q)))
            } else {
                (false, None)
            }
        };

        if stop_active {
            self.inner.clear_active_playback_tracking();
            self.inner.audio.send_command(AudioCommand::Stop);
            let _ = self.inner.app_events_tx.send(AppPlaybackEvent::Playback(
                PlaybackEvent::TrackChanged(None),
            ));
        }
        if let Some(snap) = updated_snap {
            let _ = self.inner.persist_full_session_now(None);
            let _ = self
                .inner
                .app_events_tx
                .send(AppPlaybackEvent::QueueUpdated(snap));
        }

        Ok(())
    }

    // ========================================================================
    // Cloud OAuth2 PKCE, S3 & Token Hydration Hooks
    // ========================================================================

    pub fn start_cloud_oauth(
        &self,
        kind: SourceKind,
        name: String,
        client_id: String,
        redirect_uri: String,
        root_path: Option<String>,
    ) -> Result<PkceStartResult, AppError> {
        let trimmed_cid = client_id.trim();
        if trimmed_cid.is_empty() {
            return Err(AppError::InvalidConfig(
                "client_id must not be empty".to_string(),
            ));
        }
        let trimmed_redirect = redirect_uri.trim();
        if trimmed_redirect.is_empty() {
            return Err(AppError::InvalidConfig(
                "redirect_uri must not be empty".to_string(),
            ));
        }
        let oauth_config = match kind {
            SourceKind::GoogleDrive => {
                source_cloud::OAuthConfig::google_drive(trimmed_cid, trimmed_redirect)
            }
            SourceKind::OneDrive => {
                source_cloud::OAuthConfig::onedrive(trimmed_cid, trimmed_redirect)
            }
            SourceKind::Dropbox => {
                source_cloud::OAuthConfig::dropbox(trimmed_cid, trimmed_redirect)
            }
            other => {
                return Err(AppError::InvalidConfig(format!(
                    "{other:?} does not support OAuth2 PKCE"
                )));
            }
        };

        self.start_cloud_oauth_with_config(kind, name, oauth_config, root_path)
    }

    pub fn start_cloud_oauth_with_config(
        &self,
        kind: SourceKind,
        name: String,
        oauth_config: source_cloud::OAuthConfig,
        root_path: Option<String>,
    ) -> Result<PkceStartResult, AppError> {
        let source_id = SourceId::new();
        let started =
            self.inner
                .cloud_auth
                .start_cloud_pkce(source_id, kind, oauth_config.clone())?;

        self.inner.pending_oauth_meta.lock().insert(
            started.session_id.clone(),
            PendingCloudMeta {
                name,
                root_path,
                oauth_config,
            },
        );

        Ok(PkceStartResult {
            session_id: started.session_id,
            authorize_url: started.authorize_url,
            state: started.state,
        })
    }

    pub async fn complete_cloud_oauth(
        &self,
        session_id: String,
        returned_state: String,
        code: String,
    ) -> Result<SourceRecord, AppError> {
        let meta = self.inner.pending_oauth_meta.lock().remove(&session_id);
        let (source_id, kind, _tokens) = self
            .inner
            .cloud_auth
            .finish_cloud_pkce(&session_id, &returned_state, &code)
            .await?;
        let meta = meta.ok_or_else(|| {
            AppError::NotFound(format!("pending PKCE metadata for session {session_id}"))
        })?;

        let config_json = match kind {
            SourceKind::GoogleDrive => serde_json::to_string(&source_cloud::GoogleDriveConfig {
                client_id: meta.oauth_config.client_id,
                root_folder_id: meta.root_path,
                api_base_url: None,
            }),
            SourceKind::OneDrive => serde_json::to_string(&source_cloud::OneDriveConfig {
                client_id: meta.oauth_config.client_id,
                root_path: meta.root_path,
                api_base_url: None,
            }),
            SourceKind::Dropbox => serde_json::to_string(&source_cloud::DropboxConfig {
                client_id: meta.oauth_config.client_id,
                root_path: meta.root_path,
                api_base_url: None,
                content_base_url: None,
            }),
            other => {
                return Err(AppError::InvalidConfig(format!(
                    "{other:?} does not support OAuth2 PKCE"
                )));
            }
        }
        .map_err(|e| AppError::InvalidConfig(e.to_string()))?;

        let record = SourceRecord {
            id: source_id,
            kind,
            name: meta.name,
            config_json,
            created_at: Utc::now(),
            last_synced_at: None,
        };
        self.inner.db.upsert_source(&record)?;
        Ok(record)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn add_s3_source(
        &self,
        name: String,
        endpoint: String,
        region: String,
        bucket: String,
        prefix: Option<String>,
        access_key_id: String,
        secret_access_key: String,
        path_style: bool,
    ) -> Result<SourceRecord, AppError> {
        if endpoint.trim().is_empty()
            || bucket.trim().is_empty()
            || access_key_id.trim().is_empty()
            || secret_access_key.trim().is_empty()
        {
            return Err(AppError::InvalidConfig(
                "S3 endpoint, bucket, access_key_id, and secret_access_key are required"
                    .to_string(),
            ));
        }

        let id = SourceId::new();
        let s3_cfg = source_cloud::S3Config {
            endpoint,
            region,
            bucket,
            prefix,
            access_key_id,
            path_style,
        };
        // Validate S3Config without performing network I/O.
        let _ = source_cloud::S3Source::new(
            id.clone(),
            s3_cfg.clone(),
            self.inner.token_provider.clone(),
        )?;

        let cfg =
            serde_json::to_string(&s3_cfg).map_err(|e| AppError::InvalidConfig(e.to_string()))?;

        let record = SourceRecord {
            id: id.clone(),
            kind: SourceKind::S3,
            name,
            config_json: cfg,
            created_at: Utc::now(),
            last_synced_at: None,
        };
        self.inner.db.upsert_source(&record)?;
        self.inner
            .token_provider
            .set_s3_secret(id, secret_access_key);

        Ok(record)
    }

    pub fn hydrate_source_tokens(&self, entries: Vec<TokenHydrationEntry>) -> Result<(), AppError> {
        for entry in entries {
            self.inner
                .token_provider
                .hydrate_source_tokens_json(SourceId(entry.source_id), &entry.token_json)?;
        }
        Ok(())
    }

    pub fn export_source_tokens(&self) -> Result<Vec<TokenHydrationEntry>, AppError> {
        export_source_tokens_with(&self.inner.db, &self.inner.token_provider)
    }

    pub fn save_token_vault(&self, payload: &str) -> Result<(), AppError> {
        secure_store::write_vault(&self.inner.data_dir, payload).map_err(AppError::SecureStore)
    }

    pub fn load_token_vault(&self) -> Result<Option<String>, AppError> {
        secure_store::read_vault(&self.inner.data_dir).map_err(AppError::SecureStore)
    }

    // ========================================================================
    // YouTube Feature Hooks
    // ========================================================================

    pub fn is_youtube_enabled(&self) -> bool {
        cfg!(feature = "youtube-source")
    }

    pub async fn import_youtube_playlist(
        &self,
        url_or_id: String,
        name: Option<String>,
    ) -> Result<Playlist, AppError> {
        #[cfg(not(feature = "youtube-source"))]
        {
            let _ = (url_or_id, name);
            Err(AppError::InvalidConfig(
                "youtube-source feature is disabled".to_string(),
            ))
        }
        #[cfg(feature = "youtube-source")]
        {
            self.import_youtube_playlist_with_config(
                source_youtube::YouTubeConfig::default(),
                url_or_id,
                name,
            )
            .await
        }
    }

    #[cfg(feature = "youtube-source")]
    pub async fn import_youtube_playlist_with_config(
        &self,
        config: source_youtube::YouTubeConfig,
        url_or_id: String,
        name: Option<String>,
    ) -> Result<Playlist, AppError> {
        let playlist_id = source_youtube::YouTubeSource::parse_playlist_id(&url_or_id)?;
        let source_id = self
            .find_existing_youtube_source_id(&playlist_id, &url_or_id)?
            .unwrap_or_else(SourceId::new);
        let yt_source = source_youtube::YouTubeSource::new(source_id, config)?;
        let (_source_record, playlist, _tracks) =
            youtube::import_youtube_playlist(&self.inner.db, &yt_source, name, &url_or_id).await?;
        Ok(playlist)
    }

    #[cfg(feature = "youtube-source")]
    fn find_existing_youtube_source_id(
        &self,
        playlist_id: &str,
        url_or_id: &str,
    ) -> Result<Option<SourceId>, AppError> {
        let yt_sources: Vec<SourceRecord> = self
            .inner
            .db
            .list_sources()?
            .into_iter()
            .filter(|s| s.kind == SourceKind::YouTube)
            .collect();
        if yt_sources.is_empty() {
            return Ok(None);
        }

        for src in &yt_sources {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&src.config_json) {
                let matches_pid = val
                    .get("playlist_id")
                    .and_then(|v| v.as_str())
                    .map(|p| p == playlist_id)
                    .unwrap_or(false);
                let matches_url = val
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(|u| {
                        u == url_or_id
                            || source_youtube::YouTubeSource::parse_playlist_id(u)
                                .map(|id| id == playlist_id)
                                .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if matches_pid || matches_url {
                    return Ok(Some(src.id.clone()));
                }
            }
        }

        let playlists = self.inner.db.list_playlists()?;
        for pl in playlists {
            if pl.external_id.as_deref() == Some(playlist_id) {
                if let Some(sid) = pl.source_id {
                    if yt_sources.iter().any(|s| s.id == sid) {
                        return Ok(Some(sid));
                    }
                }
            }
        }

        Ok(None)
    }

    // ========================================================================
    // Library Scan, Query & Playlists
    // ========================================================================

    pub async fn scan_source(
        &self,
        source_id: &SourceId,
        progress_tx: Option<mpsc::Sender<ScanProgress>>,
    ) -> Result<ScanProgress, AppError> {
        let record = self
            .inner
            .db
            .get_source(source_id)?
            .ok_or_else(|| AppError::NotFound(format!("source {source_id}")))?;

        if record.kind != SourceKind::Local
            && !self.inner.network_policy.allows_remote_metadata_scan()
        {
            let state = self.inner.network_policy.network_state();
            return Err(AppError::Source(SourceError::Network(format!(
                "remote metadata scan blocked by network policy (wifi_only_metadata_scan enabled while {state:?})"
            ))));
        }

        #[cfg(feature = "youtube-source")]
        if record.kind == SourceKind::YouTube {
            let cfg: source_youtube::YouTubeConfig =
                serde_json::from_str(&record.config_json).unwrap_or_default();
            let yt_source = source_youtube::YouTubeSource::new(record.id.clone(), cfg)?;
            let playlists: Vec<Playlist> = self
                .inner
                .db
                .list_playlists()?
                .into_iter()
                .filter(|p| p.source_id.as_ref() == Some(&record.id))
                .collect();

            let mut progress = ScanProgress {
                source_id: record.id.clone(),
                scanned_files: 0,
                updated_tracks: 0,
                skipped_files: 0,
                failed_files: 0,
                current_path: None,
                is_done: false,
            };

            for pl in playlists {
                if let Some(ext_id) = pl.external_id.as_deref() {
                    progress.current_path = Some(pl.name.clone());
                    if let Some(ref tx) = progress_tx {
                        let _ = tx.send(progress.clone()).await;
                    }
                    let (_src, _pl, tracks) = youtube::import_youtube_playlist(
                        &self.inner.db,
                        &yt_source,
                        Some(pl.name),
                        ext_id,
                    )
                    .await?;
                    progress.scanned_files += tracks.len() as u64;
                    progress.updated_tracks += tracks.len() as u64;
                }
            }

            progress.is_done = true;
            if let Some(ref tx) = progress_tx {
                let _ = tx.send(progress.clone()).await;
            }
            return Ok(progress);
        }

        let source = self.inner.build_fs_source(&record)?;
        let _gdrive_batch_guard = if record.kind == SourceKind::GoogleDrive {
            self.inner
                .gdrive_sources
                .read()
                .get(&record.id)
                .map(|g| g.begin_path_cache_batch())
        } else {
            None
        };
        let progress = self
            .inner
            .scanner
            .scan_source(Arc::clone(&source), "/", progress_tx)
            .await?;

        // If legacy (`rg_scanned = 0`) tracks were deferred from the interactive scan,
        // schedule a single deduplicated low-priority background backfill worker.
        if !self
            .inner
            .db
            .list_tracks_pending_rg_scan(&record.id, 1)?
            .is_empty()
        {
            self.inner
                .spawn_background_rg_backfill(record.id.clone(), record.kind, source);
        }

        Ok(progress)
    }

    pub fn list_tracks(&self, limit: u32, offset: u32) -> Result<Vec<Track>, AppError> {
        Ok(self.inner.db.list_tracks(limit, offset)?)
    }

    pub fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<Track>, AppError> {
        Ok(self.inner.db.search_tracks(query, limit)?)
    }

    pub fn list_playlists(&self) -> Result<Vec<Playlist>, AppError> {
        Ok(self.inner.db.list_playlists()?)
    }

    pub fn create_playlist(
        &self,
        name: String,
        description: Option<String>,
    ) -> Result<Playlist, AppError> {
        if name.trim().is_empty() {
            return Err(AppError::InvalidConfig(
                "playlist name must not be empty".to_string(),
            ));
        }
        let now = Utc::now();
        let playlist = Playlist {
            id: PlaylistId::new(),
            name: name.trim().to_string(),
            description,
            source_id: None,
            external_id: None,
            artwork_hash: None,
            created_at: now,
            updated_at: now,
        };
        self.inner.db.upsert_playlist(&playlist)?;
        Ok(playlist)
    }

    pub fn delete_playlist(&self, playlist_id: &PlaylistId) -> Result<(), AppError> {
        Ok(self.inner.db.delete_playlist(playlist_id)?)
    }

    pub fn update_playlist(
        &self,
        playlist_id: &PlaylistId,
        name: String,
        description: Option<String>,
    ) -> Result<Playlist, AppError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(AppError::InvalidConfig(
                "playlist name cannot be empty".into(),
            ));
        }
        let cleaned_desc = description.and_then(|d| {
            let t = d.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        });
        self.inner
            .db
            .update_playlist(playlist_id, trimmed, cleaned_desc.as_deref())?
            .ok_or_else(|| AppError::NotFound(format!("playlist {}", playlist_id.0)))
    }

    pub fn list_playlist_tracks(&self, playlist_id: &PlaylistId) -> Result<Vec<Track>, AppError> {
        Ok(self.inner.db.list_playlist_tracks(playlist_id)?)
    }

    pub fn add_track_to_playlist(
        &self,
        playlist_id: &PlaylistId,
        track_id: &TrackId,
    ) -> Result<(), AppError> {
        Ok(self.inner.db.add_track_to_playlist(playlist_id, track_id)?)
    }

    pub fn add_tracks_to_playlist(
        &self,
        playlist_id: &PlaylistId,
        track_ids: &[TrackId],
    ) -> Result<usize, AppError> {
        Ok(self
            .inner
            .db
            .add_tracks_to_playlist(playlist_id, track_ids)?)
    }

    pub fn remove_track_from_playlist(
        &self,
        playlist_id: &PlaylistId,
        position: i64,
    ) -> Result<(), AppError> {
        Ok(self
            .inner
            .db
            .remove_track_from_playlist(playlist_id, position)?)
    }

    pub fn remove_tracks_from_playlist(
        &self,
        playlist_id: &PlaylistId,
        positions: &[i64],
    ) -> Result<usize, AppError> {
        Ok(self
            .inner
            .db
            .remove_tracks_from_playlist(playlist_id, positions)?)
    }

    pub fn reorder_playlist_tracks(
        &self,
        playlist_id: &PlaylistId,
        track_ids: &[TrackId],
    ) -> Result<(), AppError> {
        Ok(self
            .inner
            .db
            .replace_playlist_tracks(playlist_id, track_ids)?)
    }

    pub fn artwork_file_path(&self, artwork_hash: &str) -> Option<PathBuf> {
        let p = self.inner.db.artwork_path(artwork_hash);
        if p.exists() {
            Some(p)
        } else {
            None
        }
    }

    // ========================================================================
    // Playback & Single-Owner Queue Control (Scheme A)
    // ========================================================================

    pub async fn open_track_reader(
        &self,
        track_id: &TrackId,
    ) -> Result<(CachedStreamReader, Track), AppError> {
        self.inner.open_track_reader(track_id).await
    }

    pub async fn play_track(&self, track_id: &TrackId) -> Result<(), AppError> {
        self.inner.play_track_internal(track_id, true, None).await
    }

    pub async fn play_track_from_position(
        &self,
        track_id: &TrackId,
        start_position_ms: u64,
    ) -> Result<(), AppError> {
        self.inner
            .play_track_internal(track_id, true, Some(start_position_ms))
            .await
    }

    pub fn send_audio_command(&self, cmd: AudioCommand) {
        let should_persist = match &cmd {
            AudioCommand::Pause => true,
            AudioCommand::Stop => {
                self.inner.clear_active_playback_tracking();
                true
            }
            AudioCommand::SeekMs(ms) => {
                self.inner.last_position_ms.store(*ms, Ordering::Relaxed);
                self.inner.restored_position_ms.store(0, Ordering::Relaxed);
                true
            }
            _ => false,
        };
        self.inner.audio.send_command(cmd);
        if should_persist {
            let _ = self.inner.persist_position_only(None);
        }
    }

    // ========================================================================
    // Phase 3A Audio DSP & Preset Controls
    // ========================================================================

    pub fn set_replay_gain_config(&self, config: ReplayGainConfig) -> Result<(), AppError> {
        self.inner.audio.set_replay_gain_config(config.clone());
        let json =
            serde_json::to_string(&config).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_RG_CONFIG, &json)?;
        Ok(())
    }

    pub fn set_equalizer_config(&self, config: EqualizerConfig) -> Result<(), AppError> {
        let sanitized = config.sanitized();
        self.inner.audio.set_equalizer_config(sanitized.clone());
        let json = serde_json::to_string(&sanitized)
            .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_EQ_CONFIG, &json)?;

        let matched = self
            .inner
            .all_eq_presets()
            .into_iter()
            .find(|p| {
                (p.preamp_db - sanitized.preamp_db).abs() < 1e-3
                    && p.bands_db
                        .iter()
                        .zip(sanitized.bands_db.iter())
                        .all(|(a, b)| (a - b).abs() < 1e-3)
            })
            .map(|p| p.id);
        match matched {
            Some(id) => {
                let json_id = serde_json::to_string(&id)
                    .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
                self.inner.db.set_setting(SETTING_ACTIVE_PRESET, &json_id)?;
            }
            None => {
                self.inner.db.delete_setting(SETTING_ACTIVE_PRESET)?;
            }
        }
        Ok(())
    }

    pub fn set_playback_speed(&self, speed: f32) -> Result<f32, AppError> {
        let clamped = clamp_speed(speed);
        self.inner.audio.set_playback_speed(clamped);
        if !self.inner.speed_per_track.load(Ordering::Relaxed) {
            let json = serde_json::to_string(&clamped)
                .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
            self.inner.db.set_setting(SETTING_SPEED, &json)?;
        }
        let _ = self.inner.persist_position_only(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::SpeedChanged(clamped));
        Ok(clamped)
    }

    pub fn set_playback_speed_scope(&self, per_track: bool) -> Result<(), AppError> {
        self.inner
            .speed_per_track
            .store(per_track, Ordering::Relaxed);
        let json = serde_json::to_string(&per_track)
            .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_SPEED_PER_TRACK, &json)?;
        if !per_track {
            let cur_speed = clamp_speed(self.inner.audio.get_dsp_config().speed);
            let speed_json = serde_json::to_string(&cur_speed)
                .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
            self.inner.db.set_setting(SETTING_SPEED, &speed_json)?;
        }
        Ok(())
    }

    pub fn set_audio_dsp_options(&self, options: AudioDspOptions) -> Result<(), AppError> {
        self.inner.audio.set_audio_dsp_options(options.clone());
        let json =
            serde_json::to_string(&options).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_DSP_OPTIONS, &json)?;
        Ok(())
    }

    pub fn get_audio_dsp_snapshot(&self) -> Result<AudioDspSnapshot, AppError> {
        let cfg = self.inner.audio.get_dsp_config();
        let active_preset_id = self
            .inner
            .db
            .get_setting(SETTING_ACTIVE_PRESET)?
            .and_then(|s| serde_json::from_str::<String>(&s).ok());
        Ok(AudioDspSnapshot {
            replay_gain: cfg.replay_gain,
            equalizer: cfg.equalizer,
            speed: cfg.speed,
            speed_per_track: self.inner.speed_per_track.load(Ordering::Relaxed),
            options: cfg.options,
            active_preset_id,
            presets: self.inner.all_eq_presets(),
        })
    }

    pub fn save_custom_eq_preset(
        &self,
        id: String,
        name: String,
        preamp_db: f32,
        bands_db: Vec<f32>,
    ) -> Result<Vec<EqPreset>, AppError> {
        let clean_id = id.trim();
        let clean_name = name.trim();
        if clean_id.is_empty() || clean_name.is_empty() {
            return Err(AppError::InvalidConfig(
                "preset id and name must not be empty".into(),
            ));
        }
        if builtin_eq_presets().iter().any(|p| p.id == clean_id) {
            return Err(AppError::InvalidConfig(format!(
                "cannot overwrite built-in EQ preset '{clean_id}'"
            )));
        }
        let mut bands = [0.0f32; EQ_BAND_COUNT];
        for (i, &val) in bands_db.iter().take(EQ_BAND_COUNT).enumerate() {
            bands[i] = if val.is_finite() {
                val.clamp(EQ_MIN_DB, EQ_MAX_DB)
            } else {
                0.0
            };
        }
        let preamp = if preamp_db.is_finite() {
            preamp_db.clamp(EQ_MIN_DB, EQ_MAX_DB)
        } else {
            0.0
        };

        let mut custom = self.inner.load_custom_presets();
        let preset = EqPreset {
            id: clean_id.to_string(),
            name: clean_name.to_string(),
            preamp_db: preamp,
            bands_db: bands,
            is_builtin: false,
        };
        if let Some(existing) = custom.iter_mut().find(|p| p.id == clean_id) {
            *existing = preset;
        } else {
            custom.push(preset);
        }
        let json =
            serde_json::to_string(&custom).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_CUSTOM_PRESETS, &json)?;
        Ok(self.inner.all_eq_presets())
    }

    pub fn delete_custom_eq_preset(&self, id: &str) -> Result<Vec<EqPreset>, AppError> {
        if builtin_eq_presets().iter().any(|p| p.id == id) {
            return Err(AppError::InvalidConfig(format!(
                "cannot delete built-in EQ preset '{id}'"
            )));
        }
        let mut custom = self.inner.load_custom_presets();
        custom.retain(|p| p.id != id);
        let json =
            serde_json::to_string(&custom).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_CUSTOM_PRESETS, &json)?;
        if let Ok(Some(raw)) = self.inner.db.get_setting(SETTING_ACTIVE_PRESET) {
            if serde_json::from_str::<String>(&raw).ok().as_deref() == Some(id) {
                let _ = self.inner.db.delete_setting(SETTING_ACTIVE_PRESET);
            }
        }
        Ok(self.inner.all_eq_presets())
    }

    pub fn select_eq_preset(&self, preset_id: &str) -> Result<AudioDspSnapshot, AppError> {
        let preset = self
            .inner
            .all_eq_presets()
            .into_iter()
            .find(|p| p.id == preset_id)
            .ok_or_else(|| AppError::NotFound(format!("EQ preset '{preset_id}'")))?;
        let current_eq = self.inner.audio.get_dsp_config().equalizer;
        let next_eq = EqualizerConfig {
            enabled: true,
            preamp_db: preset.preamp_db,
            bands_db: preset.bands_db,
            balance: current_eq.balance,
        };
        self.inner.audio.set_equalizer_config(next_eq.clone());
        let eq_json =
            serde_json::to_string(&next_eq).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_EQ_CONFIG, &eq_json)?;
        let id_json = serde_json::to_string(&preset.id)
            .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner.db.set_setting(SETTING_ACTIVE_PRESET, &id_json)?;
        self.get_audio_dsp_snapshot()
    }

    // ========================================================================
    // Phase 3A Queue Operations & Playback Context Memory
    // ========================================================================

    pub fn set_queue(
        &self,
        track_ids: &[TrackId],
        start_index: Option<usize>,
    ) -> Result<QueueSnapshot, AppError> {
        let mut tracks = Vec::with_capacity(track_ids.len());
        for tid in track_ids {
            let track = self
                .inner
                .db
                .get_track(tid)?
                .ok_or_else(|| AppError::NotFound(format!("track {tid}")))?;
            tracks.push(track);
        }

        let snap = {
            let mut q = self.inner.queue.lock();
            q.tracks = tracks;
            q.current_index = if q.tracks.is_empty() {
                None
            } else {
                start_index.map(|i| i.min(q.tracks.len() - 1))
            };
            q.played_indices.clear();
            if let Some(idx) = q.current_index {
                q.played_indices.insert(idx);
            }
            QueueSnapshot::from(&*q)
        };
        let _ = self.inner.persist_full_session_now(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        Ok(snap)
    }

    pub fn play_next(&self, track_id: &TrackId) -> Result<QueueSnapshot, AppError> {
        let track = self
            .inner
            .db
            .get_track(track_id)?
            .ok_or_else(|| AppError::NotFound(format!("track {track_id}")))?;
        let snap = {
            let mut q = self.inner.queue.lock();
            let insert_idx = q
                .current_index
                .map(|i| (i + 1).min(q.tracks.len()))
                .unwrap_or(0);
            let shifted: HashSet<usize> = q
                .played_indices
                .iter()
                .map(|&idx| if idx >= insert_idx { idx + 1 } else { idx })
                .collect();
            q.played_indices = shifted;
            q.tracks.insert(insert_idx, track);
            if q.current_index.is_none() && q.tracks.len() == 1 {
                q.current_index = Some(0);
            }
            QueueSnapshot::from(&*q)
        };
        let _ = self.inner.persist_full_session_now(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        Ok(snap)
    }

    pub fn enqueue_tracks(&self, track_ids: &[TrackId]) -> Result<QueueSnapshot, AppError> {
        let mut to_add = Vec::with_capacity(track_ids.len());
        for tid in track_ids {
            let track = self
                .inner
                .db
                .get_track(tid)?
                .ok_or_else(|| AppError::NotFound(format!("track {tid}")))?;
            to_add.push(track);
        }
        let snap = {
            let mut q = self.inner.queue.lock();
            let was_empty = q.tracks.is_empty();
            q.tracks.extend(to_add);
            if was_empty && !q.tracks.is_empty() {
                q.current_index = Some(0);
            }
            QueueSnapshot::from(&*q)
        };
        let _ = self.inner.persist_full_session_now(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        Ok(snap)
    }

    pub async fn remove_queue_item(&self, index: usize) -> Result<QueueSnapshot, AppError> {
        let was_active_playback = matches!(
            *self.inner.playback_state.lock(),
            PlaybackState::Playing | PlaybackState::Buffering
        );
        let (removed_current, replacement_id, snap) = {
            let mut q = self.inner.queue.lock();
            if index >= q.tracks.len() {
                return Ok(QueueSnapshot::from(&*q));
            }
            let old_cur = q.current_index;
            let removed_current = old_cur == Some(index);
            q.tracks.remove(index);
            if q.tracks.is_empty() {
                q.current_index = None;
                q.context = None;
                q.played_indices.clear();
                (true, None, QueueSnapshot::from(&*q))
            } else if removed_current {
                let next_idx = index.min(q.tracks.len() - 1);
                q.current_index = Some(next_idx);
                q.played_indices.clear();
                q.played_indices.insert(next_idx);
                (
                    true,
                    Some(q.tracks[next_idx].id.clone()),
                    QueueSnapshot::from(&*q),
                )
            } else {
                if let Some(cur) = old_cur {
                    if index < cur {
                        q.current_index = Some(cur - 1);
                    } else if cur >= q.tracks.len() {
                        q.current_index = Some(q.tracks.len() - 1);
                    }
                }
                let shifted: HashSet<usize> = q
                    .played_indices
                    .iter()
                    .filter(|&&i| i != index)
                    .map(|&i| if i > index { i - 1 } else { i })
                    .collect();
                q.played_indices = shifted;
                (false, None, QueueSnapshot::from(&*q))
            }
        };

        if removed_current {
            if let Some(next_id) = replacement_id {
                if was_active_playback {
                    self.inner
                        .play_track_internal(&next_id, false, None)
                        .await?;
                } else {
                    self.inner.clear_active_playback_tracking();
                    self.inner.audio.send_command(AudioCommand::Stop);
                    self.inner.last_position_ms.store(0, Ordering::Relaxed);
                }
            } else {
                self.inner.clear_active_playback_tracking();
                self.inner.audio.send_command(AudioCommand::Stop);
                self.inner.last_position_ms.store(0, Ordering::Relaxed);
                let _ = self.inner.app_events_tx.send(AppPlaybackEvent::Playback(
                    PlaybackEvent::TrackChanged(None),
                ));
            }
        }

        let _ = self.inner.persist_full_session_now(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        Ok(snap)
    }

    pub fn clear_queue(&self) -> Result<QueueSnapshot, AppError> {
        let snap = {
            let mut q = self.inner.queue.lock();
            q.tracks.clear();
            q.current_index = None;
            q.context = None;
            q.played_indices.clear();
            QueueSnapshot::from(&*q)
        };
        self.inner.clear_active_playback_tracking();
        self.inner.audio.send_command(AudioCommand::Stop);
        self.inner.last_position_ms.store(0, Ordering::Relaxed);
        self.inner.restored_position_ms.store(0, Ordering::Relaxed);
        let _ = self.inner.persist_full_session_now(Some(0));
        let _ =
            self.inner
                .app_events_tx
                .send(AppPlaybackEvent::Playback(PlaybackEvent::TrackChanged(
                    None,
                )));
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        Ok(snap)
    }

    pub fn set_playback_context(
        &self,
        context: Option<PlaybackContext>,
    ) -> Result<QueueSnapshot, AppError> {
        let snap = {
            let mut q = self.inner.queue.lock();
            q.context = context;
            QueueSnapshot::from(&*q)
        };
        let _ = self.inner.persist_full_session_now(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        Ok(snap)
    }

    pub fn restore_playback_session(&self) -> Result<Option<RestoredPlaybackSession>, AppError> {
        self.inner.hydrate_playback_session()
    }

    pub fn persist_playback_session(&self, position_ms: Option<u64>) -> Result<(), AppError> {
        self.inner.persist_position_only(position_ms)
    }

    pub fn set_playback_mode(&self, shuffle: bool, repeat_mode: RepeatMode) -> QueueSnapshot {
        let snap = {
            let mut q = self.inner.queue.lock();
            q.shuffle = shuffle;
            q.repeat_mode = repeat_mode;
            q.played_indices.clear();
            if let Some(idx) = q.current_index {
                q.played_indices.insert(idx);
            }
            QueueSnapshot::from(&*q)
        };
        let _ = self.inner.persist_full_session_now(None);
        let _ = self
            .inner
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap.clone()));
        snap
    }

    pub fn get_queue_snapshot(&self) -> QueueSnapshot {
        let q = self.inner.queue.lock();
        QueueSnapshot::from(&*q)
    }

    pub async fn next_track(&self) -> Result<Option<Track>, AppError> {
        let next = self.inner.step_queue_next();
        match next {
            Some(track) => {
                self.inner
                    .play_track_internal(&track.id, false, None)
                    .await?;
                Ok(Some(track))
            }
            None => Ok(None),
        }
    }

    pub async fn previous_track(&self) -> Result<Option<Track>, AppError> {
        let prev = self.inner.step_queue_previous();
        match prev {
            Some(track) => {
                self.inner
                    .play_track_internal(&track.id, false, None)
                    .await?;
                Ok(Some(track))
            }
            None => Ok(None),
        }
    }
}

impl OpenMusicAppInner {
    fn as_app(self: &Arc<Self>) -> OpenMusicApp {
        OpenMusicApp {
            inner: Arc::clone(self),
        }
    }

    fn clear_active_playback_tracking(&self) {
        *self.active_track_id.lock() = None;
        #[cfg(feature = "youtube-source")]
        {
            *self.active_youtube.lock() = None;
        }
    }

    pub(crate) fn hydrate_dsp_settings(&self) {
        if let Ok(Some(raw)) = self.db.get_setting(SETTING_RG_CONFIG) {
            if let Ok(rg) = serde_json::from_str::<ReplayGainConfig>(&raw) {
                self.audio.set_replay_gain_config(rg);
            }
        }
        if let Ok(Some(raw)) = self.db.get_setting(SETTING_EQ_CONFIG) {
            if let Ok(eq) = serde_json::from_str::<EqualizerConfig>(&raw) {
                self.audio.set_equalizer_config(eq);
            }
        }
        if let Ok(Some(raw)) = self.db.get_setting(SETTING_SPEED_PER_TRACK) {
            if let Ok(per_track) = serde_json::from_str::<bool>(&raw) {
                self.speed_per_track.store(per_track, Ordering::Relaxed);
            }
        }
        if !self.speed_per_track.load(Ordering::Relaxed) {
            if let Ok(Some(raw)) = self.db.get_setting(SETTING_SPEED) {
                if let Ok(speed) = serde_json::from_str::<f32>(&raw) {
                    self.audio.set_playback_speed(speed);
                }
            }
        }
        if let Ok(Some(raw)) = self.db.get_setting(SETTING_DSP_OPTIONS) {
            if let Ok(opts) = serde_json::from_str::<AudioDspOptions>(&raw) {
                self.audio.set_audio_dsp_options(opts);
            }
        }
    }

    pub(crate) fn hydrate_network_policy(&self) {
        if let Ok(Some(raw)) = self
            .db
            .get_setting(network_policy::SETTING_STREAMING_POLICY)
        {
            if let Ok(policy) = serde_json::from_str::<StreamingQualityPolicy>(&raw) {
                self.network_policy.set_policy(policy);
            }
        }
    }

    pub(crate) fn hydrate_cache_quota_setting(&self) {
        if let Ok(Some(raw)) = self.db.get_setting(cache_ops::SETTING_CACHE_QUOTA_BYTES) {
            if let Ok(bytes) = serde_json::from_str::<u64>(&raw) {
                let clamped = bytes.max(cache_ops::MIN_CACHE_QUOTA_BYTES);
                self.cache_quota_bytes.store(clamped, Ordering::Relaxed);
            }
        }
    }

    fn load_custom_presets(&self) -> Vec<EqPreset> {
        self.db
            .get_setting(SETTING_CUSTOM_PRESETS)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Vec<EqPreset>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|mut p| {
                p.is_builtin = false;
                p
            })
            .collect()
    }

    fn all_eq_presets(&self) -> Vec<EqPreset> {
        let mut out = builtin_eq_presets();
        out.extend(self.load_custom_presets());
        out
    }

    fn hydrate_playback_session(&self) -> Result<Option<RestoredPlaybackSession>, AppError> {
        let stored_queue = self.db.load_playback_queue()?;
        let stored_session = self.db.load_playback_session()?;

        if stored_queue.is_empty() && stored_session.is_none() {
            return Ok(None);
        }

        let (shuffle, repeat_mode, context, position_ms, speed, preferred_idx, preferred_tid) =
            match stored_session {
                Some(s) => {
                    let ctx = match (s.context_type, s.context_id, s.context_label) {
                        (Some(t), Some(id), Some(label))
                            if !t.trim().is_empty() && !id.trim().is_empty() =>
                        {
                            Some(PlaybackContext {
                                context_type: t,
                                context_id: id,
                                context_label: label,
                            })
                        }
                        _ => None,
                    };
                    (
                        s.shuffle,
                        RepeatMode::parse(&s.repeat_mode),
                        ctx,
                        s.position_ms,
                        clamp_speed(s.speed),
                        s.current_index,
                        s.current_track_id,
                    )
                }
                None => (false, RepeatMode::Off, None, 0, 1.0, None, None),
            };

        if !self.speed_per_track.load(Ordering::Relaxed)
            && self.db.get_setting(SETTING_SPEED)?.is_none()
        {
            self.audio.set_playback_speed(speed);
        }

        let mut position_ms = position_ms;
        let effective_idx = if stored_queue.is_empty() {
            None
        } else if let Some(idx) = preferred_idx {
            let matches_tid = preferred_tid
                .as_ref()
                .map(|tid| stored_queue.get(idx).map(|t| &t.id) == Some(tid))
                .unwrap_or(true);
            if idx < stored_queue.len() && matches_tid {
                Some(idx)
            } else if let Some(ref tid) = preferred_tid {
                if let Some(found) = stored_queue.iter().position(|t| &t.id == tid) {
                    Some(found)
                } else {
                    position_ms = 0;
                    Some(0)
                }
            } else {
                position_ms = 0;
                Some(0)
            }
        } else if let Some(ref tid) = preferred_tid {
            if let Some(found) = stored_queue.iter().position(|t| &t.id == tid) {
                Some(found)
            } else {
                position_ms = 0;
                Some(0)
            }
        } else {
            Some(0)
        };

        let current_track = effective_idx
            .and_then(|i| stored_queue.get(i).cloned())
            .or_else(|| {
                preferred_tid
                    .as_ref()
                    .and_then(|tid| self.db.get_track(tid).ok().flatten())
            });

        let snap = {
            let mut q = self.queue.lock();
            q.tracks = stored_queue;
            q.current_index = effective_idx;
            q.shuffle = shuffle;
            q.repeat_mode = repeat_mode;
            q.context = context.clone();
            q.played_indices.clear();
            if let Some(i) = effective_idx {
                q.played_indices.insert(i);
            }
            QueueSnapshot::from(&*q)
        };

        self.last_position_ms.store(position_ms, Ordering::Relaxed);
        self.restored_position_ms
            .store(position_ms, Ordering::Relaxed);

        if snap.tracks.is_empty() && current_track.is_none() {
            return Ok(None);
        }

        Ok(Some(RestoredPlaybackSession {
            queue: snap,
            current_track,
            position_ms,
            speed: self.audio.get_dsp_config().speed,
            context,
        }))
    }

    fn persist_full_session_now(&self, position_override_ms: Option<u64>) -> Result<(), AppError> {
        if let Some(pos) = position_override_ms {
            self.last_position_ms.store(pos, Ordering::Relaxed);
        }
        let pos_ms = self.last_position_ms.load(Ordering::Relaxed);
        let speed = self.audio.get_dsp_config().speed;

        let (track_ids, current_track_id, current_index, shuffle, repeat_mode, context) = {
            let q = self.queue.lock();
            let ids: Vec<TrackId> = q.tracks.iter().map(|t| t.id.clone()).collect();
            let cur_tid = q
                .current_index
                .and_then(|i| q.tracks.get(i).map(|t| t.id.clone()));
            (
                ids,
                cur_tid,
                q.current_index,
                q.shuffle,
                q.repeat_mode.as_str().to_string(),
                q.context.clone(),
            )
        };

        let session = StoredPlaybackSession {
            current_track_id,
            current_index,
            position_ms: pos_ms,
            shuffle,
            repeat_mode,
            speed,
            context_type: context.as_ref().map(|c| c.context_type.clone()),
            context_id: context.as_ref().map(|c| c.context_id.clone()),
            context_label: context.as_ref().map(|c| c.context_label.clone()),
            updated_at: Utc::now(),
        };
        self.db.save_playback_state_atomic(&track_ids, &session)?;
        *self.last_session_persist.lock() = Instant::now();
        Ok(())
    }

    fn persist_position_only(&self, position_override_ms: Option<u64>) -> Result<(), AppError> {
        if let Some(pos) = position_override_ms {
            self.last_position_ms.store(pos, Ordering::Relaxed);
        }
        let pos_ms = self.last_position_ms.load(Ordering::Relaxed);
        let speed = self.audio.get_dsp_config().speed;
        let updated = self.db.update_playback_position(pos_ms, Some(speed))?;
        if !updated {
            return self.persist_full_session_now(Some(pos_ms));
        }
        *self.last_session_persist.lock() = Instant::now();
        Ok(())
    }

    fn ensure_auto_advance_started(self: &Arc<Self>, handle: &Handle) {
        if self
            .auto_advance_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let weak: Weak<Self> = Arc::downgrade(self);
            let mut rx = self.audio.subscribe();
            handle.spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(event) => {
                            let Some(inner) = weak.upgrade() else {
                                break;
                            };
                            let finished_id = match &event {
                                PlaybackEvent::TrackFinished(tid) => Some(tid.clone()),
                                PlaybackEvent::PositionUpdated { position_ms, .. } => {
                                    inner
                                        .last_position_ms
                                        .store(*position_ms, Ordering::Relaxed);
                                    let due = inner.last_session_persist.lock().elapsed()
                                        >= SESSION_PERSIST_DEBOUNCE;
                                    if due {
                                        let _ = inner.persist_position_only(Some(*position_ms));
                                    }
                                    None
                                }
                                PlaybackEvent::StateChanged(state) => {
                                    *inner.playback_state.lock() = *state;
                                    if matches!(state, PlaybackState::Stopped) {
                                        inner.clear_active_playback_tracking();
                                    }
                                    if matches!(
                                        state,
                                        PlaybackState::Paused | PlaybackState::Stopped
                                    ) {
                                        let _ = inner.persist_position_only(None);
                                    }
                                    None
                                }
                                _ => None,
                            };
                            let _ = inner.app_events_tx.send(AppPlaybackEvent::Playback(event));

                            if let Some(tid) = finished_id {
                                if let Some(next_id) = inner.advance_on_track_finished(&tid) {
                                    if let Err(err) =
                                        inner.play_track_internal(&next_id, false, None).await
                                    {
                                        let _ = inner.app_events_tx.send(
                                            AppPlaybackEvent::Playback(PlaybackEvent::Error(
                                                format!("auto-advance failed: {err}"),
                                            )),
                                        );
                                    }
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!("app playback listener lagged by {n} events");
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
    }

    fn build_fs_source(
        &self,
        record: &SourceRecord,
    ) -> Result<Arc<dyn FileSystemSource>, AppError> {
        // Reuse cached long-lived source (keeps HTTP/2 TLS pool & Google Drive path_cache warm)
        if record.kind != SourceKind::YouTube {
            if let Some((cached_cfg, cached_src)) = self.source_cache.read().get(&record.id) {
                if cached_cfg == &record.config_json {
                    return Ok(Arc::clone(cached_src));
                }
            }
        }

        let built: Arc<dyn FileSystemSource> = match record.kind {
            SourceKind::Local => {
                let cfg: LocalConfig = serde_json::from_str(&record.config_json)
                    .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
                Arc::new(LocalSource::new(record.id.clone(), cfg.root_path))
            }
            SourceKind::WebDav => {
                let cfg: WebDavConfig = serde_json::from_str(&record.config_json)
                    .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
                Arc::new(WebDavSource::new(record.id.clone(), cfg)?)
            }
            SourceKind::GoogleDrive => {
                let cfg: source_cloud::GoogleDriveConfig =
                    serde_json::from_str(&record.config_json).map_err(|e| {
                        AppError::InvalidConfig(format!("invalid GoogleDriveConfig: {e}"))
                    })?;
                let gdrive = Arc::new(source_cloud::GoogleDriveSource::new(
                    record.id.clone(),
                    cfg,
                    self.token_provider.clone(),
                )?);
                let setting_key = gdrive_path_cache_setting_key(&record.id);
                if let Ok(Some(raw)) = self.db.get_setting(&setting_key) {
                    if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                        gdrive.seed_path_cache(map);
                    }
                }
                let db_ref = Arc::clone(&self.db);
                let persist_key = setting_key.clone();
                gdrive.set_on_path_cache_changed(Arc::new(move |map| {
                    if let Ok(json) = serde_json::to_string(&map) {
                        let _ = db_ref.set_setting(&persist_key, &json);
                    }
                }));

                let tree_key = gdrive_tree_index_setting_key(&record.id);
                if let Ok(Some(raw)) = self.db.get_setting(&tree_key) {
                    if let Ok(tree) = serde_json::from_str::<source_cloud::DriveTreeIndex>(&raw) {
                        gdrive.seed_tree_index(tree);
                    }
                }
                let db_ref_tree = Arc::clone(&self.db);
                let persist_tree_key = tree_key;
                gdrive.set_on_tree_index_changed(Arc::new(move |tree| {
                    if let Ok(json) = serde_json::to_string(&tree) {
                        let _ = db_ref_tree.set_setting(&persist_tree_key, &json);
                    }
                }));

                self.gdrive_sources
                    .write()
                    .insert(record.id.clone(), Arc::clone(&gdrive));
                gdrive
            }
            SourceKind::OneDrive | SourceKind::Dropbox | SourceKind::S3 => {
                cloud::build_cloud_fs_source(record, self.token_provider.clone())?
            }
            #[cfg(feature = "youtube-source")]
            SourceKind::YouTube => {
                let cfg: source_youtube::YouTubeConfig =
                    serde_json::from_str(&record.config_json).unwrap_or_default();
                let yt = Arc::new(source_youtube::YouTubeSource::new(record.id.clone(), cfg)?);
                let pref = youtube::quality_tier_to_youtube_preference(
                    self.network_policy.effective_quality(),
                );
                Arc::new(youtube::YouTubeRangeSource::with_quality_and_policy(
                    yt,
                    pref,
                    Some(self.network_policy.clone()),
                ))
            }
            #[cfg(not(feature = "youtube-source"))]
            SourceKind::YouTube => {
                return Err(AppError::InvalidConfig(
                    "youtube-source feature is disabled".to_string(),
                ));
            }
        };

        if record.kind != SourceKind::YouTube {
            self.source_cache.write().insert(
                record.id.clone(),
                (record.config_json.clone(), Arc::clone(&built)),
            );
        }
        Ok(built)
    }

    fn spawn_background_rg_backfill(
        self: &Arc<Self>,
        source_id: SourceId,
        kind: SourceKind,
        source: Arc<dyn FileSystemSource>,
    ) {
        if !self.rg_backfill_in_flight.lock().insert(source_id.clone()) {
            return;
        }
        let inner_weak = Arc::downgrade(self);
        tokio::spawn(async move {
            struct BackfillGuard {
                inner: Weak<OpenMusicAppInner>,
                source_id: SourceId,
            }
            impl Drop for BackfillGuard {
                fn drop(&mut self) {
                    if let Some(inner) = self.inner.upgrade() {
                        inner.rg_backfill_in_flight.lock().remove(&self.source_id);
                    }
                }
            }
            let _guard = BackfillGuard {
                inner: inner_weak.clone(),
                source_id: source_id.clone(),
            };

            loop {
                let Some(inner) = inner_weak.upgrade() else {
                    break;
                };
                if kind != SourceKind::Local && !inner.network_policy.allows_remote_metadata_scan()
                {
                    tracing::debug!(
                        source_id = %source_id,
                        "pausing background ReplayGain backfill due to network policy"
                    );
                    break;
                }
                let scanner = MetadataScanner::new(Arc::clone(&inner.db));
                match scanner
                    .backfill_replay_gain_for_source(Arc::clone(&source), 50)
                    .await
                {
                    Ok(0) => break,
                    Ok(n) => {
                        tracing::debug!(
                            source_id = %source_id,
                            processed = n,
                            "background ReplayGain backfill batch completed"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(
                            source_id = %source_id,
                            "background ReplayGain backfill stopped on error: {err}"
                        );
                        break;
                    }
                }
            }
        });
    }

    fn resolve_direct_local_path(
        &self,
        record: &SourceRecord,
        remote_key: &str,
    ) -> Option<PathBuf> {
        if record.kind != SourceKind::Local {
            return None;
        }
        let cfg: LocalConfig = serde_json::from_str(&record.config_json).ok()?;
        let rel = remote_key.trim_start_matches(['/', '\\']);
        let candidate = PathBuf::from(cfg.root_path).join(rel);
        if candidate.is_file() {
            Some(candidate)
        } else {
            None
        }
    }

    fn configure_remote_stream_cache(
        self: &Arc<Self>,
        cache: &Arc<ChunkedStreamCache>,
        track_id: &TrackId,
        total_size: u64,
        persist_complete_for_replay: bool,
    ) {
        let policy = Arc::clone(&self.network_policy);
        cache.set_on_chunk_fetched(Arc::new(move |bytes, elapsed| {
            policy.record_throughput(bytes, elapsed);
        }));

        if persist_complete_for_replay {
            let weak_inner = Arc::downgrade(self);
            let tid = track_id.clone();
            cache.set_on_complete(Arc::new(move |completed_cache| {
                let Some(inner) = weak_inner.upgrade() else {
                    return;
                };
                if let Ok(handle) = Handle::try_current() {
                    let tid = tid.clone();
                    handle.spawn(async move {
                        let dest = inner.complete_cache_file_path(&tid);
                        if dest.is_file() {
                            return;
                        }
                        if let Ok(written) = completed_cache.export_sequential_file(&dest).await {
                            let app = OpenMusicApp {
                                inner: Arc::clone(&inner),
                            };
                            let _ = app.record_cache_entry(
                                &tid,
                                &dest,
                                Some(total_size),
                                written,
                                true,
                            );
                        }
                    });
                }
            }));
        }
    }

    async fn open_track_reader(
        self: &Arc<Self>,
        track_id: &TrackId,
    ) -> Result<(CachedStreamReader, Track), AppError> {
        #[cfg(feature = "youtube-source")]
        let (reader, track, _yt_quality, _resolved_url) =
            self.open_track_reader_with_quality(track_id, None).await?;
        #[cfg(not(feature = "youtube-source"))]
        let (reader, track) = self.open_track_reader_internal(track_id).await?;
        Ok((reader, track))
    }

    #[cfg(not(feature = "youtube-source"))]
    async fn open_track_reader_internal(
        self: &Arc<Self>,
        track_id: &TrackId,
    ) -> Result<(CachedStreamReader, Track), AppError> {
        let track = self
            .db
            .get_track(track_id)?
            .ok_or_else(|| AppError::NotFound(format!("track {track_id}")))?;
        let record = self
            .db
            .get_source(&track.source_id)?
            .ok_or_else(|| AppError::NotFound(format!("source {}", track.source_id)))?;

        // Run cache quota LRU eviction asynchronously so it never stalls playback startup
        self.as_app()
            .spawn_cache_quota_enforcement(Some(track.id.clone()));

        let net_snap = self.network_policy.snapshot();
        let cached_complete = self
            .as_app()
            .cached_complete_file_path(&track.id)
            .filter(|p| p.is_file());

        // Zero-copy direct read for already-cached / pinned complete offline tracks
        if let Some(cached_path) = cached_complete
            .as_ref()
            .filter(|_| self.network_policy.should_prefer_offline_cache())
        {
            let total_size = std::fs::metadata(cached_path)
                .map_err(CacheError::Io)?
                .len();
            let cache = ChunkedStreamCache::open_local_readonly(cached_path, total_size)?;
            return Ok((CachedStreamReader::new(cache, Handle::current()), track));
        }

        // Zero-copy direct read for local filesystem tracks
        if let Some(local_path) = self.resolve_direct_local_path(&record, &track.remote_key) {
            let total_size = std::fs::metadata(&local_path)
                .map_err(CacheError::Io)?
                .len();
            let cache = ChunkedStreamCache::open_local_readonly(&local_path, total_size)?;
            return Ok((CachedStreamReader::new(cache, Handle::current()), track));
        }

        if record.kind != SourceKind::Local && net_snap.network_state == NetworkState::Offline {
            return Err(AppError::Source(SourceError::Network(
                "device is offline and track is not cached locally".into(),
            )));
        }

        let source = self.build_fs_source(&record)?;
        let total_size = match track.file_size {
            Some(s) if s > 0 => s,
            _ => source
                .stat(&track.remote_key)
                .await?
                .size
                .ok_or_else(|| CacheError::UnknownLength(track.remote_key.clone()))?,
        };

        if record.kind != SourceKind::Local
            && self.network_policy.should_warn_cellular_hires(total_size)
        {
            let size_mb = total_size as f64 / (1024.0 * 1024.0);
            let _ = self.app_events_tx.send(AppPlaybackEvent::Notice {
                code: "cellular_hires_warning".to_string(),
                message: format!(
                    "Streaming {:.1} MiB file over cellular data (threshold: {} MiB)",
                    size_mb, net_snap.policy.cellular_hires_warning_mb
                ),
            });
        }

        let skip_delete = cached_complete.as_deref();
        self.cleanup_stale_session_cache_files(&track.id, skip_delete);

        let (prefetch_chunks, prefetch_concurrency) = if record.kind == SourceKind::Local {
            (DEFAULT_PREFETCH_CHUNKS, 1)
        } else if net_snap.recommended_prefetch_chunks >= 3 {
            // Wi-Fi healthy: 6 × 512 KiB = 3 MiB lookahead across 3 concurrent HTTP/2 streams
            (6, 3)
        } else {
            (net_snap.recommended_prefetch_chunks as usize, 1)
        };
        let seq = self.cache_session_seq.fetch_add(1, Ordering::Relaxed);
        let cache_file = self.cache_dir.join(format!("{}-{seq}.cache", track.id.0));
        let cache = ChunkedStreamCache::open_with_options(
            source,
            track.remote_key.clone(),
            total_size,
            cache_file,
            DEFAULT_STREAM_CHUNK_SIZE,
            prefetch_chunks,
            prefetch_concurrency,
            RetryPolicy::production(),
            Arc::clone(&self.network_gate),
        )?;
        self.configure_remote_stream_cache(
            &cache,
            &track.id,
            total_size,
            record.kind != SourceKind::Local,
        );
        let rt = Handle::current();
        if record.kind != SourceKind::Local {
            cache.trigger_prefetch(0, &rt);
        }
        Ok((CachedStreamReader::new(cache, rt), track))
    }

    #[cfg(feature = "youtube-source")]
    async fn open_track_reader_with_quality(
        self: &Arc<Self>,
        track_id: &TrackId,
        yt_quality_override: Option<source_youtube::AudioQualityPreference>,
    ) -> Result<
        (
            CachedStreamReader,
            Track,
            Option<source_youtube::AudioQualityPreference>,
            Option<String>,
        ),
        AppError,
    > {
        let mut track = self
            .db
            .get_track(track_id)?
            .ok_or_else(|| AppError::NotFound(format!("track {track_id}")))?;
        let record = self
            .db
            .get_source(&track.source_id)?
            .ok_or_else(|| AppError::NotFound(format!("source {}", track.source_id)))?;

        // Run cache quota LRU eviction asynchronously so it never stalls playback startup
        self.as_app()
            .spawn_cache_quota_enforcement(Some(track.id.clone()));

        let net_snap = self.network_policy.snapshot();
        let cached_complete = self
            .as_app()
            .cached_complete_file_path(&track.id)
            .filter(|p| p.is_file());

        // Zero-copy direct read for already-cached / pinned complete offline tracks
        if let Some(cached_path) = cached_complete
            .as_ref()
            .filter(|_| self.network_policy.should_prefer_offline_cache())
        {
            let total_size = std::fs::metadata(cached_path)
                .map_err(CacheError::Io)?
                .len();
            let cache = ChunkedStreamCache::open_local_readonly(cached_path, total_size)?;
            return Ok((
                CachedStreamReader::new(cache, Handle::current()),
                track,
                None,
                None,
            ));
        }

        // Zero-copy direct read for local filesystem tracks
        if let Some(local_path) = self.resolve_direct_local_path(&record, &track.remote_key) {
            let total_size = std::fs::metadata(&local_path)
                .map_err(CacheError::Io)?
                .len();
            let cache = ChunkedStreamCache::open_local_readonly(&local_path, total_size)?;
            return Ok((
                CachedStreamReader::new(cache, Handle::current()),
                track,
                None,
                None,
            ));
        }

        if record.kind != SourceKind::Local && net_snap.network_state == NetworkState::Offline {
            return Err(AppError::Source(SourceError::Network(
                "device is offline and track is not cached locally".into(),
            )));
        }

        let (source, yt_range, chosen_yt_quality): (
            Arc<dyn FileSystemSource>,
            Option<Arc<youtube::YouTubeRangeSource>>,
            Option<source_youtube::AudioQualityPreference>,
        ) = if record.kind == SourceKind::YouTube {
            let cfg: source_youtube::YouTubeConfig =
                serde_json::from_str(&record.config_json).unwrap_or_default();
            let yt = Arc::new(source_youtube::YouTubeSource::new(record.id.clone(), cfg)?);
            let quality = yt_quality_override.unwrap_or_else(|| {
                youtube::quality_tier_to_youtube_preference(net_snap.effective_quality)
            });
            let range = Arc::new(youtube::YouTubeRangeSource::with_quality_and_policy(
                yt,
                quality,
                Some(self.network_policy.clone()),
            ));
            if let Ok(rt_handle) = Handle::try_current() {
                let weak_inner = Arc::downgrade(self);
                range.set_on_buffering_timeout(Arc::new(move |_vid, _streak| {
                    let Some(inner) = weak_inner.upgrade() else {
                        return;
                    };
                    rt_handle.spawn(async move {
                        if let Err(err) = inner.report_youtube_buffering_timeout(None).await {
                            tracing::warn!("automatic YouTube quality downgrade failed: {err}");
                        }
                    });
                }));
            }
            let dyn_src: Arc<dyn FileSystemSource> = range.clone();
            (dyn_src, Some(range), Some(quality))
        } else {
            (self.build_fs_source(&record)?, None, None)
        };

        let total_size = match track.file_size {
            Some(s) if s > 0 && record.kind != SourceKind::YouTube => s,
            _ => source
                .stat(&track.remote_key)
                .await?
                .size
                .ok_or_else(|| CacheError::UnknownLength(track.remote_key.clone()))?,
        };

        let mut resolved_url = None;
        if let Some(ref yt_r) = yt_range {
            if yt_r.get_cached_stream(&track.remote_key).is_none() {
                let _ = source.stat(&track.remote_key).await;
            }
            if let Some(stream) = yt_r.get_cached_stream(&track.remote_key) {
                resolved_url = Some(stream.url);
                if let Some(gain_db) = stream.rg_track_gain_db {
                    track.rg_track_gain_db = Some(gain_db);
                    let _ = self.db.update_track_replay_gain(
                        &track.id,
                        Some(gain_db),
                        None,
                        None,
                        None,
                    );
                }
            }
        }

        if record.kind != SourceKind::Local
            && self.network_policy.should_warn_cellular_hires(total_size)
        {
            let size_mb = total_size as f64 / (1024.0 * 1024.0);
            let _ = self.app_events_tx.send(AppPlaybackEvent::Notice {
                code: "cellular_hires_warning".to_string(),
                message: format!(
                    "Streaming {:.1} MiB file over cellular data (threshold: {} MiB)",
                    size_mb, net_snap.policy.cellular_hires_warning_mb
                ),
            });
        }

        let skip_delete = cached_complete.as_deref();
        self.cleanup_stale_session_cache_files(&track.id, skip_delete);

        let (prefetch_chunks, prefetch_concurrency) = if record.kind == SourceKind::Local {
            (DEFAULT_PREFETCH_CHUNKS, 1)
        } else if net_snap.recommended_prefetch_chunks >= 3 {
            // Wi-Fi healthy: 6 × 512 KiB = 3 MiB lookahead across 3 concurrent HTTP/2 streams
            (6, 3)
        } else {
            (net_snap.recommended_prefetch_chunks as usize, 1)
        };
        let seq = self.cache_session_seq.fetch_add(1, Ordering::Relaxed);
        let cache_file = self.cache_dir.join(format!("{}-{seq}.cache", track.id.0));
        let cache = ChunkedStreamCache::open_with_options(
            source,
            track.remote_key.clone(),
            total_size,
            cache_file,
            DEFAULT_STREAM_CHUNK_SIZE,
            prefetch_chunks,
            prefetch_concurrency,
            RetryPolicy::production(),
            Arc::clone(&self.network_gate),
        )?;
        self.configure_remote_stream_cache(
            &cache,
            &track.id,
            total_size,
            record.kind != SourceKind::Local && record.kind != SourceKind::YouTube,
        );
        let rt = Handle::current();
        if record.kind != SourceKind::Local {
            cache.trigger_prefetch(0, &rt);
        }
        Ok((
            CachedStreamReader::new(cache, rt),
            track,
            chosen_yt_quality,
            resolved_url,
        ))
    }

    fn cleanup_stale_session_cache_files(&self, track_id: &TrackId, skip_path: Option<&Path>) {
        let prefix = format!("{}-", track_id.0);
        let legacy = format!("{}.cache", track_id.0);
        if let Ok(entries) = std::fs::read_dir(&self.cache_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if skip_path == Some(path.as_path()) {
                    continue;
                }
                if let Some(name) = entry.file_name().to_str() {
                    if name == legacy || (name.starts_with(&prefix) && name.ends_with(".cache")) {
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
    }

    #[cfg(feature = "youtube-source")]
    async fn report_youtube_buffering_timeout(
        self: &Arc<Self>,
        position_ms_override: Option<u64>,
    ) -> Result<Option<youtube::YouTubeDowngradeResult>, AppError> {
        let decision = {
            let mut guard = self.active_youtube.lock();
            let Some(active) = guard.as_mut() else {
                return Ok(None);
            };
            active.consecutive_timeouts = active.consecutive_timeouts.saturating_add(1);
            if active.consecutive_timeouts < active.timeout_threshold {
                None
            } else if let Some(next_q) = source_youtube::downgrade_quality(active.current_quality) {
                Some((active.track_id.clone(), active.current_quality, next_q))
            } else {
                None
            }
        };

        let Some((track_id, from_quality, to_quality)) = decision else {
            return Ok(None);
        };

        let resume_pos =
            position_ms_override.unwrap_or_else(|| self.last_position_ms.load(Ordering::Relaxed));
        self.execute_youtube_downgrade(&track_id, from_quality, to_quality, resume_pos)
            .await
            .map(Some)
    }

    #[cfg(feature = "youtube-source")]
    fn execute_youtube_downgrade<'a>(
        self: &'a Arc<Self>,
        track_id: &'a TrackId,
        from_quality: source_youtube::AudioQualityPreference,
        to_quality: source_youtube::AudioQualityPreference,
        resume_position_ms: u64,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<youtube::YouTubeDowngradeResult, AppError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            if self
                .youtube_downgrade_in_progress
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Err(AppError::Source(SourceError::Other(
                    "YouTube quality downgrade already in progress".into(),
                )));
            }

            let res = async {
                let (reader, track, _chosen, resolved_url) = self
                    .open_track_reader_with_quality(track_id, Some(to_quality))
                    .await?;
                let ext = resolve_extension_hint(&track.remote_key, track.codec.as_deref());
                let meta = TrackPlaybackMeta {
                    track_id: track.id.clone(),
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    album: track.album.clone(),
                    duration_ms: track.duration_ms,
                    extension_hint: ext,
                    rg_track_gain_db: track.rg_track_gain_db,
                    rg_track_peak: track.rg_track_peak,
                    rg_album_gain_db: track.rg_album_gain_db,
                    rg_album_peak: track.rg_album_peak,
                };

                *self.active_track_id.lock() = Some(track.id.clone());
                *self.active_youtube.lock() = Some(ActiveYouTubePlayback {
                    track_id: track.id.clone(),
                    current_quality: to_quality,
                    consecutive_timeouts: 0,
                    timeout_threshold: source_youtube::DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD,
                });
                self.last_position_ms
                    .store(resume_position_ms, Ordering::Relaxed);
                let _ = self.persist_position_only(Some(resume_position_ms));

                self.audio
                    .play_stream_from(reader, meta, Some(resume_position_ms))?;

                let _ = self.app_events_tx.send(AppPlaybackEvent::Notice {
                    code: "youtube_quality_downgraded".to_string(),
                    message: format!(
                        "YouTube audio quality downgraded from {from_quality:?} to {to_quality:?} and resumed at {resume_position_ms}ms"
                    ),
                });

                Ok(youtube::YouTubeDowngradeResult {
                    track_id: track.id,
                    from_quality,
                    to_quality,
                    resume_position_ms,
                    resolved_url: resolved_url.unwrap_or_default(),
                })
            }
            .await;

            self.youtube_downgrade_in_progress
                .store(false, Ordering::SeqCst);
            res
        })
    }

    async fn play_track_internal(
        self: &Arc<Self>,
        track_id: &TrackId,
        sync_queue_on_direct_play: bool,
        start_position_ms: Option<u64>,
    ) -> Result<(), AppError> {
        if let Ok(handle) = Handle::try_current() {
            self.ensure_auto_advance_started(&handle);
        }

        #[cfg(feature = "youtube-source")]
        let (reader, track, chosen_yt_quality) = {
            let (r, t, q, _url) = self.open_track_reader_with_quality(track_id, None).await?;
            (r, t, q)
        };
        #[cfg(not(feature = "youtube-source"))]
        let (reader, track) = self.open_track_reader_internal(track_id).await?;

        let ext = resolve_extension_hint(&track.remote_key, track.codec.as_deref());
        let meta = TrackPlaybackMeta {
            track_id: track.id.clone(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            duration_ms: track.duration_ms,
            extension_hint: ext,
            rg_track_gain_db: track.rg_track_gain_db,
            rg_track_peak: track.rg_track_peak,
            rg_album_gain_db: track.rg_album_gain_db,
            rg_album_peak: track.rg_album_peak,
        };

        let prev_track_id = {
            let q = self.queue.lock();
            q.current_index
                .and_then(|i| q.tracks.get(i))
                .map(|t| t.id.clone())
        };

        if self.speed_per_track.load(Ordering::Relaxed)
            && start_position_ms.is_none()
            && prev_track_id.as_ref() != Some(&track.id)
            && (self.audio.get_dsp_config().speed - 1.0).abs() >= 1e-4
        {
            self.audio.set_playback_speed(1.0);
            let _ = self.app_events_tx.send(AppPlaybackEvent::SpeedChanged(1.0));
        }

        let mut queue_changed = false;
        if sync_queue_on_direct_play {
            let (changed, snap) = {
                let mut q = self.queue.lock();
                let mut mutated = false;
                if let Some(idx) = q.tracks.iter().position(|t| t.id == track.id) {
                    if q.current_index != Some(idx) {
                        q.current_index = Some(idx);
                        mutated = true;
                    }
                    if q.played_indices.len() >= q.tracks.len() {
                        q.played_indices.clear();
                    }
                    q.played_indices.insert(idx);
                } else {
                    q.tracks = vec![track.clone()];
                    q.current_index = Some(0);
                    q.context = None;
                    q.played_indices.clear();
                    q.played_indices.insert(0);
                    mutated = true;
                }
                (mutated, QueueSnapshot::from(&*q))
            };
            queue_changed = changed;
            if changed {
                let _ = self
                    .app_events_tx
                    .send(AppPlaybackEvent::QueueUpdated(snap));
            }
        }

        *self.active_track_id.lock() = Some(track.id.clone());
        #[cfg(feature = "youtube-source")]
        {
            *self.active_youtube.lock() = chosen_yt_quality.map(|q| ActiveYouTubePlayback {
                track_id: track.id.clone(),
                current_quality: q,
                consecutive_timeouts: 0,
                timeout_threshold: source_youtube::DEFAULT_CONSECUTIVE_TIMEOUT_THRESHOLD,
            });
        }

        let start_ms = start_position_ms.unwrap_or(0);
        self.last_position_ms.store(start_ms, Ordering::Relaxed);
        self.restored_position_ms.store(0, Ordering::Relaxed);
        if queue_changed {
            let _ = self.persist_full_session_now(Some(start_ms));
        } else {
            let _ = self.persist_position_only(Some(start_ms));
        }

        self.audio
            .play_stream_from(reader, meta, start_position_ms)?;
        Ok(())
    }

    fn advance_on_track_finished(&self, finished_id: &TrackId) -> Option<TrackId> {
        let mut q = self.queue.lock();
        if q.tracks.is_empty() {
            return None;
        }
        let cur_idx = q.current_index?;
        if q.tracks.get(cur_idx).map(|t| &t.id) != Some(finished_id) {
            return None;
        }

        q.played_indices.insert(cur_idx);
        let next_idx = match q.repeat_mode {
            RepeatMode::One => Some(cur_idx),
            RepeatMode::All => Some(pick_next_index(q.tracks.len(), cur_idx, q.shuffle, true)),
            RepeatMode::Off => {
                if q.shuffle {
                    pick_unplayed_shuffled_index(q.tracks.len(), &q.played_indices)
                } else if cur_idx + 1 < q.tracks.len() {
                    Some(cur_idx + 1)
                } else {
                    None
                }
            }
        }?;

        q.current_index = Some(next_idx);
        q.played_indices.insert(next_idx);
        let next_track_id = q.tracks[next_idx].id.clone();
        let snap = QueueSnapshot::from(&*q);
        drop(q);
        let _ = self.persist_full_session_now(Some(0));
        let _ = self
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap));
        Some(next_track_id)
    }

    fn step_queue_next(&self) -> Option<Track> {
        let mut q = self.queue.lock();
        if q.tracks.is_empty() {
            return None;
        }
        if let Some(cur) = q.current_index {
            q.played_indices.insert(cur);
        }
        let next_idx = match q.current_index {
            Some(cur) => {
                if q.shuffle && q.repeat_mode == RepeatMode::Off {
                    pick_unplayed_shuffled_index(q.tracks.len(), &q.played_indices)?
                } else if q.shuffle && q.tracks.len() > 1 {
                    pick_next_index(q.tracks.len(), cur, true, true)
                } else if cur + 1 < q.tracks.len() {
                    cur + 1
                } else if q.repeat_mode != RepeatMode::Off {
                    0
                } else {
                    return None;
                }
            }
            None => 0,
        };
        q.current_index = Some(next_idx);
        q.played_indices.insert(next_idx);
        let track = q.tracks[next_idx].clone();
        let snap = QueueSnapshot::from(&*q);
        drop(q);
        let _ = self.persist_full_session_now(Some(0));
        let _ = self
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap));
        Some(track)
    }

    fn step_queue_previous(&self) -> Option<Track> {
        let mut q = self.queue.lock();
        if q.tracks.is_empty() {
            return None;
        }
        let prev_idx = match q.current_index {
            Some(cur) => {
                if cur > 0 {
                    cur - 1
                } else if q.repeat_mode == RepeatMode::All {
                    q.tracks.len() - 1
                } else {
                    0
                }
            }
            None => 0,
        };
        q.current_index = Some(prev_idx);
        q.played_indices.insert(prev_idx);
        let track = q.tracks[prev_idx].clone();
        let snap = QueueSnapshot::from(&*q);
        drop(q);
        let _ = self.persist_full_session_now(Some(0));
        let _ = self
            .app_events_tx
            .send(AppPlaybackEvent::QueueUpdated(snap));
        Some(track)
    }
}

fn gdrive_path_cache_setting_key(source_id: &SourceId) -> String {
    format!("gdrive.path_cache.{}", source_id.0)
}

fn gdrive_tree_index_setting_key(source_id: &SourceId) -> String {
    format!("gdrive.tree_index.{}", source_id.0)
}

fn export_source_tokens_with(
    db: &LibraryDb,
    token_provider: &cloud::InMemoryTokenProvider,
) -> Result<Vec<TokenHydrationEntry>, AppError> {
    let sources = db.list_sources()?;
    let mut out = Vec::new();
    for src in sources {
        if let Some(token_json) = token_provider.export_source_tokens_json(&src.id)? {
            out.push(TokenHydrationEntry {
                source_id: src.id.0,
                token_json,
            });
        }
    }
    Ok(out)
}

fn pick_unplayed_shuffled_index(len: usize, played: &HashSet<usize>) -> Option<usize> {
    let unplayed: Vec<usize> = (0..len).filter(|i| !played.contains(i)).collect();
    if unplayed.is_empty() {
        return None;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0);
    Some(unplayed[nanos % unplayed.len()])
}

fn pick_next_index(len: usize, current: usize, shuffle: bool, wrap: bool) -> usize {
    if len <= 1 {
        return 0;
    }
    if shuffle {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(1);
        let offset = 1 + (nanos % (len - 1));
        (current + offset) % len
    } else if current + 1 < len {
        current + 1
    } else if wrap {
        0
    } else {
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_engine::decode_stream_summary;
    use axum::extract::Request;
    use axum::http::{HeaderMap, StatusCode as AxumStatus};
    use axum::response::Response;
    use axum::Router;
    use tempfile::tempdir;
    use tokio::net::TcpListener;

    fn build_demo_wav() -> Vec<u8> {
        let sample_rate: u32 = 44_100;
        let frames = 22_050usize; // 0.5s
        let data_size = (frames * 4) as u32;
        let mut out = Vec::with_capacity(44 + data_size as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_size).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..frames {
            let v = (((i as f32 / sample_rate as f32) * 523.25 * std::f32::consts::TAU).sin()
                * 10_000.0) as i16;
            out.extend_from_slice(&v.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[test]
    fn test_resolve_extension_hint_respects_supported_list_and_codec_fallback() {
        assert_eq!(
            resolve_extension_hint("/music/Track01.FLAC", None),
            Some("flac".into())
        );
        assert_eq!(
            resolve_extension_hint("/drive/Concert.MP4", None),
            Some("mp4".into())
        );
        assert_eq!(
            resolve_extension_hint("/drive/Clip.m4v", None),
            Some("m4v".into())
        );
        assert_eq!(
            resolve_extension_hint("/drive/Stage.MOV", None),
            Some("mov".into())
        );
        // YouTube video ID without extension falls back to codec
        assert_eq!(
            resolve_extension_hint("dQw4w9WgXcQ", Some("AAC")),
            Some("m4a".into())
        );
        // Extensionless string that happens to match an extension name without '.' is NOT treated as an extension
        assert_eq!(
            resolve_extension_hint("flac", Some("MP3")),
            Some("mp3".into())
        );
        // Unsupported trailing extension falls back to codec
        assert_eq!(
            resolve_extension_hint("stream.php", Some("ALAC")),
            Some("m4a".into())
        );
        assert_eq!(resolve_extension_hint("unknown_key", None), None);
    }

    #[tokio::test]
    async fn test_end_to_end_webdav_scan_search_and_range_decode() {
        let wav_bytes = Arc::new(build_demo_wav());
        let data_clone = wav_bytes.clone();

        let router = Router::new().fallback(move |req: Request| {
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
    <d:href>/music/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/music/Nocturne_C5.wav</d:href>
    <d:propstat><d:prop>
      <d:resourcetype/>
      <d:getcontentlength>{}</d:getcontentlength>
      <d:getetag>"v1"</d:getetag>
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

                if method == "GET" && path == "/music/Nocturne_C5.wav" {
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
                        return Response::builder()
                            .status(AxumStatus::PARTIAL_CONTENT)
                            .body(axum::body::Body::from(data[start..=end].to_vec()))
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
            axum::serve(listener, router).await.unwrap();
        });

        let data_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let src = app
            .add_webdav_source(
                "Mock NAS".into(),
                WebDavConfig {
                    base_url: format!("http://{addr}/music"),
                    username: None,
                    password: None,
                },
            )
            .await
            .unwrap();

        let scan = app.scan_source(&src.id, None).await.unwrap();
        assert_eq!(scan.updated_tracks, 1);

        let hits = app.search_tracks("Nocturne", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].sample_rate, Some(44_100));

        let (reader, track) = app.open_track_reader(&hits[0].id).await.unwrap();
        assert_eq!(track.title, "Nocturne_C5");

        let (sr, ch, frames) = tokio::task::spawn_blocking(move || {
            decode_stream_summary(reader, Some("wav")).unwrap()
        })
        .await
        .unwrap();

        assert_eq!(sr, 44_100);
        assert_eq!(ch, 2);
        assert_eq!(frames, 22_050);
    }

    #[test]
    fn test_repeat_off_shuffle_plays_each_track_once_and_stops() {
        let data_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Local".into(),
            config_json: r#"{"root_path":"/music"}"#.into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app.db().upsert_source(&src).unwrap();

        let make_track = |key: &str, title: &str| Track {
            id: TrackId::new(),
            source_id: src.id.clone(),
            remote_key: key.into(),
            title: title.into(),
            artist: None,
            album: None,
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: Some(1000),
            codec: Some("FLAC".into()),
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            channels: Some(2),
            bitrate_kbps: None,
            file_size: Some(1024),
            etag: None,
            mtime: None,
            artwork_hash: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };

        let tracks = vec![
            make_track("/1.flac", "One"),
            make_track("/2.flac", "Two"),
            make_track("/3.flac", "Three"),
        ];
        app.db().upsert_tracks_batch(&tracks).unwrap();
        let ids: Vec<TrackId> = tracks.iter().map(|t| t.id.clone()).collect();

        app.set_queue(&ids, Some(0)).unwrap();
        app.set_playback_mode(true, RepeatMode::Off);

        let mut played = vec![ids[0].clone()];
        let mut current = ids[0].clone();
        while let Some(next_id) = app.inner.advance_on_track_finished(&current) {
            assert!(
                !played.contains(&next_id),
                "RepeatMode::Off + shuffle must not repeat already played track"
            );
            played.push(next_id.clone());
            current = next_id;
        }

        assert_eq!(played.len(), 3);
        let expected: HashSet<TrackId> = ids.iter().cloned().collect();
        let actual: HashSet<TrackId> = played.into_iter().collect();
        assert_eq!(actual, expected);

        // Resetting playback mode resets played tracking so another pass works cleanly
        app.set_queue(&ids, Some(0)).unwrap();
        app.set_playback_mode(true, RepeatMode::Off);
        assert!(app.inner.advance_on_track_finished(&ids[0]).is_some());
    }

    #[tokio::test]
    async fn test_token_refresh_persists_vault_on_401_refresh() {
        use axum::extract::Form;
        use axum::routing::post;
        use axum::Json;
        use core_model::TokenProvider;
        use serde_json::json;

        let oauth_router = Router::new().route(
            "/oauth/token",
            post(|Form(form): Form<HashMap<String, String>>| async move {
                let grant = form.get("grant_type").map(String::as_str);
                if grant == Some("authorization_code") {
                    return (
                        AxumStatus::OK,
                        Json(json!({
                            "access_token": "initial-access",
                            "refresh_token": "initial-refresh",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        })),
                    );
                }
                assert_eq!(grant, Some("refresh_token"));
                assert_eq!(
                    form.get("refresh_token").map(String::as_str),
                    Some("initial-refresh")
                );
                (
                    AxumStatus::OK,
                    Json(json!({
                        "access_token": "rotated-access",
                        "refresh_token": "rotated-refresh",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    })),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, oauth_router).await.unwrap();
        });

        let data_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let pkce = app
            .start_cloud_oauth_with_config(
                SourceKind::Dropbox,
                "Refresh Persist Drive".into(),
                source_cloud::OAuthConfig {
                    client_id: "client-id".into(),
                    auth_endpoint: format!("http://{addr}/oauth/authorize"),
                    token_endpoint: format!("http://{addr}/oauth/token"),
                    redirect_uri: "http://127.0.0.1:42069/callback".into(),
                    scopes: vec!["files.metadata.read".into()],
                },
                None,
            )
            .unwrap();
        let src = app
            .complete_cloud_oauth(pkce.session_id, pkce.state, "code-1".into())
            .await
            .unwrap();

        // Vault has not been written yet before a 401 refresh occurs
        assert!(app.load_token_vault().unwrap().is_none());

        // Trigger refresh_access_token (simulating 401 token refresh)
        let new_access = app
            .token_provider()
            .refresh_access_token(&src.id)
            .await
            .unwrap();
        assert_eq!(new_access, "rotated-access");

        // Vault must now contain the rotated access & refresh tokens
        let vault_json = app
            .load_token_vault()
            .unwrap()
            .expect("vault should be persisted after refresh");
        let entries: Vec<TokenHydrationEntry> = serde_json::from_str(&vault_json).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source_id, src.id.0);
        assert!(entries[0].token_json.contains("rotated-access"));
        assert!(entries[0].token_json.contains("rotated-refresh"));

        // Hydrating a newly opened app restores the rotated tokens
        let reopened = OpenMusicApp::open(data_dir.path()).unwrap();
        reopened.hydrate_source_tokens(entries).unwrap();
        assert_eq!(
            reopened
                .token_provider()
                .get_access_token(&src.id)
                .await
                .unwrap(),
            "rotated-access"
        );
    }

    #[tokio::test]
    async fn test_wifi_only_metadata_scan_and_cellular_hires_warning_and_active_track() {
        let data_dir = tempdir().unwrap();
        let music_dir = tempdir().unwrap();
        let wav = build_demo_wav();
        std::fs::write(music_dir.path().join("local_song.wav"), &wav).unwrap();

        let app = OpenMusicApp::open(data_dir.path()).unwrap();
        let local_src = app
            .add_local_source(
                "Local".into(),
                music_dir.path().to_string_lossy().into_owned(),
            )
            .await
            .unwrap();

        // Add a remote WebDAV source record in DB
        let remote_src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::WebDav,
            name: "Remote NAS".into(),
            config_json: serde_json::json!({
                "base_url": "http://127.0.0.1:9/dav",
                "username": null,
                "password": null
            })
            .to_string(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app.db().upsert_source(&remote_src).unwrap();

        // Cellular with default wifi_only_metadata_scan=true blocks remote scan, allows local scan
        app.update_network_state(NetworkState::Cellular).unwrap();
        let remote_err = app.scan_source(&remote_src.id, None).await.unwrap_err();
        assert!(remote_err.to_string().contains("wifi_only_metadata_scan"));

        let local_scan = app.scan_source(&local_src.id, None).await.unwrap();
        assert_eq!(local_scan.updated_tracks, 1);

        // Offline also blocks remote scan, allows local scan
        app.update_network_state(NetworkState::Offline).unwrap();
        assert!(app.scan_source(&remote_src.id, None).await.is_err());
        assert!(app.scan_source(&local_src.id, None).await.is_ok());

        // Cellular Hi-Res warning notice emitted when opening large remote track on Cellular
        let big_track = Track {
            id: TrackId::new(),
            source_id: remote_src.id.clone(),
            remote_key: "/hires_24_192.flac".into(),
            title: "Hi-Res Symphony".into(),
            artist: None,
            album: None,
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: Some(300_000),
            codec: Some("FLAC".into()),
            sample_rate: Some(192_000),
            bit_depth: Some(24),
            channels: Some(2),
            bitrate_kbps: None,
            file_size: Some(65 * 1024 * 1024), // 65 MiB > 50 MiB default threshold
            etag: None,
            mtime: None,
            artwork_hash: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        app.db().upsert_track(&big_track).unwrap();

        let mut rx = app.subscribe_app_playback();
        app.update_network_state(NetworkState::Cellular).unwrap();
        let (_reader, _t) = app.open_track_reader(&big_track.id).await.unwrap();

        let ev = rx
            .try_recv()
            .expect("expected cellular_hires_warning notice");
        match ev {
            AppPlaybackEvent::Notice { code, message } => {
                assert_eq!(code, "cellular_hires_warning");
                assert!(message.contains("65.0 MiB"));
            }
            other => panic!("expected Notice, got {other:?}"),
        }

        // Offline blocks remote track open when not cached locally
        app.update_network_state(NetworkState::Offline).unwrap();
        let offline_err = app.open_track_reader(&big_track.id).await.err().unwrap();
        assert!(offline_err.to_string().contains("offline"));

        // Local track tracks active_track_id on play and clears on Stop
        let local_tracks = app.list_tracks(10, 0).unwrap();
        let local_tid = local_tracks
            .iter()
            .find(|t| t.source_id == local_src.id)
            .unwrap()
            .id
            .clone();
        app.play_track(&local_tid).await.unwrap();
        assert_eq!(app.active_track_id(), Some(local_tid));
        app.send_audio_command(AudioCommand::Stop);
        assert_eq!(app.active_track_id(), None);
    }

    #[cfg(feature = "youtube-source")]
    #[tokio::test]
    async fn test_youtube_adaptive_quality_selection_and_downgrade_notice_flow() {
        use axum::extract::Query;
        use axum::routing::get;
        use serde_json::json;

        let wav = Arc::new(build_demo_wav());
        let wav_high = wav.clone();
        let wav_std = wav.clone();
        let wav_low = wav.clone();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let base_for_watch = base_url.clone();

        let router = Router::new()
            .route(
                "/watch",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let base = base_for_watch.clone();
                    let len = wav_high.len().to_string();
                    async move {
                        let vid = params.get("v").cloned().unwrap_or_default();
                        let expire = Utc::now().timestamp() + 3600;
                        let player = json!({
                            "playabilityStatus": { "status": "OK" },
                            "streamingData": {
                                "adaptiveFormats": [
                                    {
                                        "itag": 141,
                                        "url": format!("{base}/cdn/{vid}_high_256.m4a?expire={expire}"),
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                        "bitrate": 256000,
                                        "contentLength": len
                                    },
                                    {
                                        "itag": 140,
                                        "url": format!("{base}/cdn/{vid}_std_128.m4a?expire={expire}"),
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                        "bitrate": 128000,
                                        "contentLength": len
                                    },
                                    {
                                        "itag": 139,
                                        "url": format!("{base}/cdn/{vid}_low_48.m4a?expire={expire}"),
                                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                                        "bitrate": 48000,
                                        "contentLength": len
                                    }
                                ]
                            }
                        });
                        format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>")
                    }
                }),
            )
            .route(
                "/cdn/{file}",
                get(move |req: Request| {
                    let data = if req.uri().path().contains("_low_") {
                        wav_low.clone()
                    } else {
                        wav_std.clone()
                    };
                    async move {
                        Response::builder()
                            .status(AxumStatus::OK)
                            .body(axum::body::Body::from((*data).clone()))
                            .unwrap()
                    }
                }),
            );

        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let data_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let yt_src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::YouTube,
            name: "YT ABR".into(),
            config_json: serde_json::to_string(&source_youtube::YouTubeConfig {
                base_url: Some(base_url),
                user_agent: Some("OpenMusicYTTest/1.0".into()),
            })
            .unwrap(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app.db().upsert_source(&yt_src).unwrap();

        let yt_track = Track {
            id: TrackId::new(),
            source_id: yt_src.id.clone(),
            remote_key: "yt_abr_01".into(),
            title: "ABR Track".into(),
            artist: Some("Artist".into()),
            album: None,
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: Some(120_000),
            codec: Some("WAV".into()),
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
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        app.db().upsert_track(&yt_track).unwrap();

        // On Wifi -> selects High (256k)
        app.update_network_state(NetworkState::Wifi).unwrap();
        app.play_track(&yt_track.id).await.unwrap();
        assert_eq!(
            app.active_youtube_quality(),
            Some(source_youtube::AudioQualityPreference::High)
        );

        let mut rx = app.subscribe_app_playback();

        // 1st buffering timeout does not downgrade yet
        assert!(app
            .report_youtube_buffering_timeout(Some(33_500))
            .await
            .unwrap()
            .is_none());

        // 2nd consecutive buffering timeout downgrades High -> Standard and resumes at 34_000ms
        let downgraded = app
            .report_youtube_buffering_timeout(Some(34_000))
            .await
            .unwrap()
            .expect("2nd timeout must downgrade quality");
        assert_eq!(
            downgraded.from_quality,
            source_youtube::AudioQualityPreference::High
        );
        assert_eq!(
            downgraded.to_quality,
            source_youtube::AudioQualityPreference::Standard
        );
        assert_eq!(downgraded.resume_position_ms, 34_000);
        assert!(downgraded.resolved_url.contains("_std_128.m4a"));
        assert_eq!(
            app.active_youtube_quality(),
            Some(source_youtube::AudioQualityPreference::Standard)
        );

        let mut saw_notice = false;
        while let Ok(ev) = rx.try_recv() {
            if let AppPlaybackEvent::Notice { code, message } = ev {
                if code == "youtube_quality_downgraded" {
                    assert!(message.contains("34000ms"));
                    saw_notice = true;
                }
            }
        }
        assert!(saw_notice, "expected youtube_quality_downgraded Notice");

        app.send_audio_command(AudioCommand::Stop);
    }
}
