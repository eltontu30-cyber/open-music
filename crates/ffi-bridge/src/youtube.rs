//! Optional YouTube `CatalogSource` bridge helpers (gated by `youtube-source`).
//!
//! Provides `YouTubeRangeSource` (a `FileSystemSource` adapter over `YouTubeSource`
//! with automatic stream URL expiry detection and 403/410/404 refresh-and-retry)
//! and `import_youtube_playlist` for persisting YouTube playlists into `LibraryDb`.

use chrono::Utc;
use core_model::{
    CatalogSource, FileSystemSource, Playlist, PlaylistId, RemoteEntry, ResolvedStream,
    SourceError, SourceId, SourceKind, SourceRecord, Track, TrackId,
};
use parking_lot::RwLock;
use source_youtube::{is_stream_expired, Bytes, YouTubeSource};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use storage_db::{LibraryDb, StorageError};
use thiserror::Error;

const STREAM_EXPIRY_SAFETY_MARGIN_SECS: i64 = 30;

#[derive(Debug, Error)]
pub enum YouTubeBridgeError {
    #[error("source error: {0}")]
    Source(#[from] SourceError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("invalid config: {0}")]
    InvalidConfig(String),
}

/// `FileSystemSource` adapter over a `YouTubeSource` (`CatalogSource`) with
/// per-video `ResolvedStream` caching, proactive expiration refresh, and
/// transparent 403/410/404 retry.
pub struct YouTubeRangeSource {
    youtube: Arc<YouTubeSource>,
    cache: RwLock<HashMap<String, ResolvedStream>>,
}

impl YouTubeRangeSource {
    pub fn new(youtube: Arc<YouTubeSource>) -> Self {
        Self {
            youtube,
            cache: RwLock::new(HashMap::new()),
        }
    }

    pub fn youtube(&self) -> &Arc<YouTubeSource> {
        &self.youtube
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

        let resolved = self.youtube.resolve_stream(video_id).await?;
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

            match self.youtube.fetch_stream_range(&stream, offset, len).await {
                Ok(bytes) => Ok(bytes),
                Err(err) if is_refreshable_http_error(&err) => {
                    let refreshed = self.get_or_refresh_stream(video_id, true).await?;
                    self.youtube
                        .fetch_stream_range(&refreshed, offset, len)
                        .await
                }
                Err(err) => Err(err),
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
