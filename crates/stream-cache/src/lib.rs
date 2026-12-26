//! Chunked Range streaming cache (for playback) and in-memory sparse range reader (for metadata scanning).

use bytes::Bytes;
use core_model::{FileSystemSource, SourceError};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::runtime::Handle;
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_CHUNK_SIZE: usize = 256 * 1024; // 256 KiB (retained for compatibility)
pub const DEFAULT_STREAM_CHUNK_SIZE: usize = 512 * 1024; // 512 KiB (optimized for remote cloud streaming)
pub const DEFAULT_PREFETCH_CHUNKS: usize = 3;
pub const DEFAULT_PREFETCH_CONCURRENCY: usize = 3;
pub const HOT_CHUNK_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024; // 4 MiB in-memory hot chunk LRU
pub const DEFAULT_SPARSE_PAGE_SIZE: usize = 64 * 1024; // 64 KiB
pub const DEFAULT_SCAN_SPARSE_PAGE_SIZE: usize = 128 * 1024; // 128 KiB (balanced for remote tag + cover reads)
pub const MAX_COALESCED_SPARSE_READ_BYTES: usize = 512 * 1024; // 512 KiB max contiguous multi-page fetch

/// Callback invoked whenever a remote chunk finishes downloading (`bytes`, `elapsed`).
pub type ChunkThroughputCallback = Arc<dyn Fn(u64, Duration) + Send + Sync>;

/// Callback invoked once when all chunks of a remote `ChunkedStreamCache` have completed.
pub type CacheCompleteCallback = Arc<dyn Fn(Arc<ChunkedStreamCache>) + Send + Sync>;
pub const MAX_RANGE_RETRIES: usize = 5;
pub const DEFAULT_RETRY_DELAYS_MS: [u64; MAX_RANGE_RETRIES] = [250, 600, 1500, 3000, 5000];
pub const DEFAULT_JITTER_RATIO: f64 = 0.20;
const MAX_OFFLINE_RECOVERY_CYCLES: usize = 8;

static JITTER_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generate a pseudo-random f64 uniformly in `[-1.0, 1.0]` without external RNG crates.
fn next_jitter_unit() -> f64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = JITTER_COUNTER.fetch_add(1, Ordering::Relaxed);
    // SplitMix64 finalizer
    let mut z = nanos ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // Map upper 53 bits into [0.0, 1.0], then into [-1.0, 1.0]
    let unit_01 = ((z >> 11) as f64) / ((1u64 << 53) as f64);
    unit_01 * 2.0 - 1.0
}

/// Configurable weak-network retry policy for Range requests.
#[derive(Debug, Clone, PartialEq)]
pub struct RetryPolicy {
    pub max_retries: usize,
    pub backoff_delays: Vec<Duration>,
    pub jitter_enabled: bool,
    pub jitter_ratio: f64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::production()
    }
}

impl RetryPolicy {
    /// Production weak-network policy: 5 retries with `[250ms, 600ms, 1500ms, 3000ms, 5000ms]`
    /// exponential backoff (~10.35s total window) and ±20% jitter.
    pub fn production() -> Self {
        Self {
            max_retries: MAX_RANGE_RETRIES,
            backoff_delays: DEFAULT_RETRY_DELAYS_MS
                .iter()
                .copied()
                .map(Duration::from_millis)
                .collect(),
            jitter_enabled: true,
            jitter_ratio: DEFAULT_JITTER_RATIO,
        }
    }

    /// Fast deterministic policy for unit and stress tests (millisecond-scale delays, no jitter).
    pub fn fast_for_test() -> Self {
        Self {
            max_retries: MAX_RANGE_RETRIES,
            backoff_delays: vec![
                Duration::from_millis(2),
                Duration::from_millis(4),
                Duration::from_millis(8),
                Duration::from_millis(12),
                Duration::from_millis(16),
            ],
            jitter_enabled: false,
            jitter_ratio: 0.0,
        }
    }

    /// Shorter retry policy tailored for metadata scanning (2 retries: 150ms, 500ms, ±20% jitter)
    /// so a single flaky file never stalls the scan pipeline for ~10s.
    pub fn for_metadata_scan() -> Self {
        Self {
            max_retries: 2,
            backoff_delays: vec![Duration::from_millis(150), Duration::from_millis(500)],
            jitter_enabled: true,
            jitter_ratio: DEFAULT_JITTER_RATIO,
        }
    }

    /// Custom retry policy with explicit per-attempt backoff schedule and jitter toggle.
    pub fn custom(backoff_delays: Vec<Duration>, jitter_enabled: bool) -> Self {
        Self {
            max_retries: backoff_delays.len(),
            backoff_delays,
            jitter_enabled,
            jitter_ratio: if jitter_enabled {
                DEFAULT_JITTER_RATIO
            } else {
                0.0
            },
        }
    }

    pub fn with_max_retries(mut self, max_retries: usize) -> Self {
        self.max_retries = max_retries;
        self
    }

    pub fn with_jitter(mut self, enabled: bool) -> Self {
        self.jitter_enabled = enabled;
        if enabled && self.jitter_ratio <= 0.0 {
            self.jitter_ratio = DEFAULT_JITTER_RATIO;
        }
        self
    }

    pub fn with_jitter_ratio(mut self, ratio: f64) -> Self {
        self.jitter_ratio = ratio.clamp(0.0, 0.95);
        self
    }

    pub fn base_delay_for_attempt(&self, attempt: usize) -> Duration {
        self.backoff_delays
            .get(attempt)
            .or_else(|| self.backoff_delays.last())
            .copied()
            .unwrap_or(Duration::ZERO)
    }

    pub fn delay_for_attempt(&self, attempt: usize) -> Duration {
        let base = self.base_delay_for_attempt(attempt);
        if !self.jitter_enabled || self.jitter_ratio <= 0.0 || base.is_zero() {
            return base;
        }
        let ratio = self.jitter_ratio.clamp(0.0, 0.95);
        let factor = 1.0 + next_jitter_unit() * ratio;
        Duration::from_secs_f64((base.as_secs_f64() * factor).max(0.0))
    }
}

/// Shared offline/online gate allowing in-flight chunk fetches to pause cleanly while offline
/// and immediately wake & resume when connectivity returns.
#[derive(Debug, Default)]
pub struct NetworkRecoveryGate {
    offline: AtomicBool,
    restored_notify: Notify,
    epoch: AtomicU64,
}

impl NetworkRecoveryGate {
    pub fn new() -> Self {
        Self {
            offline: AtomicBool::new(false),
            restored_notify: Notify::new(),
            epoch: AtomicU64::new(0),
        }
    }

    pub fn new_offline() -> Self {
        Self {
            offline: AtomicBool::new(true),
            restored_notify: Notify::new(),
            epoch: AtomicU64::new(0),
        }
    }

