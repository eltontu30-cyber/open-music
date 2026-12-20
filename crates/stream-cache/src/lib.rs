//! Chunked Range streaming cache (for playback) and in-memory sparse range reader (for metadata scanning).

use bytes::Bytes;
use core_model::{FileSystemSource, SourceError};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

pub const DEFAULT_CHUNK_SIZE: usize = 256 * 1024; // 256 KiB
pub const DEFAULT_PREFETCH_CHUNKS: usize = 3;
pub const DEFAULT_SPARSE_PAGE_SIZE: usize = 64 * 1024; // 64 KiB
pub const MAX_RANGE_RETRIES: usize = 3;
const RETRY_BASE_DELAY_MS: u64 = 20;

fn is_transient_source_error(err: &SourceError) -> bool {
    matches!(err, SourceError::Network(_) | SourceError::Io(_))
}

async fn fetch_range_with_retry(
    source: &dyn FileSystemSource,
    remote_key: &str,
    offset: u64,
    expected_len: u64,
) -> Result<Bytes, SourceError> {
    let mut attempt = 0usize;
    loop {
        let err = match source.read_range(remote_key, offset, expected_len).await {
            Ok(data) => {
                if expected_len > 0 && (data.len() as u64) < expected_len {
                    SourceError::Network(format!(
                        "truncated range response for {remote_key} at offset {offset}: expected {expected_len} bytes, got {}",
                        data.len()
                    ))
                } else {
                    return Ok(data);
                }
            }
            Err(err) => err,
        };

        if !is_transient_source_error(&err) || attempt >= MAX_RANGE_RETRIES {
            return Err(err);
        }
        let delay = Duration::from_millis(RETRY_BASE_DELAY_MS << attempt);
        tracing::debug!(
            "transient range read failure for {remote_key} at offset {offset} (attempt {}/{}): {err}; retrying in {:?}",
            attempt + 1,
            MAX_RANGE_RETRIES + 1,
            delay
        );
        tokio::time::sleep(delay).await;
        attempt += 1;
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
    prefetch_cancel: CancellationToken,
    cached_bytes: u64,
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
    source: Arc<dyn FileSystemSource>,
    remote_key: String,
    total_size: u64,
    chunk_size: usize,
    prefetch_count: usize,
    cache_path: PathBuf,
    file: Mutex<File>,
    state: Mutex<ChunkState>,
    next_slot: AtomicU64,
    cached_bytes_atomic: AtomicU64,
}

impl ChunkedStreamCache {
    pub fn open(
        source: Arc<dyn FileSystemSource>,
        remote_key: String,
        total_size: u64,
        cache_path: impl AsRef<Path>,
        chunk_size: usize,
        prefetch_count: usize,
    ) -> Result<Arc<Self>, CacheError> {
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
            source,
            remote_key,
            total_size,
            chunk_size,
            prefetch_count,
            cache_path,
            file: Mutex::new(file),
            state: Mutex::new(ChunkState {
                slots: vec![None; num_chunks],
                in_flight: HashMap::new(),
                prefetch_cancel: CancellationToken::new(),
                cached_bytes: 0,
            }),
            next_slot: AtomicU64::new(0),
            cached_bytes_atomic: AtomicU64::new(0),
        }))
    }

    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    pub fn cached_bytes(&self) -> u64 {
        self.cached_bytes_atomic.load(Ordering::Relaxed)
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    pub fn is_complete(&self) -> bool {
        let st = self.state.lock();
        st.slots.iter().all(Option::is_some)
    }

    /// Cancel any in-flight sequential prefetches (called on Seek).
    pub fn cancel_prefetch(&self) {
        let mut st = self.state.lock();
        st.prefetch_cancel.cancel();
        st.prefetch_cancel = CancellationToken::new();
    }

    /// Ensure a single chunk is present on disk, deduplicating concurrent fetches.
    pub async fn ensure_chunk(&self, chunk_idx: usize) -> Result<(), CacheError> {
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

            let data = fetch_range_with_retry(
                self.source.as_ref(),
                &self.remote_key,
                offset,
                expected_len,
            )
            .await?;

            let written_len = data.len() as u64;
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
                if let Some(notify) = st.in_flight.remove(&chunk_idx) {
                    notify.notify_waiters();
                }
            }
            guard.complete();
            return Ok(());
        }
    }

    /// Spawn background prefetch for chunks `(start_chunk .. start_chunk + prefetch_count)`.
    pub fn trigger_prefetch(self: &Arc<Self>, start_chunk: usize, rt: &Handle) {
        if self.prefetch_count == 0 {
            return;
        }
        let (cancel, total_chunks) = {
            let st = self.state.lock();
            (st.prefetch_cancel.clone(), st.slots.len())
        };
        let end_chunk = (start_chunk + self.prefetch_count).min(total_chunks);
        if start_chunk >= end_chunk {
            return;
        }
        let this = Arc::clone(self);
        rt.spawn(async move {
            for idx in start_chunk..end_chunk {
                if cancel.is_cancelled() {
                    break;
                }
                let already = { this.state.lock().slots[idx].is_some() };
                if already {
                    continue;
                }
                let fut = this.ensure_chunk(idx);
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    res = fut => {
                        if let Err(e) = res {
                            tracing::debug!("prefetch chunk {idx} failed: {e}");
                            break;
                        }
                    }
                }
            }
        });
    }

    pub async fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, CacheError> {
        if offset >= self.total_size || buf.is_empty() {
            return Ok(0);
        }
        let to_read = (buf.len() as u64).min(self.total_size - offset) as usize;
        let chunk_size_u64 = self.chunk_size as u64;
        let first_chunk = (offset / chunk_size_u64) as usize;
        let last_chunk = ((offset + to_read as u64 - 1) / chunk_size_u64) as usize;

        for idx in first_chunk..=last_chunk {
            self.ensure_chunk(idx).await?;
        }

        let mut plan: Vec<(u64, usize)> = Vec::with_capacity(last_chunk - first_chunk + 1);
        {
            let st = self.state.lock();
            let mut cur_offset = offset;
            let mut remaining = to_read;
            while remaining > 0 {
                let chunk_idx = (cur_offset / chunk_size_u64) as usize;
                let in_chunk = (cur_offset % chunk_size_u64) as usize;
                let take = (self.chunk_size - in_chunk).min(remaining);
                let slot = st.slots[chunk_idx].ok_or_else(|| {
                    io::Error::other(format!("chunk {chunk_idx} missing after ensure_chunk"))
                })?;
                let phys_off = slot * chunk_size_u64 + (in_chunk as u64);
                plan.push((phys_off, take));
                cur_offset += take as u64;
                remaining -= take;
            }
        }

        let mut f = self.file.lock();
        let mut copied = 0usize;
        for (phys_off, take) in plan {
            f.seek(SeekFrom::Start(phys_off))?;
            f.read_exact(&mut buf[copied..copied + take])?;
            copied += take;
        }
        Ok(to_read)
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
        Self {
            source,
            remote_key,
            total_size,
            page_size: DEFAULT_SPARSE_PAGE_SIZE,
            max_pages: 32,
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

    fn fetch_page(&mut self, page_idx: u64) -> io::Result<&[u8]> {
        if !self.pages.contains_key(&page_idx) {
            let offset = page_idx * (self.page_size as u64);
            let len = (self.page_size as u64).min(self.total_size.saturating_sub(offset));
            let data = self
                .rt
                .block_on(fetch_range_with_retry(
                    self.source.as_ref(),
                    &self.remote_key,
                    offset,
                    len,
                ))
                .map_err(io::Error::other)?;
            self.bytes_fetched += data.len() as u64;
            if self.pages.len() >= self.max_pages {
                if let Some(oldest) = self.lru.pop_front() {
                    self.pages.remove(&oldest);
                }
            }
            self.pages.insert(page_idx, data.to_vec());
            self.lru.push_back(page_idx);
        }
        Ok(self.pages.get(&page_idx).unwrap().as_slice())
    }
}

impl Read for SparseRangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.total_size || buf.is_empty() {
            return Ok(0);
        }
        let mut total_read = 0usize;
        while total_read < buf.len() && self.pos < self.total_size {
            let page_idx = self.pos / (self.page_size as u64);
            let page_offset = (self.pos % (self.page_size as u64)) as usize;
            let page = self.fetch_page(page_idx)?;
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

        let cache = ChunkedStreamCache::open(
            source.clone(),
            "/flaky.flac".into(),
            payload.len() as u64,
            dir.path().join("flaky.cache"),
            16 * 1024,
            0,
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
        let exhaust_cache = ChunkedStreamCache::open(
            exhaust_source.clone(),
            "/dead.flac".into(),
            payload.len() as u64,
            dir.path().join("dead.cache"),
            16 * 1024,
            0,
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
}
