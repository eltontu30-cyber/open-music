use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind};
use parking_lot::Mutex;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use stream_cache::{
    CachedStreamReader, ChunkedStreamCache, NetworkRecoveryGate, RetryPolicy, DEFAULT_JITTER_RATIO,
    DEFAULT_RETRY_DELAYS_MS, MAX_RANGE_RETRIES,
};
use tempfile::tempdir;
use tokio::runtime::Handle;

/// Deterministic 64-bit FNV-1a checksum for fast end-to-end byte integrity verification.
fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Generate a deterministic ground-truth audio-like payload of `size` bytes.
fn build_ground_truth_payload(size: usize) -> Vec<u8> {
    (0..size)
        .map(|i| {
            let x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((i as u64) >> 7);
            (x & 0xFF) as u8
        })
        .collect()
}

/// Source that serves healthy ranges until `outage_trigger_offset` is reached,
/// then simulates a real wall-clock complete network outage of `outage_duration`,
/// and finally recovers cleanly to serve the remainder of the stream.
struct MidStreamOutageSource {
    id: SourceId,
    payload: Arc<Vec<u8>>,
    outage_trigger_offset: u64,
    outage_duration: Duration,
    outage_started_at: Mutex<Option<Instant>>,
    outage_ended_at: Mutex<Option<Instant>>,
    failed_during_outage: AtomicUsize,
    successful_reads: AtomicUsize,
    network_disabled: AtomicBool,
}

