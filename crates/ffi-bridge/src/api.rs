use crate::frb_generated::StreamSink;
use crate::{
    AppPlaybackEvent, AudioDspSnapshot, BackupImportSummary, CacheStats, NetworkPolicySnapshot,
    NetworkState, OpenMusicApp, PkceStartResult, PlaybackContext, QualityTier, QueueSnapshot,
    RepeatMode, RestoredPlaybackSession, StreamingQualityPolicy, TokenHydrationEntry,
};
use audio_engine::{
    AudioDspOptions, EqPreset, EqualizerConfig, ReplayGainConfig, ReplayGainMode, EQ_BAND_COUNT,
    EQ_MAX_DB, EQ_MIN_DB,
};
use core_model::{
    AudioCommand, PlaybackEvent, PlaybackState, Playlist, PlaylistId, ScanProgress, SourceId,
    SourceKind, SourceRecord, Track, TrackId, TrackPlaybackMeta,
};
use parking_lot::RwLock;
use source_webdav::WebDavConfig;
use std::sync::OnceLock;
use tokio::sync::mpsc;

static APP: OnceLock<RwLock<Option<OpenMusicApp>>> = OnceLock::new();

fn app_slot() -> &'static RwLock<Option<OpenMusicApp>> {
    APP.get_or_init(|| RwLock::new(None))
}

fn require_app() -> Result<OpenMusicApp, String> {
    app_slot()
        .read()
        .clone()
        .ok_or_else(|| "OpenMusicApp is not initialized; call init_app first".to_string())
}

#[flutter_rust_bridge::frb(init)]
pub fn init_utils() {
    flutter_rust_bridge::setup_default_user_utils();
}

// ============================================================================
// FRB v2 DTOs
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKindDto {
    Local,
    WebDav,
    GoogleDrive,
    OneDrive,
    Dropbox,
    S3,
    YouTube,
}

impl From<SourceKind> for SourceKindDto {
    fn from(k: SourceKind) -> Self {
        match k {
            SourceKind::Local => Self::Local,
            SourceKind::WebDav => Self::WebDav,
            SourceKind::GoogleDrive => Self::GoogleDrive,
            SourceKind::OneDrive => Self::OneDrive,
            SourceKind::Dropbox => Self::Dropbox,
            SourceKind::S3 => Self::S3,
            SourceKind::YouTube => Self::YouTube,
        }
    }
}

