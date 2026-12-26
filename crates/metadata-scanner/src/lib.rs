//! Incremental remote/local metadata scanner using `lofty` + `symphonia` fallback
//! over `SparseRangeReader`, with same-directory same-name sidecar artwork fallback.
//!
//! Never downloads whole remote audio/video files just to read tags or cover art.

use bytes::Bytes;
use chrono::Utc;
use core_model::{
    is_supported_media_path, path_extension_lower, FileSystemSource, RemoteEntry, RemoteSyncDelta,
    ScanProgress, SourceError, SourceKind, Track, TrackId, SUPPORTED_IMAGE_EXTENSIONS,
};
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::time::{Duration, Instant};
use storage_db::{LibraryDb, ScanNegativeEntry, StorageError};
use stream_cache::{RetryPolicy, SparseRangeReader, DEFAULT_SCAN_SPARSE_PAGE_SIZE};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey};
use symphonia::core::probe::Hint;
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

const MAX_SIDECAR_ARTWORK_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB cap
const SIDECAR_READ_CHUNK_BYTES: u64 = 512 * 1024; // 512 KiB per range request
const MAX_SIDECAR_RETRIES: usize = 3;
const SIDECAR_RETRY_BASE_DELAY_MS: u64 = 20;

const REMOTE_DIR_CONCURRENCY: usize = 6;
const REMOTE_PROBE_CONCURRENCY: usize = 6;
const LOCAL_DIR_CONCURRENCY: usize = 4;
const LOCAL_PROBE_CONCURRENCY: usize = 4;
const DB_BATCH_SIZE: usize = 50;
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(150);
const PROGRESS_FILE_STEP: u64 = 50;
const NEG_KIND_MEDIA_PROBE: &str = "media_probe";
const NEG_KIND_SIDECAR_ART: &str = "sidecar_art";
const DEFAULT_REMOTE_INLINE_RG_CAP: usize = 16;
const BG_RG_BACKFILL_CONCURRENCY: usize = 2;

/// Tuning options for `MetadataScanner::scan_source_with_options`.
#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    /// Maximum number of legacy (`rg_scanned = 0`) unchanged tracks to probe for ReplayGain
    /// inline during the main scan before deferring remaining tracks to background backfill.
    /// When `None`, defaults to `16` for remote/cloud sources and unlimited for local sources.
    pub max_inline_rg_backfill: Option<usize>,
}

enum SidecarFetchResult {
    Ok(Vec<u8>),
    PermanentInvalid(String),
    TransientError,
}

#[derive(Debug, Error)]
pub enum ScanError {
    #[error("source error: {0}")]
    Source(#[from] core_model::SourceError),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
}

/// Directory-scoped index of sidecar cover images keyed by filename stem.
struct SidecarImageIndex {
    exact: HashMap<String, (usize, RemoteEntry)>,
    lower: HashMap<String, (usize, RemoteEntry)>,
}

impl SidecarImageIndex {
    fn from_entries(entries: &[RemoteEntry]) -> Self {
        let mut exact: HashMap<String, (usize, RemoteEntry)> = HashMap::new();
        let mut lower: HashMap<String, (usize, RemoteEntry)> = HashMap::new();

        for entry in entries {
            if entry.is_dir {
                continue;
            }
            let Some(priority) = image_ext_priority(&entry.name) else {
                continue;
            };
            let stem = stem_from_filename(&entry.name);
            if stem.is_empty() {
                continue;
            }

            let replace_exact = exact
                .get(&stem)
                .map(|(old_prio, _)| priority < *old_prio)
                .unwrap_or(true);
            if replace_exact {
                exact.insert(stem.clone(), (priority, entry.clone()));
            }

            let lower_key = stem.to_lowercase();
            let replace_lower = lower
                .get(&lower_key)
                .map(|(old_prio, _)| priority < *old_prio)
                .unwrap_or(true);
            if replace_lower {
                lower.insert(lower_key, (priority, entry.clone()));
            }
        }

        Self { exact, lower }
    }

    fn find(&self, media_filename: &str) -> Option<&RemoteEntry> {
        let stem = stem_from_filename(media_filename);
        if stem.is_empty() {
            return None;
        }
        self.exact
            .get(&stem)
            .or_else(|| self.lower.get(&stem.to_lowercase()))
            .map(|(_, entry)| entry)
    }
}

struct SparseMediaSource {
    inner: SparseRangeReader,
}

impl Read for SparseMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for SparseMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl MediaSource for SparseMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.inner.byte_len())
    }
}

enum ProbeJob {
    ExtractTrack {
        entry: RemoteEntry,
        track_id: TrackId,
        sidecar_entry: Option<RemoteEntry>,
    },
    BackfillUnchanged {
        entry: RemoteEntry,
        track_id: TrackId,
        known_size: Option<u64>,
        sidecar_entry: Option<RemoteEntry>,
        needs_rg: bool,
    },
}

enum ProbeOutcome {
    Extracted {
        path: String,
        entry: RemoteEntry,
        #[allow(clippy::type_complexity)]
        result: Result<
            (
                Box<Track>,
                Option<ScanNegativeEntry>,
                Option<(String, String)>,
            ),
            (String, bool),
        >,
    },
    Backfilled {
        path: String,
        track_id: TrackId,
        artwork_hash: Option<String>,
        rg: Option<ReplayGainTags>,
        neg_upsert: Option<ScanNegativeEntry>,
        neg_clear: Option<(String, String)>,
    },
}

struct ProgressEmitter {
    tx: Option<mpsc::Sender<ScanProgress>>,
    last_emit_at: Option<Instant>,
    last_emit_scanned: u64,
}

impl ProgressEmitter {
    fn new(tx: Option<mpsc::Sender<ScanProgress>>) -> Self {
        Self {
            tx,
            last_emit_at: None,
            last_emit_scanned: 0,
        }
    }

    async fn maybe_emit(&mut self, progress: &ScanProgress, force: bool) {
        let Some(sender) = &self.tx else {
            return;
        };
        let now = Instant::now();
        let should_emit = force
            || self.last_emit_at.is_none()
            || progress
                .scanned_files
                .saturating_sub(self.last_emit_scanned)
                >= PROGRESS_FILE_STEP
            || self
                .last_emit_at
                .map(|t| now.duration_since(t) >= PROGRESS_MIN_INTERVAL)
                .unwrap_or(true);
        if !should_emit {
            return;
        }
        if force {
            let _ = sender.send(progress.clone()).await;
        } else {
            // Non-blocking best-effort send for intermediate ticks so slow UI listeners
            // can never backpressure the background scanner.
            let _ = sender.try_send(progress.clone());
        }
        self.last_emit_at = Some(now);
        self.last_emit_scanned = progress.scanned_files;
    }
}

pub struct MetadataScanner {
    db: Arc<LibraryDb>,
}

impl MetadataScanner {
    pub fn new(db: Arc<LibraryDb>) -> Self {
        Self { db }
    }

    /// Recursively scan a `FileSystemSource` starting at `root_path`, incrementally updating SQLite
    /// using native delta sync when supported (or bounded concurrent directory listing), concurrent
    /// sparse metadata probing, negative caching for corrupt/oversized files, batched SQLite writes,
    /// and throttled progress updates.
    pub async fn scan_source(
        &self,
        source: Arc<dyn FileSystemSource>,
        root_path: &str,
        progress_tx: Option<mpsc::Sender<ScanProgress>>,
    ) -> Result<ScanProgress, ScanError> {
        self.scan_source_with_options(source, root_path, progress_tx, ScanOptions::default())
            .await
    }

    pub async fn scan_source_with_options(
        &self,
        source: Arc<dyn FileSystemSource>,
        root_path: &str,
        progress_tx: Option<mpsc::Sender<ScanProgress>>,
        options: ScanOptions,
    ) -> Result<ScanProgress, ScanError> {
        let started_at = Instant::now();
        let source_id = source.source_id().clone();
        let kind = source.kind();
        let (dir_concurrency, probe_concurrency) = match kind {
            SourceKind::Local => (LOCAL_DIR_CONCURRENCY, LOCAL_PROBE_CONCURRENCY),
            _ => (REMOTE_DIR_CONCURRENCY, REMOTE_PROBE_CONCURRENCY),
        };
        let inline_rg_cap = options.max_inline_rg_backfill.unwrap_or(match kind {
            SourceKind::Local => usize::MAX,
            _ => DEFAULT_REMOTE_INLINE_RG_CAP,
        });

        let existing_states = self.db.load_source_scan_states(&source_id)?;
        let negative_cache = self.db.load_source_negative_cache(&source_id)?;

        let start = if root_path.is_empty() { "/" } else { root_path };
        // Prefer native cloud incremental/flat sync (e.g. Google Drive `changes.list`) when scanning root.
        if start == "/" {
            let saved_cursor = self.db.get_source_sync_cursor(&source_id)?;
            if let Some(delta) = source.list_changes(saved_cursor.as_deref()).await? {
                return self
                    .apply_sync_delta(
                        source,
                        delta,
                        existing_states,
                        negative_cache,
                        probe_concurrency,
                        inline_rg_cap,
                        progress_tx,
                        started_at,
                    )
                    .await;
            }
        }

        let mut progress = ScanProgress {
            source_id: source_id.clone(),
            scanned_files: 0,
            updated_tracks: 0,
            skipped_files: 0,
            failed_files: 0,
            current_path: None,
            is_done: false,
        };

        let mut emitter = ProgressEmitter::new(progress_tx);
        let mut dirs = VecDeque::new();
        let mut visited = HashSet::new();
        let mut seen_files = HashSet::new();
        dirs.push_back(start.to_string());
        visited.insert(start.to_string());

        let mut dir_tasks: JoinSet<(String, Result<Vec<RemoteEntry>, SourceError>, Duration)> =
            JoinSet::new();
        let mut probe_queue: VecDeque<ProbeJob> = VecDeque::new();
        let mut probe_tasks: JoinSet<(ProbeOutcome, Duration)> = JoinSet::new();

        let mut pending_tracks: Vec<Track> = Vec::with_capacity(DB_BATCH_SIZE);
        let mut pending_artworks: Vec<(TrackId, String)> = Vec::new();
        #[allow(clippy::type_complexity)]
        let mut pending_rg_updates: Vec<(
            TrackId,
            Option<f32>,
            Option<f32>,
            Option<f32>,
            Option<f32>,
        )> = Vec::new();
        let mut pending_neg_upserts: Vec<ScanNegativeEntry> = Vec::new();
        let mut pending_neg_deletes: Vec<(String, String)> = Vec::new();

        let mut dir_calls: u64 = 0;
        let mut dir_accum_ms: u128 = 0;
        let mut probe_accum_ms: u128 = 0;
        let mut db_accum_ms: u128 = 0;
        let mut neg_cache_hits: u64 = 0;
        let mut inline_rg_used: usize = 0;
        let mut rg_backfill_deferred: u64 = 0;
        let max_queued_probes = probe_concurrency * 16;

        loop {
            while dir_tasks.len() < dir_concurrency && probe_queue.len() < max_queued_probes {
                let Some(dir) = dirs.pop_front() else {
                    break;
                };
                let src = Arc::clone(&source);
                dir_tasks.spawn(async move {
                    let t0 = Instant::now();
                    let res = src.list_dir(&dir).await;
                    (dir, res, t0.elapsed())
                });
            }

            while probe_tasks.len() < probe_concurrency {
                let Some(job) = probe_queue.pop_front() else {
                    break;
                };
                let src = Arc::clone(&source);
                let db = Arc::clone(&self.db);
                probe_tasks.spawn(async move {
                    let t0 = Instant::now();
                    let outcome = execute_probe_job(&db, src, job).await;
                    (outcome, t0.elapsed())
                });
            }

            if dir_tasks.is_empty() && probe_tasks.is_empty() {
                if dirs.is_empty() && probe_queue.is_empty() {
                    break;
                }
                continue;
            }

            tokio::select! {
                Some(joined) = dir_tasks.join_next(), if !dir_tasks.is_empty() => {
                    match joined {
                        Ok((dir, Ok(entries), elapsed)) => {
                            dir_calls += 1;
                            dir_accum_ms += elapsed.as_millis();
                            let sidecars = SidecarImageIndex::from_entries(&entries);

                            for entry in entries {
                                if entry.is_dir {
                                    if visited.insert(entry.path.clone()) {
                                        dirs.push_back(entry.path);
                                    }
                                    continue;
                                }

                                if !is_supported_media_path(&entry.name) {
                                    continue;
                                }
                                if !seen_files.insert(entry.path.clone()) {
                                    continue;
                                }

                                progress.scanned_files += 1;
                                progress.current_path = Some(entry.path.clone());

                                if let Some(state) = existing_states.get(&entry.path) {
                                    let unchanged = state.file_size == entry.size
                                        && ((entry.etag.is_some() && state.etag == entry.etag)
                                            || (entry.mtime.is_some() && state.mtime == entry.mtime));
                                    if unchanged {
                                        let sidecar_for_backfill = if state.artwork_hash.is_none() {
                                            match sidecars.find(&entry.name) {
                                                Some(sc)
                                                    if is_neg_cached(
                                                        &negative_cache,
                                                        &sc.path,
                                                        NEG_KIND_SIDECAR_ART,
                                                        sc,
                                                    ) =>
                                                {
                                                    neg_cache_hits += 1;
                                                    None
                                                }
                                                other => other.cloned(),
                                            }
                                        } else {
                                            None
                                        };
                                        let needs_rg = if !state.rg_scanned {
                                            if inline_rg_used < inline_rg_cap {
                                                inline_rg_used += 1;
                                                true
                                            } else {
                                                rg_backfill_deferred += 1;
                                                false
                                            }
                                        } else {
                                            false
                                        };
                                        if sidecar_for_backfill.is_none() && !needs_rg {
                                            progress.skipped_files += 1;
                                            emitter.maybe_emit(&progress, false).await;
                                            continue;
                                        }
                                        probe_queue.push_back(ProbeJob::BackfillUnchanged {
                                            entry,
                                            track_id: state.id.clone(),
                                            known_size: state.file_size,
                                            sidecar_entry: sidecar_for_backfill,
                                            needs_rg,
                                        });
                                        continue;
                                    }
                                } else if is_neg_cached(
                                    &negative_cache,
                                    &entry.path,
                                    NEG_KIND_MEDIA_PROBE,
                                    &entry,
                                ) {
                                    neg_cache_hits += 1;
                                    progress.skipped_files += 1;
                                    emitter.maybe_emit(&progress, false).await;
                                    continue;
                                }

                                let track_id = existing_states
                                    .get(&entry.path)
                                    .map(|s| s.id.clone())
                                    .unwrap_or_default();
                                let sidecar_entry = match sidecars.find(&entry.name) {
                                    Some(sc)
                                        if is_neg_cached(
                                            &negative_cache,
                                            &sc.path,
                                            NEG_KIND_SIDECAR_ART,
                                            sc,
                                        ) =>
                                    {
                                        neg_cache_hits += 1;
                                        None
                                    }
                                    other => other.cloned(),
                                };
                                probe_queue.push_back(ProbeJob::ExtractTrack {
                                    entry,
                                    track_id,
                                    sidecar_entry,
                                });
                            }
                            let _ = dir;
                        }
                        Ok((dir, Err(err), elapsed)) => {
                            dir_calls += 1;
                            dir_accum_ms += elapsed.as_millis();
                            tracing::warn!("failed to list dir '{dir}': {err}");
                            progress.failed_files += 1;
                        }
                        Err(err) => {
                            tracing::warn!("dir listing task panicked/cancelled: {err}");
                            progress.failed_files += 1;
                        }
                    }
                }
                Some(joined) = probe_tasks.join_next(), if !probe_tasks.is_empty() => {
                    match joined {
                        Ok((outcome, elapsed)) => {
                            probe_accum_ms += elapsed.as_millis();
                            handle_probe_outcome(
                                &self.db,
                                &source_id,
                                outcome,
                                &negative_cache,
                                &mut progress,
                                &mut pending_tracks,
                                &mut pending_artworks,
                                &mut pending_rg_updates,
                                &mut pending_neg_upserts,
                                &mut pending_neg_deletes,
                                &mut db_accum_ms,
                            )?;
                            emitter.maybe_emit(&progress, false).await;
                        }
                        Err(err) => {
                            tracing::warn!("metadata probe task panicked/cancelled: {err}");
                            progress.failed_files += 1;
                        }
                    }
                }
            }
        }

        // Flush any remaining batched SQLite updates
        let t_db = Instant::now();
        if !pending_tracks.is_empty() {
            self.db.upsert_tracks_batch_scanned(&pending_tracks)?;
        }
        if !pending_artworks.is_empty() {
            self.db.update_track_artworks_batch(&pending_artworks)?;
        }
        if !pending_rg_updates.is_empty() {
            self.db.mark_tracks_rg_scanned_batch(&pending_rg_updates)?;
        }
        if !pending_neg_upserts.is_empty() {
            self.db
                .upsert_negative_cache_batch(&source_id, &pending_neg_upserts)?;
        }
        if !pending_neg_deletes.is_empty() {
            self.db
                .delete_negative_cache_batch(&source_id, &pending_neg_deletes)?;
        }
        self.db.mark_source_synced(&source_id)?;
        db_accum_ms += t_db.elapsed().as_millis();

        tracing::info!(
            source_id = %source_id,
            source_kind = kind.as_str(),
            mode = "concurrent_bfs",
            elapsed_ms = started_at.elapsed().as_millis() as u64,
            dir_calls,
            dir_accum_ms = dir_accum_ms as u64,
            probe_accum_ms = probe_accum_ms as u64,
            db_accum_ms = db_accum_ms as u64,
            neg_cache_hits,
            rg_backfill_deferred,
            scanned = progress.scanned_files,
            updated = progress.updated_tracks,
            skipped = progress.skipped_files,
            failed = progress.failed_files,
            "metadata scan completed"
        );

        progress.current_path = None;
        progress.is_done = true;
        emitter.maybe_emit(&progress, true).await;
        Ok(progress)
    }

