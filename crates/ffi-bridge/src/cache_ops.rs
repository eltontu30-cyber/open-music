//! Phase 3B cache quota, background LRU eviction, and offline Pin / Unpin operations.
//!
//! Ownership: Worker 1 (`crates/ffi-bridge/src/cache_ops.rs`).

use crate::{AppError, OpenMusicApp, OpenMusicAppInner};
use chrono::Utc;
use core_model::{PlaybackState, TrackId};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use storage_db::CacheEntry;
use stream_cache::{download_complete_track_to_file, CacheError, RetryPolicy, DEFAULT_CHUNK_SIZE};

pub const DEFAULT_CACHE_QUOTA_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
pub const MIN_CACHE_QUOTA_BYTES: u64 = 1024; // 1 KiB (allows small quotas in tests & settings)
pub const SETTING_CACHE_QUOTA_BYTES: &str = "cache.quota_bytes";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStats {
    pub unpinned_bytes: u64,
    pub pinned_bytes: u64,
    pub total_bytes: u64,
    pub quota_bytes: u64,
    pub unpinned_track_count: u64,
    pub pinned_track_count: u64,
}

fn sanitize_track_id_for_filename(track_id: &str) -> String {
    track_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn is_valid_complete_file(path: &Path, expected_total: Option<u64>) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    match expected_total {
        Some(expected) => meta.len() == expected,
        None => meta.len() > 0,
    }
}

fn remove_file_ignoring_not_found(path: &Path) {
    if let Err(err) = std::fs::remove_file(path) {
        if err.kind() != ErrorKind::NotFound {
            tracing::warn!("failed to remove cache file {}: {err}", path.display());
        }
    }
}

impl OpenMusicAppInner {
    /// Load persisted cache quota from `app_settings` (if present) into the in-memory atomic.
    pub(crate) fn hydrate_cache_quota(&self) {
        if let Ok(Some(raw)) = self.db.get_setting(SETTING_CACHE_QUOTA_BYTES) {
            let parsed = serde_json::from_str::<u64>(&raw)
                .ok()
                .or_else(|| raw.trim().parse::<u64>().ok());
            if let Some(bytes) = parsed {
                self.cache_quota_bytes
                    .store(bytes.max(MIN_CACHE_QUOTA_BYTES), Ordering::Relaxed);
            }
        }
    }

    /// Resolve the currently active playing/buffering/paused track ID so eviction & cache clear
    /// never delete the active playback file.
    pub(crate) fn current_active_track_id(&self) -> Option<TrackId> {
        if let Some(id) = self.active_track_id.lock().clone() {
            return Some(id);
        }
        let state = *self.playback_state.lock();
        if matches!(
            state,
            PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Paused
        ) {
            let q = self.queue.lock();
            return q
                .current_index
                .and_then(|idx| q.tracks.get(idx).map(|t| t.id.clone()));
        }
        None
    }

    #[allow(dead_code)]
    pub(crate) fn set_active_track_id(&self, track_id: Option<TrackId>) {
        *self.active_track_id.lock() = track_id;
    }

    pub(crate) fn complete_cache_file_path(&self, track_id: &TrackId) -> PathBuf {
        // Use a `complete_` prefix so `open_track_reader`'s stale `{id}.cache` / `{id}-*.cache`
        // session cleanup never deletes pinned/complete offline files.
        self.cache_dir.join(format!(
            "complete_{}.cache",
            sanitize_track_id_for_filename(&track_id.0)
        ))
    }

    pub(crate) fn enforce_cache_quota_excluding_inner(
        &self,
        active_track_id: Option<&TrackId>,
    ) -> Result<u64, AppError> {
        self.hydrate_cache_quota();
        let quota = self.cache_quota_bytes.load(Ordering::Relaxed);
        let summary = self.db.get_cache_usage_summary()?;
        if summary.unpinned_bytes <= quota {
            return Ok(0);
        }

        let candidates = self.db.list_unpinned_cache_entries_lru()?;
        let mut remaining_unpinned = summary.unpinned_bytes;
        let mut evicted_bytes = 0u64;

        for entry in candidates {
            if remaining_unpinned <= quota {
                break;
            }
            if entry.is_pinned {
                continue;
            }
            if active_track_id == Some(&entry.track_id) {
                continue;
            }

            remove_file_ignoring_not_found(Path::new(&entry.local_path));
            self.db.delete_cache_entry(&entry.track_id)?;
            remaining_unpinned = remaining_unpinned.saturating_sub(entry.cached_bytes);
            evicted_bytes = evicted_bytes.saturating_add(entry.cached_bytes);
        }

        Ok(evicted_bytes)
    }
}