    pub fn is_offline(&self) -> bool {
        self.offline.load(Ordering::Acquire)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Mark network as offline (`true`) or online (`false`).
    /// Transitioning to online notifies all waiting/sleeping fetches immediately.
    pub fn set_offline(&self, offline: bool) {
        if offline {
            self.offline.store(true, Ordering::Release);
        } else {
            self.notify_network_restored();
        }
    }

    /// Signal that connectivity has been restored, waking both offline-paused fetches
    /// and any fetches currently sleeping in retry backoff.
    pub fn notify_network_restored(&self) {
        self.offline.store(false, Ordering::Release);
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.restored_notify.notify_waiters();
    }

    /// Wait until the gate is online, using `Notified::enable()` to avoid lost wakeups.
    pub async fn wait_until_online(&self) {
        loop {
            let notified = self.restored_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.offline.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    /// Wait until `notify_network_restored()` advances the epoch past `since_epoch`
    /// while the gate is online.
    pub async fn wait_for_network_restored(&self, since_epoch: u64) {
        loop {
            let notified = self.restored_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.offline.load(Ordering::Acquire)
                && self.epoch.load(Ordering::Acquire) != since_epoch
            {
                return;
            }
            notified.await;
        }
    }
}

fn is_transient_source_error(err: &SourceError) -> bool {
    matches!(err, SourceError::Network(_) | SourceError::Io(_))
}

async fn fetch_range_with_retry(
    source: &dyn FileSystemSource,
    remote_key: &str,
    offset: u64,
    expected_len: u64,
    policy: &RetryPolicy,
    network_gate: Option<&NetworkRecoveryGate>,
) -> Result<Bytes, SourceError> {
    if expected_len == 0 {
        return Ok(Bytes::new());
    }
    let mut attempt = 0usize;
    let mut offline_recoveries = 0usize;
    loop {
        if let Some(gate) = network_gate {
            if gate.is_offline() {
                tracing::debug!(
                    "network offline before range read for {remote_key} at offset {offset}; waiting for recovery"
                );
                gate.wait_until_online().await;
            }
        }

        let err = match source.read_range(remote_key, offset, expected_len).await {
            Ok(data) => {
                let actual_len = data.len() as u64;
                if actual_len < expected_len {
                    SourceError::Network(format!(
                        "truncated range response for {remote_key} at offset {offset}: expected {expected_len} bytes, got {actual_len}"
                    ))
                } else if actual_len > expected_len {
                    SourceError::Network(format!(
                        "oversized range response for {remote_key} at offset {offset}: expected {expected_len} bytes, got {actual_len}"
                    ))
                } else {
                    return Ok(data);
                }
            }
            Err(err) => err,
        };

        if !is_transient_source_error(&err) {
            return Err(err);
        }

        if let Some(gate) = network_gate {
            if gate.is_offline() && offline_recoveries < MAX_OFFLINE_RECOVERY_CYCLES {
                tracing::debug!(
                    "range read failed while offline for {remote_key} at offset {offset}: {err}; waiting for network restore"
                );
                gate.wait_until_online().await;
                offline_recoveries += 1;
                attempt = 0;
                continue;
            }
        }

        if attempt >= policy.max_retries {
            return Err(err);
        }

        let delay = policy.delay_for_attempt(attempt);
        tracing::debug!(
            "transient range read failure for {remote_key} at offset {offset} (attempt {}/{}): {err}; retrying in {:?}",
            attempt + 1,
            policy.max_retries + 1,
            delay
        );

        let woken_by_restore = if let Some(gate) = network_gate {
            let epoch = gate.epoch();
            tokio::select! {
                biased;
                _ = gate.wait_for_network_restored(epoch) => true,
                _ = tokio::time::sleep(delay) => false,
            }
        } else {
            tokio::time::sleep(delay).await;
            false
        };

        if woken_by_restore && offline_recoveries < MAX_OFFLINE_RECOVERY_CYCLES {
            offline_recoveries += 1;
            attempt = 0;
        } else {
            attempt += 1;
        }
    }
}

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("source error: {0}")]
    Source(#[from] SourceError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("unknown content length for path: {0}")]
    UnknownLength(String),
}

// ============================================================================
// 1. Chunked Disk Stream Cache (Play-while-downloading + Prefetch + Seek Cancel)
// ============================================================================

struct ChunkState {
    /// Maps logical `chunk_idx` to its physical slot index in the compact cache file.
    slots: Vec<Option<u64>>,
    in_flight: HashMap<usize, Arc<tokio::sync::Notify>>,
    prefetch_queued: HashSet<usize>,
    prefetch_cancel: CancellationToken,
    cached_bytes: u64,
    hot_chunks: HashMap<usize, Bytes>,
    hot_lru: VecDeque<usize>,
    hot_bytes: usize,
    completed_notified: bool,
}

impl ChunkState {
    fn insert_hot_chunk(&mut self, chunk_idx: usize, data: Bytes) {
        if data.len() > HOT_CHUNK_CACHE_MAX_BYTES {
            return;
        }
        if let Some(prev) = self.hot_chunks.insert(chunk_idx, data.clone()) {
            self.hot_bytes = self.hot_bytes.saturating_sub(prev.len());
            self.hot_lru.retain(|&idx| idx != chunk_idx);
        }
        self.hot_bytes = self.hot_bytes.saturating_add(data.len());
        self.hot_lru.push_back(chunk_idx);
        while self.hot_bytes > HOT_CHUNK_CACHE_MAX_BYTES {
            let Some(evict_idx) = self.hot_lru.pop_front() else {
                break;
            };
            if let Some(removed) = self.hot_chunks.remove(&evict_idx) {
                self.hot_bytes = self.hot_bytes.saturating_sub(removed.len());
            }
        }
    }
}

struct PrefetchQueueGuard {
    cache: Arc<ChunkedStreamCache>,
    chunk_idx: usize,
}

impl Drop for PrefetchQueueGuard {
    fn drop(&mut self) {
        self.cache
            .state
            .lock()
            .prefetch_queued
            .remove(&self.chunk_idx);
    }
}

struct InFlightGuard<'a> {
    cache: &'a ChunkedStreamCache,
    chunk_idx: usize,
    active: bool,
}

impl<'a> InFlightGuard<'a> {
    fn new(cache: &'a ChunkedStreamCache, chunk_idx: usize) -> Self {
        Self {
            cache,
            chunk_idx,
            active: true,
        }
    }

    fn complete(mut self) {
        self.active = false;
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut st = self.cache.state.lock();
            if let Some(notify) = st.in_flight.remove(&self.chunk_idx) {
                notify.notify_waiters();
            }
        }
    }
}

pub struct ChunkedStreamCache {
    source: Option<Arc<dyn FileSystemSource>>,
    direct_local: bool,
    remote_key: String,
    total_size: u64,
    chunk_size: usize,
    prefetch_count: usize,
    prefetch_sem: Arc<Semaphore>,
    cache_path: PathBuf,
    retry_policy: RetryPolicy,
    network_gate: Arc<NetworkRecoveryGate>,
    on_chunk_fetched: Mutex<Option<ChunkThroughputCallback>>,
    on_complete: Mutex<Option<CacheCompleteCallback>>,
    file: Mutex<File>,
    state: Mutex<ChunkState>,
    next_slot: AtomicU64,
    cached_bytes_atomic: AtomicU64,
}

impl ChunkedStreamCache {
    /// Open a zero-copy read-only cache directly over an existing complete local or
    /// pinned offline file (avoids creating a second `.session.cache` copy).
    pub fn open_local_readonly(
        file_path: impl AsRef<Path>,
        total_size: u64,
    ) -> Result<Arc<Self>, CacheError> {
        let cache_path = file_path.as_ref().to_path_buf();
        let file = OpenOptions::new().read(true).open(&cache_path)?;
        Ok(Arc::new(Self {
            source: None,
            direct_local: true,
            remote_key: cache_path.to_string_lossy().into_owned(),
            total_size,
            chunk_size: DEFAULT_STREAM_CHUNK_SIZE,
            prefetch_count: 0,
            prefetch_sem: Arc::new(Semaphore::new(1)),
            cache_path,
            retry_policy: RetryPolicy::production(),
            network_gate: Arc::new(NetworkRecoveryGate::new()),
            on_chunk_fetched: Mutex::new(None),
            on_complete: Mutex::new(None),
            file: Mutex::new(file),
            state: Mutex::new(ChunkState {
                slots: Vec::new(),
                in_flight: HashMap::new(),
                prefetch_queued: HashSet::new(),
                prefetch_cancel: CancellationToken::new(),
                cached_bytes: total_size,
                hot_chunks: HashMap::new(),
                hot_lru: VecDeque::new(),
                hot_bytes: 0,
                completed_notified: true,
            }),
            next_slot: AtomicU64::new(0),
            cached_bytes_atomic: AtomicU64::new(total_size),
        }))
    }

    pub fn open(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        cache_path: impl AsRef<Path>,
        chunk_size: usize,
        prefetch_count: usize,
    ) -> Result<Arc<Self>, CacheError> {
        Self::open_with_policy(
            source,
            remote_key,
            total_size,
            cache_path,
            chunk_size,
            prefetch_count,
            RetryPolicy::production(),
        )
    }