    /// Background low-concurrency ReplayGain backfill for legacy (`rg_scanned = 0`) tracks
    /// deferred out of the interactive incremental scan path. Returns number of tracks processed.
    pub async fn backfill_replay_gain_for_source(
        &self,
        source: Arc<dyn FileSystemSource>,
        max_tracks: usize,
    ) -> Result<usize, ScanError> {
        let source_id = source.source_id().clone();
        let pending = self
            .db
            .list_tracks_pending_rg_scan(&source_id, max_tracks)?;
        if pending.is_empty() {
            return Ok(0);
        }

        let mut queue: VecDeque<storage_db::PendingRgTrack> = pending.into();
        let mut tasks: JoinSet<(TrackId, ReplayGainTags)> = JoinSet::new();
        #[allow(clippy::type_complexity)]
        let mut updates: Vec<(
            TrackId,
            Option<f32>,
            Option<f32>,
            Option<f32>,
            Option<f32>,
        )> = Vec::new();
        let mut processed = 0usize;

        loop {
            while tasks.len() < BG_RG_BACKFILL_CONCURRENCY {
                let Some(item) = queue.pop_front() else {
                    break;
                };
                let src = Arc::clone(&source);
                tasks.spawn(async move {
                    let name = item
                        .remote_key
                        .rsplit('/')
                        .next()
                        .unwrap_or(&item.remote_key)
                        .to_string();
                    let entry = RemoteEntry {
                        path: item.remote_key,
                        name,
                        is_dir: false,
                        size: item.file_size,
                        etag: None,
                        mtime: None,
                        content_type: None,
                    };
                    let rg = probe_replay_gain_sparse(src, &entry, item.file_size).await;
                    (item.id, rg)
                });
            }

            let Some(joined) = tasks.join_next().await else {
                break;
            };
            if let Ok((track_id, rg)) = joined {
                updates.push((
                    track_id,
                    rg.track_gain_db,
                    rg.track_peak,
                    rg.album_gain_db,
                    rg.album_peak,
                ));
                processed += 1;
                if updates.len() >= 25 {
                    self.db.mark_tracks_rg_scanned_batch(&updates)?;
                    updates.clear();
                }
            }
        }

        if !updates.is_empty() {
            self.db.mark_tracks_rg_scanned_batch(&updates)?;
        }
        Ok(processed)
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_sync_delta(
        &self,
        source: Arc<dyn FileSystemSource>,
        delta: RemoteSyncDelta,
        mut existing_states: HashMap<String, storage_db::TrackScanState>,
        negative_cache: HashMap<(String, String), ScanNegativeEntry>,
        probe_concurrency: usize,
        inline_rg_cap: usize,
        progress_tx: Option<mpsc::Sender<ScanProgress>>,
        started_at: Instant,
    ) -> Result<ScanProgress, ScanError> {
        let source_id = source.source_id().clone();
        let kind = source.kind();
        let mut progress = ScanProgress {
            source_id: source_id.clone(),
            scanned_files: 0,
            updated_tracks: 0,
            skipped_files: 0,
            failed_files: 0,
            current_path: None,
            is_done: false,
        };
        let mut emitter = ProgressEmitter::new(progress_tx);
        let mut db_accum_ms: u128 = 0;
        let mut probe_accum_ms: u128 = 0;
        let mut neg_cache_hits: u64 = 0;
        let mut inline_rg_used: usize = 0;
        let mut rg_backfill_deferred: u64 = 0;
        let mut pending_neg_upserts: Vec<ScanNegativeEntry> = Vec::new();
        let mut pending_neg_deletes: Vec<(String, String)> = Vec::new();

        // 1. Apply in-place renames/moves first so `existing_states` reflects updated keys
        //    with zero remote Range reads and full track ID / playlist preservation.
        let mut renamed_count: u64 = 0;
        if !delta.renamed_paths.is_empty() {
            let t_db = Instant::now();
            renamed_count = self
                .db
                .rename_track_remote_keys(&source_id, &delta.renamed_paths)?
                as u64;
            db_accum_ms += t_db.elapsed().as_millis();
            for (old_key, new_key) in &delta.renamed_paths {
                if let Some(st) = existing_states.remove(old_key) {
                    existing_states.insert(new_key.clone(), st);
                }
            }
            progress.updated_tracks += renamed_count;
        }

        // 2. Apply explicit deletions/out-of-scope removals from incremental delta.
        let mut removed_count: u64 = 0;
        if !delta.removed_paths.is_empty() {
            let t_db = Instant::now();
            removed_count = self
                .db
                .delete_tracks_by_remote_keys(&source_id, &delta.removed_paths)?
                as u64;
            db_accum_ms += t_db.elapsed().as_millis();
            for key in &delta.removed_paths {
                existing_states.remove(key);
                pending_neg_deletes.push((key.clone(), NEG_KIND_MEDIA_PROBE.to_string()));
                pending_neg_deletes.push((key.clone(), NEG_KIND_SIDECAR_ART.to_string()));
            }
            progress.updated_tracks += removed_count;
        }

        // 3. Group delta entries by parent directory for sidecar artwork matching.
        let mut entries_by_dir: HashMap<String, Vec<RemoteEntry>> = HashMap::new();
        for entry in delta.entries {
            if entry.is_dir {
                continue;
            }
            let dir = parent_dir_of(&entry.path);
            entries_by_dir.entry(dir).or_default().push(entry);
        }

        let mut probe_queue: VecDeque<ProbeJob> = VecDeque::new();
        let mut seen_files: HashSet<String> = HashSet::new();
        let mut snapshot_media_keys: HashSet<String> = HashSet::new();

        for entries in entries_by_dir.into_values() {
            let sidecars = SidecarImageIndex::from_entries(&entries);
            for entry in entries {
                if !is_supported_media_path(&entry.name) {
                    continue;
                }
                if !seen_files.insert(entry.path.clone()) {
                    continue;
                }
                if delta.is_full_snapshot {
                    snapshot_media_keys.insert(entry.path.clone());
                }

                progress.scanned_files += 1;
                progress.current_path = Some(entry.path.clone());

                if let Some(state) = existing_states.get(&entry.path) {
                    let unchanged = state.file_size == entry.size
                        && ((entry.etag.is_some() && state.etag == entry.etag)
                            || (entry.mtime.is_some() && state.mtime == entry.mtime));
                    if unchanged {
                        let sidecar_for_backfill = if state.artwork_hash.is_none() {
                            match sidecars.find(&entry.name) {
                                Some(sc)
                                    if is_neg_cached(
                                        &negative_cache,
                                        &sc.path,
                                        NEG_KIND_SIDECAR_ART,
                                        sc,
                                    ) =>
                                {
                                    neg_cache_hits += 1;
                                    None
                                }
                                other => other.cloned(),
                            }
                        } else {
                            None
                        };
                        let needs_rg = if !state.rg_scanned {
                            if inline_rg_used < inline_rg_cap {
                                inline_rg_used += 1;
                                true
                            } else {
                                rg_backfill_deferred += 1;
                                false
                            }
                        } else {
                            false
                        };
                        if sidecar_for_backfill.is_none() && !needs_rg {
                            progress.skipped_files += 1;
                            emitter.maybe_emit(&progress, false).await;
                            continue;
                        }
                        probe_queue.push_back(ProbeJob::BackfillUnchanged {
                            entry,
                            track_id: state.id.clone(),
                            known_size: state.file_size,
                            sidecar_entry: sidecar_for_backfill,
                            needs_rg,
                        });
                        continue;
                    }
                } else if is_neg_cached(&negative_cache, &entry.path, NEG_KIND_MEDIA_PROBE, &entry)
                {
                    neg_cache_hits += 1;
                    progress.skipped_files += 1;
                    emitter.maybe_emit(&progress, false).await;
                    continue;
                }

                let track_id = existing_states
                    .get(&entry.path)
                    .map(|s| s.id.clone())
                    .unwrap_or_default();
                let sidecar_entry = match sidecars.find(&entry.name) {
                    Some(sc)
                        if is_neg_cached(&negative_cache, &sc.path, NEG_KIND_SIDECAR_ART, sc) =>
                    {
                        neg_cache_hits += 1;
                        None
                    }
                    other => other.cloned(),
                };
                probe_queue.push_back(ProbeJob::ExtractTrack {
                    entry,
                    track_id,
                    sidecar_entry,
                });
            }
        }

        // 4. Execute metadata/sidecar/RG probe jobs concurrently with batched SQLite commits.
        let mut probe_tasks: JoinSet<(ProbeOutcome, Duration)> = JoinSet::new();
        let mut pending_tracks: Vec<Track> = Vec::with_capacity(DB_BATCH_SIZE);
        let mut pending_artworks: Vec<(TrackId, String)> = Vec::new();
        #[allow(clippy::type_complexity)]
        let mut pending_rg_updates: Vec<(
            TrackId,
            Option<f32>,
            Option<f32>,
            Option<f32>,
            Option<f32>,
        )> = Vec::new();

        loop {
            while probe_tasks.len() < probe_concurrency {
                let Some(job) = probe_queue.pop_front() else {
                    break;
                };
                let src = Arc::clone(&source);
                let db = Arc::clone(&self.db);
                probe_tasks.spawn(async move {
                    let t0 = Instant::now();
                    let outcome = execute_probe_job(&db, src, job).await;
                    (outcome, t0.elapsed())
                });
            }

            let Some(joined) = probe_tasks.join_next().await else {
                break;
            };
            match joined {
                Ok((outcome, elapsed)) => {
                    probe_accum_ms += elapsed.as_millis();
                    handle_probe_outcome(
                        &self.db,
                        &source_id,
                        outcome,
                        &negative_cache,
                        &mut progress,
                        &mut pending_tracks,
                        &mut pending_artworks,
                        &mut pending_rg_updates,
                        &mut pending_neg_upserts,
                        &mut pending_neg_deletes,
                        &mut db_accum_ms,
                    )?;
                    emitter.maybe_emit(&progress, false).await;
                }
                Err(err) => {
                    tracing::warn!("metadata probe task panicked/cancelled: {err}");
                    progress.failed_files += 1;
                }
            }
        }

        // 5. Flush remaining DB batches, prune stale tracks on full snapshot, and save cursor.
        let t_db = Instant::now();
        if !pending_tracks.is_empty() {
            self.db.upsert_tracks_batch_scanned(&pending_tracks)?;
        }
        if !pending_artworks.is_empty() {
            self.db.update_track_artworks_batch(&pending_artworks)?;
        }
        if !pending_rg_updates.is_empty() {
            self.db.mark_tracks_rg_scanned_batch(&pending_rg_updates)?;
        }
        if !pending_neg_upserts.is_empty() {
            self.db
                .upsert_negative_cache_batch(&source_id, &pending_neg_upserts)?;
        }
        if !pending_neg_deletes.is_empty() {
            self.db
                .delete_negative_cache_batch(&source_id, &pending_neg_deletes)?;
        }

        if delta.is_full_snapshot {
            let missing_keys: Vec<String> = existing_states
                .keys()
                .filter(|k| !snapshot_media_keys.contains(*k))
                .cloned()
                .collect();
            if !missing_keys.is_empty() {
                let pruned = self
                    .db
                    .delete_tracks_by_remote_keys(&source_id, &missing_keys)?
                    as u64;
                removed_count += pruned;
                progress.updated_tracks += pruned;
            }
        }

        if !delta.next_cursor.trim().is_empty() {
            self.db
                .set_source_sync_cursor(&source_id, Some(&delta.next_cursor))?;
        }
        self.db.mark_source_synced(&source_id)?;
        db_accum_ms += t_db.elapsed().as_millis();

        tracing::info!(
            source_id = %source_id,
            source_kind = kind.as_str(),
            mode = if delta.is_full_snapshot { "delta_snapshot" } else { "delta_incremental" },
            elapsed_ms = started_at.elapsed().as_millis() as u64,
            probe_accum_ms = probe_accum_ms as u64,
            db_accum_ms = db_accum_ms as u64,
            neg_cache_hits,
            rg_backfill_deferred,
            renamed = renamed_count,
            removed = removed_count,
            scanned = progress.scanned_files,
            updated = progress.updated_tracks,
            skipped = progress.skipped_files,
            failed = progress.failed_files,
            "metadata scan completed"
        );

        progress.current_path = None;
        progress.is_done = true;
        emitter.maybe_emit(&progress, true).await;
        Ok(progress)
    }
}

fn is_neg_cached(
    cache: &HashMap<(String, String), ScanNegativeEntry>,
    remote_key: &str,
    kind: &str,
    entry: &RemoteEntry,
) -> bool {
    cache
        .get(&(remote_key.to_string(), kind.to_string()))
        .map(|neg| neg.matches(entry.size, entry.etag.as_deref(), entry.mtime))
        .unwrap_or(false)
}

async fn execute_probe_job(
    db: &LibraryDb,
    src: Arc<dyn FileSystemSource>,
    job: ProbeJob,
) -> ProbeOutcome {
    match job {
        ProbeJob::ExtractTrack {
            entry,
            track_id,
            sidecar_entry,
        } => {
            let path = entry.path.clone();
            let result =
                extract_track_sparse_with_db(db, src, &entry, track_id, sidecar_entry.as_ref())
                    .await
                    .map(|(t, neg_up, neg_clr)| (Box::new(t), neg_up, neg_clr));
            ProbeOutcome::Extracted {
                path,
                entry,
                result,
            }
        }
        ProbeJob::BackfillUnchanged {
            entry,
            track_id,
            known_size,
            sidecar_entry,
            needs_rg,
        } => {
            let path = entry.path.clone();
            let mut neg_upsert = None;
            let mut neg_clear = None;
            let artwork_hash = if let Some(sidecar) = sidecar_entry.as_ref() {
                match fetch_sidecar_artwork(src.as_ref(), sidecar).await {
                    SidecarFetchResult::Ok(bytes) => {
                        neg_clear = Some((sidecar.path.clone(), NEG_KIND_SIDECAR_ART.to_string()));
                        db.save_artwork(&bytes).ok()
                    }
                    SidecarFetchResult::PermanentInvalid(reason) => {
                        if sidecar.etag.is_some() || sidecar.mtime.is_some() {
                            neg_upsert = Some(ScanNegativeEntry {
                                remote_key: sidecar.path.clone(),
                                kind: NEG_KIND_SIDECAR_ART.to_string(),
                                file_size: sidecar.size,
                                etag: sidecar.etag.clone(),
                                mtime: sidecar.mtime,
                                reason: Some(reason),
                            });
                        }
                        None
                    }
                    SidecarFetchResult::TransientError => None,
                }
            } else {
                None
            };
            let rg = if needs_rg {
                Some(probe_replay_gain_sparse(src, &entry, known_size).await)
            } else {
                None
            };
            ProbeOutcome::Backfilled {
                path,
                track_id,
                artwork_hash,
                rg,
                neg_upsert,
                neg_clear,
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn handle_probe_outcome(
    db: &LibraryDb,
    source_id: &core_model::SourceId,
    outcome: ProbeOutcome,
    negative_cache: &HashMap<(String, String), ScanNegativeEntry>,
    progress: &mut ScanProgress,
    pending_tracks: &mut Vec<Track>,
    pending_artworks: &mut Vec<(TrackId, String)>,
    pending_rg_updates: &mut Vec<(TrackId, Option<f32>, Option<f32>, Option<f32>, Option<f32>)>,
    pending_neg_upserts: &mut Vec<ScanNegativeEntry>,
    pending_neg_deletes: &mut Vec<(String, String)>,
    db_accum_ms: &mut u128,
) -> Result<(), ScanError> {
    match outcome {
        ProbeOutcome::Extracted {
            path,
            entry,
            result,
        } => {
            progress.current_path = Some(path.clone());
            match result {
                Ok((track, sidecar_neg, sidecar_clear)) => {
                    if let Some(neg) = sidecar_neg {
                        pending_neg_upserts.push(neg);
                    }
                    if let Some(clr) = sidecar_clear {
                        if negative_cache.contains_key(&clr) {
                            pending_neg_deletes.push(clr);
                        }
                    }
                    let media_neg_key = (path.clone(), NEG_KIND_MEDIA_PROBE.to_string());
                    if negative_cache.contains_key(&media_neg_key) {
                        pending_neg_deletes.push(media_neg_key);
                    }
                    pending_tracks.push(*track);
                    progress.updated_tracks += 1;
                    if pending_tracks.len() >= DB_BATCH_SIZE {
                        let t_db = Instant::now();
                        db.upsert_tracks_batch_scanned(pending_tracks)?;
                        pending_tracks.clear();
                        *db_accum_ms += t_db.elapsed().as_millis();
                    }
                }
                Err((err, is_permanent)) => {
                    tracing::warn!("failed to probe '{path}': {err}");
                    if is_permanent && (entry.etag.is_some() || entry.mtime.is_some()) {
                        pending_neg_upserts.push(ScanNegativeEntry {
                            remote_key: path,
                            kind: NEG_KIND_MEDIA_PROBE.to_string(),
                            file_size: entry.size,
                            etag: entry.etag,
                            mtime: entry.mtime,
                            reason: Some(err),
                        });
                    }
                    progress.failed_files += 1;
                }
            }
        }
        ProbeOutcome::Backfilled {
            path,
            track_id,
            artwork_hash,
            rg,
            neg_upsert,
            neg_clear,
        } => {
            progress.current_path = Some(path);
            if let Some(neg) = neg_upsert {
                pending_neg_upserts.push(neg);
            }
            if let Some(clr) = neg_clear {
                if negative_cache.contains_key(&clr) {
                    pending_neg_deletes.push(clr);
                }
            }
            let mut updated_any = false;
            if let Some(hash) = artwork_hash {
                pending_artworks.push((track_id.clone(), hash));
                updated_any = true;
                if pending_artworks.len() >= DB_BATCH_SIZE {
                    let t_db = Instant::now();
                    db.update_track_artworks_batch(pending_artworks)?;
                    pending_artworks.clear();
                    *db_accum_ms += t_db.elapsed().as_millis();
                }
            }
            if let Some(rg_tags) = rg {
                let has_new_rg = rg_tags.track_gain_db.is_some()
                    || rg_tags.track_peak.is_some()
                    || rg_tags.album_gain_db.is_some()
                    || rg_tags.album_peak.is_some();
                if has_new_rg {
                    updated_any = true;
                }
                pending_rg_updates.push((
                    track_id,
                    rg_tags.track_gain_db,
                    rg_tags.track_peak,
                    rg_tags.album_gain_db,
                    rg_tags.album_peak,
                ));
                if pending_rg_updates.len() >= DB_BATCH_SIZE {
                    let t_db = Instant::now();
                    db.mark_tracks_rg_scanned_batch(pending_rg_updates)?;
                    pending_rg_updates.clear();
                    *db_accum_ms += t_db.elapsed().as_millis();
                }
            }
            if updated_any {
                progress.updated_tracks += 1;
            } else {
                progress.skipped_files += 1;
            }
        }
    }

    if pending_neg_upserts.len() >= DB_BATCH_SIZE {
        let t_db = Instant::now();
        db.upsert_negative_cache_batch(source_id, pending_neg_upserts)?;
        pending_neg_upserts.clear();
        *db_accum_ms += t_db.elapsed().as_millis();
    }
    if pending_neg_deletes.len() >= DB_BATCH_SIZE {
        let t_db = Instant::now();
        db.delete_negative_cache_batch(source_id, pending_neg_deletes)?;
        pending_neg_deletes.clear();
        *db_accum_ms += t_db.elapsed().as_millis();
    }
    Ok(())
}

#[allow(clippy::type_complexity)]
async fn extract_track_sparse_with_db(
    db: &LibraryDb,
    source: Arc<dyn FileSystemSource>,
    entry: &RemoteEntry,
    track_id: TrackId,
    sidecar_entry: Option<&RemoteEntry>,
) -> Result<(Track, Option<ScanNegativeEntry>, Option<(String, String)>), (String, bool)> {
    let size = match entry.size {
        Some(s) if s > 0 => s,
        Some(0) => {
            return Err((format!("zero-byte media file {}", entry.path), true));
        }
        _ => match source.stat(&entry.path).await {
            Ok(st) => match st.size {
                Some(0) => return Err((format!("zero-byte media file {}", entry.path), true)),
                Some(s) => s,
                None => return Err((format!("unknown size for {}", entry.path), true)),
            },
            Err(err) => {
                let permanent = matches!(
                    err,
                    SourceError::NotFound(_)
                        | SourceError::InvalidConfig(_)
                        | SourceError::RangeNotSupported(_)
                );
                return Err((err.to_string(), permanent));
            }
        },
    };

    let rt = Handle::current();
    let source_id = source.source_id().clone();
    let entry_cloned = entry.clone();
    let source_for_probe = source.clone();

    let (mut track, embedded_artwork) = tokio::task::spawn_blocking(move || {
        let mut reader = SparseRangeReader::new_with_options(
            source_for_probe,
            entry_cloned.path.clone(),
            size,
            rt,
            DEFAULT_SCAN_SPARSE_PAGE_SIZE,
            RetryPolicy::for_metadata_scan(),
        );
        let ext_lower = path_extension_lower(&entry_cloned.name);
        let is_iso_bmff = matches!(
            ext_lower.as_deref(),
            Some("mp4" | "m4v" | "mov" | "m4a" | "alac")
        );

        let fallback_title = stem_from_filename(&entry_cloned.name);
        let fallback_codec = ext_lower.as_deref().map(|s| s.to_ascii_uppercase());

        // Step 1: Primary lofty sparse parse (with read_properties(false) retry for ISO-BMFF video)
        let lofty_result =
            probe_with_lofty(&mut reader, is_iso_bmff, ParseOptions::new()).or_else(|_| {
                if is_iso_bmff {
                    probe_with_lofty(
                        &mut reader,
                        true,
                        ParseOptions::new().read_properties(false),
                    )
                } else {
                    Err("lofty read failed".to_string())
                }
            });

        let (mut track, mut artwork_bytes, lofty_ok) = match lofty_result {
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
                let art = extract_lofty_picture(&tagged_file);
                let rg = extract_lofty_replay_gain(&tagged_file);

                let dur_ms = props.duration().as_millis() as u64;
                let duration_ms = if dur_ms > 0 { Some(dur_ms) } else { None };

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
                    duration_ms,
                    codec: Some(format!("{:?}", tagged_file.file_type()).to_ascii_uppercase()),
                    sample_rate: props.sample_rate(),
                    bit_depth: props.bit_depth(),
                    channels: props.channels(),
                    bitrate_kbps: props.audio_bitrate(),
                    file_size: Some(size),
                    etag: entry_cloned.etag.clone(),
                    mtime: entry_cloned.mtime,
                    artwork_hash: None,
                    rg_track_gain_db: rg.track_gain_db,
                    rg_track_peak: rg.track_peak,
                    rg_album_gain_db: rg.album_gain_db,
                    rg_album_peak: rg.album_peak,
                    created_at: now,
                    updated_at: now,
                };
                (track, art, true)
            }
            Err(_) => {
                // Fallback to filename metadata if container has non-standard tags
                let now = Utc::now();
                let track = Track {
                    id: track_id,
                    source_id,
                    remote_key: entry_cloned.path.clone(),
                    title: fallback_title.clone(),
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
                    rg_track_gain_db: None,
                    rg_track_peak: None,
                    rg_album_gain_db: None,
                    rg_album_peak: None,
                    created_at: now,
                    updated_at: now,
                };
                (track, None, false)
            }
        };

        // Step 2: Symphonia sparse fallback over the same cached SparseRangeReader
        // when audio properties are missing or lofty failed on an ISO-BMFF container.
        let needs_audio_props = track.duration_ms.is_none() || track.sample_rate.is_none();
        let needs_iso_art = is_iso_bmff && artwork_bytes.is_none() && !lofty_ok;
        if needs_audio_props || needs_iso_art {
            enrich_with_symphonia(
                reader,
                ext_lower.as_deref(),
                &fallback_title,
                &mut track,
                &mut artwork_bytes,
            );
        }

        Ok::<(Track, Option<Vec<u8>>), String>((track, artwork_bytes))
    })
    .await
    .map_err(|e| (e.to_string(), false))?
    .map_err(|e| (e, false))?;

    // Step 3: Prefer embedded artwork; fall back to same-directory same-name image.
    let mut sidecar_neg_upsert = None;
    let mut sidecar_neg_clear = None;
    let artwork_bytes = match embedded_artwork {
        Some(bytes) => Some(bytes),
        None => match sidecar_entry {
            Some(sidecar) => match fetch_sidecar_artwork(source.as_ref(), sidecar).await {
                SidecarFetchResult::Ok(bytes) => {
                    sidecar_neg_clear =
                        Some((sidecar.path.clone(), NEG_KIND_SIDECAR_ART.to_string()));
                    Some(bytes)
                }
                SidecarFetchResult::PermanentInvalid(reason) => {
                    if sidecar.etag.is_some() || sidecar.mtime.is_some() {
                        sidecar_neg_upsert = Some(ScanNegativeEntry {
                            remote_key: sidecar.path.clone(),
                            kind: NEG_KIND_SIDECAR_ART.to_string(),
                            file_size: sidecar.size,
                            etag: sidecar.etag.clone(),
                            mtime: sidecar.mtime,
                            reason: Some(reason),
                        });
                    }
                    None
                }
                SidecarFetchResult::TransientError => None,
            },
            None => None,
        },
    };

    if let Some(bytes) = artwork_bytes {
        if let Ok(hash) = db.save_artwork(&bytes) {
            track.artwork_hash = Some(hash);
        }
    }
    Ok((track, sidecar_neg_upsert, sidecar_neg_clear))
}

async fn probe_replay_gain_sparse(
    source: Arc<dyn FileSystemSource>,
    entry: &RemoteEntry,
    known_size: Option<u64>,
) -> ReplayGainTags {
    let size = match known_size.or(entry.size) {
        Some(s) if s > 0 => s,
        _ => match source.stat(&entry.path).await {
            Ok(st) => match st.size {
                Some(s) if s > 0 => s,
                _ => return ReplayGainTags::default(),
            },
            Err(_) => return ReplayGainTags::default(),
        },
    };

    let rt = Handle::current();
    let entry_path = entry.path.clone();
    let entry_name = entry.name.clone();
    tokio::task::spawn_blocking(move || {
        let mut reader = SparseRangeReader::new_with_options(
            source,
            entry_path.clone(),
            size,
            rt,
            DEFAULT_SCAN_SPARSE_PAGE_SIZE,
            RetryPolicy::for_metadata_scan(),
        );
        let ext_lower = path_extension_lower(&entry_name);
        let is_iso_bmff = matches!(
            ext_lower.as_deref(),
            Some("mp4" | "m4v" | "mov" | "m4a" | "alac")
        );
        let opts = ParseOptions::new().read_properties(false);
        if let Ok(tagged) = probe_with_lofty(&mut reader, is_iso_bmff, opts) {
            return extract_lofty_replay_gain(&tagged);
        }

        if reader.seek(SeekFrom::Start(0)).is_err() {
            return ReplayGainTags::default();
        }
        let mut hint = Hint::new();
        if let Some(ext) = ext_lower.as_deref() {
            hint.with_extension(ext);
        }
        let mss = MediaSourceStream::new(
            Box::new(SparseMediaSource { inner: reader }),
            Default::default(),
        );
        let Ok(mut probed) = symphonia::default::get_probe().format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        ) else {
            return ReplayGainTags::default();
        };
        let now = Utc::now();
        let mut temp_track = Track {
            id: TrackId(String::new()),
            source_id: core_model::SourceId(String::new()),
            remote_key: entry_path,
            title: String::new(),
            artist: None,
            album: None,
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: None,
            codec: None,
            sample_rate: None,
            bit_depth: None,
            channels: None,
            bitrate_kbps: None,
            file_size: Some(size),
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
        let mut art_opt = None;
        if let Some(rev) = probed.metadata.get().as_ref().and_then(|m| m.current()) {
            apply_symphonia_metadata(rev, "", &mut temp_track, &mut art_opt);
        }
        if let Some(rev) = probed.format.metadata().current() {
            apply_symphonia_metadata(rev, "", &mut temp_track, &mut art_opt);
        }
        ReplayGainTags {
            track_gain_db: temp_track.rg_track_gain_db,
            track_peak: temp_track.rg_track_peak,
            album_gain_db: temp_track.rg_album_gain_db,
            album_peak: temp_track.rg_album_peak,
        }
    })
    .await
    .unwrap_or_default()
}

fn probe_with_lofty(
    reader: &mut SparseRangeReader,
    is_iso_bmff: bool,
    parse_opts: ParseOptions,
) -> Result<TaggedFile, String> {
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut probe = Probe::new(&mut *reader)
        .options(parse_opts)
        .guess_file_type()
        .map_err(|e| format!("guess_file_type: {e}"))?;
    if probe.file_type().is_none() && is_iso_bmff {
        probe = probe.set_file_type(FileType::Mp4);
    }
    probe.read().map_err(|e| e.to_string())
}

fn extract_lofty_picture(tagged_file: &TaggedFile) -> Option<Vec<u8>> {
    tagged_file
        .primary_tag()
        .and_then(|t| t.pictures().first())
        .or_else(|| tagged_file.tags().iter().find_map(|t| t.pictures().first()))
        .map(|p| p.data().to_vec())
        .filter(|b| !b.is_empty())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplayGainTags {
    pub track_gain_db: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain_db: Option<f32>,
    pub album_peak: Option<f32>,
}

/// Parse standard ReplayGain gain strings such as `"-6.54 dB"`, `"+1.20dB"`, or `"-3.1"`.
pub fn parse_replay_gain_db(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let num_str = lower.strip_suffix("db").unwrap_or(&lower).trim();
    let val = num_str.parse::<f32>().ok()?;
    if val.is_finite() && (-60.0..=60.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

/// Parse ReplayGain linear peak values (`0.0 < peak <= 16.0`, finite).
/// Rejects corrupt unnormalized integer peaks (e.g. `32767`) that would mute output.
pub fn parse_replay_gain_peak(raw: &str) -> Option<f32> {
    let val = raw.trim().parse::<f32>().ok()?;
    if val.is_finite() && val > 0.0 && val <= 16.0 {
        Some(val)
    } else {
        None
    }
}

/// Convert Opus/Vorbis `R128_TRACK_GAIN` / `R128_ALBUM_GAIN` Q7.8 integer string
/// (relative to -23 LUFS) into dB aligned to the -14 LUFS playback reference (+9.0 dB).
pub fn parse_r128_q78_aligned_db(raw: &str) -> Option<f32> {
    let q78 = raw.trim().parse::<i32>().ok()?;
    let db = (q78 as f32) / 256.0 + 9.0;
    if db.is_finite() && (-60.0..=60.0).contains(&db) {
        Some(db)
    } else {
        None
    }
}

/// Parse Apple Sound Check `iTunNORM` hex string into `(gain_db, peak_linear)`.
///
/// Format contains 10 space-separated 8-digit hex numbers:
/// - `[0], [1]`: L/R mean power (`10 * log10(1000 / max(v0, v1))`)
/// - `[2], [3]`: L/R alternate mean power (`10 * log10(2500 / max(v2, v3))`)
/// - `[6], [7]`: L/R peak sample (normalized by `32768.0`)
pub fn parse_itunnorm(raw: &str) -> (Option<f32>, Option<f32>) {
    let vals: Vec<u32> = raw
        .split_whitespace()
        .take(10)
        .filter_map(|tok| u32::from_str_radix(tok.trim(), 16).ok())
        .collect();
    if vals.len() < 2 {
        return (None, None);
    }

    let gain_db = {
        let primary = vals[0].max(vals[1]);
        if primary > 0 {
            let g = 10.0 * (1000.0 / (primary as f32)).log10();
            g.is_finite().then_some(g.clamp(-60.0, 60.0))
        } else if vals.len() >= 4 {
            let secondary = vals[2].max(vals[3]);
            if secondary > 0 {
                let g = 10.0 * (2500.0 / (secondary as f32)).log10();
                g.is_finite().then_some(g.clamp(-60.0, 60.0))
            } else {
                None
            }
        } else {
            None
        }
    };

    let peak = if vals.len() >= 8 {
        let p = vals[6].max(vals[7]);
        if p > 0 {
            let lin = (p as f32) / 32_768.0;
            lin.is_finite().then_some(lin)
        } else {
            None
        }
    } else {
        None
    };

    (gain_db, peak)
}

fn looks_like_itunnorm_hex(s: &str) -> bool {
    let toks: Vec<&str> = s.split_whitespace().collect();
    toks.len() == 10
        && toks
            .iter()
            .all(|t| t.len() == 8 && t.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn normalize_tag_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let tail = trimmed.rsplit(':').next().unwrap_or(trimmed);
    tail.trim().to_ascii_uppercase()
}

/// Extract ReplayGain / R128 / iTunNORM metadata from a `lofty::TaggedFile`.
/// Precedence: standard `REPLAYGAIN_*` > Opus `R128_*` (aligned to -14 LUFS) > MP4 `iTunNORM`.
pub fn extract_lofty_replay_gain(tagged_file: &TaggedFile) -> ReplayGainTags {
    let mut out = ReplayGainTags::default();
    let mut r128_track_gain: Option<f32> = None;
    let mut r128_album_gain: Option<f32> = None;
    let mut itunnorm_gain: Option<f32> = None;
    let mut itunnorm_peak: Option<f32> = None;

    let mut ordered_tags = Vec::new();
    if let Some(primary) = tagged_file.primary_tag() {
        ordered_tags.push(primary);
    }
    for tag in tagged_file.tags() {
        if !ordered_tags.iter().any(|t| std::ptr::eq(*t, tag)) {
            ordered_tags.push(tag);
        }
    }

    for tag in ordered_tags {
        for item in tag.items() {
            let Some(val) = item.value().text() else {
                continue;
            };
            match item.key() {
                ItemKey::ReplayGainTrackGain if out.track_gain_db.is_none() => {
                    out.track_gain_db = parse_replay_gain_db(val);
                }
                ItemKey::ReplayGainTrackPeak if out.track_peak.is_none() => {
                    out.track_peak = parse_replay_gain_peak(val);
                }
                ItemKey::ReplayGainAlbumGain if out.album_gain_db.is_none() => {
                    out.album_gain_db = parse_replay_gain_db(val);
                }
                ItemKey::ReplayGainAlbumPeak if out.album_peak.is_none() => {
                    out.album_peak = parse_replay_gain_peak(val);
                }
                ItemKey::Unknown(k) => match normalize_tag_key(k).as_str() {
                    "REPLAYGAIN_TRACK_GAIN" if out.track_gain_db.is_none() => {
                        out.track_gain_db = parse_replay_gain_db(val);
                    }
                    "REPLAYGAIN_TRACK_PEAK" if out.track_peak.is_none() => {
                        out.track_peak = parse_replay_gain_peak(val);
                    }
                    "REPLAYGAIN_ALBUM_GAIN" if out.album_gain_db.is_none() => {
                        out.album_gain_db = parse_replay_gain_db(val);
                    }
                    "REPLAYGAIN_ALBUM_PEAK" if out.album_peak.is_none() => {
                        out.album_peak = parse_replay_gain_peak(val);
                    }
                    "R128_TRACK_GAIN" if r128_track_gain.is_none() => {
                        r128_track_gain = parse_r128_q78_aligned_db(val);
                    }
                    "R128_ALBUM_GAIN" if r128_album_gain.is_none() => {
                        r128_album_gain = parse_r128_q78_aligned_db(val);
                    }
                    "ITUNNORM" if itunnorm_gain.is_none() && itunnorm_peak.is_none() => {
                        let (g, p) = parse_itunnorm(val);
                        itunnorm_gain = g;
                        itunnorm_peak = p;
                    }
                    _ => {}
                },
                ItemKey::Comment
                    if itunnorm_gain.is_none()
                        && itunnorm_peak.is_none()
                        && (item.description().eq_ignore_ascii_case("iTunNORM")
                            || looks_like_itunnorm_hex(val)) =>
                {
                    let (g, p) = parse_itunnorm(val);
                    itunnorm_gain = g;
                    itunnorm_peak = p;
                }
                _ => {}
            }
        }
    }

    if out.track_gain_db.is_none() {
        out.track_gain_db = r128_track_gain.or(itunnorm_gain);
    }
    if out.album_gain_db.is_none() {
        out.album_gain_db = r128_album_gain;
    }
    if out.track_peak.is_none() {
        out.track_peak = itunnorm_peak;
    }

    out
}

fn enrich_with_symphonia(
    mut reader: SparseRangeReader,
    ext_lower: Option<&str>,
    fallback_title: &str,
    track: &mut Track,
    artwork_bytes: &mut Option<Vec<u8>>,
) {
    if reader.seek(SeekFrom::Start(0)).is_err() {
        return;
    }

    let mut hint = Hint::new();
    if let Some(ext) = ext_lower {
        hint.with_extension(ext);
    }
    let mss = MediaSourceStream::new(
        Box::new(SparseMediaSource { inner: reader }),
        Default::default(),
    );
    let Ok(mut probed) = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) else {
        return;
    };

    if let Some(rev) = probed.metadata.get().as_ref().and_then(|m| m.current()) {
        apply_symphonia_metadata(rev, fallback_title, track, artwork_bytes);
    }
    if let Some(rev) = probed.format.metadata().current() {
        apply_symphonia_metadata(rev, fallback_title, track, artwork_bytes);
    }

    // Select first decodable audio track (skipping video tracks and unsupported codecs).
    let codecs = symphonia::default::get_codecs();
    let tracks = probed.format.tracks();
    let chosen = (0..2).find_map(|pass| {
        tracks.iter().find(|t| {
            if t.codec_params.codec == CODEC_TYPE_NULL {
                return false;
            }
            let looks_like_audio =
                t.codec_params.sample_rate.is_some() || t.codec_params.channels.is_some();
            if (pass == 0 && !looks_like_audio) || (pass == 1 && looks_like_audio) {
                return false;
            }
            codecs
                .make(&t.codec_params, &DecoderOptions::default())
                .is_ok()
        })
    });

    if let Some(audio_track) = chosen {
        let cp = &audio_track.codec_params;
        if track.sample_rate.is_none() {
            track.sample_rate = cp.sample_rate;
        }
        if track.channels.is_none() {
            track.channels = cp.channels.map(|c| c.count() as u8);
        }
        if track.bit_depth.is_none() {
            track.bit_depth = cp.bits_per_sample.map(|b| b as u8);
        }
        if track.duration_ms.is_none() {
            track.duration_ms = cp.n_frames.and_then(|frames| {
                if let Some(tb) = cp.time_base {
                    let t = tb.calc_time(frames);
                    let ms = t.seconds * 1000 + (t.frac * 1000.0) as u64;
                    if ms > 0 {
                        Some(ms)
                    } else {
                        None
                    }
                } else {
                    cp.sample_rate
                        .filter(|&sr| sr > 0)
                        .map(|sr| (frames * 1000) / (sr as u64))
                }
            });
        }
    }
}

fn apply_symphonia_metadata(
    rev: &MetadataRevision,
    fallback_title: &str,
    track: &mut Track,
    artwork_bytes: &mut Option<Vec<u8>>,
) {
    if artwork_bytes.is_none() {
        if let Some(vis) = rev.visuals().iter().find(|v| !v.data.is_empty()) {
            *artwork_bytes = Some(vis.data.to_vec());
        }
    }
    for tag in rev.tags() {
        let val = tag.value.to_string();
        let trimmed = val.trim();
        if trimmed.is_empty() {
            continue;
        }
        match tag.std_key {
            Some(StandardTagKey::TrackTitle) if track.title == fallback_title => {
                track.title = trimmed.to_string();
            }
            Some(StandardTagKey::Artist) if track.artist.is_none() => {
                track.artist = Some(trimmed.to_string());
            }
            Some(StandardTagKey::Album) if track.album.is_none() => {
                track.album = Some(trimmed.to_string());
            }
            Some(StandardTagKey::Genre) if track.genre.is_none() => {
                track.genre = Some(trimmed.to_string());
            }
            Some(StandardTagKey::ReplayGainTrackGain) if track.rg_track_gain_db.is_none() => {
                track.rg_track_gain_db = parse_replay_gain_db(trimmed);
            }
            Some(StandardTagKey::ReplayGainTrackPeak) if track.rg_track_peak.is_none() => {
                track.rg_track_peak = parse_replay_gain_peak(trimmed);
            }
            Some(StandardTagKey::ReplayGainAlbumGain) if track.rg_album_gain_db.is_none() => {
                track.rg_album_gain_db = parse_replay_gain_db(trimmed);
            }
            Some(StandardTagKey::ReplayGainAlbumPeak) if track.rg_album_peak.is_none() => {
                track.rg_album_peak = parse_replay_gain_peak(trimmed);
            }
            _ => match normalize_tag_key(&tag.key).as_str() {
                "R128_TRACK_GAIN" if track.rg_track_gain_db.is_none() => {
                    track.rg_track_gain_db = parse_r128_q78_aligned_db(trimmed);
                }
                "R128_ALBUM_GAIN" if track.rg_album_gain_db.is_none() => {
                    track.rg_album_gain_db = parse_r128_q78_aligned_db(trimmed);
                }
                "ITUNNORM" => {
                    let (g, p) = parse_itunnorm(trimmed);
                    if track.rg_track_gain_db.is_none() {
                        track.rg_track_gain_db = g;
                    }
                    if track.rg_track_peak.is_none() {
                        track.rg_track_peak = p;
                    }
                }
                _ => {}
            },
        }
    }
}

fn image_ext_priority(name: &str) -> Option<usize> {
    let ext = path_extension_lower(name)?;
    SUPPORTED_IMAGE_EXTENSIONS.iter().position(|&e| e == ext)
}

fn is_transient_source_error(err: &SourceError) -> bool {
    matches!(err, SourceError::Network(_) | SourceError::Io(_))
}

async fn read_range_with_retry(
    source: &dyn FileSystemSource,
    remote_key: &str,
    offset: u64,
    len: u64,
) -> Result<Bytes, SourceError> {
    let mut attempt = 0usize;
    loop {
        match source.read_range(remote_key, offset, len).await {
            Ok(bytes) => return Ok(bytes),
            Err(err) => {
                if !is_transient_source_error(&err) || attempt >= MAX_SIDECAR_RETRIES {
                    return Err(err);
                }
                let delay = Duration::from_millis(SIDECAR_RETRY_BASE_DELAY_MS << attempt);
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
        }
    }
}

async fn fetch_sidecar_artwork(
    source: &dyn FileSystemSource,
    image_entry: &RemoteEntry,
) -> SidecarFetchResult {
    let size = match image_entry.size {
        Some(s) => s,
        None => match source.stat(&image_entry.path).await {
            Ok(st) => st.size.unwrap_or(0),
            Err(err) => {
                tracing::warn!(
                    "failed to stat sidecar artwork '{}': {err}",
                    image_entry.path
                );
                return if is_transient_source_error(&err) {
                    SidecarFetchResult::TransientError
                } else {
                    SidecarFetchResult::PermanentInvalid(err.to_string())
                };
            }
        },
    };
    if size == 0 || size > MAX_SIDECAR_ARTWORK_BYTES {
        tracing::warn!(
            "skipping sidecar artwork '{}' with size {} bytes (limit {} bytes)",
            image_entry.path,
            size,
            MAX_SIDECAR_ARTWORK_BYTES
        );
        return SidecarFetchResult::PermanentInvalid(format!(
            "sidecar artwork size {size} out of bounds (1..={MAX_SIDECAR_ARTWORK_BYTES})"
        ));
    }

    let mut out = Vec::with_capacity(size as usize);
    let mut offset = 0u64;
    while offset < size {
        let want = SIDECAR_READ_CHUNK_BYTES.min(size - offset);
        let chunk = match read_range_with_retry(source, &image_entry.path, offset, want).await {
            Ok(b) => b,
            Err(err) => {
                tracing::warn!(
                    "failed to download sidecar artwork '{}': {err}",
                    image_entry.path
                );
                return if is_transient_source_error(&err) {
                    SidecarFetchResult::TransientError
                } else {
                    SidecarFetchResult::PermanentInvalid(err.to_string())
                };
            }
        };
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
        offset += chunk.len() as u64;
    }

    if (out.len() as u64) != size {
        tracing::warn!(
            "incomplete sidecar artwork '{}': expected {} bytes, got {}",
            image_entry.path,
            size,
            out.len()
        );
        return SidecarFetchResult::TransientError;
    }

    if !is_valid_image_bytes(&out) {
        tracing::warn!(
            "sidecar artwork '{}' failed JPEG/PNG/WebP signature validation",
            image_entry.path
        );
        return SidecarFetchResult::PermanentInvalid(
            "invalid JPEG/PNG/WebP image signature".to_string(),
        );
    }

    SidecarFetchResult::Ok(out)
}

fn is_valid_image_bytes(bytes: &[u8]) -> bool {
    let is_jpeg = bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF;
    let is_png = bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n";
    let is_webp = bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    is_jpeg || is_png || is_webp
}

fn stem_from_filename(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

fn parent_dir_of(logical_path: &str) -> String {
    match logical_path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_string(),
        Some((parent, _)) => parent.to_string(),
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

    fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    fn mp4_full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
        let mut body = Vec::with_capacity(4 + payload.len());
        body.push(version);
        body.extend_from_slice(&flags.to_be_bytes()[1..4]);
        body.extend_from_slice(payload);
        mp4_box(fourcc, &body)
    }

    fn ilst_text_atom(fourcc: &[u8; 4], text: &str) -> Vec<u8> {
        let mut data_p = Vec::new();
        data_p.extend_from_slice(&1u32.to_be_bytes()); // UTF-8
        data_p.extend_from_slice(&0u32.to_be_bytes()); // locale
        data_p.extend_from_slice(text.as_bytes());
        mp4_box(fourcc, &mp4_box(b"data", &data_p))
    }

    fn ilst_covr_png_atom(png_bytes: &[u8]) -> Vec<u8> {
        let mut data_p = Vec::new();
        data_p.extend_from_slice(&14u32.to_be_bytes()); // PNG type indicator
        data_p.extend_from_slice(&0u32.to_be_bytes()); // locale
        data_p.extend_from_slice(png_bytes);
        mp4_box(b"covr", &mp4_box(b"data", &data_p))
    }

    fn fake_png(tag: &[u8]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        out.extend_from_slice(tag);
        out
    }

    fn fake_jpeg(tag: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        out.extend_from_slice(b"JFIF\0");
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn fake_webp(tag: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(4 + tag.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend_from_slice(tag);
        out
    }

    /// Build a multi-track ISO-BMFF `.mp4` (Track 1 = `vide`, Track 2 = `soun` AAC-LC 44.1 kHz stereo)
    /// with optional iTunes tags, optional embedded PNG `covr`, and configurable `mdat` padding + `moov` at EOF.
    fn build_test_mp4(
        title: Option<&str>,
        artist: Option<&str>,
        embedded_png: Option<&[u8]>,
        mdat_padding_bytes: usize,
        moov_at_end: bool,
    ) -> Vec<u8> {
        const AAC_SILENT_FRAME: [u8; 7] = [0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0E];
        let audio_frames: u32 = 4;
        let video_sample = [0x00u8, 0x00, 0x00, 0x02, 0x09, 0x10];

        let mut ftyp_payload = Vec::new();
        ftyp_payload.extend_from_slice(b"isom");
        ftyp_payload.extend_from_slice(&0x0000_0200u32.to_be_bytes());
        ftyp_payload.extend_from_slice(b"isomiso2mp41");
        let ftyp = mp4_box(b"ftyp", &ftyp_payload);

        let mut mdat_payload = Vec::with_capacity(video_sample.len() + mdat_padding_bytes + 32);
        mdat_payload.extend_from_slice(&video_sample);
        if mdat_padding_bytes > 0 {
            mdat_payload.resize(mdat_payload.len() + mdat_padding_bytes, 0xAA);
        }
        let audio_rel_offset = mdat_payload.len() as u32;
        for _ in 0..audio_frames {
            mdat_payload.extend_from_slice(&AAC_SILENT_FRAME);
        }
        let mdat = mp4_box(b"mdat", &mdat_payload);

        let build_moov = |mdat_data_start: u32| -> Vec<u8> {
            let sample_rate: u32 = 44_100;
            let total_audio_samples = audio_frames * 1024;
            let duration_ms = (total_audio_samples * 1000) / sample_rate;

            let mut mvhd_p = Vec::new();
            mvhd_p.extend_from_slice(&0u32.to_be_bytes());
            mvhd_p.extend_from_slice(&0u32.to_be_bytes());
            mvhd_p.extend_from_slice(&1000u32.to_be_bytes());
            mvhd_p.extend_from_slice(&duration_ms.to_be_bytes());
            mvhd_p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
            mvhd_p.extend_from_slice(&0x0100u16.to_be_bytes());
            mvhd_p.extend_from_slice(&[0u8; 10]);
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                mvhd_p.extend_from_slice(&v.to_be_bytes());
            }
            mvhd_p.extend_from_slice(&[0u8; 24]);
            mvhd_p.extend_from_slice(&3u32.to_be_bytes());
            let mvhd = mp4_full_box(b"mvhd", 0, 0, &mvhd_p);

            let url_box = mp4_full_box(b"url ", 0, 1, &[]);
            let mut dref_p = Vec::new();
            dref_p.extend_from_slice(&1u32.to_be_bytes());
            dref_p.extend_from_slice(&url_box);
            let dinf = mp4_box(b"dinf", &mp4_full_box(b"dref", 0, 0, &dref_p));

            // Track 1: Video (vide / avc1)
            let mut v_tkhd_p = Vec::new();
            v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&1u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            v_tkhd_p.extend_from_slice(&duration_ms.to_be_bytes());
            v_tkhd_p.extend_from_slice(&[0u8; 8]);
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            v_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                v_tkhd_p.extend_from_slice(&v.to_be_bytes());
            }
            v_tkhd_p.extend_from_slice(&(1280u32 << 16).to_be_bytes());
            v_tkhd_p.extend_from_slice(&(720u32 << 16).to_be_bytes());
            let v_tkhd = mp4_full_box(b"tkhd", 0, 3, &v_tkhd_p);

            let v_mdhd = mp4_full_box(
                b"mdhd",
                0,
                0,
                &[
                    0u32.to_be_bytes(),
                    0u32.to_be_bytes(),
                    30u32.to_be_bytes(),
                    30u32.to_be_bytes(),
                ]
                .concat()
                .into_iter()
                .chain([0x55, 0xC4, 0, 0])
                .collect::<Vec<_>>(),
            );
            let mut v_hdlr_p = Vec::new();
            v_hdlr_p.extend_from_slice(&0u32.to_be_bytes());
            v_hdlr_p.extend_from_slice(b"vide");
            v_hdlr_p.extend_from_slice(&[0u8; 12]);
            v_hdlr_p.extend_from_slice(b"VideoHandler\0");
            let v_hdlr = mp4_full_box(b"hdlr", 0, 0, &v_hdlr_p);
            let vmhd = mp4_full_box(b"vmhd", 0, 1, &[0u8; 8]);

            let mut avc1_p = Vec::new();
            avc1_p.extend_from_slice(&[0u8; 6]);
            avc1_p.extend_from_slice(&1u16.to_be_bytes());
            avc1_p.extend_from_slice(&[0u8; 16]);
            avc1_p.extend_from_slice(&1280u16.to_be_bytes());
            avc1_p.extend_from_slice(&720u16.to_be_bytes());
            avc1_p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            avc1_p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            avc1_p.extend_from_slice(&0u32.to_be_bytes());
            avc1_p.extend_from_slice(&1u16.to_be_bytes());
            avc1_p.extend_from_slice(&[0u8; 32]);
            avc1_p.extend_from_slice(&0x0018u16.to_be_bytes());
            avc1_p.extend_from_slice(&0xFFFFu16.to_be_bytes());
            let avc1 = mp4_box(b"avc1", &avc1_p);

            let v_stsd = mp4_full_box(b"stsd", 0, 0, &[1u32.to_be_bytes().to_vec(), avc1].concat());
            let v_stts = mp4_full_box(
                b"stts",
                0,
                0,
                &[1u32.to_be_bytes(), 1u32.to_be_bytes(), 30u32.to_be_bytes()].concat(),
            );
            let v_stsc = mp4_full_box(
                b"stsc",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                ]
                .concat(),
            );
            let v_stsz = mp4_full_box(
                b"stsz",
                0,
                0,
                &[
                    (video_sample.len() as u32).to_be_bytes(),
                    1u32.to_be_bytes(),
                ]
                .concat(),
            );
            let v_stco = mp4_full_box(
                b"stco",
                0,
                0,
                &[1u32.to_be_bytes(), mdat_data_start.to_be_bytes()].concat(),
            );
            let v_stbl = mp4_box(b"stbl", &[v_stsd, v_stts, v_stsc, v_stsz, v_stco].concat());
            let v_minf = mp4_box(b"minf", &[vmhd, dinf.clone(), v_stbl].concat());
            let v_mdia = mp4_box(b"mdia", &[v_mdhd, v_hdlr, v_minf].concat());
            let v_trak = mp4_box(b"trak", &[v_tkhd, v_mdia].concat());

            // Track 2: Audio (soun / mp4a AAC-LC 44.1 kHz stereo)
            let mut a_tkhd_p = Vec::new();
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&2u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&duration_ms.to_be_bytes());
            a_tkhd_p.extend_from_slice(&[0u8; 8]);
            a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0x0100u16.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
            for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
                a_tkhd_p.extend_from_slice(&v.to_be_bytes());
            }
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
            let a_tkhd = mp4_full_box(b"tkhd", 0, 3, &a_tkhd_p);

            let a_mdhd = mp4_full_box(
                b"mdhd",
                0,
                0,
                &[
                    0u32.to_be_bytes(),
                    0u32.to_be_bytes(),
                    sample_rate.to_be_bytes(),
                    total_audio_samples.to_be_bytes(),
                ]
                .concat()
                .into_iter()
                .chain([0x55, 0xC4, 0, 0])
                .collect::<Vec<_>>(),
            );
            let mut a_hdlr_p = Vec::new();
            a_hdlr_p.extend_from_slice(&0u32.to_be_bytes());
            a_hdlr_p.extend_from_slice(b"soun");
            a_hdlr_p.extend_from_slice(&[0u8; 12]);
            a_hdlr_p.extend_from_slice(b"SoundHandler\0");
            let a_hdlr = mp4_full_box(b"hdlr", 0, 0, &a_hdlr_p);
            let smhd = mp4_full_box(b"smhd", 0, 0, &[0u8; 4]);

            let esds_payload: [u8; 27] = [
                0x03, 0x19, 0x00, 0x02, 0x00, 0x04, 0x11, 0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01,
                0xF4, 0x00, 0x00, 0x01, 0xF4, 0x00, 0x05, 0x02, 0x12, 0x10, 0x06, 0x01, 0x02,
            ];
            let esds = mp4_full_box(b"esds", 0, 0, &esds_payload);

            let mut mp4a_p = Vec::new();
            mp4a_p.extend_from_slice(&[0u8; 6]);
            mp4a_p.extend_from_slice(&1u16.to_be_bytes());
            mp4a_p.extend_from_slice(&[0u8; 8]);
            mp4a_p.extend_from_slice(&2u16.to_be_bytes());
            mp4a_p.extend_from_slice(&16u16.to_be_bytes());
            mp4a_p.extend_from_slice(&0u16.to_be_bytes());
            mp4a_p.extend_from_slice(&0u16.to_be_bytes());
            mp4a_p.extend_from_slice(&(sample_rate << 16).to_be_bytes());
            mp4a_p.extend_from_slice(&esds);
            let mp4a = mp4_box(b"mp4a", &mp4a_p);

            let a_stsd = mp4_full_box(b"stsd", 0, 0, &[1u32.to_be_bytes().to_vec(), mp4a].concat());
            let a_stts = mp4_full_box(
                b"stts",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    audio_frames.to_be_bytes(),
                    1024u32.to_be_bytes(),
                ]
                .concat(),
            );
            let a_stsc = mp4_full_box(
                b"stsc",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    1u32.to_be_bytes(),
                    audio_frames.to_be_bytes(),
                    1u32.to_be_bytes(),
                ]
                .concat(),
            );
            let a_stsz = mp4_full_box(
                b"stsz",
                0,
                0,
                &[
                    (AAC_SILENT_FRAME.len() as u32).to_be_bytes(),
                    audio_frames.to_be_bytes(),
                ]
                .concat(),
            );
            let a_stco = mp4_full_box(
                b"stco",
                0,
                0,
                &[
                    1u32.to_be_bytes(),
                    (mdat_data_start + audio_rel_offset).to_be_bytes(),
                ]
                .concat(),
            );
            let a_stbl = mp4_box(b"stbl", &[a_stsd, a_stts, a_stsc, a_stsz, a_stco].concat());
            let a_minf = mp4_box(b"minf", &[smhd, dinf, a_stbl].concat());
            let a_mdia = mp4_box(b"mdia", &[a_mdhd, a_hdlr, a_minf].concat());
            let a_trak = mp4_box(b"trak", &[a_tkhd, a_mdia].concat());

            let mut moov_children = vec![mvhd, v_trak, a_trak];

            // Optional udta -> meta -> hdlr + ilst
            let mut ilst_items = Vec::new();
            if let Some(t) = title {
                ilst_items.extend_from_slice(&ilst_text_atom(&[0xA9, b'n', b'a', b'm'], t));
            }
            if let Some(a) = artist {
                ilst_items.extend_from_slice(&ilst_text_atom(&[0xA9, b'A', b'R', b'T'], a));
            }
            if let Some(png) = embedded_png {
                ilst_items.extend_from_slice(&ilst_covr_png_atom(png));
            }
            if !ilst_items.is_empty() {
                let mut mdir_p = Vec::new();
                mdir_p.extend_from_slice(&0u32.to_be_bytes());
                mdir_p.extend_from_slice(b"mdir");
                mdir_p.extend_from_slice(b"appl");
                mdir_p.extend_from_slice(&[0u8; 9]);
                let mdir_hdlr = mp4_full_box(b"hdlr", 0, 0, &mdir_p);
                let ilst = mp4_box(b"ilst", &ilst_items);
                let meta = mp4_full_box(b"meta", 0, 0, &[mdir_hdlr, ilst].concat());
                let udta = mp4_box(b"udta", &meta);
                moov_children.push(udta);
            }

            mp4_box(b"moov", &moov_children.concat())
        };

        if moov_at_end {
            let mdat_data_start = (ftyp.len() + 8) as u32;
            let moov = build_moov(mdat_data_start);
            [ftyp, mdat, moov].concat()
        } else {
            let dummy = build_moov(0);
            let mdat_data_start = (ftyp.len() + dummy.len() + 8) as u32;
            let moov = build_moov(mdat_data_start);
            [ftyp, moov, mdat].concat()
        }
    }

    struct CountingSource {
        inner: Arc<dyn FileSystemSource>,
        bytes_by_path: parking_lot::Mutex<HashMap<String, u64>>,
    }

    impl CountingSource {
        fn new(inner: Arc<dyn FileSystemSource>) -> Self {
            Self {
                inner,
                bytes_by_path: parking_lot::Mutex::new(HashMap::new()),
            }
        }

        fn bytes_read(&self, path: &str) -> u64 {
            *self.bytes_by_path.lock().get(path).unwrap_or(&0)
        }
    }

    #[async_trait::async_trait]
    impl FileSystemSource for CountingSource {
        fn source_id(&self) -> &SourceId {
            self.inner.source_id()
        }
        fn kind(&self) -> SourceKind {
            self.inner.kind()
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            self.inner.test_connection().await
        }
        async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            self.inner.list_dir(path).await
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            self.inner.stat(path).await
        }
        async fn read_range(
            &self,
            path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            let data = self.inner.read_range(path, offset, len).await?;
            *self
                .bytes_by_path
                .lock()
                .entry(path.to_string())
                .or_insert(0) += data.len() as u64;
            Ok(data)
        }
    }

    #[tokio::test]
    async fn test_mp4_embedded_cover_wins_and_sparse_skips_mdat() {
        let media_dir = tempdir().unwrap();
        let art_dir = tempdir().unwrap();

        let embedded_png = fake_png(b"EMBEDDED_MP4_COVER");
        let sidecar_jpg = fake_jpeg(b"SIDECAR_SHOULD_NOT_OVERRIDE");
        // Non-faststart MP4 with 2 MiB mdat padding before moov at EOF
        let mp4 = build_test_mp4(
            Some("Live Performance"),
            Some("Stage Band"),
            Some(&embedded_png),
            2 * 1024 * 1024,
            true,
        );
        std::fs::write(media_dir.path().join("Concert.mp4"), &mp4).unwrap();
        std::fs::write(media_dir.path().join("Concert.jpg"), &sidecar_jpg).unwrap();

        let db = Arc::new(LibraryDb::open_in_memory(art_dir.path()).unwrap());
        let source_id = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: source_id.clone(),
            kind: SourceKind::Local,
            name: "Local Video".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let counting = Arc::new(CountingSource::new(Arc::new(LocalSource::new(
            source_id,
            media_dir.path(),
        ))));
        let scanner = MetadataScanner::new(db.clone());
        let progress = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(progress.scanned_files, 1);
        assert_eq!(progress.updated_tracks, 1);
        assert_eq!(progress.failed_files, 0);

        let tracks = db.list_tracks(10, 0).unwrap();
        assert_eq!(tracks.len(), 1);
        let t = &tracks[0];
        assert_eq!(t.title, "Live Performance");
        assert_eq!(t.artist.as_deref(), Some("Stage Band"));
        assert_eq!(t.sample_rate, Some(44_100));
        assert_eq!(t.channels, Some(2));
        assert!(t.duration_ms.unwrap_or(0) > 0);

        let expected_hash = blake3::hash(&embedded_png).to_hex().to_string();
        assert_eq!(t.artwork_hash.as_deref(), Some(expected_hash.as_str()));
        // Sidecar image must not even be read when embedded artwork exists
        assert_eq!(counting.bytes_read("/Concert.jpg"), 0);
        // Sparse reading must skip the 2 MiB mdat body
        let mp4_bytes_read = counting.bytes_read("/Concert.mp4");
        assert!(
            mp4_bytes_read < 512 * 1024,
            "expected sparse scan (<512 KiB) on 2 MiB MP4, actually read {mp4_bytes_read} bytes"
        );
    }

    #[tokio::test]
    async fn test_sidecar_priority_case_insensitive_invalid_guard_and_backfill() {
        let media_dir = tempdir().unwrap();
        let art_dir = tempdir().unwrap();

        // 1. MP4 without embedded cover + both .jpg and .png sidecars -> jpg wins
        let mp4_a = build_test_mp4(None, None, None, 0, true);
        let jpg_a = fake_jpeg(b"JPG_WINS_OVER_PNG");
        let png_a = fake_png(b"PNG_LOWER_PRIORITY");
        std::fs::write(media_dir.path().join("ShowA.mp4"), &mp4_a).unwrap();
        std::fs::write(media_dir.path().join("ShowA.PNG"), &png_a).unwrap();
        std::fs::write(media_dir.path().join("ShowA.jpg"), &jpg_a).unwrap();

        // 2. MOV without embedded cover + case-differing .webp sidecar
        let mov_b = build_test_mp4(None, None, None, 0, false);
        let webp_b = fake_webp(b"WEBP_CASE_INSENSITIVE");
        std::fs::write(media_dir.path().join("LiveClip.MOV"), &mov_b).unwrap();
        std::fs::write(media_dir.path().join("liveclip.webp"), &webp_b).unwrap();

        // 3. MP4 without embedded cover + corrupted sidecar (not a real image)
        let mp4_bad = build_test_mp4(None, None, None, 0, false);
        std::fs::write(media_dir.path().join("Corrupt.mp4"), &mp4_bad).unwrap();
        std::fs::write(media_dir.path().join("Corrupt.jpg"), b"<html>404</html>").unwrap();

        // 4. MP4 initially without sidecar, added later for incremental backfill test
        let mp4_later = build_test_mp4(None, None, None, 0, false);
        std::fs::write(media_dir.path().join("LaterCover.mp4"), &mp4_later).unwrap();

        let db = Arc::new(LibraryDb::open_in_memory(art_dir.path()).unwrap());
        let source_id = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: source_id.clone(),
            kind: SourceKind::Local,
            name: "Local Sidecars".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let counting = Arc::new(CountingSource::new(Arc::new(LocalSource::new(
            source_id,
            media_dir.path(),
        ))));
        let scanner = MetadataScanner::new(db.clone());

        let first = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(first.scanned_files, 4);
        assert_eq!(first.updated_tracks, 4);
        assert_eq!(first.failed_files, 0);

        let by_key: HashMap<String, Track> = db
            .list_tracks(20, 0)
            .unwrap()
            .into_iter()
            .map(|t| (t.remote_key.clone(), t))
            .collect();

        assert_eq!(
            by_key["/ShowA.mp4"].artwork_hash.as_deref(),
            Some(blake3::hash(&jpg_a).to_hex().as_str())
        );
        assert_eq!(
            by_key["/LiveClip.MOV"].artwork_hash.as_deref(),
            Some(blake3::hash(&webp_b).to_hex().as_str())
        );
        assert_eq!(by_key["/Corrupt.mp4"].artwork_hash, None);
        assert_eq!(by_key["/LaterCover.mp4"].artwork_hash, None);

        // Now add LaterCover.png without touching LaterCover.mp4 and re-scan
        let later_png = fake_png(b"BACKFILLED_COVER");
        std::fs::write(media_dir.path().join("LaterCover.png"), &later_png).unwrap();
        let reads_before = counting.bytes_read("/LaterCover.mp4");

        let second = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(second.updated_tracks, 1);
        assert_eq!(second.skipped_files, 3);
        // Must NOT re-read LaterCover.mp4 during backfill!
        assert_eq!(counting.bytes_read("/LaterCover.mp4"), reads_before);

        let by_key_after: HashMap<String, Track> = db
            .list_tracks(20, 0)
            .unwrap()
            .into_iter()
            .map(|t| (t.remote_key.clone(), t))
            .collect();
        assert_eq!(
            by_key_after["/LaterCover.mp4"].artwork_hash.as_deref(),
            Some(blake3::hash(&later_png).to_hex().as_str())
        );

        // Third scan skips all 4 (Corrupt.jpg still fails validation so Corrupt.mp4 skips)
        let third = scanner.scan_source(counting, "/", None).await.unwrap();
        assert_eq!(third.updated_tracks, 0);
        assert_eq!(third.skipped_files, 4);
    }

    #[test]
    fn test_replay_gain_r128_and_itunnorm_parsers() {
        // Standard ReplayGain gain & peak
        assert_eq!(parse_replay_gain_db("-6.54 dB"), Some(-6.54));
        assert_eq!(parse_replay_gain_db("+1.20dB"), Some(1.2));
        assert_eq!(parse_replay_gain_db(" -3.5 "), Some(-3.5));
        assert_eq!(parse_replay_gain_db("invalid"), None);
        assert_eq!(parse_replay_gain_peak("0.987654"), Some(0.987654));
        assert_eq!(parse_replay_gain_peak("0.0"), None);
        assert_eq!(parse_replay_gain_peak("-0.5"), None);

        // Opus R128 Q7.8 aligned from -23 LUFS to -14 LUFS (+9.0 dB)
        let g_ref = parse_r128_q78_aligned_db("-2304").unwrap(); // -9.0 + 9.0 = 0.0 dB
        assert!((g_ref - 0.0).abs() < 1e-4, "expected 0.0, got {g_ref}");
        let g_quiet = parse_r128_q78_aligned_db("-1280").unwrap(); // -5.0 + 9.0 = +4.0 dB
        assert!((g_quiet - 4.0).abs() < 1e-4, "expected 4.0, got {g_quiet}");
        assert_eq!(parse_r128_q78_aligned_db("not_int"), None);

        // MP4 iTunNORM: 0x000003E8 (1000) -> 0.0 dB, peak 0x00008000 (32768) -> 1.0
        let (gain_unity, peak_unity) = parse_itunnorm(
            "000003E8 000003E8 000009C4 000009C4 00024CA8 00024CA8 00008000 00008000 00024CA8 00024CA8",
        );
        assert!((gain_unity.unwrap() - 0.0).abs() < 1e-4);
        assert!((peak_unity.unwrap() - 1.0).abs() < 1e-4);

        // Louder track: 0x00000FA0 (4000) -> 10 * log10(1000/4000) = -6.0206 dB
        let (gain_loud, peak_half) = parse_itunnorm(
            "00000FA0 000007D0 00000000 00000000 00000000 00000000 00004000 00002000 00000000 00000000",
        );
        assert!((gain_loud.unwrap() - (-6.0206)).abs() < 1e-2);
        assert!((peak_half.unwrap() - 0.5).abs() < 1e-4);
    }

    #[test]
    fn test_lofty_extracts_mp4_itunnorm_and_replaygain_freeform_atoms() {
        let mean_box = mp4_full_box(b"mean", 0, 0, b"com.apple.iTunes");
        let itun_name = mp4_full_box(b"name", 0, 0, b"iTunNORM");
        let itun_data = mp4_box(
            b"data",
            &[
                &1u32.to_be_bytes()[..],
                &0u32.to_be_bytes()[..],
                b"00000FA0 00000FA0 00000000 00000000 00000000 00000000 00007333 00007333 00000000 00000000",
            ]
            .concat(),
        );
        let freeform_itunnorm =
            mp4_box(b"----", &[mean_box.clone(), itun_name, itun_data].concat());

        let rg_name = mp4_full_box(b"name", 0, 0, b"replaygain_album_gain");
        let rg_data = mp4_box(
            b"data",
            &[
                &1u32.to_be_bytes()[..],
                &0u32.to_be_bytes()[..],
                b"-4.25 dB",
            ]
            .concat(),
        );
        let freeform_rg = mp4_box(b"----", &[mean_box, rg_name, rg_data].concat());

        let ilst = mp4_box(
            b"ilst",
            &[
                ilst_text_atom(b"\xa9nam", "RG Test"),
                freeform_itunnorm,
                freeform_rg,
            ]
            .concat(),
        );
        let hdlr = mp4_full_box(
            b"hdlr",
            0,
            0,
            &[&[0u8; 4][..], b"mdir", b"appl", &[0u8; 8][..], &[0u8][..]].concat(),
        );
        let meta = mp4_full_box(b"meta", 0, 0, &[hdlr, ilst].concat());
        let udta = mp4_box(b"udta", &meta);
        let moov = mp4_box(b"moov", &udta);
        let ftyp = mp4_box(b"ftyp", b"M4A \x00\x00\x02\x00M4A mp42isom");
        let mp4 = [ftyp, moov].concat();

        let mut cursor = std::io::Cursor::new(mp4);
        let tagged = Probe::new(&mut cursor)
            .set_file_type(FileType::Mp4)
            .options(ParseOptions::new().read_properties(false))
            .read()
            .unwrap();
        let rg = extract_lofty_replay_gain(&tagged);
        assert!((rg.track_gain_db.unwrap() - (-6.0206)).abs() < 1e-2);
        assert!((rg.track_peak.unwrap() - 0.9).abs() < 1e-2);
        assert_eq!(rg.album_gain_db, Some(-4.25));

        // Corrupt unnormalized integer peak (> 16.0) must be rejected
        assert_eq!(parse_replay_gain_peak("32767"), None);
    }

    #[tokio::test]
    async fn test_legacy_phase2_db_backfills_replay_gain_once_then_skips() {
        let dir = tempdir().unwrap();
        let db = Arc::new(LibraryDb::open_in_memory(dir.path()).unwrap());

        let mean_box = mp4_full_box(b"mean", 0, 0, b"com.apple.iTunes");
        let itun_name = mp4_full_box(b"name", 0, 0, b"iTunNORM");
        let itun_data = mp4_box(
            b"data",
            &[
                &1u32.to_be_bytes()[..],
                &0u32.to_be_bytes()[..],
                b"00000FA0 00000FA0 00000000 00000000 00000000 00000000 00007333 00007333 00000000 00000000",
            ]
            .concat(),
        );
        let freeform = mp4_box(b"----", &[mean_box, itun_name, itun_data].concat());
        let ilst = mp4_box(
            b"ilst",
            &[ilst_text_atom(b"\xa9nam", "Legacy M4A"), freeform].concat(),
        );
        let hdlr = mp4_full_box(
            b"hdlr",
            0,
            0,
            &[&[0u8; 4][..], b"mdir", b"appl", &[0u8; 8][..], &[0u8][..]].concat(),
        );
        let meta = mp4_full_box(b"meta", 0, 0, &[hdlr, ilst].concat());
        let udta = mp4_box(b"udta", &meta);
        let moov = mp4_box(b"moov", &udta);
        let ftyp = mp4_box(b"ftyp", b"M4A \x00\x00\x02\x00M4A mp42isom");
        let mp4_bytes = [ftyp, moov].concat();
        let mp4_size = mp4_bytes.len() as u64;

        let src_id = core_model::SourceId::new();
        db.upsert_source(&core_model::SourceRecord {
            id: src_id.clone(),
            kind: core_model::SourceKind::WebDav,
            name: "Legacy".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        // Insert a Phase-2 track with matching size/etag and rg_scanned = 0 (default)
        let legacy_track_id = TrackId::new();
        db.upsert_track(&Track {
            id: legacy_track_id.clone(),
            source_id: src_id.clone(),
            remote_key: "/Legacy.m4a".into(),
            title: "Legacy M4A".into(),
            artist: None,
            album: None,
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: None,
            codec: Some("M4A".into()),
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            channels: Some(2),
            bitrate_kbps: None,
            file_size: Some(mp4_size),
            etag: Some("\"etag-v1\"".into()),
            mtime: Some(1_700_000_000),
            artwork_hash: Some("already-present".into()),
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();

        struct MemWebDavSource {
            source_id: SourceId,
            entry: RemoteEntry,
            data: Vec<u8>,
        }

        #[async_trait::async_trait]
        impl FileSystemSource for MemWebDavSource {
            fn source_id(&self) -> &SourceId {
                &self.source_id
            }
            fn kind(&self) -> SourceKind {
                SourceKind::WebDav
            }
            async fn test_connection(&self) -> Result<(), SourceError> {
                Ok(())
            }
            async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
                Ok(vec![self.entry.clone()])
            }
            async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
                if path == self.entry.path {
                    Ok(self.entry.clone())
                } else {
                    Err(SourceError::NotFound(path.to_string()))
                }
            }
            async fn read_range(
                &self,
                path: &str,
                offset: u64,
                len: u64,
            ) -> Result<Bytes, SourceError> {
                if path != self.entry.path {
                    return Err(SourceError::NotFound(path.to_string()));
                }
                let start = (offset as usize).min(self.data.len());
                let end = start.saturating_add(len as usize).min(self.data.len());
                Ok(Bytes::copy_from_slice(&self.data[start..end]))
            }
        }

        let counting = Arc::new(CountingSource::new(Arc::new(MemWebDavSource {
            source_id: src_id.clone(),
            entry: RemoteEntry {
                path: "/Legacy.m4a".into(),
                name: "Legacy.m4a".into(),
                is_dir: false,
                size: Some(mp4_size),
                etag: Some("\"etag-v1\"".into()),
                mtime: Some(1_700_000_000),
                content_type: Some("audio/mp4".into()),
            },
            data: mp4_bytes,
        })));
        let scanner = MetadataScanner::new(db.clone());

        // First scan backfills RG even though file size + etag are unchanged
        let first = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(first.updated_tracks, 1);
        assert_eq!(first.skipped_files, 0);
        let updated = db.get_track(&legacy_track_id).unwrap().unwrap();
        assert!((updated.rg_track_gain_db.unwrap() - (-6.0206)).abs() < 1e-2);
        assert!((updated.rg_track_peak.unwrap() - 0.9).abs() < 1e-2);
        let reads_after_first = counting.bytes_read("/Legacy.m4a");
        assert!(reads_after_first > 0);

        // Second scan must skip completely with 0 additional bytes read
        let second = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(second.updated_tracks, 0);
        assert_eq!(second.skipped_files, 1);
        assert_eq!(counting.bytes_read("/Legacy.m4a"), reads_after_first);
    }

    #[tokio::test]
    async fn test_concurrent_cloud_scan_parallelizes_dirs_and_probes_and_throttles_progress() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct LatencyCloudSource {
            source_id: SourceId,
            dirs: HashMap<String, Vec<RemoteEntry>>,
            wav: Arc<Vec<u8>>,
            list_delay: Duration,
            range_delay: Duration,
            active_dirs: AtomicUsize,
            peak_dirs: AtomicUsize,
            active_ranges: AtomicUsize,
            peak_ranges: AtomicUsize,
            total_ranges: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl FileSystemSource for LatencyCloudSource {
            fn source_id(&self) -> &SourceId {
                &self.source_id
            }
            fn kind(&self) -> SourceKind {
                SourceKind::GoogleDrive
            }
            async fn test_connection(&self) -> Result<(), SourceError> {
                Ok(())
            }
            async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
                let cur = self.active_dirs.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak_dirs.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(self.list_delay).await;
                self.active_dirs.fetch_sub(1, Ordering::SeqCst);
                Ok(self.dirs.get(path).cloned().unwrap_or_default())
            }
            async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
                Ok(RemoteEntry {
                    path: path.to_string(),
                    name: path.rsplit('/').next().unwrap_or(path).to_string(),
                    is_dir: false,
                    size: Some(self.wav.len() as u64),
                    etag: Some("etag-const".into()),
                    mtime: Some(1_700_000_000),
                    content_type: Some("audio/wav".into()),
                })
            }
            async fn read_range(
                &self,
                _path: &str,
                offset: u64,
                len: u64,
            ) -> Result<Bytes, SourceError> {
                self.total_ranges.fetch_add(1, Ordering::SeqCst);
                let cur = self.active_ranges.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak_ranges.fetch_max(cur, Ordering::SeqCst);
                tokio::time::sleep(self.range_delay).await;
                self.active_ranges.fetch_sub(1, Ordering::SeqCst);
                let start = (offset as usize).min(self.wav.len());
                let end = start.saturating_add(len as usize).min(self.wav.len());
                Ok(Bytes::copy_from_slice(&self.wav[start..end]))
            }
        }

        let wav = Arc::new(build_test_wav());
        let wav_size = wav.len() as u64;
        let dir_count = 12usize;
        let tracks_per_dir = 10usize;

        let mut dirs: HashMap<String, Vec<RemoteEntry>> = HashMap::new();
        let mut root_entries = Vec::new();
        for d in 0..dir_count {
            let dir_path = format!("/Album_{d:02}");
            root_entries.push(RemoteEntry {
                path: dir_path.clone(),
                name: format!("Album_{d:02}"),
                is_dir: true,
                size: None,
                etag: None,
                mtime: None,
                content_type: None,
            });
            let mut files = Vec::new();
            for t in 0..tracks_per_dir {
                let name = format!("Track_{d:02}_{t:02}.wav");
                files.push(RemoteEntry {
                    path: format!("{dir_path}/{name}"),
                    name,
                    is_dir: false,
                    size: Some(wav_size),
                    etag: Some(format!("etag-{d}-{t}")),
                    mtime: Some(1_700_000_000),
                    content_type: Some("audio/wav".into()),
                });
            }
            dirs.insert(dir_path, files);
        }
        dirs.insert("/".to_string(), root_entries);

        let art_dir = tempdir().unwrap();
        let db = Arc::new(LibraryDb::open_in_memory(art_dir.path()).unwrap());
        let src_id = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: src_id.clone(),
            kind: SourceKind::GoogleDrive,
            name: "Simulated Cloud".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let mock = Arc::new(LatencyCloudSource {
            source_id: src_id.clone(),
            dirs,
            wav,
            list_delay: Duration::from_millis(35),
            range_delay: Duration::from_millis(20),
            active_dirs: AtomicUsize::new(0),
            peak_dirs: AtomicUsize::new(0),
            active_ranges: AtomicUsize::new(0),
            peak_ranges: AtomicUsize::new(0),
            total_ranges: AtomicUsize::new(0),
        });

        let scanner = MetadataScanner::new(db.clone());
        let first = scanner.scan_source(mock.clone(), "/", None).await.unwrap();
        let total_tracks = (dir_count * tracks_per_dir) as u64;
        assert_eq!(first.scanned_files, total_tracks);
        assert_eq!(first.updated_tracks, total_tracks);
        assert_eq!(first.failed_files, 0);
        assert!(
            mock.peak_dirs.load(Ordering::SeqCst) >= 3,
            "expected concurrent dir listing (>= 3), got {}",
            mock.peak_dirs.load(Ordering::SeqCst)
        );
        assert!(
            mock.peak_ranges.load(Ordering::SeqCst) >= 3,
            "expected concurrent metadata probing (>= 3), got {}",
            mock.peak_ranges.load(Ordering::SeqCst)
        );

        // Incremental scan: 0 Range reads, concurrent dir listing, throttled progress notifications
        mock.peak_dirs.store(0, Ordering::SeqCst);
        mock.total_ranges.store(0, Ordering::SeqCst);
        let (tx, mut rx) = mpsc::channel(128);
        let second = scanner
            .scan_source(mock.clone(), "/", Some(tx))
            .await
            .unwrap();
        assert_eq!(second.scanned_files, total_tracks);
        assert_eq!(second.updated_tracks, 0);
        assert_eq!(second.skipped_files, total_tracks);
        assert_eq!(
            mock.total_ranges.load(Ordering::SeqCst),
            0,
            "unchanged incremental scan must perform zero Range reads"
        );
        assert!(
            mock.peak_dirs.load(Ordering::SeqCst) >= 3,
            "incremental scan should still list directories concurrently"
        );

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(!events.is_empty());
        assert!(events.last().unwrap().is_done);
        assert_eq!(events.last().unwrap().skipped_files, total_tracks);
        assert!(
            events.len() < (total_tracks as usize) / 2,
            "expected throttled progress updates (< {} events), got {}",
            total_tracks / 2,
            events.len()
        );
    }

    #[tokio::test]
    async fn test_negative_cache_skips_corrupt_sidecar_and_zero_byte_media_until_modified() {
        let media_dir = tempdir().unwrap();
        let art_dir = tempdir().unwrap();

        let mp4 = build_test_mp4(Some("Clip"), None, None, 0, false);
        std::fs::write(media_dir.path().join("Clip.mp4"), &mp4).unwrap();
        std::fs::write(
            media_dir.path().join("Clip.jpg"),
            b"<html>not-an-image</html>",
        )
        .unwrap();
        std::fs::write(media_dir.path().join("Empty.flac"), b"").unwrap();

        let db = Arc::new(LibraryDb::open_in_memory(art_dir.path()).unwrap());
        let src_id = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: src_id.clone(),
            kind: SourceKind::Local,
            name: "Local NegCache".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let counting = Arc::new(CountingSource::new(Arc::new(LocalSource::new(
            src_id.clone(),
            media_dir.path(),
        ))));
        let scanner = MetadataScanner::new(db.clone());

        // Scan 1: Clip.jpg fails validation & Empty.flac is 0 bytes -> both negative-cached
        let scan1 = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(scan1.updated_tracks, 1);
        assert_eq!(scan1.failed_files, 1);
        let jpg_reads_after_1 = counting.bytes_read("/Clip.jpg");
        assert!(jpg_reads_after_1 > 0);
        let neg = db.load_source_negative_cache(&src_id).unwrap();
        assert!(neg.contains_key(&("/Clip.jpg".to_string(), NEG_KIND_SIDECAR_ART.to_string())));
        assert!(neg.contains_key(&("/Empty.flac".to_string(), NEG_KIND_MEDIA_PROBE.to_string())));

        // Scan 2 (unchanged): Clip.jpg and Empty.flac are skipped with ZERO additional reads or failures!
        let scan2 = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(scan2.updated_tracks, 0);
        assert_eq!(scan2.failed_files, 0);
        assert_eq!(scan2.skipped_files, 2);
        assert_eq!(
            counting.bytes_read("/Clip.jpg"),
            jpg_reads_after_1,
            "negative-cached corrupt sidecar must not be re-downloaded on incremental scan"
        );

        // Replace Clip.jpg with a valid JPEG (new size -> fingerprint invalidated) -> auto-backfills & clears neg cache
        let valid_jpg = fake_jpeg(b"REPAIRED_VALID_JPEG_COVER_DATA");
        std::fs::write(media_dir.path().join("Clip.jpg"), &valid_jpg).unwrap();
        let scan3 = scanner
            .scan_source(counting.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(scan3.updated_tracks, 1);
        assert_eq!(scan3.failed_files, 0);
        let tracks = db.list_tracks(10, 0).unwrap();
        assert_eq!(
            tracks[0].artwork_hash.as_deref(),
            Some(blake3::hash(&valid_jpg).to_hex().as_str())
        );
        let neg_after = db.load_source_negative_cache(&src_id).unwrap();
        assert!(
            !neg_after.contains_key(&("/Clip.jpg".to_string(), NEG_KIND_SIDECAR_ART.to_string())),
            "repaired sidecar must be evicted from negative cache"
        );
    }

    #[tokio::test]
    async fn test_remote_rg_backfill_cap_defers_excess_to_background_backfill() {
        let dir = tempdir().unwrap();
        let db = Arc::new(LibraryDb::open_in_memory(dir.path()).unwrap());
        let src_id = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: src_id.clone(),
            kind: SourceKind::GoogleDrive,
            name: "Legacy Cloud".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let wav = Arc::new(build_test_wav());
        let wav_size = wav.len() as u64;
        let total = 25usize;
        let mut entries = Vec::with_capacity(total);
        for i in 0..total {
            let key = format!("/Legacy_{i:02}.wav");
            entries.push(RemoteEntry {
                path: key.clone(),
                name: format!("Legacy_{i:02}.wav"),
                is_dir: false,
                size: Some(wav_size),
                etag: Some(format!("etag-{i}")),
                mtime: Some(1_700_000_000),
                content_type: Some("audio/wav".into()),
            });
            // Insert legacy track with rg_scanned = 0
            db.upsert_track(&Track {
                id: TrackId::new(),
                source_id: src_id.clone(),
                remote_key: key,
                title: format!("Legacy {i}"),
                artist: None,
                album: None,
                album_artist: None,
                track_number: None,
                disc_number: None,
                year: None,
                genre: None,
                duration_ms: Some(500),
                codec: Some("WAV".into()),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                channels: Some(2),
                bitrate_kbps: None,
                file_size: Some(wav_size),
                etag: Some(format!("etag-{i}")),
                mtime: Some(1_700_000_000),
                artwork_hash: Some("art-ok".into()),
                rg_track_gain_db: None,
                rg_track_peak: None,
                rg_album_gain_db: None,
                rg_album_peak: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .unwrap();
        }

        struct LegacyCloudSource {
            source_id: SourceId,
            entries: Vec<RemoteEntry>,
            wav: Arc<Vec<u8>>,
        }

        #[async_trait::async_trait]
        impl FileSystemSource for LegacyCloudSource {
            fn source_id(&self) -> &SourceId {
                &self.source_id
            }
            fn kind(&self) -> SourceKind {
                SourceKind::GoogleDrive
            }
            async fn test_connection(&self) -> Result<(), SourceError> {
                Ok(())
            }
            async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
                if path == "/" {
                    Ok(self.entries.clone())
                } else {
                    Ok(vec![])
                }
            }
            async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
                self.entries
                    .iter()
                    .find(|e| e.path == path)
                    .cloned()
                    .ok_or_else(|| SourceError::NotFound(path.to_string()))
            }
            async fn read_range(
                &self,
                _path: &str,
                offset: u64,
                len: u64,
            ) -> Result<Bytes, SourceError> {
                let start = (offset as usize).min(self.wav.len());
                let end = start.saturating_add(len as usize).min(self.wav.len());
                Ok(Bytes::copy_from_slice(&self.wav[start..end]))
            }
        }

        let source = Arc::new(LegacyCloudSource {
            source_id: src_id.clone(),
            entries,
            wav,
        });
        let scanner = MetadataScanner::new(db.clone());

        // Interactive scan caps inline RG backfill at DEFAULT_REMOTE_INLINE_RG_CAP (16)
        let scan = scanner
            .scan_source(source.clone(), "/", None)
            .await
            .unwrap();
        assert_eq!(scan.scanned_files, total as u64);
        assert_eq!(scan.failed_files, 0);
        let remaining_after_scan = db.list_tracks_pending_rg_scan(&src_id, 100).unwrap();
        assert_eq!(
            remaining_after_scan.len(),
            total - DEFAULT_REMOTE_INLINE_RG_CAP,
            "interactive remote scan should defer excess legacy RG backfill"
        );

        // Background backfill finishes all remaining tracks cleanly
        let processed = scanner
            .backfill_replay_gain_for_source(source, 50)
            .await
            .unwrap();
        assert_eq!(processed, total - DEFAULT_REMOTE_INLINE_RG_CAP);
        assert!(db
            .list_tracks_pending_rg_scan(&src_id, 100)
            .unwrap()
            .is_empty());
    }
}
