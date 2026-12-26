//! Frozen domain contracts shared across all Open Music crates.
//!
//! Phase 2 Swarm workers and plugins implement against these types and traits
//! without needing to modify this crate.

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// Strongly-Typed Identifiers
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SourceId(pub String);

impl SourceId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

impl Default for SourceId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TrackId(pub String);

impl TrackId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

impl Default for TrackId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlaylistId(pub String);

impl PlaylistId {
    pub fn new() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

impl Default for PlaylistId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for PlaylistId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ============================================================================
// Source & Library Domain Models
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Local,
    WebDav,
    GoogleDrive,
    OneDrive,
    Dropbox,
    S3,
    YouTube,
}

impl SourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::WebDav => "webdav",
            Self::GoogleDrive => "gdrive",
            Self::OneDrive => "onedrive",
            Self::Dropbox => "dropbox",
            Self::S3 => "s3",
            Self::YouTube => "youtube",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "webdav" => Some(Self::WebDav),
            "gdrive" => Some(Self::GoogleDrive),
            "onedrive" => Some(Self::OneDrive),
            "dropbox" => Some(Self::Dropbox),
            "s3" => Some(Self::S3),
            "youtube" => Some(Self::YouTube),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRecord {
    pub id: SourceId,
    pub kind: SourceKind,
    pub name: String,
    /// Non-secret JSON config (e.g., root path, WebDAV base URL, bucket name).
    /// Secrets/tokens live in platform secure storage via `TokenProvider`.
    pub config_json: String,
    pub created_at: DateTime<Utc>,
    pub last_synced_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub source_id: SourceId,
    /// Path relative to source root (for FileSystemSource) or item key/video ID (for CatalogSource).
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
    pub file_size: Option<u64>,
    pub etag: Option<String>,
    pub mtime: Option<i64>,
    pub artwork_hash: Option<String>,
    #[serde(default)]
    pub rg_track_gain_db: Option<f32>,
    #[serde(default)]
    pub rg_track_peak: Option<f32>,
    #[serde(default)]
    pub rg_album_gain_db: Option<f32>,
    #[serde(default)]
    pub rg_album_peak: Option<f32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub id: PlaylistId,
    pub name: String,
    pub description: Option<String>,
    pub source_id: Option<SourceId>,
    pub external_id: Option<String>,
    pub artwork_hash: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub mtime: Option<i64>,
    pub content_type: Option<String>,
}

/// Result of a native incremental/flat sync operation (e.g. Google Drive `changes.list`,
/// OneDrive `/delta`, Dropbox `list_folder/continue`, or S3 flat `ListObjectsV2`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RemoteSyncDelta {
    /// Opaque cursor/token to persist after applying this sync batch.
    pub next_cursor: String,
    /// When `true`, `entries` is a complete flat snapshot of all in-scope non-directory files
    /// (tracks missing from `entries` can be pruned). When `false`, `entries` contains only
    /// added/modified items since the previous cursor, while `renamed_paths` and `removed_paths`
    /// describe moves/renames and deletions.
    pub is_full_snapshot: bool,
    /// Added or updated non-directory entries (media files and relevant sidecar images).
    pub entries: Vec<RemoteEntry>,
    /// Logical `(old_path, new_path)` pairs for files or folder descendants renamed/moved in-place.
    #[serde(default)]
    pub renamed_paths: Vec<(String, String)>,
    /// Logical paths deleted, trashed, or moved out of the configured root scope.
    #[serde(default)]
    pub removed_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogTrack {
    pub item_key: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogPlaylist {
    pub external_id: String,
    pub name: String,
    pub description: Option<String>,
    pub thumbnail_url: Option<String>,
    pub tracks: Vec<CatalogTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedStream {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub content_length: Option<u64>,
    pub mime_type: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub supports_range: bool,
    #[serde(default)]
    pub loudness_db: Option<f32>,
    #[serde(default)]
    pub rg_track_gain_db: Option<f32>,
}

// ============================================================================
// Dual Source Traits & Auth Provider
// ============================================================================

#[derive(Debug, Error)]
pub enum SourceError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("range not supported for: {0}")]
    RangeNotSupported(String),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("source error: {0}")]
    Other(String),
}

/// Trait for filesystem-like media sources: Local, WebDAV, Google Drive, OneDrive, Dropbox, S3.
#[async_trait]
pub trait FileSystemSource: Send + Sync {
    fn source_id(&self) -> &SourceId;
    fn kind(&self) -> SourceKind;
    async fn test_connection(&self) -> Result<(), SourceError>;
    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError>;
    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError>;
    /// Read `[offset, offset + len)` bytes. May return fewer bytes at EOF.
    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError>;

    /// Optional native incremental/flat sync hook (e.g. Google Drive `changes.list`).
    ///
    /// Returning `Ok(None)` indicates this source does not support native delta sync,
    /// so `MetadataScanner` falls back to concurrent recursive `list_dir` traversal.
    async fn list_changes(
        &self,
        _cursor: Option<&str>,
    ) -> Result<Option<RemoteSyncDelta>, SourceError> {
        Ok(None)
    }
}