impl MidStreamOutageSource {
    fn new(payload: Arc<Vec<u8>>, outage_trigger_offset: u64, outage_duration: Duration) -> Self {
        Self {
            id: SourceId::new(),
            payload,
            outage_trigger_offset,
            outage_duration,
            outage_started_at: Mutex::new(None),
            outage_ended_at: Mutex::new(None),
            failed_during_outage: AtomicUsize::new(0),
            successful_reads: AtomicUsize::new(0),
            network_disabled: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl FileSystemSource for MidStreamOutageSource {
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
        Ok(Vec::new())
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        Ok(RemoteEntry {
            path: path.to_string(),
            name: "stress.flac".to_string(),
            is_dir: false,
            size: Some(self.payload.len() as u64),
            etag: None,
            mtime: None,
            content_type: Some("audio/flac".to_string()),
        })
    }

    async fn read_range(&self, _path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if self.network_disabled.load(Ordering::SeqCst) {
            return Err(SourceError::Network(
                "network disabled for disk-cache verification".into(),
            ));
        }

        if offset >= self.outage_trigger_offset {
            let mut started_guard = self.outage_started_at.lock();
            let started = *started_guard.get_or_insert_with(Instant::now);
            let elapsed = started.elapsed();
            if elapsed < self.outage_duration {
                drop(started_guard);
                self.failed_during_outage.fetch_add(1, Ordering::SeqCst);
                return Err(SourceError::Network(format!(
                    "simulated complete network outage ({elapsed:?} / {:?})",
                    self.outage_duration
                )));
            } else {
                drop(started_guard);
                let mut ended_guard = self.outage_ended_at.lock();
                ended_guard.get_or_insert_with(Instant::now);
            }
        }

        self.successful_reads.fetch_add(1, Ordering::SeqCst);
        let start = offset as usize;
        if start >= self.payload.len() {
            return Ok(Bytes::new());
        }
        let end = (start + len as usize).min(self.payload.len());
        Ok(Bytes::copy_from_slice(&self.payload[start..end]))
    }
}

/// Fault-injecting source that emits truncated responses, oversized responses,
/// and transient network drops before returning clean payload slices.
struct CorruptingFaultSource {
    id: SourceId,
    payload: Arc<Vec<u8>>,
    calls: AtomicUsize,
    truncated_injected: AtomicUsize,
    oversized_injected: AtomicUsize,
    drops_injected: AtomicUsize,
    network_disabled: AtomicBool,
}

impl CorruptingFaultSource {
    fn new(payload: Arc<Vec<u8>>) -> Self {
        Self {
            id: SourceId::new(),
            payload,
            calls: AtomicUsize::new(0),
            truncated_injected: AtomicUsize::new(0),
            oversized_injected: AtomicUsize::new(0),
            drops_injected: AtomicUsize::new(0),
            network_disabled: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl FileSystemSource for CorruptingFaultSource {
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
        Ok(Vec::new())
    }

    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError> {
        Ok(RemoteEntry {
            path: path.to_string(),
            name: "corrupt_test.flac".to_string(),
            is_dir: false,
            size: Some(self.payload.len() as u64),
            etag: None,
            mtime: None,
            content_type: None,
        })
    }

    async fn read_range(&self, _path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if self.network_disabled.load(Ordering::SeqCst) {
            return Err(SourceError::Network("network disabled".into()));
        }

        let start = offset as usize;
        if start >= self.payload.len() {
            return Ok(Bytes::new());
        }
        let end = (start + len as usize).min(self.payload.len());
        let expected = &self.payload[start..end];

        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        match call % 4 {
            0 => {
                // Inject truncated chunk with garbage bytes: MUST be rejected and never cached!
                self.truncated_injected.fetch_add(1, Ordering::SeqCst);
                let short_len = expected.len().saturating_sub(13).max(1);
                Ok(Bytes::from(vec![0xDE; short_len]))
            }
            1 => {
                // Inject oversized chunk: MUST be rejected and never cached!
                self.oversized_injected.fetch_add(1, Ordering::SeqCst);
                let mut oversized = expected.to_vec();
                oversized.extend_from_slice(&[0xAD, 0xBE, 0xEF, 0x00]);
                Ok(Bytes::from(oversized))
            }
            2 => {
                self.drops_injected.fetch_add(1, Ordering::SeqCst);
                Err(SourceError::Network("transient socket reset".into()))
            }
            _ => Ok(Bytes::copy_from_slice(expected)),
        }
    }
}

#[test]
fn test_production_retry_policy_parameters_and_jitter_bounds() {
    assert_eq!(MAX_RANGE_RETRIES, 5);
    assert_eq!(DEFAULT_RETRY_DELAYS_MS, [250, 600, 1500, 3000, 5000]);
    assert!((DEFAULT_JITTER_RATIO - 0.20).abs() < 1e-9);

    let prod = RetryPolicy::production();
    assert_eq!(prod.max_retries, 5);
    assert!(prod.jitter_enabled);
    assert!((prod.jitter_ratio - 0.20).abs() < 1e-9);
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

    // Total nominal retry window (~10.35s) must comfortably survive a 3-second outage
    let total_nominal: Duration = prod.backoff_delays.iter().copied().sum();
    assert_eq!(total_nominal, Duration::from_millis(10_350));

    // Verify ±20% jitter bounds across 200 samples per retry attempt
    for (attempt, &expected_ms) in DEFAULT_RETRY_DELAYS_MS.iter().enumerate() {
        let base = prod.base_delay_for_attempt(attempt);
        assert_eq!(base, Duration::from_millis(expected_ms));

        let min_allowed = Duration::from_secs_f64((expected_ms as f64 / 1000.0) * 0.80 - 1e-6);
        let max_allowed = Duration::from_secs_f64((expected_ms as f64 / 1000.0) * 1.20 + 1e-6);
        let mut saw_distinct = false;
        let first = prod.delay_for_attempt(attempt);
        for _ in 0..200 {
            let sample = prod.delay_for_attempt(attempt);
            assert!(
                sample >= min_allowed && sample <= max_allowed,
                "attempt {attempt} jittered delay {sample:?} outside ±20% bounds [{min_allowed:?}, {max_allowed:?}]"
            );
            if sample != first {
                saw_distinct = true;
            }
        }
        assert!(
            saw_distinct,
            "attempt {attempt} jitter should produce varying delays"
        );
    }

    // Fast test policy injection must be deterministic and millisecond-scale
    let fast = RetryPolicy::fast_for_test();
    assert_eq!(fast.max_retries, 5);
    assert!(!fast.jitter_enabled);
    let fast_total: Duration = fast.backoff_delays.iter().copied().sum();
    assert!(
        fast_total < Duration::from_millis(100),
        "fast_for_test total backoff should be < 100ms, got {fast_total:?}"
    );
    assert_eq!(fast.delay_for_attempt(0), fast.base_delay_for_attempt(0));

    // Custom policy builder
    let custom = RetryPolicy::custom(
        vec![Duration::from_millis(5), Duration::from_millis(15)],
        false,
    );
    assert_eq!(custom.max_retries, 2);
    assert_eq!(custom.delay_for_attempt(0), Duration::from_millis(5));
    assert_eq!(custom.delay_for_attempt(1), Duration::from_millis(15));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_three_second_complete_network_outage_recovers_to_eof_with_zero_corruption() {
    let chunk_size = 64 * 1024; // 64 KiB
    let total_size = 16 * chunk_size; // 1 MiB
    let payload = Arc::new(build_ground_truth_payload(total_size));
    let expected_checksum = fnv1a64(&payload);

    // Trigger a REAL 3-second complete network outage after chunk 4 (offset 256 KiB)
    let outage_duration = Duration::from_secs(3);
    let source = Arc::new(MidStreamOutageSource::new(
        payload.clone(),
        (4 * chunk_size) as u64,
        outage_duration,
    ));

    let dir = tempdir().unwrap();
    // Use default ChunkedStreamCache::open which employs RetryPolicy::production()
    let cache = ChunkedStreamCache::open(
        source.clone(),
        "/lossless_3s_outage.flac".to_string(),
        total_size as u64,
        dir.path().join("outage_3s.cache"),
        chunk_size,
        2,
    )
    .unwrap();
    assert_eq!(cache.retry_policy().max_retries, MAX_RANGE_RETRIES);

    let rt = Handle::current();
    let cache_reader = cache.clone();
    let start = Instant::now();
    let recovered = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || {
            let mut reader = CachedStreamReader::new(cache_reader, rt);
            let mut out = Vec::with_capacity(total_size);
            reader.read_to_end(&mut out).unwrap();
            out
        }),
    )
    .await
    .expect("stream read timed out instead of recovering from 3-second outage")
    .unwrap();
    let total_elapsed = start.elapsed();

    // Outage must have genuinely occurred for >= 3s and triggered retries
    assert!(
        total_elapsed >= outage_duration,
        "expected total elapsed >= 3s outage, got {total_elapsed:?}"
    );
    assert!(
        source.failed_during_outage.load(Ordering::SeqCst) >= 2,
        "expected multiple retry failures during 3s outage, got {}",
        source.failed_during_outage.load(Ordering::SeqCst)
    );

    // Byte-for-byte & checksum integrity check against ground truth
    assert_eq!(recovered.len(), payload.len());
    assert_eq!(fnv1a64(&recovered), expected_checksum);
    assert_eq!(recovered, *payload);
    assert!(cache.is_complete());
    assert_eq!(cache.cached_bytes(), total_size as u64);

    // Disable network completely and verify re-reading from disk cache has ZERO corruption
    source.network_disabled.store(true, Ordering::SeqCst);
    let rt2 = Handle::current();
    let cache_verify = cache.clone();
    let from_disk = tokio::task::spawn_blocking(move || {
        let mut reader = CachedStreamReader::new(cache_verify, rt2);
        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut out = Vec::with_capacity(total_size);
        reader.read_to_end(&mut out).unwrap();
        out
    })
    .await
    .unwrap();
    assert_eq!(from_disk.len(), payload.len());
    assert_eq!(fnv1a64(&from_disk), expected_checksum);
    assert_eq!(from_disk, *payload);
}

#[tokio::test]
async fn test_fast_policy_rejects_corrupted_chunks_and_offline_gate_resumes_cleanly() {
    let chunk_size = 32 * 1024;
    let total_size = 8 * chunk_size; // 256 KiB
    let payload = Arc::new(build_ground_truth_payload(total_size));
    let expected_checksum = fnv1a64(&payload);

    // 1. Corrupting source (truncated + oversized + drop) with injected fast test policy
    let source = Arc::new(CorruptingFaultSource::new(payload.clone()));
    let dir = tempdir().unwrap();
    let cache = ChunkedStreamCache::open_with_policy(
        source.clone(),
        "/corrupting.flac".to_string(),
        total_size as u64,
        dir.path().join("corrupting.cache"),
        chunk_size,
        0,
        RetryPolicy::fast_for_test(),
    )
    .unwrap();

    let start = Instant::now();
    let rt = Handle::current();
    let c1 = cache.clone();
    let out = tokio::task::spawn_blocking(move || {
        let mut reader = CachedStreamReader::new(c1, rt);
        let mut buf = Vec::with_capacity(total_size);
        reader.read_to_end(&mut buf).unwrap();
        buf
    })
    .await
    .unwrap();

    assert!(
        start.elapsed() < Duration::from_secs(2),
        "fast_for_test policy must finish rapidly, took {:?}",
        start.elapsed()
    );
    assert!(source.truncated_injected.load(Ordering::SeqCst) > 0);
    assert!(source.oversized_injected.load(Ordering::SeqCst) > 0);
    assert!(source.drops_injected.load(Ordering::SeqCst) > 0);
    assert_eq!(fnv1a64(&out), expected_checksum);
    assert_eq!(out, *payload);
    assert!(cache.is_complete());

    // Confirm zero corrupted bytes cached on disk when network is disabled
    source.network_disabled.store(true, Ordering::SeqCst);
    let exported_path = dir.path().join("exported.flac");
    cache.export_sequential_file(&exported_path).await.unwrap();
    let exported = std::fs::read(&exported_path).unwrap();
    assert_eq!(fnv1a64(&exported), expected_checksum);
    assert_eq!(exported, *payload);

    // 2. NetworkRecoveryGate offline pause -> immediate wakeup on notify_network_restored()
    let gate = Arc::new(NetworkRecoveryGate::new_offline());
    let healthy_src = Arc::new(MidStreamOutageSource::new(
        payload.clone(),
        u64::MAX, // no outage errors, purely gated by offline gate
        Duration::ZERO,
    ));
    let gated_cache = ChunkedStreamCache::open_with_recovery(
        healthy_src,
        "/gated.flac".to_string(),
        total_size as u64,
        dir.path().join("gated.cache"),
        chunk_size,
        1,
        RetryPolicy::fast_for_test(),
        gate.clone(),
    )
    .unwrap();
    assert!(gated_cache.is_offline());

    let gate_wake = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        gate_wake.notify_network_restored();
    });

    let wake_start = Instant::now();
    let mut first_chunk = vec![0u8; chunk_size];
    let n = tokio::time::timeout(
        Duration::from_secs(2),
        gated_cache.read_at(0, &mut first_chunk),
    )
    .await
    .expect("read_at did not wake after notify_network_restored()")
    .unwrap();
    assert!(wake_start.elapsed() >= Duration::from_millis(100));
    assert_eq!(n, chunk_size);
    assert_eq!(first_chunk, payload[..chunk_size]);
    assert!(!gated_cache.is_offline());
}
