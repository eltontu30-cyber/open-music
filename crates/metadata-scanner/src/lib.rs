//! Incremental remote/local metadata scanner using `lofty` over `SparseRangeReader`.
//!
//! Never downloads whole remote audio files just to read tags or cover art.

use chrono::Utc;
use core_model::{
    is_supported_audio_path, FileSystemSource, RemoteEntry, ScanProgress, Track, TrackId,
};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use storage_db::{LibraryDb, StorageError};
use stream_cache::SparseRangeReader;
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum ScanError {
    #[error("source error: {0}")]
    Source(#[from] core_model::SourceError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
}

pub struct MetadataScanner {
    db: Arc<LibraryDb>,
}

impl MetadataScanner {
    pub fn new(db: Arc<LibraryDb>) -> Self {
        Self { db }
    }

    /// Recursively scan a `FileSystemSource` starting at `root_path`, incrementally updating SQLite.
    pub async fn scan_source(
        &self,
        source: Arc<dyn FileSystemSource>,
        root_path: &str,
        progress_tx: Option<mpsc::Sender<ScanProgress>>,
    ) -> Result<ScanProgress, ScanError> {
        let source_id = source.source_id().clone();
        let mut progress = ScanProgress {
            source_id: source_id.clone(),
            scanned_files: 0,
            updated_tracks: 0,
            skipped_files: 0,
            failed_files: 0,
            current_path: None,
            is_done: false,
        };

        let mut dirs = VecDeque::new();
        let mut visited = HashSet::new();
        let start = if root_path.is_empty() { "/" } else { root_path };
        dirs.push_back(start.to_string());
        visited.insert(start.to_string());

        while let Some(dir) = dirs.pop_front() {
            let entries = match source.list_dir(&dir).await {
                Ok(e) => e,
                Err(err) => {
                    tracing::warn!("failed to list dir '{dir}': {err}");
                    progress.failed_files += 1;
                    continue;
                }
            };

            for entry in entries {
                if entry.is_dir {
                    if visited.insert(entry.path.clone()) {
                        dirs.push_back(entry.path);
                    }
                    continue;
                }

                if !is_supported_audio_path(&entry.name) {
                    continue;
                }

                progress.scanned_files += 1;
                progress.current_path = Some(entry.path.clone());

                // Incremental check: skip if size + etag/mtime unchanged
                let existing = self.db.find_track_fingerprint(&source_id, &entry.path)?;
                if let Some((_, old_size, old_etag, old_mtime)) = &existing {
                    let unchanged = *old_size == entry.size
                        && ((entry.etag.is_some() && *old_etag == entry.etag)
                            || (entry.mtime.is_some() && *old_mtime == entry.mtime));
                    if unchanged {
                        progress.skipped_files += 1;
                        emit(&progress_tx, &progress).await;
                        continue;
                    }
                }

                let track_id = existing
                    .map(|(id, _, _, _)| id)
                    .unwrap_or_else(TrackId::new);

                match self
                    .extract_track_sparse(source.clone(), &entry, track_id)
                    .await
                {
                    Ok(track) => {
                        self.db.upsert_track(&track)?;
                        progress.updated_tracks += 1;
                    }
                    Err(err) => {
                        tracing::warn!("failed to probe '{}': {err}", entry.path);
                        progress.failed_files += 1;
                    }
                }

                emit(&progress_tx, &progress).await;
            }
        }

        self.db.mark_source_synced(&source_id)?;
        progress.current_path = None;
        progress.is_done = true;
        emit(&progress_tx, &progress).await;
        Ok(progress)
    }

    async fn extract_track_sparse(
        &self,
        source: Arc<dyn FileSystemSource>,
        entry: &RemoteEntry,
        track_id: TrackId,
    ) -> Result<Track, String> {
        let size = match entry.size {
            Some(s) if s > 0 => s,
            _ => source
                .stat(&entry.path)
                .await
                .map_err(|e| e.to_string())?
                .size
                .ok_or_else(|| format!("unknown size for {}", entry.path))?,
        };

        let rt = Handle::current();
        let source_id = source.source_id().clone();
        let entry_cloned = entry.clone();
        let db = self.db.clone();

        tokio::task::spawn_blocking(move || {
            let reader = SparseRangeReader::new(source, entry_cloned.path.clone(), size, rt);
            let probe = Probe::new(reader)
                .guess_file_type()
                .map_err(|e| format!("guess_file_type: {e}"))?;

            let fallback_title = stem_from_filename(&entry_cloned.name);
            let fallback_codec = entry_cloned
                .name
                .rsplit('.')
                .next()
                .map(|s| s.to_ascii_uppercase());

            let (mut track, artwork_bytes) = match probe.read() {
                Ok(tagged_file) => {
                    let props = tagged_file.properties();
                    let tag = tagged_file
                        .primary_tag()
                        .or_else(|| tagged_file.first_tag());

                    let title = tag
                        .and_then(|t| t.title().map(|s| s.into_owned()))
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| fallback_title.clone());
                    let artist = tag.and_then(|t| t.artist().map(|s| s.into_owned()));
                    let album = tag.and_then(|t| t.album().map(|s| s.into_owned()));
                    let genre = tag.and_then(|t| t.genre().map(|s| s.into_owned()));
                    let track_number = tag.and_then(|t| t.track());
                    let disc_number = tag.and_then(|t| t.disk());
                    let year = tag.and_then(|t| t.year().map(|y| y as i32));
                    let art = tag
                        .and_then(|t| t.pictures().first())
                        .map(|p| p.data().to_vec());

                    let now = Utc::now();
                    let track = Track {
                        id: track_id,
                        source_id,
                        remote_key: entry_cloned.path.clone(),
                        title,
                        artist,
                        album,
                        album_artist: None,
                        track_number,
                        disc_number,
                        year,
                        genre,
                        duration_ms: Some(props.duration().as_millis() as u64),
                        codec: Some(format!("{:?}", tagged_file.file_type()).to_ascii_uppercase()),
                        sample_rate: props.sample_rate(),
                        bit_depth: props.bit_depth(),
                        channels: props.channels(),
                        bitrate_kbps: props.audio_bitrate(),
                        file_size: Some(size),
                        etag: entry_cloned.etag.clone(),
                        mtime: entry_cloned.mtime,
                        artwork_hash: None,
                        created_at: now,
                        updated_at: now,
                    };
                    (track, art)
                }
                Err(_) => {
                    // Fallback to filename metadata if container has non-standard tags
                    let now = Utc::now();
                    let track = Track {
                        id: track_id,
                        source_id,
                        remote_key: entry_cloned.path.clone(),
                        title: fallback_title,
                        artist: None,
                        album: None,
                        album_artist: None,
                        track_number: None,
                        disc_number: None,
                        year: None,
                        genre: None,
                        duration_ms: None,
                        codec: fallback_codec,
                        sample_rate: None,
                        bit_depth: None,
                        channels: None,
                        bitrate_kbps: None,
                        file_size: Some(size),
                        etag: entry_cloned.etag.clone(),
                        mtime: entry_cloned.mtime,
                        artwork_hash: None,
                        created_at: now,
                        updated_at: now,
                    };
                    (track, None)
                }
            };

            if let Some(bytes) = artwork_bytes {
                if let Ok(hash) = db.save_artwork(&bytes) {
                    track.artwork_hash = Some(hash);
                }
            }
            Ok(track)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

fn stem_from_filename(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

async fn emit(tx: &Option<mpsc::Sender<ScanProgress>>, progress: &ScanProgress) {
    if let Some(sender) = tx {
        let _ = sender.send(progress.clone()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::{SourceId, SourceKind, SourceRecord};
    use source_local::LocalSource;
    use tempfile::tempdir;

    /// Build a minimal valid 44.1kHz 16-bit stereo PCM WAV file (0.5 seconds of sine-like wave).
    fn build_test_wav() -> Vec<u8> {
        let sample_rate: u32 = 44_100;
        let channels: u16 = 2;
        let bits_per_sample: u16 = 16;
        let num_samples: usize = (sample_rate as usize) / 2; // 0.5s
        let data_size = (num_samples * (channels as usize) * (bits_per_sample as usize / 8)) as u32;
        let mut out = Vec::with_capacity(44 + data_size as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_size).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * (channels as u32) * (bits_per_sample as u32 / 8);
        out.extend_from_slice(&byte_rate.to_le_bytes());
        let block_align = channels * (bits_per_sample / 8);
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits_per_sample.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    #[tokio::test]
    async fn test_incremental_scan_wav_with_sparse_reader() {
        let music_dir = tempdir().unwrap();
        let art_dir = tempdir().unwrap();
        std::fs::write(music_dir.path().join("A440_Test.wav"), build_test_wav()).unwrap();

        let db = Arc::new(LibraryDb::open_in_memory(art_dir.path()).unwrap());
        let source_id = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: source_id.clone(),
            kind: SourceKind::Local,
            name: "Local Test".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let source = Arc::new(LocalSource::new(source_id, music_dir.path()));
        let scanner = MetadataScanner::new(db.clone());

        let first = scanner
            .scan_source(source.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(first.scanned_files, 1);
        assert_eq!(first.updated_tracks, 1);
        assert_eq!(first.skipped_files, 0);

        let tracks = db.list_tracks(10, 0).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "A440_Test");
        assert_eq!(tracks[0].sample_rate, Some(44_100));

        // Second scan must skip unchanged file
        let second = scanner.scan_source(source, "/", None).await.unwrap();
        assert_eq!(second.skipped_files, 1);
        assert_eq!(second.updated_tracks, 0);
    }
}