    pub fn open_with_policy(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        cache_path: impl AsRef<Path>,
        chunk_size: usize,
        prefetch_count: usize,
        retry_policy: RetryPolicy,
    ) -> Result<Arc<Self>, CacheError> {
        Self::open_with_recovery(
            source,
            remote_key,
            total_size,
            cache_path,
            chunk_size,
            prefetch_count,
            retry_policy,
            Arc::new(NetworkRecoveryGate::new()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_with_recovery(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        cache_path: impl AsRef<Path>,
        chunk_size: usize,
        prefetch_count: usize,
        retry_policy: RetryPolicy,
        network_gate: Arc<NetworkRecoveryGate>,
    ) -> Result<Arc<Self>, CacheError> {
        Self::open_with_options(
            source,
            remote_key,
            total_size,
            cache_path,
            chunk_size,
            prefetch_count,
            DEFAULT_PREFETCH_CONCURRENCY,
            retry_policy,
            network_gate,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_with_options(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        cache_path: impl AsRef<Path>,
        chunk_size: usize,
        prefetch_count: usize,
        prefetch_concurrency: usize,
        retry_policy: RetryPolicy,
        network_gate: Arc<NetworkRecoveryGate>,
    ) -> Result<Arc<Self>, CacheError> {
        let chunk_size = chunk_size.max(1);
        let concurrency = prefetch_concurrency.clamp(1, 6);
        let cache_path = cache_path.as_ref().to_path_buf();
        if let Some(parent) = cache_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&cache_path)?;

        let num_chunks = if total_size == 0 {
            0
        } else {
            ((total_size - 1) / (chunk_size as u64) + 1) as usize
        };

        Ok(Arc::new(Self {
            source: Some(source),
            direct_local: false,
            remote_key,
            total_size,
            chunk_size,
            prefetch_count,
            prefetch_sem: Arc::new(Semaphore::new(concurrency)),
            cache_path,
            retry_policy,
            network_gate,
            on_chunk_fetched: Mutex::new(None),
            on_complete: Mutex::new(None),
            file: Mutex::new(file),
            state: Mutex::new(ChunkState {
                slots: vec![None; num_chunks],
                in_flight: HashMap::new(),
                prefetch_queued: HashSet::new(),
                prefetch_cancel: CancellationToken::new(),
                cached_bytes: 0,
                hot_chunks: HashMap::new(),
                hot_lru: VecDeque::new(),
                hot_bytes: 0,
                completed_notified: false,
            }),
            next_slot: AtomicU64::new(0),
            cached_bytes_atomic: AtomicU64::new(0),
        }))
    }

    pub fn set_on_chunk_fetched(&self, cb: ChunkThroughputCallback) {
        *self.on_chunk_fetched.lock() = Some(cb);
    }

    pub fn set_on_complete(&self, cb: CacheCompleteCallback) {
        *self.on_complete.lock() = Some(cb);
    }

    pub fn is_direct_local(&self) -> bool {
        self.direct_local
    }

    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    pub fn num_chunks(&self) -> usize {
        self.state.lock().slots.len()
    }

    pub fn retry_policy(&self) -> &RetryPolicy {
        &self.retry_policy
    }

    pub fn network_gate(&self) -> Arc<NetworkRecoveryGate> {
        Arc::clone(&self.network_gate)
    }

    pub fn set_offline(&self, offline: bool) {
        self.network_gate.set_offline(offline);
    }

    pub fn is_offline(&self) -> bool {
        self.network_gate.is_offline()
    }

    pub fn notify_network_restored(&self) {
        self.network_gate.notify_network_restored();
    }

    pub fn cached_bytes(&self) -> u64 {
        self.cached_bytes_atomic.load(Ordering::Relaxed)
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    pub fn is_complete(&self) -> bool {
        if self.direct_local {
            return true;
        }
        let st = self.state.lock();
        st.slots.iter().all(Option::is_some)
    }

    pub fn sync_all(&self) -> Result<(), CacheError> {
        if self.direct_local {
            return Ok(());
        }
        let mut f = self.file.lock();
        f.flush()?;
        f.sync_all()?;
        Ok(())
    }

    /// Sequentially pull every chunk (`0..num_chunks`) into this cache file and flush cleanly.
    /// Useful for offline Pin downloads or pre-warming an entire track.
    pub async fn download_all_chunks(&self) -> Result<u64, CacheError> {
        let total_chunks = self.num_chunks();
        for idx in 0..total_chunks {
            self.ensure_chunk(idx).await?;
        }
        self.sync_all()?;
        Ok(self.cached_bytes())
    }

    /// Download any missing chunks and write the complete track in logical byte order (`0..total_size`)
    /// to `dest_path` using a sibling `.part` file + flush + sync + atomic rename.
    pub async fn export_sequential_file(
        &self,
        dest_path: impl AsRef<Path>,
    ) -> Result<u64, CacheError> {
        self.download_all_chunks().await?;
        let dest = dest_path.as_ref();
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part_path = temp_part_path(dest);
        let write_result: Result<u64, CacheError> = (|| {
            let mut out = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)?;
            let mut buf = vec![0u8; self.chunk_size];
            let slots: Vec<Option<u64>> = self.state.lock().slots.clone();
            let mut src_file = self.file.lock();
            let mut written = 0u64;
            for (chunk_idx, slot_opt) in slots.into_iter().enumerate() {
                let slot = slot_opt.ok_or_else(|| {
                    io::Error::other(format!(
                        "chunk {chunk_idx} missing during sequential export"
                    ))
                })?;
                let logical_offset = (chunk_idx as u64) * (self.chunk_size as u64);
                let expected = (self.chunk_size as u64)
                    .min(self.total_size.saturating_sub(logical_offset))
                    as usize;
                let phys_off = slot * (self.chunk_size as u64);
                src_file.seek(SeekFrom::Start(phys_off))?;
                src_file.read_exact(&mut buf[..expected])?;
                out.write_all(&buf[..expected])?;
                written += expected as u64;
            }
            out.flush()?;
            out.sync_all()?;
            Ok(written)
        })();

        match write_result {
            Ok(written) => {
                replace_file(&part_path, dest)?;
                Ok(written)
            }
            Err(err) => {
                let _ = std::fs::remove_file(&part_path);
                Err(err)
            }
        }
    }

    /// Cancel any in-flight sequential prefetches (called on Seek).
    pub fn cancel_prefetch(&self) {
        let mut st = self.state.lock();
        st.prefetch_cancel.cancel();
        st.prefetch_cancel = CancellationToken::new();
        st.prefetch_queued.clear();
    }

    /// Ensure a single chunk is present on disk, deduplicating concurrent fetches.
    pub async fn ensure_chunk(&self, chunk_idx: usize) -> Result<(), CacheError> {
        if self.direct_local {
            return Ok(());
        }
        let Some(ref source) = self.source else {
            return Ok(());
        };
        loop {
            let notify_opt = {
                let mut st = self.state.lock();
                if chunk_idx >= st.slots.len() {
                    return Ok(());
                }
                if st.slots[chunk_idx].is_some() {
                    return Ok(());
                }
                if let Some(existing) = st.in_flight.get(&chunk_idx) {
                    Some(existing.clone())
                } else {
                    let notify = Arc::new(tokio::sync::Notify::new());
                    st.in_flight.insert(chunk_idx, notify);
                    None
                }
            };

            if let Some(notify) = notify_opt {
                notify.notified().await;
                continue;
            }

            // We own fetching this chunk; RAII guard guarantees in_flight cleanup even on cancel.
            let guard = InFlightGuard::new(self, chunk_idx);
            let offset = (chunk_idx as u64) * (self.chunk_size as u64);
            let expected_len = (self.chunk_size as u64).min(self.total_size.saturating_sub(offset));

            let started = Instant::now();
            let data = fetch_range_with_retry(
                source.as_ref(),
                &self.remote_key,
                offset,
                expected_len,
                &self.retry_policy,
                Some(self.network_gate.as_ref()),
            )
            .await?;
            let elapsed = started.elapsed();

            let written_len = data.len() as u64;
            if written_len != expected_len {
                return Err(CacheError::Source(SourceError::Network(format!(
                    "chunk {chunk_idx} size mismatch for {}: expected {expected_len}, got {written_len}",
                    self.remote_key
                ))));
            }
            if let Some(cb) = self.on_chunk_fetched.lock().clone() {
                cb(written_len, elapsed);
            }
            let slot = self.next_slot.fetch_add(1, Ordering::SeqCst);
            let phys_offset = slot * (self.chunk_size as u64);
            {
                let mut f = self.file.lock();
                f.seek(SeekFrom::Start(phys_offset))?;
                f.write_all(&data)?;
            }
            {
                let mut st = self.state.lock();
                if st.slots[chunk_idx].is_none() {
                    st.slots[chunk_idx] = Some(slot);
                    st.cached_bytes += written_len;
                    self.cached_bytes_atomic
                        .store(st.cached_bytes, Ordering::Relaxed);
                }
                st.insert_hot_chunk(chunk_idx, data);
                if let Some(notify) = st.in_flight.remove(&chunk_idx) {
                    notify.notify_waiters();
                }
            }
            guard.complete();
            return Ok(());
        }
    }

    fn maybe_notify_complete(self: &Arc<Self>) {
        if self.direct_local {
            return;
        }
        let should_fire = {
            let mut st = self.state.lock();
            if !st.completed_notified
                && !st.slots.is_empty()
                && st.slots.iter().all(Option::is_some)
            {
                st.completed_notified = true;
                true
            } else {
                false
            }
        };
        if should_fire {
            if let Some(cb) = self.on_complete.lock().clone() {
                cb(Arc::clone(self));
            }
        }
    }

    /// Spawn concurrent sliding-window background prefetch for missing chunks in
    /// `(start_chunk .. start_chunk + prefetch_count)`, deduplicating against both
    /// already-cached and already-queued chunks to eliminate task storms.
    pub fn trigger_prefetch(self: &Arc<Self>, start_chunk: usize, rt: &Handle) {
        if self.direct_local || self.prefetch_count == 0 {
            return;
        }
        let (cancel, to_spawn) = {
            let mut st = self.state.lock();
            let total_chunks = st.slots.len();
            let end_chunk = (start_chunk + self.prefetch_count).min(total_chunks);
            if start_chunk >= end_chunk {
                return;
            }
            let mut missing = Vec::new();
            for idx in start_chunk..end_chunk {
                if st.slots[idx].is_none()
                    && !st.in_flight.contains_key(&idx)
                    && st.prefetch_queued.insert(idx)
                {
                    missing.push(idx);
                }
            }
            if missing.is_empty() {
                return;
            }
            (st.prefetch_cancel.clone(), missing)
        };

        for idx in to_spawn {
            let this = Arc::clone(self);
            let cancel = cancel.clone();
            let sem = Arc::clone(&self.prefetch_sem);
            rt.spawn(async move {
                let _queue_guard = PrefetchQueueGuard {
                    cache: Arc::clone(&this),
                    chunk_idx: idx,
                };
                if cancel.is_cancelled() {
                    return;
                }
                let permit = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    p = sem.acquire_owned() => match p {
                        Ok(p) => p,
                        Err(_) => return,
                    }
                };
                let _permit = permit;
                if cancel.is_cancelled() {
                    return;
                }
                let already = { this.state.lock().slots[idx].is_some() };
                if already {
                    return;
                }
                let fut = this.ensure_chunk(idx);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {}
                    res = fut => {
                        match res {
                            Ok(()) => this.maybe_notify_complete(),
                            Err(e) => tracing::debug!("prefetch chunk {idx} failed: {e}"),
                        }
                    }
                }
            });
        }
    }

    pub async fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, CacheError> {
        if offset >= self.total_size || buf.is_empty() {
            return Ok(0);
        }
        let to_read = (buf.len() as u64).min(self.total_size - offset) as usize;

        if self.direct_local {
            let mut f = self.file.lock();
            f.seek(SeekFrom::Start(offset))?;
            f.read_exact(&mut buf[..to_read])?;
            return Ok(to_read);
        }

        let chunk_size_u64 = self.chunk_size as u64;
        let first_chunk = (offset / chunk_size_u64) as usize;
        let last_chunk = ((offset + to_read as u64 - 1) / chunk_size_u64) as usize;

        for idx in first_chunk..=last_chunk {
            self.ensure_chunk(idx).await?;
        }

        enum CopySource {
            Memory(Bytes, usize, usize),
            Disk(u64, usize),
        }

        let mut plan: Vec<CopySource> = Vec::with_capacity(last_chunk - first_chunk + 1);
        let mut needs_disk = false;
        {
            let st = self.state.lock();
            let mut cur_offset = offset;
            let mut remaining = to_read;
            while remaining > 0 {
                let chunk_idx = (cur_offset / chunk_size_u64) as usize;
                let in_chunk = (cur_offset % chunk_size_u64) as usize;
                let take = (self.chunk_size - in_chunk).min(remaining);
                if let Some(mem) = st.hot_chunks.get(&chunk_idx) {
                    if in_chunk + take <= mem.len() {
                        plan.push(CopySource::Memory(mem.clone(), in_chunk, take));
                        cur_offset += take as u64;
                        remaining -= take;
                        continue;
                    }
                }
                let slot = st.slots[chunk_idx].ok_or_else(|| {
                    io::Error::other(format!("chunk {chunk_idx} missing after ensure_chunk"))
                })?;
                let phys_off = slot * chunk_size_u64 + (in_chunk as u64);
                plan.push(CopySource::Disk(phys_off, take));
                needs_disk = true;
                cur_offset += take as u64;
                remaining -= take;
            }
        }

        if !needs_disk {
            let mut copied = 0usize;
            for step in plan {
                if let CopySource::Memory(mem, in_chunk, take) = step {
                    buf[copied..copied + take].copy_from_slice(&mem[in_chunk..in_chunk + take]);
                    copied += take;
                }
            }
            return Ok(to_read);
        }

        let mut f = self.file.lock();
        let mut copied = 0usize;
        for step in plan {
            match step {
                CopySource::Memory(mem, in_chunk, take) => {
                    buf[copied..copied + take].copy_from_slice(&mem[in_chunk..in_chunk + take]);
                    copied += take;
                }
                CopySource::Disk(phys_off, take) => {
                    f.seek(SeekFrom::Start(phys_off))?;
                    f.read_exact(&mut buf[copied..copied + take])?;
                    copied += take;
                }
            }
        }
        Ok(to_read)
    }
}

fn temp_part_path(dest: &Path) -> PathBuf {
    let seq = JITTER_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = dest
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "track.cache".into());
    name.push(format!(".part.{seq}"));
    dest.with_file_name(name)
}

fn replace_file(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if dst.exists() {
            let _ = std::fs::remove_file(dst);
        }
    }
    std::fs::rename(src, dst)
}