impl OpenMusicApp {
    #[allow(dead_code)]
    pub(crate) fn hydrate_cache_quota(&self) {
        self.inner.hydrate_cache_quota();
    }

    pub fn get_cache_stats(&self) -> Result<CacheStats, AppError> {
        self.inner.hydrate_cache_quota();
        let summary = self.inner.db.get_cache_usage_summary()?;
        Ok(CacheStats {
            unpinned_bytes: summary.unpinned_bytes,
            pinned_bytes: summary.pinned_bytes,
            total_bytes: summary.total_bytes,
            quota_bytes: self.inner.cache_quota_bytes.load(Ordering::Relaxed),
            unpinned_track_count: summary.unpinned_track_count,
            pinned_track_count: summary.pinned_track_count,
        })
    }

    pub fn set_cache_quota_bytes(&self, bytes: u64) -> Result<CacheStats, AppError> {
        let clamped = bytes.max(MIN_CACHE_QUOTA_BYTES);
        self.inner
            .cache_quota_bytes
            .store(clamped, Ordering::Relaxed);
        let json =
            serde_json::to_string(&clamped).map_err(|e| AppError::InvalidConfig(e.to_string()))?;
        self.inner
            .db
            .set_setting(SETTING_CACHE_QUOTA_BYTES, &json)?;
        let active = self.inner.current_active_track_id();
        self.enforce_cache_quota_excluding(active.as_ref())?;
        self.get_cache_stats()
    }

    pub fn clear_unpinned_cache(&self) -> Result<CacheStats, AppError> {
        let active = self.inner.current_active_track_id();
        let entries = self.inner.db.list_unpinned_cache_entries_lru()?;
        for entry in entries {
            if entry.is_pinned {
                continue;
            }
            if active.as_ref() == Some(&entry.track_id) {
                continue;
            }
            remove_file_ignoring_not_found(Path::new(&entry.local_path));
            self.inner.db.delete_cache_entry(&entry.track_id)?;
        }
        self.get_cache_stats()
    }

    pub async fn pin_track(&self, track_id: &TrackId) -> Result<CacheStats, AppError> {
        self.pin_track_with_policy(track_id, RetryPolicy::production())
            .await
    }

    pub(crate) async fn pin_track_with_policy(
        &self,
        track_id: &TrackId,
        retry_policy: RetryPolicy,
    ) -> Result<CacheStats, AppError> {
        let track = self
            .inner
            .db
            .get_track(track_id)?
            .ok_or_else(|| AppError::NotFound(format!("track {track_id}")))?;

        // Fast-path: if a verified complete file is already cached on disk, simply mark it pinned.
        let existing = self.inner.db.get_cache_entry(track_id)?;
        if let Some(ref entry) = existing {
            let existing_path = Path::new(&entry.local_path);
            if entry.is_complete && is_valid_complete_file(existing_path, entry.total_bytes) {
                self.inner.db.set_cache_pinned(track_id, true)?;
                return self.get_cache_stats();
            }
        }

        let record = self
            .inner
            .db
            .get_source(&track.source_id)?
            .ok_or_else(|| AppError::NotFound(format!("source {}", track.source_id)))?;
        let source = self.inner.build_fs_source(&record)?;
        let total_size = match track.file_size {
            Some(s) if s > 0 => s,
            _ => source
                .stat(&track.remote_key)
                .await?
                .size
                .ok_or_else(|| CacheError::UnknownLength(track.remote_key.clone()))?,
        };

        let dest_path = self.inner.complete_cache_file_path(&track.id);
        let written = download_complete_track_to_file(
            source,
            track.remote_key.clone(),
            total_size,
            &dest_path,
            DEFAULT_CHUNK_SIZE,
            retry_policy,
            None,
        )
        .await?;

        if let Some(old_entry) = existing {
            let old_path = Path::new(&old_entry.local_path);
            if old_path != dest_path {
                remove_file_ignoring_not_found(old_path);
            }
        }

        let now = Utc::now();
        let cache_entry = CacheEntry {
            track_id: track.id.clone(),
            local_path: dest_path.to_string_lossy().to_string(),
            total_bytes: Some(total_size),
            cached_bytes: written,
            is_complete: true,
            is_pinned: true,
            last_accessed_at: now,
            pinned_at: Some(now),
        };
        self.inner.db.upsert_cache_entry(&cache_entry)?;
        self.get_cache_stats()
    }

    pub async fn unpin_track(&self, track_id: &TrackId) -> Result<CacheStats, AppError> {
        self.inner.db.set_cache_pinned(track_id, false)?;
        let active = self.inner.current_active_track_id();
        self.enforce_cache_quota_excluding(active.as_ref())?;
        self.get_cache_stats()
    }