impl From<SourceKindDto> for SourceKind {
    fn from(k: SourceKindDto) -> Self {
        match k {
            SourceKindDto::Local => Self::Local,
            SourceKindDto::WebDav => Self::WebDav,
            SourceKindDto::GoogleDrive => Self::GoogleDrive,
            SourceKindDto::OneDrive => Self::OneDrive,
            SourceKindDto::Dropbox => Self::Dropbox,
            SourceKindDto::S3 => Self::S3,
            SourceKindDto::YouTube => Self::YouTube,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SourceDto {
    pub id: String,
    pub kind: SourceKindDto,
    pub name: String,
    pub endpoint: String,
    pub track_count: u64,
    pub created_at_ms: i64,
    pub last_synced_at_ms: Option<i64>,
}

fn extract_endpoint(record: &SourceRecord) -> String {
    let parsed: serde_json::Value =
        serde_json::from_str(&record.config_json).unwrap_or(serde_json::Value::Null);
    match record.kind {
        SourceKind::Local => parsed
            .get("root_path")
            .and_then(|v| v.as_str())
            .unwrap_or("/")
            .to_string(),
        SourceKind::WebDav => parsed
            .get("base_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        SourceKind::GoogleDrive => parsed
            .get("root_path")
            .or_else(|| parsed.get("root_folder_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Google Drive")
            .to_string(),
        SourceKind::OneDrive => parsed
            .get("root_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("OneDrive")
            .to_string(),
        SourceKind::Dropbox => parsed
            .get("root_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Dropbox")
            .to_string(),
        SourceKind::S3 => {
            let endpoint = parsed
                .get("endpoint")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let bucket = parsed.get("bucket").and_then(|v| v.as_str()).unwrap_or("");
            if bucket.is_empty() {
                endpoint.to_string()
            } else {
                format!("{}/{}", endpoint.trim_end_matches('/'), bucket)
            }
        }
        SourceKind::YouTube => parsed
            .get("url")
            .or_else(|| parsed.get("playlist_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("YouTube")
            .to_string(),
    }
}

fn source_to_dto(app: &OpenMusicApp, record: SourceRecord) -> SourceDto {
    let track_count = app.count_tracks_by_source(&record.id).unwrap_or(0);
    let endpoint = extract_endpoint(&record);
    SourceDto {
        id: record.id.0,
        kind: record.kind.into(),
        name: record.name,
        endpoint,
        track_count,
        created_at_ms: record.created_at.timestamp_millis(),
        last_synced_at_ms: record.last_synced_at.map(|d| d.timestamp_millis()),
    }
}

#[derive(Debug, Clone)]
pub struct TrackDto {
    pub id: String,
    pub source_id: String,
    pub remote_key: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub duration_ms: Option<u64>,
    pub codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub bitrate_kbps: Option<u32>,
    pub artwork_hash: Option<String>,
    pub rg_track_gain_db: Option<f32>,
    pub rg_track_peak: Option<f32>,
    pub rg_album_gain_db: Option<f32>,
    pub rg_album_peak: Option<f32>,
}

impl From<Track> for TrackDto {
    fn from(t: Track) -> Self {
        Self {
            id: t.id.0,
            source_id: t.source_id.0,
            remote_key: t.remote_key,
            title: t.title,
            artist: t.artist,
            album: t.album,
            album_artist: t.album_artist,
            track_number: t.track_number,
            disc_number: t.disc_number,
            year: t.year,
            genre: t.genre,
            duration_ms: t.duration_ms,
            codec: t.codec,
            sample_rate: t.sample_rate,
            bit_depth: t.bit_depth,
            channels: t.channels,
            bitrate_kbps: t.bitrate_kbps,
            artwork_hash: t.artwork_hash,
            rg_track_gain_db: t.rg_track_gain_db,
            rg_track_peak: t.rg_track_peak,
            rg_album_gain_db: t.rg_album_gain_db,
            rg_album_peak: t.rg_album_peak,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlaylistDto {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub source_id: Option<String>,
    pub external_id: Option<String>,
    pub artwork_hash: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl From<Playlist> for PlaylistDto {
    fn from(p: Playlist) -> Self {
        Self {
            id: p.id.0,
            name: p.name,
            description: p.description,
            source_id: p.source_id.map(|s| s.0),
            external_id: p.external_id,
            artwork_hash: p.artwork_hash,
            created_at_ms: p.created_at.timestamp_millis(),
            updated_at_ms: p.updated_at.timestamp_millis(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanProgressDto {
    pub source_id: String,
    pub scanned_files: u64,
    pub updated_tracks: u64,
    pub skipped_files: u64,
    pub failed_files: u64,
    pub current_path: Option<String>,
    pub is_done: bool,
}

impl From<ScanProgress> for ScanProgressDto {
    fn from(p: ScanProgress) -> Self {
        Self {
            source_id: p.source_id.0,
            scanned_files: p.scanned_files,
            updated_tracks: p.updated_tracks,
            skipped_files: p.skipped_files,
            failed_files: p.failed_files,
            current_path: p.current_path,
            is_done: p.is_done,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackStateDto {
    Idle,
    Buffering,
    Playing,
    Paused,
    Stopped,
    Error,
}

impl From<PlaybackState> for PlaybackStateDto {
    fn from(s: PlaybackState) -> Self {
        match s {
            PlaybackState::Idle => Self::Idle,
            PlaybackState::Buffering => Self::Buffering,
            PlaybackState::Playing => Self::Playing,
            PlaybackState::Paused => Self::Paused,
            PlaybackState::Stopped => Self::Stopped,
            PlaybackState::Error => Self::Error,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrackPlaybackMetaDto {
    pub track_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
    pub extension_hint: Option<String>,
}

impl From<TrackPlaybackMeta> for TrackPlaybackMetaDto {
    fn from(m: TrackPlaybackMeta) -> Self {
        Self {
            track_id: m.track_id.0,
            title: m.title,
            artist: m.artist,
            album: m.album,
            duration_ms: m.duration_ms,
            extension_hint: m.extension_hint,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatModeDto {
    Off,
    All,
    One,
}

impl From<RepeatMode> for RepeatModeDto {
    fn from(r: RepeatMode) -> Self {
        match r {
            RepeatMode::Off => Self::Off,
            RepeatMode::All => Self::All,
            RepeatMode::One => Self::One,
        }
    }
}

impl From<RepeatModeDto> for RepeatMode {
    fn from(r: RepeatModeDto) -> Self {
        match r {
            RepeatModeDto::Off => Self::Off,
            RepeatModeDto::All => Self::All,
            RepeatModeDto::One => Self::One,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlaybackContextDto {
    pub context_type: String,
    pub context_id: String,
    pub context_label: String,
}

impl From<PlaybackContext> for PlaybackContextDto {
    fn from(c: PlaybackContext) -> Self {
        Self {
            context_type: c.context_type,
            context_id: c.context_id,
            context_label: c.context_label,
        }
    }
}

impl From<PlaybackContextDto> for PlaybackContext {
    fn from(c: PlaybackContextDto) -> Self {
        Self {
            context_type: c.context_type,
            context_id: c.context_id,
            context_label: c.context_label,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayGainModeDto {
    Off,
    Track,
    Album,
}

impl From<ReplayGainMode> for ReplayGainModeDto {
    fn from(m: ReplayGainMode) -> Self {
        match m {
            ReplayGainMode::Off => Self::Off,
            ReplayGainMode::Track => Self::Track,
            ReplayGainMode::Album => Self::Album,
        }
    }
}

impl From<ReplayGainModeDto> for ReplayGainMode {
    fn from(m: ReplayGainModeDto) -> Self {
        match m {
            ReplayGainModeDto::Off => Self::Off,
            ReplayGainModeDto::Track => Self::Track,
            ReplayGainModeDto::Album => Self::Album,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReplayGainConfigDto {
    pub mode: ReplayGainModeDto,
    pub preamp_db: f32,
    pub fallback_preamp_db: f32,
    pub prevent_clipping: bool,
}

impl From<ReplayGainConfig> for ReplayGainConfigDto {
    fn from(c: ReplayGainConfig) -> Self {
        Self {
            mode: c.mode.into(),
            preamp_db: c.preamp_db,
            fallback_preamp_db: c.fallback_preamp_db,
            prevent_clipping: c.prevent_clipping,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EqualizerConfigDto {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands_db: Vec<f32>,
    pub balance: f32,
}

impl From<EqualizerConfig> for EqualizerConfigDto {
    fn from(c: EqualizerConfig) -> Self {
        Self {
            enabled: c.enabled,
            preamp_db: c.preamp_db,
            bands_db: c.bands_db.to_vec(),
            balance: c.balance,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EqPresetDto {
    pub id: String,
    pub name: String,
    pub preamp_db: f32,
    pub bands_db: Vec<f32>,
    pub is_builtin: bool,
}

impl From<EqPreset> for EqPresetDto {
    fn from(p: EqPreset) -> Self {
        Self {
            id: p.id,
            name: p.name,
            preamp_db: p.preamp_db,
            bands_db: p.bands_db.to_vec(),
            is_builtin: p.is_builtin,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioDspOptionsDto {
    pub gapless: bool,
    pub crossfade_ms: u32,
    pub high_quality_resampler: bool,
}

impl From<AudioDspOptions> for AudioDspOptionsDto {
    fn from(o: AudioDspOptions) -> Self {
        Self {
            gapless: o.gapless,
            crossfade_ms: o.crossfade_ms,
            high_quality_resampler: o.high_quality_resampler,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioDspSnapshotDto {
    pub replay_gain: ReplayGainConfigDto,
    pub equalizer: EqualizerConfigDto,
    pub speed: f32,
    pub speed_per_track: bool,
    pub options: AudioDspOptionsDto,
    pub active_preset_id: Option<String>,
    pub presets: Vec<EqPresetDto>,
}

impl From<AudioDspSnapshot> for AudioDspSnapshotDto {
    fn from(s: AudioDspSnapshot) -> Self {
        Self {
            replay_gain: s.replay_gain.into(),
            equalizer: s.equalizer.into(),
            speed: s.speed,
            speed_per_track: s.speed_per_track,
            options: s.options.into(),
            active_preset_id: s.active_preset_id,
            presets: s.presets.into_iter().map(EqPresetDto::from).collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct QueueSnapshotDto {
    pub tracks: Vec<TrackDto>,
    pub current_index: Option<u32>,
    pub shuffle: bool,
    pub repeat_mode: RepeatModeDto,
    pub context: Option<PlaybackContextDto>,
}

impl From<QueueSnapshot> for QueueSnapshotDto {
    fn from(q: QueueSnapshot) -> Self {
        Self {
            tracks: q.tracks.into_iter().map(TrackDto::from).collect(),
            current_index: q.current_index.map(|i| i as u32),
            shuffle: q.shuffle,
            repeat_mode: q.repeat_mode.into(),
            context: q.context.map(PlaybackContextDto::from),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestoredPlaybackSessionDto {
    pub queue: QueueSnapshotDto,
    pub current_track: Option<TrackDto>,
    pub position_ms: u64,
    pub speed: f32,
    pub context: Option<PlaybackContextDto>,
}

impl From<RestoredPlaybackSession> for RestoredPlaybackSessionDto {
    fn from(r: RestoredPlaybackSession) -> Self {
        Self {
            queue: r.queue.into(),
            current_track: r.current_track.map(TrackDto::from),
            position_ms: r.position_ms,
            speed: r.speed,
            context: r.context.map(PlaybackContextDto::from),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PlaybackEventDto {
    StateChanged {
        state: PlaybackStateDto,
    },
    PositionUpdated {
        position_ms: u64,
        duration_ms: Option<u64>,
        buffered_bytes: u64,
        total_bytes: Option<u64>,
    },
    TrackChanged {
        meta: Option<TrackPlaybackMetaDto>,
    },
    TrackFinished {
        track_id: String,
    },
    QueueUpdated {
        queue: QueueSnapshotDto,
    },
    SpeedChanged {
        speed: f32,
    },
    Notice {
        code: String,
        message: String,
    },
    Error {
        message: String,
    },
}

impl From<AppPlaybackEvent> for PlaybackEventDto {
    fn from(ev: AppPlaybackEvent) -> Self {
        match ev {
            AppPlaybackEvent::Playback(pe) => match pe {
                PlaybackEvent::StateChanged(s) => Self::StateChanged { state: s.into() },
                PlaybackEvent::PositionUpdated {
                    position_ms,
                    duration_ms,
                    buffered_bytes,
                    total_bytes,
                } => Self::PositionUpdated {
                    position_ms,
                    duration_ms,
                    buffered_bytes,
                    total_bytes,
                },
                PlaybackEvent::TrackChanged(meta) => Self::TrackChanged {
                    meta: meta.map(TrackPlaybackMetaDto::from),
                },
                PlaybackEvent::TrackFinished(id) => Self::TrackFinished { track_id: id.0 },
                PlaybackEvent::Error(message) => Self::Error { message },
            },
            AppPlaybackEvent::QueueUpdated(q) => Self::QueueUpdated { queue: q.into() },
            AppPlaybackEvent::SpeedChanged(speed) => Self::SpeedChanged { speed },
            AppPlaybackEvent::Notice { code, message } => Self::Notice { code, message },
        }
    }
}

// ============================================================================
// Phase 3B DTOs (Cache / Network Policy / Backup)
// ============================================================================

#[derive(Debug, Clone)]
pub struct CacheStatsDto {
    pub unpinned_bytes: u64,
    pub pinned_bytes: u64,
    pub total_bytes: u64,
    pub quota_bytes: u64,
    pub unpinned_track_count: u64,
    pub pinned_track_count: u64,
}

impl From<CacheStats> for CacheStatsDto {
    fn from(s: CacheStats) -> Self {
        Self {
            unpinned_bytes: s.unpinned_bytes,
            pinned_bytes: s.pinned_bytes,
            total_bytes: s.total_bytes,
            quota_bytes: s.quota_bytes,
            unpinned_track_count: s.unpinned_track_count,
            pinned_track_count: s.pinned_track_count,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkStateDto {
    Wifi,
    Cellular,
    Offline,
}

impl From<NetworkState> for NetworkStateDto {
    fn from(s: NetworkState) -> Self {
        match s {
            NetworkState::Wifi => Self::Wifi,
            NetworkState::Cellular => Self::Cellular,
            NetworkState::Offline => Self::Offline,
        }
    }
}

impl From<NetworkStateDto> for NetworkState {
    fn from(s: NetworkStateDto) -> Self {
        match s {
            NetworkStateDto::Wifi => Self::Wifi,
            NetworkStateDto::Cellular => Self::Cellular,
            NetworkStateDto::Offline => Self::Offline,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityTierDto {
    Auto,
    Lossless,
    High,
    Standard,
    Low,
}

impl From<QualityTier> for QualityTierDto {
    fn from(q: QualityTier) -> Self {
        match q {
            QualityTier::Auto => Self::Auto,
            QualityTier::Lossless => Self::Lossless,
            QualityTier::High => Self::High,
            QualityTier::Standard => Self::Standard,
            QualityTier::Low => Self::Low,
        }
    }
}

impl From<QualityTierDto> for QualityTier {
    fn from(q: QualityTierDto) -> Self {
        match q {
            QualityTierDto::Auto => Self::Auto,
            QualityTierDto::Lossless => Self::Lossless,
            QualityTierDto::High => Self::High,
            QualityTierDto::Standard => Self::Standard,
            QualityTierDto::Low => Self::Low,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StreamingQualityPolicyDto {
    pub wifi_quality: QualityTierDto,
    pub cellular_quality: QualityTierDto,
    pub wifi_only_prefetch: bool,
    pub wifi_only_metadata_scan: bool,
    pub cellular_hires_warning_mb: u32,
    pub prefer_offline_cache: bool,
}

impl From<StreamingQualityPolicy> for StreamingQualityPolicyDto {
    fn from(p: StreamingQualityPolicy) -> Self {
        Self {
            wifi_quality: p.wifi_quality.into(),
            cellular_quality: p.cellular_quality.into(),
            wifi_only_prefetch: p.wifi_only_prefetch,
            wifi_only_metadata_scan: p.wifi_only_metadata_scan,
            cellular_hires_warning_mb: p.cellular_hires_warning_mb,
            prefer_offline_cache: p.prefer_offline_cache,
        }
    }
}

impl From<StreamingQualityPolicyDto> for StreamingQualityPolicy {
    fn from(p: StreamingQualityPolicyDto) -> Self {
        Self {
            wifi_quality: p.wifi_quality.into(),
            cellular_quality: p.cellular_quality.into(),
            wifi_only_prefetch: p.wifi_only_prefetch,
            wifi_only_metadata_scan: p.wifi_only_metadata_scan,
            cellular_hires_warning_mb: p.cellular_hires_warning_mb,
            prefer_offline_cache: p.prefer_offline_cache,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NetworkPolicySnapshotDto {
    pub network_state: NetworkStateDto,
    pub ewma_throughput_kbps: u64,
    pub effective_quality: QualityTierDto,
    pub recommended_prefetch_chunks: u32,
    pub policy: StreamingQualityPolicyDto,
}

impl From<NetworkPolicySnapshot> for NetworkPolicySnapshotDto {
    fn from(s: NetworkPolicySnapshot) -> Self {
        Self {
            network_state: s.network_state.into(),
            ewma_throughput_kbps: s.ewma_throughput_kbps,
            effective_quality: s.effective_quality.into(),
            recommended_prefetch_chunks: s.recommended_prefetch_chunks,
            policy: s.policy.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BackupImportSummaryDto {
    pub settings_restored: u32,
    pub playlists_restored: u32,
    pub sources_restored: u32,
    pub skipped_sensitive_fields: u32,
}

impl From<BackupImportSummary> for BackupImportSummaryDto {
    fn from(s: BackupImportSummary) -> Self {
        Self {
            settings_restored: s.settings_restored,
            playlists_restored: s.playlists_restored,
            sources_restored: s.sources_restored,
            skipped_sensitive_fields: s.skipped_sensitive_fields,
        }
    }
}

#[derive(Debug, Clone)]
pub enum AudioCommandDto {
    Pause,
    Resume,
    Stop,
    SeekMs { position_ms: u64 },
    SetVolume { volume: f32 },
}

impl From<AudioCommandDto> for AudioCommand {
    fn from(c: AudioCommandDto) -> Self {
        match c {
            AudioCommandDto::Pause => Self::Pause,
            AudioCommandDto::Resume => Self::Resume,
            AudioCommandDto::Stop => Self::Stop,
            AudioCommandDto::SeekMs { position_ms } => Self::SeekMs(position_ms),
            AudioCommandDto::SetVolume { volume } => Self::SetVolume(volume),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PkceStartResultDto {
    pub session_id: String,
    pub authorize_url: String,
    pub state: String,
}

impl From<PkceStartResult> for PkceStartResultDto {
    fn from(r: PkceStartResult) -> Self {
        Self {
            session_id: r.session_id,
            authorize_url: r.authorize_url,
            state: r.state,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TokenHydrationEntryDto {
    pub source_id: String,
    pub token_json: String,
}

impl From<TokenHydrationEntryDto> for TokenHydrationEntry {
    fn from(e: TokenHydrationEntryDto) -> Self {
        Self {
            source_id: e.source_id,
            token_json: e.token_json,
        }
    }
}

impl From<TokenHydrationEntry> for TokenHydrationEntryDto {
    fn from(e: TokenHydrationEntry) -> Self {
        Self {
            source_id: e.source_id,
            token_json: e.token_json,
        }
    }
}

// ============================================================================
// FRB v2 Exported Async / Sync API
// ============================================================================

pub async fn init_app(data_dir: String) -> Result<(), String> {
    let app = OpenMusicApp::open(data_dir).map_err(|e| e.to_string())?;
    *app_slot().write() = Some(app);
    Ok(())
}

pub async fn list_sources() -> Result<Vec<SourceDto>, String> {
    let app = require_app()?;
    let records = app.list_sources().map_err(|e| e.to_string())?;
    Ok(records
        .into_iter()
        .map(|r| source_to_dto(&app, r))
        .collect())
}

pub async fn delete_source(source_id: String) -> Result<(), String> {
    let app = require_app()?;
    app.delete_source(&SourceId(source_id))
        .map_err(|e| e.to_string())
}

pub async fn add_local_source(name: String, root_path: String) -> Result<SourceDto, String> {
    let app = require_app()?;
    let rec = app
        .add_local_source(name, root_path)
        .await
        .map_err(|e| e.to_string())?;
    Ok(source_to_dto(&app, rec))
}

pub async fn add_webdav_source(
    name: String,
    base_url: String,
    username: Option<String>,
    password: Option<String>,
) -> Result<SourceDto, String> {
    let app = require_app()?;
    let rec = app
        .add_webdav_source(
            name,
            WebDavConfig {
                base_url,
                username,
                password,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(source_to_dto(&app, rec))
}

pub async fn start_cloud_oauth(
    kind: SourceKindDto,
    name: String,
    client_id: String,
    redirect_uri: String,
    root_path: Option<String>,
) -> Result<PkceStartResultDto, String> {
    let app = require_app()?;
    app.start_cloud_oauth(kind.into(), name, client_id, redirect_uri, root_path)
        .map(PkceStartResultDto::from)
        .map_err(|e| e.to_string())
}

pub async fn complete_cloud_oauth(
    session_id: String,
    returned_state: String,
    code: String,
) -> Result<SourceDto, String> {
    let app = require_app()?;
    let rec = app
        .complete_cloud_oauth(session_id, returned_state, code)
        .await
        .map_err(|e| e.to_string())?;
    Ok(source_to_dto(&app, rec))
}

#[allow(clippy::too_many_arguments)]
pub async fn add_s3_source(
    name: String,
    endpoint: String,
    region: String,
    bucket: String,
    prefix: Option<String>,
    access_key_id: String,
    secret_access_key: String,
    path_style: bool,
) -> Result<SourceDto, String> {
    let app = require_app()?;
    let rec = app
        .add_s3_source(
            name,
            endpoint,
            region,
            bucket,
            prefix,
            access_key_id,
            secret_access_key,
            path_style,
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(source_to_dto(&app, rec))
}

pub async fn hydrate_source_tokens(entries: Vec<TokenHydrationEntryDto>) -> Result<(), String> {
    let app = require_app()?;
    let mapped = entries.into_iter().map(TokenHydrationEntry::from).collect();
    app.hydrate_source_tokens(mapped).map_err(|e| e.to_string())
}

pub async fn export_source_tokens() -> Result<Vec<TokenHydrationEntryDto>, String> {
    let app = require_app()?;
    app.export_source_tokens()
        .map(|entries| {
            entries
                .into_iter()
                .map(TokenHydrationEntryDto::from)
                .collect()
        })
        .map_err(|e| e.to_string())
}

pub async fn save_token_vault(payload: String) -> Result<(), String> {
    let app = require_app()?;
    app.save_token_vault(&payload).map_err(|e| e.to_string())
}

pub async fn load_token_vault() -> Result<Option<String>, String> {
    let app = require_app()?;
    app.load_token_vault().map_err(|e| e.to_string())
}

pub async fn scan_source(
    source_id: String,
    sink: StreamSink<ScanProgressDto>,
) -> Result<ScanProgressDto, String> {
    let app = require_app()?;
    let (tx, mut rx) = mpsc::channel::<ScanProgress>(128);
    let forwarder = tokio::spawn(async move {
        while let Some(progress) = rx.recv().await {
            if sink.add(ScanProgressDto::from(progress)).is_err() {
                break;
            }
        }
    });

    let result = app
        .scan_source(&SourceId(source_id), Some(tx))
        .await
        .map(ScanProgressDto::from)
        .map_err(|e| e.to_string());

    let _ = forwarder.await;
    result
}

pub async fn list_tracks(limit: u32, offset: u32) -> Result<Vec<TrackDto>, String> {
    let app = require_app()?;
    app.list_tracks(limit, offset)
        .map(|v| v.into_iter().map(TrackDto::from).collect())
        .map_err(|e| e.to_string())
}

pub async fn search_tracks(query: String, limit: u32) -> Result<Vec<TrackDto>, String> {
    let app = require_app()?;
    app.search_tracks(&query, limit)
        .map(|v| v.into_iter().map(TrackDto::from).collect())
        .map_err(|e| e.to_string())
}

pub async fn list_playlists() -> Result<Vec<PlaylistDto>, String> {
    let app = require_app()?;
    app.list_playlists()
        .map(|v| v.into_iter().map(PlaylistDto::from).collect())
        .map_err(|e| e.to_string())
}

pub async fn create_playlist(
    name: String,
    description: Option<String>,
) -> Result<PlaylistDto, String> {
    let app = require_app()?;
    app.create_playlist(name, description)
        .map(PlaylistDto::from)
        .map_err(|e| e.to_string())
}

pub async fn delete_playlist(playlist_id: String) -> Result<(), String> {
    let app = require_app()?;
    app.delete_playlist(&PlaylistId(playlist_id))
        .map_err(|e| e.to_string())
}

pub async fn update_playlist(
    playlist_id: String,
    name: String,
    description: Option<String>,
) -> Result<PlaylistDto, String> {
    let app = require_app()?;
    app.update_playlist(&PlaylistId(playlist_id), name, description)
        .map(PlaylistDto::from)
        .map_err(|e| e.to_string())
}

pub async fn list_playlist_tracks(playlist_id: String) -> Result<Vec<TrackDto>, String> {
    let app = require_app()?;
    app.list_playlist_tracks(&PlaylistId(playlist_id))
        .map(|v| v.into_iter().map(TrackDto::from).collect())
        .map_err(|e| e.to_string())
}

pub async fn add_track_to_playlist(playlist_id: String, track_id: String) -> Result<(), String> {
    let app = require_app()?;
    app.add_track_to_playlist(&PlaylistId(playlist_id), &TrackId(track_id))
        .map_err(|e| e.to_string())
}

pub async fn add_tracks_to_playlist(
    playlist_id: String,
    track_ids: Vec<String>,
) -> Result<u32, String> {
    let app = require_app()?;
    let ids: Vec<TrackId> = track_ids.into_iter().map(TrackId).collect();
    app.add_tracks_to_playlist(&PlaylistId(playlist_id), &ids)
        .map(|n| n as u32)
        .map_err(|e| e.to_string())
}

pub async fn remove_track_from_playlist(playlist_id: String, position: i64) -> Result<(), String> {
    let app = require_app()?;
    app.remove_track_from_playlist(&PlaylistId(playlist_id), position)
        .map_err(|e| e.to_string())
}

pub async fn remove_tracks_from_playlist(
    playlist_id: String,
    positions: Vec<i64>,
) -> Result<u32, String> {
    let app = require_app()?;
    app.remove_tracks_from_playlist(&PlaylistId(playlist_id), &positions)
        .map(|n| n as u32)
        .map_err(|e| e.to_string())
}

pub async fn reorder_playlist_tracks(
    playlist_id: String,
    track_ids: Vec<String>,
) -> Result<(), String> {
    let app = require_app()?;
    let ids: Vec<TrackId> = track_ids.into_iter().map(TrackId).collect();
    app.reorder_playlist_tracks(&PlaylistId(playlist_id), &ids)
        .map_err(|e| e.to_string())
}

pub async fn artwork_file_path(artwork_hash: String) -> Result<Option<String>, String> {
    let app = require_app()?;
    Ok(app
        .artwork_file_path(&artwork_hash)
        .map(|p| p.to_string_lossy().into_owned()))
}

#[flutter_rust_bridge::frb(sync)]
pub fn is_youtube_enabled() -> bool {
    cfg!(feature = "youtube-source")
}

pub async fn import_youtube_playlist(
    url_or_id: String,
    name: Option<String>,
) -> Result<PlaylistDto, String> {
    let app = require_app()?;
    app.import_youtube_playlist(url_or_id, name)
        .await
        .map(PlaylistDto::from)
        .map_err(|e| e.to_string())
}

pub async fn subscribe_playback(sink: StreamSink<PlaybackEventDto>) -> Result<(), String> {
    let app = require_app()?;
    let mut rx = app.subscribe_app_playback();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if sink.add(PlaybackEventDto::from(ev)).is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!("playback stream lagged by {n} events");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    Ok(())
}

pub async fn play_track(track_id: String) -> Result<(), String> {
    let app = require_app()?;
    app.play_track(&TrackId(track_id))
        .await
        .map_err(|e| e.to_string())
}

pub async fn play_track_from_position(
    track_id: String,
    start_position_ms: u64,
) -> Result<(), String> {
    let app = require_app()?;
    app.play_track_from_position(&TrackId(track_id), start_position_ms)
        .await
        .map_err(|e| e.to_string())
}

pub async fn send_audio_command(cmd: AudioCommandDto) -> Result<(), String> {
    let app = require_app()?;
    app.send_audio_command(cmd.into());
    Ok(())
}

// ============================================================================
// Phase 3A Audio DSP & Preset Controls
// ============================================================================

pub async fn set_replay_gain_config(
    mode: ReplayGainModeDto,
    preamp_db: f32,
    fallback_preamp_db: f32,
    prevent_clipping: bool,
) -> Result<(), String> {
    let app = require_app()?;
    app.set_replay_gain_config(ReplayGainConfig {
        mode: mode.into(),
        preamp_db,
        fallback_preamp_db,
        prevent_clipping,
    })
    .map_err(|e| e.to_string())
}

pub async fn set_equalizer_config(
    enabled: bool,
    preamp_db: f32,
    bands_db: Vec<f32>,
    balance: f32,
) -> Result<(), String> {
    let app = require_app()?;
    let mut bands = [0.0f32; EQ_BAND_COUNT];
    for (i, &val) in bands_db.iter().take(EQ_BAND_COUNT).enumerate() {
        bands[i] = if val.is_finite() {
            val.clamp(EQ_MIN_DB, EQ_MAX_DB)
        } else {
            0.0
        };
    }
    app.set_equalizer_config(EqualizerConfig {
        enabled,
        preamp_db,
        bands_db: bands,
        balance,
    })
    .map_err(|e| e.to_string())
}

pub async fn set_playback_speed(speed: f32) -> Result<f32, String> {
    let app = require_app()?;
    app.set_playback_speed(speed).map_err(|e| e.to_string())
}

pub async fn set_playback_speed_scope(per_track: bool) -> Result<(), String> {
    let app = require_app()?;
    app.set_playback_speed_scope(per_track)
        .map_err(|e| e.to_string())
}

pub async fn set_audio_dsp_options(
    gapless: bool,
    crossfade_ms: u32,
    high_quality_resampler: bool,
) -> Result<(), String> {
    let app = require_app()?;
    app.set_audio_dsp_options(AudioDspOptions {
        gapless,
        crossfade_ms,
        high_quality_resampler,
    })
    .map_err(|e| e.to_string())
}

pub async fn get_audio_dsp_snapshot() -> Result<AudioDspSnapshotDto, String> {
    let app = require_app()?;
    app.get_audio_dsp_snapshot()
        .map(AudioDspSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn save_custom_eq_preset(
    id: String,
    name: String,
    preamp_db: f32,
    bands_db: Vec<f32>,
) -> Result<Vec<EqPresetDto>, String> {
    let app = require_app()?;
    app.save_custom_eq_preset(id, name, preamp_db, bands_db)
        .map(|v| v.into_iter().map(EqPresetDto::from).collect())
        .map_err(|e| e.to_string())
}

pub async fn delete_custom_eq_preset(id: String) -> Result<Vec<EqPresetDto>, String> {
    let app = require_app()?;
    app.delete_custom_eq_preset(&id)
        .map(|v| v.into_iter().map(EqPresetDto::from).collect())
        .map_err(|e| e.to_string())
}

pub async fn select_eq_preset(preset_id: String) -> Result<AudioDspSnapshotDto, String> {
    let app = require_app()?;
    app.select_eq_preset(&preset_id)
        .map(AudioDspSnapshotDto::from)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Phase 3A Queue Operations & Context Memory
// ============================================================================

pub async fn play_next(track_id: String) -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    app.play_next(&TrackId(track_id))
        .map(QueueSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn enqueue_tracks(track_ids: Vec<String>) -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    let ids: Vec<TrackId> = track_ids.into_iter().map(TrackId).collect();
    app.enqueue_tracks(&ids)
        .map(QueueSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn remove_queue_item(index: u32) -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    app.remove_queue_item(index as usize)
        .await
        .map(QueueSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn clear_queue() -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    app.clear_queue()
        .map(QueueSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn set_playback_context(
    context_type: String,
    context_id: String,
    context_label: String,
) -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    let ctx = if context_type.trim().is_empty() || context_id.trim().is_empty() {
        None
    } else {
        Some(PlaybackContext {
            context_type,
            context_id,
            context_label,
        })
    };
    app.set_playback_context(ctx)
        .map(QueueSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn restore_playback_session() -> Result<Option<RestoredPlaybackSessionDto>, String> {
    let app = require_app()?;
    app.restore_playback_session()
        .map(|opt| opt.map(RestoredPlaybackSessionDto::from))
        .map_err(|e| e.to_string())
}

pub async fn persist_playback_session(position_ms: Option<u64>) -> Result<(), String> {
    let app = require_app()?;
    app.persist_playback_session(position_ms)
        .map_err(|e| e.to_string())
}

pub async fn set_queue(
    track_ids: Vec<String>,
    start_index: Option<u32>,
) -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    let ids: Vec<TrackId> = track_ids.into_iter().map(TrackId).collect();
    app.set_queue(&ids, start_index.map(|i| i as usize))
        .map(QueueSnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn next_track() -> Result<Option<TrackDto>, String> {
    let app = require_app()?;
    app.next_track()
        .await
        .map(|opt| opt.map(TrackDto::from))
        .map_err(|e| e.to_string())
}

pub async fn previous_track() -> Result<Option<TrackDto>, String> {
    let app = require_app()?;
    app.previous_track()
        .await
        .map(|opt| opt.map(TrackDto::from))
        .map_err(|e| e.to_string())
}

pub async fn set_playback_mode(
    shuffle: bool,
    repeat_mode: RepeatModeDto,
) -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    Ok(QueueSnapshotDto::from(
        app.set_playback_mode(shuffle, repeat_mode.into()),
    ))
}

pub async fn get_queue_snapshot() -> Result<QueueSnapshotDto, String> {
    let app = require_app()?;
    Ok(QueueSnapshotDto::from(app.get_queue_snapshot()))
}

// ============================================================================
// Phase 3B Cache Quota, LRU & Offline Pin
// ============================================================================

pub async fn get_cache_stats() -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    app.get_cache_stats()
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn set_cache_quota_bytes(bytes: u64) -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    app.set_cache_quota_bytes(bytes)
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn clear_unpinned_cache() -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    app.clear_unpinned_cache()
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn pin_track(track_id: String) -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    app.pin_track(&TrackId(track_id))
        .await
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn unpin_track(track_id: String) -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    app.unpin_track(&TrackId(track_id))
        .await
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn pin_tracks(track_ids: Vec<String>) -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    let ids: Vec<TrackId> = track_ids.into_iter().map(TrackId).collect();
    app.pin_tracks(&ids)
        .await
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn unpin_tracks(track_ids: Vec<String>) -> Result<CacheStatsDto, String> {
    let app = require_app()?;
    let ids: Vec<TrackId> = track_ids.into_iter().map(TrackId).collect();
    app.unpin_tracks(&ids)
        .await
        .map(CacheStatsDto::from)
        .map_err(|e| e.to_string())
}

pub async fn list_pinned_track_ids() -> Result<Vec<String>, String> {
    let app = require_app()?;
    app.list_pinned_track_ids()
        .map(|ids| ids.into_iter().map(|id| id.0).collect())
        .map_err(|e| e.to_string())
}

// ============================================================================
// Phase 3B Network State & Adaptive Bitrate Policy
// ============================================================================

pub async fn update_network_state(
    state: NetworkStateDto,
) -> Result<NetworkPolicySnapshotDto, String> {
    let app = require_app()?;
    app.update_network_state(state.into())
        .map(NetworkPolicySnapshotDto::from)
        .map_err(|e| e.to_string())
}

pub async fn set_streaming_quality_policy(
    wifi_quality: QualityTierDto,
    cellular_quality: QualityTierDto,
    wifi_only_prefetch: bool,
    wifi_only_metadata_scan: bool,
    cellular_hires_warning_mb: u32,
    prefer_offline_cache: bool,
) -> Result<NetworkPolicySnapshotDto, String> {
    let app = require_app()?;
    app.set_streaming_quality_policy(StreamingQualityPolicy {
        wifi_quality: wifi_quality.into(),
        cellular_quality: cellular_quality.into(),
        wifi_only_prefetch,
        wifi_only_metadata_scan,
        cellular_hires_warning_mb,
        prefer_offline_cache,
    })
    .map(NetworkPolicySnapshotDto::from)
    .map_err(|e| e.to_string())
}

pub async fn get_network_policy_snapshot() -> Result<NetworkPolicySnapshotDto, String> {
    let app = require_app()?;
    app.get_network_policy_snapshot()
        .map(NetworkPolicySnapshotDto::from)
        .map_err(|e| e.to_string())
}

// ============================================================================
// Phase 3B Config & Playlist Backup / Restore (Local JSON & WebDAV)
// ============================================================================

pub async fn export_app_backup_json() -> Result<String, String> {
    let app = require_app()?;
    app.export_app_backup_json().map_err(|e| e.to_string())
}

pub async fn import_app_backup_json(payload: String) -> Result<BackupImportSummaryDto, String> {
    let app = require_app()?;
    app.import_app_backup_json(&payload)
        .map(BackupImportSummaryDto::from)
        .map_err(|e| e.to_string())
}

pub async fn backup_config_to_webdav(
    source_id: String,
    remote_path: String,
) -> Result<String, String> {
    let app = require_app()?;
    app.backup_config_to_webdav(&SourceId(source_id), &remote_path)
        .await
        .map_err(|e| e.to_string())
}

pub async fn restore_config_from_webdav(
    source_id: String,
    remote_path: String,
) -> Result<BackupImportSummaryDto, String> {
    let app = require_app()?;
    app.restore_config_from_webdav(&SourceId(source_id), &remote_path)
        .await
        .map(BackupImportSummaryDto::from)
        .map_err(|e| e.to_string())
}