/// Download a complete track sequentially via `ChunkedStreamCache` into a sibling `.part` file,
/// flush & sync every byte, verify exact completion, and atomically move into `dest_path`.
///
/// Guarantees zero partial/corrupted files at `dest_path` if an error or disconnect occurs.
pub async fn download_complete_track_to_file(
    source: Arc<dyn FileSystemSource>,
    remote_key: String,
    total_size: u64,
    dest_path: impl AsRef<Path>,
    chunk_size: usize,
    retry_policy: RetryPolicy,
    network_gate: Option<Arc<NetworkRecoveryGate>>,
) -> Result<u64, CacheError> {
    let dest = dest_path.as_ref();
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let part_path = temp_part_path(dest);
    let gate = network_gate.unwrap_or_else(|| Arc::new(NetworkRecoveryGate::new()));

    let download_result: Result<u64, CacheError> = async {
        let cache = ChunkedStreamCache::open_with_recovery(
            source,
            remote_key,
            total_size,
            &part_path,
            chunk_size.max(1),
            0, // strictly sequential so slot i == logical chunk i
            retry_policy,
            gate,
        )?;
        let written = cache.download_all_chunks().await?;
        if !cache.is_complete() || written != total_size {
            return Err(CacheError::Io(io::Error::other(format!(
                "incomplete download: expected {total_size} bytes, got {written}"
            ))));
        }
        // Drop cache handle before renaming (required on Windows).
        drop(cache);
        Ok(written)
    }
    .await;

    match download_result {
        Ok(written) => {
            if let Err(err) = replace_file(&part_path, dest) {
                let _ = std::fs::remove_file(&part_path);
                return Err(CacheError::Io(err));
            }
            Ok(written)
        }
        Err(err) => {
            let _ = std::fs::remove_file(&part_path);
            Err(err)
        }
    }
}

/// Synchronous `Read + Seek` adapter over `ChunkedStreamCache` for Symphonia.
/// Must be used from a dedicated OS thread (not inside a Tokio async worker thread).
pub struct CachedStreamReader {
    cache: Arc<ChunkedStreamCache>,
    rt: Handle,
    pos: u64,
    cancel: CancellationToken,
}

impl CachedStreamReader {
    pub fn new(cache: Arc<ChunkedStreamCache>, rt: Handle) -> Self {
        Self {
            cache,
            rt,
            pos: 0,
            cancel: CancellationToken::new(),
        }
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn cache(&self) -> &Arc<ChunkedStreamCache> {
        &self.cache
    }

    pub fn byte_len(&self) -> u64 {
        self.cache.total_size()
    }
}

impl Read for CachedStreamReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "stream reader cancelled",
            ));
        }
        let cancel = self.cancel.clone();
        let cache = &self.cache;
        let pos = self.pos;
        let n = self.rt.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "stream reader cancelled",
                )),
                res = cache.read_at(pos, buf) => res.map_err(io::Error::other),
            }
        })?;
        self.pos += n as u64;
        if !self.cancel.is_cancelled() {
            self.cache.maybe_notify_complete();
            let next_chunk = (self.pos / (self.cache.chunk_size as u64)) as usize + 1;
            self.cache.trigger_prefetch(next_chunk, &self.rt);
        }
        Ok(n)
    }
}