/// Trait for catalog/streaming sources: YouTube Playlists, future Subsonic/Navidrome.
#[async_trait]
pub trait CatalogSource: Send + Sync {
    fn source_id(&self) -> &SourceId;
    fn kind(&self) -> SourceKind;
    async fn fetch_playlist(&self, external_id: &str) -> Result<CatalogPlaylist, SourceError>;
    async fn resolve_stream(&self, item_key: &str) -> Result<ResolvedStream, SourceError>;
}

/// Platform-backed secure credential/token provider (Keychain / Keystore / Credential Manager).
#[async_trait]
pub trait TokenProvider: Send + Sync {
    async fn get_access_token(&self, source_id: &SourceId) -> Result<String, SourceError>;
    async fn refresh_access_token(&self, source_id: &SourceId) -> Result<String, SourceError>;
}

// ============================================================================
// Audio Engine Command & Event Contracts (Scheme A)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Idle,
    Buffering,
    Playing,
    Paused,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackPlaybackMeta {
    pub track_id: TrackId,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<u64>,
    /// File extension hint (e.g., "flac", "m4a", "wav", "mp3", "opus") for Symphonia probing.
    pub extension_hint: Option<String>,
    #[serde(default)]
    pub rg_track_gain_db: Option<f32>,
    #[serde(default)]
    pub rg_track_peak: Option<f32>,
    #[serde(default)]
    pub rg_album_gain_db: Option<f32>,
    #[serde(default)]
    pub rg_album_peak: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AudioCommand {
    Pause,
    Resume,
    Stop,
    SeekMs(u64),
    SetVolume(f32),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PlaybackEvent {
    StateChanged(PlaybackState),
    PositionUpdated {
        position_ms: u64,
        duration_ms: Option<u64>,
        buffered_bytes: u64,
        total_bytes: Option<u64>,
    },
    TrackChanged(Option<TrackPlaybackMeta>),
    TrackFinished(TrackId),
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanProgress {
    pub source_id: SourceId,
    pub scanned_files: u64,
    pub updated_tracks: u64,
    pub skipped_files: u64,
    pub failed_files: u64,
    pub current_path: Option<String>,
    pub is_done: bool,
}

/// Audio file extensions recognized by the metadata scanner.
pub const SUPPORTED_AUDIO_EXTENSIONS: &[&str] = &[
    "flac", "alac", "m4a", "wav", "mp3", "ogg", "opus", "aac", "aiff", "aif", "wv",
];

/// ISO-BMFF video container extensions supported for audio extraction & library indexing.
pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov"];

/// Sidecar cover image extensions in priority order (`jpg` > `jpeg` > `png` > `webp`).
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp"];

/// Extract the lowercased file extension from the basename of `path`, returning `None`
/// for extensionless filenames or dotfiles (e.g. `.mp4`).
pub fn path_extension_lower(path: &str) -> Option<String> {
    let filename = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (stem, ext) = filename.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

pub fn is_supported_audio_path(path: &str) -> bool {
    path_extension_lower(path)
        .map(|ext| SUPPORTED_AUDIO_EXTENSIONS.iter().any(|&e| e == ext))
        .unwrap_or(false)
}

pub fn is_supported_video_path(path: &str) -> bool {
    path_extension_lower(path)
        .map(|ext| SUPPORTED_VIDEO_EXTENSIONS.iter().any(|&e| e == ext))
        .unwrap_or(false)
}

pub fn is_supported_media_path(path: &str) -> bool {
    is_supported_audio_path(path) || is_supported_video_path(path)
}

pub fn is_supported_image_path(path: &str) -> bool {
    path_extension_lower(path)
        .map(|ext| SUPPORTED_IMAGE_EXTENSIONS.iter().any(|&e| e == ext))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_media_and_image_extension_helpers() {
        assert!(is_supported_audio_path("/music/track.FLAC"));
        assert!(is_supported_audio_path("song.m4a"));
        assert!(!is_supported_audio_path("flac"));
        assert!(!is_supported_audio_path("/dir.flac/noext"));
        assert!(!is_supported_audio_path(".flac"));

        assert!(is_supported_video_path("/drive/Concert.mp4"));
        assert!(is_supported_video_path("/drive/Clip.M4V"));
        assert!(is_supported_video_path("/drive/Live.mov"));
        assert!(!is_supported_video_path("/drive/Movie.mkv"));
        assert!(!is_supported_video_path("/drive/Video.webm"));
        assert!(!is_supported_video_path("mp4"));

        assert!(is_supported_media_path("/drive/Concert.mp4"));
        assert!(is_supported_media_path("/drive/Song.flac"));
        assert!(!is_supported_media_path("/drive/Concert.jpg"));

        assert!(is_supported_image_path("Concert.jpg"));
        assert!(is_supported_image_path("Concert.JPEG"));
        assert!(is_supported_image_path("Concert.png"));
        assert!(is_supported_image_path("Concert.webp"));
        assert!(!is_supported_image_path("Concert.gif"));
        assert!(!is_supported_image_path("jpg"));
    }
}
