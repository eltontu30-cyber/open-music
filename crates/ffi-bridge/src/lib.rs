//! High-level facade uniting `storage-db`, `source-local`, `source-webdav`,
//! `metadata-scanner`, `stream-cache`, and `audio-engine`.
//!
//! Designed so `flutter_rust_bridge` exposes thin wrappers over `OpenMusicApp`.

pub mod cloud;
#[cfg(feature = "youtube-source")]
pub mod youtube;

use audio_engine::{AudioEngine, AudioError};
use chrono::Utc;
use core_model::{
    AudioCommand, FileSystemSource, PlaybackEvent, ScanProgress, SourceError, SourceId, SourceKind,
    SourceRecord, Track, TrackId, TrackPlaybackMeta,
};
use metadata_scanner::{MetadataScanner, ScanError};
use serde::{Deserialize, Serialize};
use source_local::LocalSource;
use source_webdav::{WebDavConfig, WebDavSource};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use storage_db::{LibraryDb, StorageError};
use stream_cache::{
    CacheError, CachedStreamReader, ChunkedStreamCache, DEFAULT_CHUNK_SIZE, DEFAULT_PREFETCH_CHUNKS,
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
}

#[derive(Debug, Serialize, Deserialize)]
struct LocalConfig {
    root_path: String,
}

pub struct OpenMusicApp {
    db: Arc<LibraryDb>,
    scanner: MetadataScanner,
    audio: Arc<AudioEngine>,
    cache_dir: PathBuf,
}

impl OpenMusicApp {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, AppError> {
        let base = data_dir.as_ref();
        std::fs::create_dir_all(base).map_err(StorageError::Io)?;
        let db = Arc::new(LibraryDb::open(
            base.join("library.db"),
            base.join("artwork"),
        )?);
        let cache_dir = base.join("stream_cache");
        std::fs::create_dir_all(&cache_dir).map_err(StorageError::Io)?;
        let scanner = MetadataScanner::new(db.clone());
        let audio = Arc::new(AudioEngine::new());
        Ok(Self {
            db,
            scanner,
            audio,
            cache_dir,
        })
    }

    pub fn db(&self) -> &Arc<LibraryDb> {
        &self.db
    }

    pub fn subscribe_playback(&self) -> broadcast::Receiver<PlaybackEvent> {
        self.audio.subscribe()
    }

    // ========================================================================
    // Source Management
    // ========================================================================

    pub async fn add_local_source(
        &self,
        name: String,
        root_path: String,
    ) -> Result<SourceRecord, AppError> {
        let id = SourceId::new();
        let src = LocalSource::new(id.clone(), &root_path);
        src.test_connection().await?;

        let cfg = serde_json::to_string(&LocalConfig { root_path })
            .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        let record = SourceRecord {
            id,
            kind: SourceKind::Local,
            name,
            config_json: cfg,
            created_at: Utc::now(),
            last_synced_at: None,
        };
        self.db.upsert_source(&record)?;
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
        self.db.upsert_source(&record)?;
        Ok(record)
    }

    pub fn list_sources(&self) -> Result<Vec<SourceRecord>, AppError> {
        Ok(self.db.list_sources()?)
    }

    fn build_fs_source(
        &self,
        record: &SourceRecord,
    ) -> Result<Arc<dyn FileSystemSource>, AppError> {
        match record.kind {
            SourceKind::Local => {
                let cfg: LocalConfig = serde_json::from_str(&record.config_json)
                    .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
                Ok(Arc::new(LocalSource::new(record.id.clone(), cfg.root_path)))
            }
            SourceKind::WebDav => {
                let cfg: WebDavConfig = serde_json::from_str(&record.config_json)
                    .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
                Ok(Arc::new(WebDavSource::new(record.id.clone(), cfg)?))
            }
            other => Err(AppError::InvalidConfig(format!(
                "source kind {other:?} is scheduled for Phase 2"
            ))),
        }
    }

    // ========================================================================
    // Library Scan & Query
    // ========================================================================

    pub async fn scan_source(
        &self,
        source_id: &SourceId,
        progress_tx: Option<mpsc::Sender<ScanProgress>>,
    ) -> Result<ScanProgress, AppError> {
        let record = self
            .db
            .get_source(source_id)?
            .ok_or_else(|| AppError::NotFound(format!("source {source_id}")))?;
        let source = self.build_fs_source(&record)?;
        Ok(self.scanner.scan_source(source, "/", progress_tx).await?)
    }

    pub fn list_tracks(&self, limit: u32, offset: u32) -> Result<Vec<Track>, AppError> {
        Ok(self.db.list_tracks(limit, offset)?)
    }

    pub fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<Track>, AppError> {
        Ok(self.db.search_tracks(query, limit)?)
    }

    // ========================================================================
    // Playback Control (Scheme A)
    // ========================================================================

    pub async fn open_track_reader(
        &self,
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
        let source = self.build_fs_source(&record)?;

        let total_size = match track.file_size {
            Some(s) if s > 0 => s,
            _ => source
                .stat(&track.remote_key)
                .await?
                .size
                .ok_or_else(|| CacheError::UnknownLength(track.remote_key.clone()))?,
        };

        let cache_file = self.cache_dir.join(format!("{}.cache", track.id.0));
        let cache = ChunkedStreamCache::open(
            source,
            track.remote_key.clone(),
            total_size,
            cache_file,
            DEFAULT_CHUNK_SIZE,
            DEFAULT_PREFETCH_CHUNKS,
        )?;
        Ok((CachedStreamReader::new(cache, Handle::current()), track))
    }

    pub async fn play_track(&self, track_id: &TrackId) -> Result<(), AppError> {
        let (reader, track) = self.open_track_reader(track_id).await?;
        let ext = track
            .remote_key
            .rsplit('.')
            .next()
            .map(|s| s.to_ascii_lowercase());
        let meta = TrackPlaybackMeta {
            track_id: track.id,
            title: track.title,
            artist: track.artist,
            album: track.album,
            duration_ms: track.duration_ms,
            extension_hint: ext,
        };
        self.audio.play_stream(reader, meta)?;
        Ok(())
    }

    pub fn send_audio_command(&self, cmd: AudioCommand) {
        self.audio.send_command(cmd);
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
}