impl Seek for CachedStreamReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let new_pos: i64 = match style {
            SeekFrom::Start(o) => o as i64,
            SeekFrom::End(delta) => (self.cache.total_size() as i64) + delta,
            SeekFrom::Current(delta) => (self.pos as i64) + delta,
        };
        if new_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before start of stream",
            ));
        }
        let target = (new_pos as u64).min(self.cache.total_size());
        if target.abs_diff(self.pos) > (self.cache.chunk_size as u64) {
            self.cache.cancel_prefetch();
        }
        self.pos = target;
        Ok(self.pos)
    }
}

// ============================================================================
// 2. Sparse Range Reader (In-Memory Page Cache for Fast Remote Tag Scanning)
// ============================================================================

/// Lightweight `Read + Seek` reader backed by HTTP Range requests and a small LRU page cache.
/// Designed for `lofty` metadata extraction without downloading full remote audio files.
pub struct SparseRangeReader {
    source: Arc<dyn FileSystemSource>,
    remote_key: String,
    total_size: u64,
    page_size: usize,
    max_pages: usize,
    retry_policy: RetryPolicy,
    rt: Handle,
    pos: u64,
    pages: HashMap<u64, Vec<u8>>,
    lru: VecDeque<u64>,
    bytes_fetched: u64,
}

impl SparseRangeReader {
    pub fn new(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        rt: Handle,
    ) -> Self {
        Self::new_with_policy(
            source,
            remote_key,
            total_size,
            rt,
            RetryPolicy::production(),
        )
    }

    pub fn new_with_policy(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        rt: Handle,
        retry_policy: RetryPolicy,
    ) -> Self {
        Self::new_with_options(
            source,
            remote_key,
            total_size,
            rt,
            DEFAULT_SPARSE_PAGE_SIZE,
            retry_policy,
        )
    }

    pub fn new_with_options(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        rt: Handle,
        page_size: usize,
        retry_policy: RetryPolicy,
    ) -> Self {
        Self {
            source,
            remote_key,
            total_size,
            page_size: page_size.max(4 * 1024),
            max_pages: 32,
            retry_policy,
            rt,
            pos: 0,
            pages: HashMap::new(),
            lru: VecDeque::new(),
            bytes_fetched: 0,
        }
    }

    pub fn byte_len(&self) -> u64 {
        self.total_size
    }

    pub fn bytes_fetched(&self) -> u64 {
        self.bytes_fetched
    }

    fn insert_page(&mut self, page_idx: u64, data: Vec<u8>) {
        if !self.pages.contains_key(&page_idx) {
            if self.pages.len() >= self.max_pages {
                if let Some(oldest) = self.lru.pop_front() {
                    self.pages.remove(&oldest);
                }
            }
            self.lru.push_back(page_idx);
        }
        self.pages.insert(page_idx, data);
    }

    /// Fetch `start_page` and optionally coalesce up to `max_pages_to_fetch` contiguous missing
    /// pages in a single HTTP Range request (e.g. when `lofty` reads a large embedded cover).
    fn fetch_contiguous_pages(
        &mut self,
        start_page: u64,
        max_pages_to_fetch: usize,
    ) -> io::Result<()> {
        if self.pages.contains_key(&start_page) {
            return Ok(());
        }

        let page_size_u64 = self.page_size as u64;
        let max_by_bytes = (MAX_COALESCED_SPARSE_READ_BYTES / self.page_size).max(1);
        let limit = max_pages_to_fetch.clamp(1, max_by_bytes.min(self.max_pages));

        let mut count = 0usize;
        while count < limit {
            let p = start_page + count as u64;
            let p_off = p.saturating_mul(page_size_u64);
            if p_off >= self.total_size || self.pages.contains_key(&p) {
                break;
            }
            count += 1;
        }
        if count == 0 {
            return Ok(());
        }

        let offset = start_page * page_size_u64;
        let requested_len =
            ((count as u64) * page_size_u64).min(self.total_size.saturating_sub(offset));
        let data = self
            .rt
            .block_on(fetch_range_with_retry(
                self.source.as_ref(),
                &self.remote_key,
                offset,
                requested_len,
                &self.retry_policy,
                None,
            ))
            .map_err(io::Error::other)?;
        self.bytes_fetched += data.len() as u64;

        let slice = data.as_ref();
        for i in 0..count {
            let rel_start = i * self.page_size;
            if rel_start >= slice.len() {
                break;
            }
            let rel_end = (rel_start + self.page_size).min(slice.len());
            self.insert_page(start_page + i as u64, slice[rel_start..rel_end].to_vec());
        }
        Ok(())
    }
}

impl Read for SparseRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.total_size || buf.is_empty() {
            return Ok(0);
        }
        let page_size_u64 = self.page_size as u64;
        let mut total_read = 0usize;
        while total_read < buf.len() && self.pos < self.total_size {
            let page_idx = self.pos / page_size_u64;
            let page_offset = (self.pos % page_size_u64) as usize;
            if !self.pages.contains_key(&page_idx) {
                let remaining_want =
                    ((buf.len() - total_read) as u64).min(self.total_size - self.pos);
                let end_offset = self.pos.saturating_add(remaining_want);
                let last_needed_page = end_offset.saturating_sub(1) / page_size_u64;
                let pages_needed = (last_needed_page - page_idx + 1) as usize;
                self.fetch_contiguous_pages(page_idx, pages_needed)?;
            }
            let Some(page) = self.pages.get(&page_idx) else {
                break;
            };
            if page_offset >= page.len() {
                break;
            }
            let avail = page.len() - page_offset;
            let to_copy = avail.min(buf.len() - total_read);
            buf[total_read..total_read + to_copy]
                .copy_from_slice(&page[page_offset..page_offset + to_copy]);
            self.pos += to_copy as u64;
            total_read += to_copy;
        }
        Ok(total_read)
    }
}