    pub async fn pin_tracks(&self, track_ids: &[TrackId]) -> Result<CacheStats, AppError> {
        for id in track_ids {
            self.pin_track(id).await?;
        }
        self.get_cache_stats()
    }

    pub async fn unpin_tracks(&self, track_ids: &[TrackId]) -> Result<CacheStats, AppError> {
        for id in track_ids {
            self.unpin_track(id).await?;
        }
        self.get_cache_stats()
    }

    pub fn list_pinned_track_ids(&self) -> Result<Vec<TrackId>, AppError> {
        Ok(self.inner.db.list_pinned_track_ids()?)
    }

    pub(crate) fn enforce_cache_quota_excluding(
        &self,
        active_track_id: Option<&TrackId>,
    ) -> Result<u64, AppError> {
        self.inner
            .enforce_cache_quota_excluding_inner(active_track_id)
    }

    /// Spawn asynchronous background LRU quota enforcement (falls back to synchronous execution
    /// when called outside a Tokio runtime).
    #[allow(dead_code)]
    pub(crate) fn spawn_cache_quota_enforcement(&self, active_track_id: Option<TrackId>) {
        let inner = self.inner.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || {
                if let Err(err) =
                    inner.enforce_cache_quota_excluding_inner(active_track_id.as_ref())
                {
                    tracing::warn!("background cache quota eviction failed: {err}");
                }
            });
        } else if let Err(err) = inner.enforce_cache_quota_excluding_inner(active_track_id.as_ref())
        {
            tracing::warn!("cache quota eviction failed: {err}");
        }
    }

    /// Record or update a streaming cache entry in SQLite (preserving existing pin state)
    /// and enforce quota synchronously.
    #[allow(dead_code)]
    pub(crate) fn record_cache_entry(
        &self,
        track_id: &TrackId,
        local_path: &Path,
        total_bytes: Option<u64>,
        cached_bytes: u64,
        is_complete: bool,
    ) -> Result<u64, AppError> {
        let existing = self.inner.db.get_cache_entry(track_id)?;
        let (is_pinned, pinned_at) = existing
            .map(|e| (e.is_pinned, e.pinned_at))
            .unwrap_or((false, None));
        let entry = CacheEntry {
            track_id: track_id.clone(),
            local_path: local_path.to_string_lossy().to_string(),
            total_bytes,
            cached_bytes,
            is_complete,
            is_pinned,
            last_accessed_at: Utc::now(),
            pinned_at,
        };
        self.inner.db.upsert_cache_entry(&entry)?;
        let active = self.inner.current_active_track_id();
        self.enforce_cache_quota_excluding(active.as_ref())
    }

    #[allow(dead_code)]
    pub(crate) fn cached_complete_file_path(&self, track_id: &TrackId) -> Option<PathBuf> {
        let entry = self.inner.db.get_cache_entry(track_id).ok().flatten()?;
        if !entry.is_complete {
            return None;
        }
        let path = PathBuf::from(&entry.local_path);
        if !is_valid_complete_file(&path, entry.total_bytes) {
            return None;
        }
        let _ = self.inner.db.touch_cache_entry(track_id);
        Some(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::{SourceId, SourceKind, SourceRecord, Track};
    use tempfile::tempdir;

    fn seed_local_source_and_tracks(
        app: &OpenMusicApp,
        media_dir: &Path,
        specs: &[(&str, usize)],
    ) -> Vec<(Track, Vec<u8>)> {
        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Local Test Media".into(),
            config_json: serde_json::json!({
                "root_path": media_dir.to_string_lossy().to_string()
            })
            .to_string(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app.db().upsert_source(&src).unwrap();

        let mut out = Vec::with_capacity(specs.len());
        for (idx, (filename, size)) in specs.iter().enumerate() {
            let payload: Vec<u8> = (0..*size)
                .map(|i| (((i + idx * 17) * 31 + 7) % 251) as u8)
                .collect();
            let full_path = media_dir.join(filename);
            std::fs::write(&full_path, &payload).unwrap();

            let track = Track {
                id: TrackId::new(),
                source_id: src.id.clone(),
                remote_key: format!("/{filename}"),
                title: filename.to_string(),
                artist: Some("Test Artist".into()),
                album: Some("Test Album".into()),
                album_artist: None,
                track_number: Some((idx + 1) as u32),
                disc_number: Some(1),
                year: Some(2026),
                genre: Some("Electronic".into()),
                duration_ms: Some(120_000),
                codec: Some("FLAC".into()),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                channels: Some(2),
                bitrate_kbps: Some(1000),
                file_size: Some(payload.len() as u64),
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
            app.db().upsert_track(&track).unwrap();
            out.push((track, payload));
        }
        out
    }

    #[test]
    fn test_quota_persistence_lru_eviction_skips_pinned_and_active_track() {
        let data_dir = tempdir().unwrap();
        let media_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let seeded = seed_local_source_and_tracks(
            &app,
            media_dir.path(),
            &[
                ("oldest_unpinned.flac", 2048),
                ("pinned_oldest.flac", 2048),
                ("active_unpinned.flac", 2048),
                ("newest_unpinned.flac", 2048),
            ],
        );

        let base_ts = Utc::now() - chrono::Duration::seconds(100);
        let mut cache_files = Vec::new();
        for (i, (track, payload)) in seeded.iter().enumerate() {
            let file_path = app.inner.cache_dir.join(format!("entry_{i}.cache"));
            std::fs::write(&file_path, payload).unwrap();
            let is_pinned = i == 1;
            let ts = base_ts + chrono::Duration::seconds((i as i64) * 10);
            app.db()
                .upsert_cache_entry(&CacheEntry {
                    track_id: track.id.clone(),
                    local_path: file_path.to_string_lossy().to_string(),
                    total_bytes: Some(payload.len() as u64),
                    cached_bytes: payload.len() as u64,
                    is_complete: true,
                    is_pinned,
                    last_accessed_at: ts,
                    pinned_at: if is_pinned { Some(ts) } else { None },
                })
                .unwrap();
            cache_files.push(file_path);
        }

        // Mark track[2] as currently active playing track
        app.inner.set_active_track_id(Some(seeded[2].0.id.clone()));

        // Initial stats: 3 unpinned (6144 bytes) + 1 pinned (2048 bytes) = 8192 total
        let initial = app.get_cache_stats().unwrap();
        assert_eq!(initial.unpinned_bytes, 6144);
        assert_eq!(initial.pinned_bytes, 2048);
        assert_eq!(initial.total_bytes, 8192);
        assert_eq!(initial.quota_bytes, DEFAULT_CACHE_QUOTA_BYTES);

        // Lower quota to 3000 bytes -> must evict oldest_unpinned (2048) AND newest_unpinned (2048)
        // because active_unpinned (2048) is protected and 4096 > 3000 -> leaving active_unpinned (2048) <= 3000!
        // Wait: after evicting oldest_unpinned (2048), remaining unpinned = 4096 > 3000;
        // next in LRU is active_unpinned (skipped!), next is newest_unpinned (evicted -> remaining 2048 <= 3000).
        let after_quota = app.set_cache_quota_bytes(3000).unwrap();
        assert_eq!(after_quota.quota_bytes, 3000);
        assert_eq!(after_quota.unpinned_bytes, 2048);
        assert_eq!(after_quota.pinned_bytes, 2048);
        assert_eq!(after_quota.unpinned_track_count, 1);
        assert_eq!(after_quota.pinned_track_count, 1);

        // Verify disk files and DB rows match strictly
        assert!(!cache_files[0].exists());
        assert!(app.db().get_cache_entry(&seeded[0].0.id).unwrap().is_none());

        assert!(cache_files[1].exists()); // pinned preserved
        assert!(app.db().get_cache_entry(&seeded[1].0.id).unwrap().is_some());

        assert!(cache_files[2].exists()); // active preserved
        assert!(app.db().get_cache_entry(&seeded[2].0.id).unwrap().is_some());

        assert!(!cache_files[3].exists()); // evicted to satisfy quota while skipping active
        assert!(app.db().get_cache_entry(&seeded[3].0.id).unwrap().is_none());

        // Quota persists across app reopen via app_settings + hydrate_cache_quota
        drop(app);
        let app2 = OpenMusicApp::open(data_dir.path()).unwrap();
        app2.hydrate_cache_quota();
        let reopened_stats = app2.get_cache_stats().unwrap();
        assert_eq!(reopened_stats.quota_bytes, 3000);
        assert_eq!(reopened_stats.pinned_track_count, 1);
        assert_eq!(reopened_stats.unpinned_track_count, 1);

        // Clear unpinned cache with active_track_id cleared -> removes remaining unpinned, keeps pinned
        let after_clear = app2.clear_unpinned_cache().unwrap();
        assert_eq!(after_clear.unpinned_bytes, 0);
        assert_eq!(after_clear.unpinned_track_count, 0);
        assert_eq!(after_clear.pinned_bytes, 2048);
        assert_eq!(after_clear.pinned_track_count, 1);
        assert!(!cache_files[2].exists());
        assert!(cache_files[1].exists());
    }

    #[tokio::test]
    async fn test_pin_unpin_batch_and_cached_complete_file_path() {
        let data_dir = tempdir().unwrap();
        let media_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let seeded = seed_local_source_and_tracks(
            &app,
            media_dir.path(),
            &[("song_a.flac", 300_000), ("song_b.flac", 40_000)],
        );
        let (track_a, bytes_a) = &seeded[0];
        let (track_b, bytes_b) = &seeded[1];

        // Set tiny quota (1024 bytes) BEFORE pinning — pinned tracks must NEVER be evicted by quota.
        app.set_cache_quota_bytes(1024).unwrap();
        assert!(app.cached_complete_file_path(&track_a.id).is_none());

        // Pin both tracks
        let stats = app
            .pin_tracks(&[track_a.id.clone(), track_b.id.clone()])
            .await
            .unwrap();
        assert_eq!(stats.pinned_track_count, 2);
        assert_eq!(stats.unpinned_track_count, 0);
        assert_eq!(stats.pinned_bytes, (bytes_a.len() + bytes_b.len()) as u64);

        let pinned_ids = app.list_pinned_track_ids().unwrap();
        assert_eq!(pinned_ids.len(), 2);
        assert!(pinned_ids.contains(&track_a.id));
        assert!(pinned_ids.contains(&track_b.id));

        // Verify cached complete files exist and match original payload byte-for-byte
        let path_a = app.cached_complete_file_path(&track_a.id).unwrap();
        let path_b = app.cached_complete_file_path(&track_b.id).unwrap();
        assert_eq!(std::fs::read(&path_a).unwrap(), *bytes_a);
        assert_eq!(std::fs::read(&path_b).unwrap(), *bytes_b);

        // Unpin track_a -> because quota is 1024 and track_a is 300_000 bytes, LRU eviction immediately removes it
        let after_unpin_a = app.unpin_track(&track_a.id).await.unwrap();
        assert_eq!(after_unpin_a.pinned_track_count, 1);
        assert_eq!(after_unpin_a.unpinned_track_count, 0);
        assert_eq!(after_unpin_a.pinned_bytes, bytes_b.len() as u64);
        assert!(!path_a.exists());
        assert!(app.cached_complete_file_path(&track_a.id).is_none());

        // track_b remains pinned and intact
        assert!(path_b.exists());
        assert_eq!(
            app.list_pinned_track_ids().unwrap(),
            vec![track_b.id.clone()]
        );

        // Clear unpinned cache must preserve pinned track_b
        let after_clear = app.clear_unpinned_cache().unwrap();
        assert_eq!(after_clear.pinned_track_count, 1);
        assert!(path_b.exists());

        // Unpin track_b while it is active -> must NOT be evicted while active
        app.inner.set_active_track_id(Some(track_b.id.clone()));
        let after_unpin_active = app.unpin_track(&track_b.id).await.unwrap();
        assert_eq!(after_unpin_active.pinned_track_count, 0);
        assert_eq!(after_unpin_active.unpinned_track_count, 1);
        assert!(path_b.exists());

        // Clear active status and enforce quota -> now track_b is evicted cleanly
        app.inner.set_active_track_id(None);
        let evicted = app.enforce_cache_quota_excluding(None).unwrap();
        assert_eq!(evicted, bytes_b.len() as u64);
        assert!(!path_b.exists());
        assert_eq!(app.get_cache_stats().unwrap().total_bytes, 0);
    }

    #[tokio::test]
    async fn test_pin_reuses_existing_complete_cache_file() {
        let data_dir = tempdir().unwrap();
        let media_dir = tempdir().unwrap();
        let app = OpenMusicApp::open(data_dir.path()).unwrap();

        let seeded = seed_local_source_and_tracks(&app, media_dir.path(), &[("cached.flac", 8192)]);
        let (track, payload) = &seeded[0];

        let existing_path = app.inner.cache_dir.join("pre_cached.cache");
        std::fs::write(&existing_path, payload).unwrap();
        app.record_cache_entry(
            &track.id,
            &existing_path,
            Some(payload.len() as u64),
            payload.len() as u64,
            true,
        )
        .unwrap();

        // Remove original source file to prove pin_track reuses existing complete cache file without re-downloading
        std::fs::remove_file(media_dir.path().join("cached.flac")).unwrap();

        let stats = app.pin_track(&track.id).await.unwrap();
        assert_eq!(stats.pinned_track_count, 1);
        assert_eq!(stats.unpinned_track_count, 0);
        assert_eq!(
            app.cached_complete_file_path(&track.id).unwrap(),
            existing_path
        );
    }
}