impl Seek for SparseRangeReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let new_pos: i64 = match style {
            SeekFrom::Start(o) => o as i64,
            SeekFrom::End(delta) => (self.total_size as i64) + delta,
            SeekFrom::Current(delta) => (self.pos as i64) + delta,
        };
        if new_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot seek before start of stream",
            ));
        }
        self.pos = (new_pos as u64).min(self.total_size);
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use bytes::Bytes;
    use core_model::{RemoteEntry, SourceId, SourceKind};
    use std::sync::atomic::AtomicUsize;
    use tempfile::tempdir;

    struct MockSource {
        id: SourceId,
        data: Vec<u8>,
        range_calls: AtomicUsize,
    }

    #[async_trait]
    impl FileSystemSource for MockSource {
        fn source_id(&self) -> &SourceId {
            &self.id
        }
        fn kind(&self) -> SourceKind {
            SourceKind::WebDav
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            Ok(())
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            Ok(vec![])
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            Ok(RemoteEntry {
                path: path.to_string(),
                name: "test.flac".to_string(),
                is_dir: false,
                size: Some(self.data.len() as u64),
                etag: None,
                mtime: None,
                content_type: None,
            })
        }
        async fn read_range(
            &self,
            _path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            self.range_calls.fetch_add(1, Ordering::SeqCst);
            let start = offset as usize;
            let end = (start + len as usize).min(self.data.len());
            if start >= self.data.len() {
                return Ok(Bytes::new());
            }
            Ok(Bytes::copy_from_slice(&self.data[start..end]))
        }
    }

    #[tokio::test]
    async fn test_chunked_cache_read_seek_and_reuse() {
        let dir = tempdir().unwrap();
        let payload: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        let source = Arc::new(MockSource {
            id: SourceId::new(),
            data: payload.clone(),
            range_calls: AtomicUsize::new(0),
        });

        let cache = ChunkedStreamCache::open(
            source.clone(),
            "/track.flac".into(),
            payload.len() as u64,
            dir.path().join("track.cache"),
            64 * 1024,
            2,
        )
        .unwrap();

        let rt = Handle::current();
        let mut reader = CachedStreamReader::new(cache.clone(), rt);

        let result = tokio::task::spawn_blocking(move || {
            let mut head = vec![0u8; 4096];
            reader.read_exact(&mut head).unwrap();
            assert_eq!(&head[..], &payload[..4096]);

            // Seek near end
            reader.seek(SeekFrom::End(-1024)).unwrap();
            let mut tail = vec![0u8; 1024];
            reader.read_exact(&mut tail).unwrap();
            assert_eq!(&tail[..], &payload[payload.len() - 1024..]);

            // Re-read head (must hit disk cache)
            reader.seek(SeekFrom::Start(0)).unwrap();
            let mut head2 = vec![0u8; 4096];
            reader.read_exact(&mut head2).unwrap();
            assert_eq!(&head2[..], &payload[..4096]);
        })
        .await;
        result.unwrap();
        assert!(cache.cached_bytes() >= 64 * 1024);
    }

    #[tokio::test]
    async fn test_sparse_range_reader_avoids_full_download() {
        let payload = vec![42u8; 5 * 1024 * 1024]; // 5 MiB simulated FLAC
        let source = Arc::new(MockSource {
            id: SourceId::new(),
            data: payload,
            range_calls: AtomicUsize::new(0),
        });
        let rt = Handle::current();
        let fetched = tokio::task::spawn_blocking(move || {
            let mut reader =
                SparseRangeReader::new(source, "/big.flac".into(), 5 * 1024 * 1024, rt);
            let mut header = [0u8; 512];
            reader.read_exact(&mut header).unwrap();
            reader.seek(SeekFrom::End(-128)).unwrap();
            let mut footer = [0u8; 128];
            reader.read_exact(&mut footer).unwrap();
            reader.bytes_fetched()
        })
        .await
        .unwrap();

        // Only 2 pages (<= 128 KiB) fetched out of 5 MiB!
        assert!(fetched <= 2 * DEFAULT_SPARSE_PAGE_SIZE as u64);
    }

    struct CancellingSource {
        id: SourceId,
        data: Vec<u8>,
        calls: AtomicUsize,
        first_call_started: Arc<tokio::sync::Notify>,
        gate: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl FileSystemSource for CancellingSource {
        fn source_id(&self) -> &SourceId {
            &self.id
        }
        fn kind(&self) -> SourceKind {
            SourceKind::WebDav
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            Ok(())
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            Ok(vec![])
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            Ok(RemoteEntry {
                path: path.to_string(),
                name: "test.flac".to_string(),
                is_dir: false,
                size: Some(self.data.len() as u64),
                etag: None,
                mtime: None,
                content_type: None,
            })
        }
        async fn read_range(
            &self,
            _path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                self.first_call_started.notify_one();
                self.gate.notified().await;
            }
            let start = offset as usize;
            let end = (start + len as usize).min(self.data.len());
            Ok(Bytes::copy_from_slice(&self.data[start..end]))
        }
    }

    #[tokio::test]
    async fn test_ensure_chunk_cancellation_cleans_in_flight() {
        let dir = tempdir().unwrap();
        let payload = vec![7u8; 64 * 1024];
        let first_call_started = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let source = Arc::new(CancellingSource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            first_call_started: first_call_started.clone(),
            gate,
        });

        let cache = ChunkedStreamCache::open(
            source.clone(),
            "/track.flac".into(),
            payload.len() as u64,
            dir.path().join("cancel.cache"),
            16 * 1024,
            0,
        )
        .unwrap();

        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let cache_clone = cache.clone();
        let h1 = tokio::spawn(async move {
            tokio::select! {
                _ = cancel_clone.cancelled() => {},
                _ = cache_clone.ensure_chunk(0) => {},
            }
        });

        first_call_started.notified().await;
        cancel.cancel();
        h1.await.unwrap();

        // Subsequent reader must not deadlock on orphaned in_flight entry.
        let mut buf = vec![0u8; 16 * 1024];
        let n = tokio::time::timeout(Duration::from_secs(2), cache.read_at(0, &mut buf))
            .await
            .expect("read_at deadlocked after ensure_chunk cancellation")
            .unwrap();
        assert_eq!(n, 16 * 1024);
        assert_eq!(buf, payload[..16 * 1024]);
        assert!(cache.state.lock().in_flight.is_empty());
    }

    enum FaultBehavior {
        NetworkThenTruncatedThenOk,
        ExhaustRetries,
        PermanentAuth,
        PermanentNotFound,
    }

    struct FaultySource {
        id: SourceId,
        data: Vec<u8>,
        calls: AtomicUsize,
        behavior: FaultBehavior,
    }

    #[async_trait]
    impl FileSystemSource for FaultySource {
        fn source_id(&self) -> &SourceId {
            &self.id
        }
        fn kind(&self) -> SourceKind {
            SourceKind::WebDav
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            Ok(())
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            Ok(vec![])
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            Ok(RemoteEntry {
                path: path.to_string(),
                name: "test.flac".to_string(),
                is_dir: false,
                size: Some(self.data.len() as u64),
                etag: None,
                mtime: None,
                content_type: None,
            })
        }
        async fn read_range(
            &self,
            _path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            let attempt = self.calls.fetch_add(1, Ordering::SeqCst);
            let start = offset as usize;
            let end = (start + len as usize).min(self.data.len());
            match self.behavior {
                FaultBehavior::NetworkThenTruncatedThenOk => match attempt {
                    0 => Err(SourceError::Network("503 service unavailable".into())),
                    1 => Err(SourceError::Io("connection reset".into())),
                    2 => Ok(Bytes::copy_from_slice(
                        &self.data[start..(start + 4).min(end)],
                    )),
                    _ => Ok(Bytes::copy_from_slice(&self.data[start..end])),
                },
                FaultBehavior::ExhaustRetries => {
                    Err(SourceError::Network("persistent timeout".into()))
                }
                FaultBehavior::PermanentAuth => Err(SourceError::Auth("401 unauthorized".into())),
                FaultBehavior::PermanentNotFound => {
                    Err(SourceError::NotFound("404 missing".into()))
                }
            }
        }
    }

    #[tokio::test]
    async fn test_transient_failures_and_truncated_reads_recover_within_retries() {
        let dir = tempdir().unwrap();
        let payload: Vec<u8> = (0..32 * 1024u32).map(|i| (i % 199) as u8).collect();
        let source = Arc::new(FaultySource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            behavior: FaultBehavior::NetworkThenTruncatedThenOk,
        });

        let cache = ChunkedStreamCache::open_with_policy(
            source.clone(),
            "/flaky.flac".into(),
            payload.len() as u64,
            dir.path().join("flaky.cache"),
            16 * 1024,
            0,
            RetryPolicy::fast_for_test(),
        )
        .unwrap();

        let mut buf = vec![0u8; 16 * 1024];
        let n = cache.read_at(0, &mut buf).await.unwrap();
        assert_eq!(n, 16 * 1024);
        assert_eq!(buf, payload[..16 * 1024]);
        assert_eq!(source.calls.load(Ordering::SeqCst), 4);
        assert!(cache.state.lock().slots[0].is_some());

        // Second read must hit cache with zero additional source calls.
        let mut buf2 = vec![0u8; 16 * 1024];
        cache.read_at(0, &mut buf2).await.unwrap();
        assert_eq!(source.calls.load(Ordering::SeqCst), 4);

        // Exhausting retries must fail and leave chunk slot = None.
        let exhaust_source = Arc::new(FaultySource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            behavior: FaultBehavior::ExhaustRetries,
        });
        let exhaust_cache = ChunkedStreamCache::open_with_policy(
            exhaust_source.clone(),
            "/dead.flac".into(),
            payload.len() as u64,
            dir.path().join("dead.cache"),
            16 * 1024,
            0,
            RetryPolicy::fast_for_test(),
        )
        .unwrap();
        let err = exhaust_cache.ensure_chunk(0).await.unwrap_err();
        assert!(matches!(err, CacheError::Source(SourceError::Network(_))));
        assert_eq!(
            exhaust_source.calls.load(Ordering::SeqCst),
            MAX_RANGE_RETRIES + 1
        );
        assert!(exhaust_cache.state.lock().slots[0].is_none());
    }

    #[tokio::test]
    async fn test_permanent_auth_and_not_found_fail_fast_in_one_attempt() {
        let dir = tempdir().unwrap();
        let payload = vec![1u8; 16 * 1024];

        let auth_source = Arc::new(FaultySource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            behavior: FaultBehavior::PermanentAuth,
        });
        let auth_cache = ChunkedStreamCache::open(
            auth_source.clone(),
            "/auth.flac".into(),
            payload.len() as u64,
            dir.path().join("auth.cache"),
            16 * 1024,
            0,
        )
        .unwrap();
        let err = auth_cache.ensure_chunk(0).await.unwrap_err();
        assert!(matches!(err, CacheError::Source(SourceError::Auth(_))));
        assert_eq!(auth_source.calls.load(Ordering::SeqCst), 1);

        let not_found_source = Arc::new(FaultySource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            behavior: FaultBehavior::PermanentNotFound,
        });
        let rt = Handle::current();
        let calls = tokio::task::spawn_blocking(move || {
            let mut reader = SparseRangeReader::new(
                not_found_source.clone(),
                "/missing.flac".into(),
                payload.len() as u64,
                rt,
            );
            let mut buf = [0u8; 64];
            let res = reader.read(&mut buf);
            assert!(res.is_err());
            not_found_source.calls.load(Ordering::SeqCst)
        })
        .await
        .unwrap();
        assert_eq!(calls, 1);
    }

    struct VirtualLargeSource {
        id: SourceId,
        total_size: u64,
    }

    #[async_trait]
    impl FileSystemSource for VirtualLargeSource {
        fn source_id(&self) -> &SourceId {
            &self.id
        }
        fn kind(&self) -> SourceKind {
            SourceKind::GoogleDrive
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            Ok(())
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            Ok(vec![])
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            Ok(RemoteEntry {
                path: path.to_string(),
                name: "movie.mp4".to_string(),
                is_dir: false,
                size: Some(self.total_size),
                etag: None,
                mtime: None,
                content_type: Some("video/mp4".to_string()),
            })
        }
        async fn read_range(
            &self,
            _path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            let end = offset.saturating_add(len).min(self.total_size);
            if offset >= end {
                return Ok(Bytes::new());
            }
            let out: Vec<u8> = (offset..end).map(|i| ((i * 31 + 7) % 251) as u8).collect();
            Ok(Bytes::from(out))
        }
    }

    #[tokio::test]
    async fn test_compact_slot_cache_avoids_large_file_preallocation() {
        let dir = tempdir().unwrap();
        let total_size: u64 = 100 * 1024 * 1024; // 100 MiB virtual MP4 with moov at EOF
        let chunk_size = 64 * 1024;
        let cache_path = dir.path().join("big_movie.cache");

        let source = Arc::new(VirtualLargeSource {
            id: SourceId::new(),
            total_size,
        });
        let cache = ChunkedStreamCache::open(
            source,
            "/movie.mp4".into(),
            total_size,
            &cache_path,
            chunk_size,
            0,
        )
        .unwrap();

        let rt = Handle::current();
        let cache_for_read = cache.clone();
        tokio::task::spawn_blocking(move || {
            let mut reader = CachedStreamReader::new(cache_for_read, rt);

            let mut head = vec![0u8; 4096];
            reader.read_exact(&mut head).unwrap();
            let expected_head: Vec<u8> = (0..4096u64).map(|i| ((i * 31 + 7) % 251) as u8).collect();
            assert_eq!(head, expected_head);

            // Jump to EOF (e.g. MP4 moov atom) and read across last 4096 bytes
            reader.seek(SeekFrom::End(-4096)).unwrap();
            let mut tail = vec![0u8; 4096];
            reader.read_exact(&mut tail).unwrap();
            let tail_start = total_size - 4096;
            let expected_tail: Vec<u8> = (tail_start..total_size)
                .map(|i| ((i * 31 + 7) % 251) as u8)
                .collect();
            assert_eq!(tail, expected_tail);
        })
        .await
        .unwrap();

        let disk_len = std::fs::metadata(&cache_path).unwrap().len();
        assert!(
            disk_len <= (2 * chunk_size) as u64,
            "compact slot cache must only allocate fetched chunks on disk, got {disk_len} bytes"
        );
    }

    #[test]
    fn test_retry_policy_production_backoff_and_jitter_bounds() {
        let prod = RetryPolicy::production();
        assert_eq!(prod.max_retries, 5);
        assert_eq!(MAX_RANGE_RETRIES, 5);
        assert_eq!(
            prod.backoff_delays,
            vec![
                Duration::from_millis(250),
                Duration::from_millis(600),
                Duration::from_millis(1500),
                Duration::from_millis(3000),
                Duration::from_millis(5000),
            ]
        );
        assert!(prod.jitter_enabled);
        assert!((prod.jitter_ratio - 0.20).abs() < 1e-9);

        for attempt in 0..prod.max_retries {
            let base = prod.base_delay_for_attempt(attempt).as_secs_f64();
            let lo = base * 0.80 - 1e-6;
            let hi = base * 1.20 + 1e-6;
            let mut min_seen = f64::MAX;
            let mut max_seen = 0.0f64;
            for _ in 0..64 {
                let d = prod.delay_for_attempt(attempt).as_secs_f64();
                assert!(
                    d >= lo && d <= hi,
                    "attempt {attempt} jittered delay {d}s outside [{lo}, {hi}]"
                );
                min_seen = min_seen.min(d);
                max_seen = max_seen.max(d);
            }
            assert!(
                max_seen > min_seen,
                "jittered delays should vary across samples"
            );
        }

        // Custom policy with jitter disabled returns exact schedule
        let custom = RetryPolicy::custom(
            vec![Duration::from_millis(10), Duration::from_millis(50)],
            false,
        );
        assert_eq!(custom.max_retries, 2);
        assert_eq!(custom.delay_for_attempt(0), Duration::from_millis(10));
        assert_eq!(custom.delay_for_attempt(1), Duration::from_millis(50));
        assert_eq!(custom.delay_for_attempt(5), Duration::from_millis(50));
    }

    struct ToggleableSource {
        id: SourceId,
        data: Vec<u8>,
        disconnected: AtomicBool,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl FileSystemSource for ToggleableSource {
        fn source_id(&self) -> &SourceId {
            &self.id
        }
        fn kind(&self) -> SourceKind {
            SourceKind::WebDav
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            Ok(())
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            Ok(vec![])
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            Ok(RemoteEntry {
                path: path.to_string(),
                name: "live.flac".to_string(),
                is_dir: false,
                size: Some(self.data.len() as u64),
                etag: None,
                mtime: None,
                content_type: None,
            })
        }
        async fn read_range(
            &self,
            _path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.disconnected.load(Ordering::Acquire) {
                return Err(SourceError::Network("simulated disconnect".into()));
            }
            let start = offset as usize;
            let end = (start + len as usize).min(self.data.len());
            Ok(Bytes::copy_from_slice(&self.data[start..end]))
        }
    }

    #[tokio::test]
    async fn test_offline_to_online_recovery_resumes_cleanly_without_corruption() {
        let dir = tempdir().unwrap();
        let payload: Vec<u8> = (0..48 * 1024u32)
            .map(|i| ((i * 13 + 5) % 251) as u8)
            .collect();
        let source = Arc::new(ToggleableSource {
            id: SourceId::new(),
            data: payload.clone(),
            disconnected: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
        });
        let gate = Arc::new(NetworkRecoveryGate::new_offline());
        let cache = ChunkedStreamCache::open_with_recovery(
            source.clone(),
            "/offline.flac".into(),
            payload.len() as u64,
            dir.path().join("offline.cache"),
            16 * 1024,
            0,
            RetryPolicy::fast_for_test(),
            gate.clone(),
        )
        .unwrap();

        let cache_bg = cache.clone();
        let reader_task = tokio::spawn(async move {
            let mut out = vec![0u8; 48 * 1024];
            cache_bg.read_at(0, &mut out).await.map(|n| (n, out))
        });

        // While offline, fetch must wait cleanly without hammering the source.
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(source.calls.load(Ordering::SeqCst), 0);
        assert!(cache.is_offline());

        // Restore connectivity and notify gate.
        source.disconnected.store(false, Ordering::Release);
        gate.notify_network_restored();

        let (n, out) = tokio::time::timeout(Duration::from_secs(2), reader_task)
            .await
            .expect("reader did not resume after network restore")
            .unwrap()
            .unwrap();
        assert_eq!(n, payload.len());
        assert_eq!(out, payload);
        assert!(cache.is_complete());
        assert_eq!(cache.cached_bytes(), payload.len() as u64);
    }

    #[tokio::test]
    async fn test_notify_network_restored_wakes_sleeping_retry_immediately() {
        let dir = tempdir().unwrap();
        let payload: Vec<u8> = (0..16 * 1024u32).map(|i| (i % 173) as u8).collect();
        let source = Arc::new(ToggleableSource {
            id: SourceId::new(),
            data: payload.clone(),
            disconnected: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
        });
        let long_policy = RetryPolicy::custom(vec![Duration::from_secs(10)], false);
        let cache = ChunkedStreamCache::open_with_policy(
            source.clone(),
            "/wakeup.flac".into(),
            payload.len() as u64,
            dir.path().join("wakeup.cache"),
            16 * 1024,
            0,
            long_policy,
        )
        .unwrap();

        let cache_bg = cache.clone();
        let started = std::time::Instant::now();
        let handle = tokio::spawn(async move {
            let mut buf = vec![0u8; 16 * 1024];
            cache_bg.read_at(0, &mut buf).await.map(|n| (n, buf))
        });

        // Wait until first attempt fails and enters the 10s backoff sleep.
        while source.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Bring network back and signal restored; must wake immediately instead of sleeping 10s.
        source.disconnected.store(false, Ordering::Release);
        cache.notify_network_restored();

        let (n, buf) = tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .expect("retry did not wake on notify_network_restored")
            .unwrap()
            .unwrap();
        assert_eq!(n, payload.len());
        assert_eq!(buf, payload);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "expected immediate wake, took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn test_download_complete_track_and_export_sequential_file() {
        let dir = tempdir().unwrap();
        let payload: Vec<u8> = (0..70_000u32).map(|i| ((i * 29 + 3) % 251) as u8).collect();
        let source = Arc::new(FaultySource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            behavior: FaultBehavior::NetworkThenTruncatedThenOk,
        });

        // 1. Atomic sequential download into destination file (recovers from transient errors)
        let dest = dir.path().join("pinned_complete.cache");
        let written = download_complete_track_to_file(
            source,
            "/album/song.flac".into(),
            payload.len() as u64,
            &dest,
            16 * 1024,
            RetryPolicy::fast_for_test(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(written, payload.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), payload);

        // 2. Out-of-order cached stream exported into sequential logical order
        let ok_source = Arc::new(MockSource {
            id: SourceId::new(),
            data: payload.clone(),
            range_calls: AtomicUsize::new(0),
        });
        let ooo_cache = ChunkedStreamCache::open_with_policy(
            ok_source,
            "/album/ooo.flac".into(),
            payload.len() as u64,
            dir.path().join("ooo.cache"),
            16 * 1024,
            0,
            RetryPolicy::fast_for_test(),
        )
        .unwrap();
        // Fetch last chunk BEFORE first chunk so physical slot order != logical chunk order.
        ooo_cache
            .ensure_chunk(ooo_cache.num_chunks() - 1)
            .await
            .unwrap();
        ooo_cache.ensure_chunk(0).await.unwrap();

        let exported = dir.path().join("exported_seq.cache");
        let exp_written = ooo_cache.export_sequential_file(&exported).await.unwrap();
        assert_eq!(exp_written, payload.len() as u64);
        assert_eq!(std::fs::read(&exported).unwrap(), payload);

        // 3. Failed download must leave no destination or .part file behind
        let failing_source = Arc::new(FaultySource {
            id: SourceId::new(),
            data: payload.clone(),
            calls: AtomicUsize::new(0),
            behavior: FaultBehavior::ExhaustRetries,
        });
        let failed_dest = dir.path().join("never_created.cache");
        let err = download_complete_track_to_file(
            failing_source,
            "/album/broken.flac".into(),
            payload.len() as u64,
            &failed_dest,
            16 * 1024,
            RetryPolicy::fast_for_test(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, CacheError::Source(SourceError::Network(_))));
        assert!(!failed_dest.exists());
        let leftover_parts: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".part."))
            .collect();
        assert!(leftover_parts.is_empty());
    }

    struct ConcurrentSlowSource {
        id: SourceId,
        data: Vec<u8>,
        in_flight: AtomicUsize,
        peak_in_flight: AtomicUsize,
        total_calls: AtomicUsize,
    }

    #[async_trait]
    impl FileSystemSource for ConcurrentSlowSource {
        fn source_id(&self) -> &SourceId {
            &self.id
        }
        fn kind(&self) -> SourceKind {
            SourceKind::GoogleDrive
        }
        async fn test_connection(&self) -> Result<(), SourceError> {
            Ok(())
        }
        async fn list_dir(&self, _path: &str) -> Result<Vec<RemoteEntry>, SourceError> {
            Ok(vec![])
        }
        async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
            Ok(RemoteEntry {
                path: path.to_string(),
                name: "slow.flac".to_string(),
                is_dir: false,
                size: Some(self.data.len() as u64),
                etag: None,
                mtime: None,
                content_type: None,
            })
        }
        async fn read_range(
            &self,
            _path: &str,
            offset: u64,
            len: u64,
        ) -> Result<Bytes, SourceError> {
            self.total_calls.fetch_add(1, Ordering::SeqCst);
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak_in_flight.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(35)).await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            let start = offset as usize;
            let end = (start + len as usize).min(self.data.len());
            Ok(Bytes::copy_from_slice(&self.data[start..end]))
        }
    }

    #[tokio::test]
    async fn test_concurrent_sliding_window_prefetch_dedup_and_local_readonly() {
        let dir = tempdir().unwrap();
        let chunk_size = 16 * 1024;
        let payload: Vec<u8> = (0..(chunk_size * 4))
            .map(|i| ((i * 19 + 3) % 251) as u8)
            .collect();
        let source = Arc::new(ConcurrentSlowSource {
            id: SourceId::new(),
            data: payload.clone(),
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
            total_calls: AtomicUsize::new(0),
        });

        let cache = ChunkedStreamCache::open_with_options(
            source.clone(),
            "/Music/concurrent.flac".into(),
            payload.len() as u64,
            dir.path().join("concurrent.cache"),
            chunk_size,
            4,
            3,
            RetryPolicy::fast_for_test(),
            Arc::new(NetworkRecoveryGate::new()),
        )
        .unwrap();

        let fetched_bytes = Arc::new(AtomicU64::new(0));
        let fetched_clone = fetched_bytes.clone();
        cache.set_on_chunk_fetched(Arc::new(move |bytes, _dur| {
            fetched_clone.fetch_add(bytes, Ordering::SeqCst);
        }));
        let completed_flag = Arc::new(AtomicBool::new(false));
        let completed_clone = completed_flag.clone();
        cache.set_on_complete(Arc::new(move |_| {
            completed_clone.store(true, Ordering::SeqCst);
        }));

        let rt = Handle::current();
        // Rapid duplicate trigger_prefetch calls must deduplicate without spawning extra fetches.
        for _ in 0..6 {
            cache.trigger_prefetch(0, &rt);
        }

        // Wait until all 4 chunks complete
        let deadline = Instant::now() + Duration::from_secs(3);
        while !cache.is_complete() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(cache.is_complete());
        assert_eq!(source.total_calls.load(Ordering::SeqCst), 4);
        assert!(
            source.peak_in_flight.load(Ordering::SeqCst) >= 2,
            "expected concurrent prefetch (>= 2 in flight), got {}",
            source.peak_in_flight.load(Ordering::SeqCst)
        );
        assert_eq!(fetched_bytes.load(Ordering::SeqCst), payload.len() as u64);
        assert!(completed_flag.load(Ordering::SeqCst));

        // Reading back hits the 4 MiB RAM hot-chunk cache with exact bytes
        let mut out = vec![0u8; payload.len()];
        let n = cache.read_at(0, &mut out).await.unwrap();
        assert_eq!(n, payload.len());
        assert_eq!(out, payload);

        // Zero-copy direct local read-only mode
        let direct_path = dir.path().join("pinned_direct.flac");
        std::fs::write(&direct_path, &payload).unwrap();
        let local_cache =
            ChunkedStreamCache::open_local_readonly(&direct_path, payload.len() as u64).unwrap();
        assert!(local_cache.is_direct_local());
        assert!(local_cache.is_complete());
        let mut local_out = vec![0u8; payload.len()];
        let n2 = local_cache.read_at(0, &mut local_out).await.unwrap();
        assert_eq!(n2, payload.len());
        assert_eq!(local_out, payload);
    }

    #[tokio::test]
    async fn test_sparse_range_reader_coalesces_large_contiguous_read() {
        let payload: Vec<u8> = (0..1_024_000u32).map(|i| (i % 251) as u8).collect();
        let source = Arc::new(MockSource {
            id: SourceId::new(),
            data: payload.clone(),
            range_calls: AtomicUsize::new(0),
        });

        let rt = Handle::current();
        let src_clone = source.clone();
        let total_len = payload.len() as u64;
        let out = tokio::task::spawn_blocking(move || {
            let mut reader = SparseRangeReader::new_with_options(
                src_clone,
                "/embedded_art.flac".into(),
                total_len,
                rt,
                DEFAULT_SCAN_SPARSE_PAGE_SIZE,
                RetryPolicy::for_metadata_scan(),
            );
            // Simulate lofty reading a 400 KiB embedded cover in a single read_exact call
            let mut buf = vec![0u8; 400 * 1024];
            reader.read_exact(&mut buf).unwrap();
            buf
        })
        .await
        .unwrap();

        assert_eq!(out, payload[..400 * 1024]);
        assert_eq!(
            source.range_calls.load(Ordering::SeqCst),
            1,
            "400 KiB contiguous read should coalesce into a single Range HTTP request"
        );
    }
}
