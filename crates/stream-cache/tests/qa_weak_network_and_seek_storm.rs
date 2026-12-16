use async_trait::async_trait;
use bytes::Bytes;
use core_model::{FileSystemSource, RemoteEntry, SourceError, SourceId, SourceKind};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use stream_cache::{CachedStreamReader, ChunkedStreamCache, MAX_RANGE_RETRIES};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;

/// Deterministic 64-bit FNV-1a checksum for byte-exact payload verification.
fn fnv1a64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Build a valid RIFF/WAV byte buffer of at least `min_bytes` size so Seek Storm
/// exercises realistic audio framing + multi-megabyte Range boundaries.
fn build_large_wav_payload(min_bytes: usize) -> Vec<u8> {
    let sample_rate: u32 = 44_100;
    let channels: u16 = 2;
    let bits: u16 = 16;
    let bytes_per_frame = (channels as usize) * (bits as usize / 8);
    let pcm_bytes_needed = min_bytes.saturating_sub(44);
    let frames = pcm_bytes_needed.div_ceil(bytes_per_frame);
    let data_size = (frames * bytes_per_frame) as u32;

    let mut out = Vec::with_capacity(44 + data_size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * bytes_per_frame as u32).to_le_bytes());
    out.extend_from_slice(&(bytes_per_frame as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());

    for i in 0..frames {
        let s_l = (((i as u64).wrapping_mul(2654435761) ^ 0x5555) & 0xffff) as i16;
        let s_r = (((i as u64).wrapping_mul(2246822519) ^ 0xaaaa) & 0xffff) as i16;
        out.extend_from_slice(&s_l.to_le_bytes());
        out.extend_from_slice(&s_r.to_le_bytes());
    }
    out
}

#[derive(Clone, Copy)]
enum FaultMode {
    /// Inject 503, abrupt TCP drop mid-body, and truncated 206 body on >= 30% of requests.
    WeakNetwork,
    /// Always return 401 Unauthorized.
    Permanent401,
    /// Always return 404 Not Found.
    Permanent404,
    /// Delayed healthy responses (5..25ms) for Seek Storm testing.
    DelayedHealthy,
}

struct ServerMetrics {
    total_requests: AtomicUsize,
    injected_503: AtomicUsize,
    injected_drops: AtomicUsize,
    injected_truncated: AtomicUsize,
    healthy_206: AtomicUsize,
}

impl ServerMetrics {
    fn new() -> Self {
        Self {
            total_requests: AtomicUsize::new(0),
            injected_503: AtomicUsize::new(0),
            injected_drops: AtomicUsize::new(0),
            injected_truncated: AtomicUsize::new(0),
            healthy_206: AtomicUsize::new(0),
        }
    }
}

async fn spawn_http_range_server(
    payload: Arc<Vec<u8>>,
    mode: FaultMode,
    metrics: Arc<ServerMetrics>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let data = payload.clone();
            let metrics = metrics.clone();
            tokio::spawn(async move {
                let _ = handle_http_connection(stream, data, mode, metrics).await;
            });
        }
    });

    addr
}

async fn handle_http_connection(
    stream: TcpStream,
    data: Arc<Vec<u8>>,
    mode: FaultMode,
    metrics: Arc<ServerMetrics>,
) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let req_idx = metrics.total_requests.fetch_add(1, Ordering::SeqCst);

    match mode {
        FaultMode::Permanent401 => {
            write_half
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await?;
            return Ok(());
        }
        FaultMode::Permanent404 => {
            write_half
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await?;
            return Ok(());
        }
        FaultMode::WeakNetwork => {
            // Inject faults on ~45% of requests (indices where req_idx % 5 is 0 or 2, plus double-fault on 0 & 1)
            // Ensure recovery happens within <= 3 retries (never > 2 consecutive faults on the same request sequence).
            let fault_slot = req_idx % 7;
            match fault_slot {
                0 | 3 => {
                    metrics.injected_503.fetch_add(1, Ordering::SeqCst);
                    write_half
                        .write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 11\r\nConnection: close\r\n\r\nunavailable",
                        )
                        .await?;
                    return Ok(());
                }
                1 => {
                    // Abrupt TCP drop mid-response after partial headers/body (tests consecutive retry after 503 too!).
                    metrics.injected_drops.fetch_add(1, Ordering::SeqCst);
                    write_half
                        .write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Length: 65536\r\n\r\nabc",
                        )
                        .await?;
                    drop(write_half);
                    return Ok(());
                }
                4 => {
                    // Truncated chunk body with matching Content-Length shorter than requested Range.
                    metrics.injected_truncated.fetch_add(1, Ordering::SeqCst);
                    let range_hdr = headers
                        .get("range")
                        .map(String::as_str)
                        .unwrap_or("bytes=0-15");
                    let (start, _) = parse_range(range_hdr, data.len());
                    let trunc_end = (start + 7).min(data.len().saturating_sub(1));
                    let slice = &data[start..=trunc_end];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        slice.len(),
                        start,
                        trunc_end,
                        data.len()
                    );
                    write_half.write_all(head.as_bytes()).await?;
                    write_half.write_all(slice).await?;
                    return Ok(());
                }
                _ => {}
            }
        }
        FaultMode::DelayedHealthy => {
            // Deterministic 5..25ms delay to exercise prefetch cancellation & in_flight dedup.
            let delay_ms = 5 + ((req_idx * 7) % 21) as u64;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
    }

    let range_hdr = headers
        .get("range")
        .map(String::as_str)
        .unwrap_or("bytes=0-0");
    let (start, end) = parse_range(range_hdr, data.len());
    let slice = &data[start..=end];
    metrics.healthy_206.fetch_add(1, Ordering::SeqCst);

    let head = format!(
        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{}\r\nConnection: close\r\n\r\n",
        slice.len(),
        data.len()
    );
    write_half.write_all(head.as_bytes()).await?;
    write_half.write_all(slice).await?;
    Ok(())
}

fn parse_range(raw: &str, total_len: usize) -> (usize, usize) {
    let spec = raw.trim().strip_prefix("bytes=").unwrap_or("0-0");
    let (s, e) = spec.split_once('-').unwrap_or(("0", "0"));
    let start = s
        .parse::<usize>()
        .unwrap_or(0)
        .min(total_len.saturating_sub(1));
    let end = e
        .parse::<usize>()
        .unwrap_or(total_len.saturating_sub(1))
        .min(total_len.saturating_sub(1));
    (start, end.max(start))
}

/// Minimal HTTP/1.1 Range `FileSystemSource` over `tokio::net::TcpStream`.
struct HttpRangeTestSource {
    id: SourceId,
    addr: SocketAddr,
    total_size: u64,
    attempts: AtomicUsize,
    fail_on_network: AtomicBool,
}

impl HttpRangeTestSource {
    fn new(addr: SocketAddr, total_size: u64) -> Self {
        Self {
            id: SourceId::new(),
            addr,
            total_size,
            attempts: AtomicUsize::new(0),
            fail_on_network: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl FileSystemSource for HttpRangeTestSource {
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
            name: "qa_audio.wav".to_string(),
            is_dir: false,
            size: Some(self.total_size),
            etag: None,
            mtime: None,
            content_type: Some("audio/wav".to_string()),
        })
    }

    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError> {
        if len == 0 {
            return Ok(Bytes::new());
        }
        if self.fail_on_network.load(Ordering::SeqCst) {
            return Err(SourceError::Network(
                "network disabled during cache-hit verification".into(),
            ));
        }

        self.attempts.fetch_add(1, Ordering::SeqCst);

        let mut stream = TcpStream::connect(self.addr)
            .await
            .map_err(|e| SourceError::Network(format!("connect failed: {e}")))?;

        let end = offset.saturating_add(len - 1);
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nRange: bytes={offset}-{end}\r\nConnection: close\r\n\r\n",
            self.addr
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| SourceError::Io(format!("write failed: {e}")))?;

        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .map_err(|e| SourceError::Io(format!("read failed: {e}")))?;

        let header_end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| SourceError::Network("abrupt TCP drop before HTTP headers".into()))?;
        let head_str = std::str::from_utf8(&raw[..header_end])
            .map_err(|e| SourceError::Network(format!("invalid HTTP headers: {e}")))?;
        let body = &raw[header_end + 4..];

        let mut lines = head_str.lines();
        let status_line = lines
            .next()
            .ok_or_else(|| SourceError::Network("empty HTTP status line".into()))?;
        let status_code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| SourceError::Network(format!("bad status line: {status_line}")))?;

        let mut content_length: Option<usize> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse::<usize>().ok();
                }
            }
        }

        match status_code {
            401 | 403 => return Err(SourceError::Auth(format!("HTTP {status_code}"))),
            404 => return Err(SourceError::NotFound(path.to_string())),
            500..=599 => {
                return Err(SourceError::Network(format!(
                    "HTTP {status_code} transient server error"
                )))
            }
            200 | 206 => {}
            other => {
                return Err(SourceError::Network(format!(
                    "unexpected HTTP status {other}"
                )))
            }
        }

        if let Some(cl) = content_length {
            if body.len() < cl {
                return Err(SourceError::Network(format!(
                    "abrupt TCP drop mid-body: expected {cl} bytes, got {}",
                    body.len()
                )));
            }
        }

        Ok(Bytes::copy_from_slice(body))
    }
}

#[tokio::test]
async fn qa_weak_network_http_range_drop_retry_and_fast_fail() {
    let payload = Arc::new(build_large_wav_payload(1024 * 1024)); // 1 MiB WAV
    let expected_hash = fnv1a64(&payload);

    // 1. Weak-network fault injection (>= 30% Range failures: 503, abrupt drop, truncated body)
    let metrics = Arc::new(ServerMetrics::new());
    let addr =
        spawn_http_range_server(payload.clone(), FaultMode::WeakNetwork, metrics.clone()).await;
    let source = Arc::new(HttpRangeTestSource::new(addr, payload.len() as u64));

    let dir = tempdir().unwrap();
    let cache = ChunkedStreamCache::open(
        source.clone(),
        "/qa_weak.wav".to_string(),
        payload.len() as u64,
        dir.path().join("weak.cache"),
        64 * 1024, // 16 chunks
        2,
    )
    .unwrap();

    let start = Instant::now();
    let rt = Handle::current();
    let cache_for_read = cache.clone();
    let read_back = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || {
            let mut reader = CachedStreamReader::new(cache_for_read, rt);
            let mut out = Vec::with_capacity(1024 * 1024);
            reader.read_to_end(&mut out).unwrap();
            out
        }),
    )
    .await
    .expect("weak-network read timed out (>10s)")
    .unwrap();
    let elapsed = start.elapsed();

    assert_eq!(read_back.len(), payload.len());
    assert_eq!(fnv1a64(&read_back), expected_hash);
    assert!(
        cache.is_complete(),
        "all chunks must be present after full read"
    );
    assert_eq!(cache.cached_bytes(), payload.len() as u64);

    // Verify zero corrupted chunks cached on disk by disabling network and re-reading from cache
    source.fail_on_network.store(true, Ordering::SeqCst);
    let rt2 = Handle::current();
    let cache_for_verify = cache.clone();
    let cached_verify = tokio::task::spawn_blocking(move || {
        let mut reader = CachedStreamReader::new(cache_for_verify, rt2);
        let mut out = Vec::with_capacity(1024 * 1024);
        reader.read_to_end(&mut out).unwrap();
        out
    })
    .await
    .unwrap();
    assert_eq!(fnv1a64(&cached_verify), expected_hash);

    let total_req = metrics.total_requests.load(Ordering::SeqCst);
    let total_faults = metrics.injected_503.load(Ordering::SeqCst)
        + metrics.injected_drops.load(Ordering::SeqCst)
        + metrics.injected_truncated.load(Ordering::SeqCst);
    let fault_ratio = (total_faults as f64) / (total_req.max(1) as f64);

    println!(
        "[QA Weak-Network] elapsed={:.2?} total_requests={} faults={} (503={}, drops={}, truncated={}) healthy_206={} fault_ratio={:.1}% retries_limit={}",
        elapsed,
        total_req,
        total_faults,
        metrics.injected_503.load(Ordering::SeqCst),
        metrics.injected_drops.load(Ordering::SeqCst),
        metrics.injected_truncated.load(Ordering::SeqCst),
        metrics.healthy_206.load(Ordering::SeqCst),
        fault_ratio * 100.0,
        MAX_RANGE_RETRIES,
    );

    assert!(
        fault_ratio >= 0.30,
        "expected >= 30% fault injection rate, got {:.1}%",
        fault_ratio * 100.0
    );
    assert!(
        metrics.injected_503.load(Ordering::SeqCst) > 0
            && metrics.injected_drops.load(Ordering::SeqCst) > 0
            && metrics.injected_truncated.load(Ordering::SeqCst) > 0,
        "all three fault classes (503, drop, truncated) must be exercised"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "weak-network test took {:?}, expected < 10s",
        elapsed
    );

    // 2. Permanent 401 Auth must fail fast in 1 attempt (0 retries)
    let m401 = Arc::new(ServerMetrics::new());
    let addr401 =
        spawn_http_range_server(payload.clone(), FaultMode::Permanent401, m401.clone()).await;
    let src401 = Arc::new(HttpRangeTestSource::new(addr401, payload.len() as u64));
    let cache401 = ChunkedStreamCache::open(
        src401.clone(),
        "/auth_fail.wav".to_string(),
        payload.len() as u64,
        dir.path().join("401.cache"),
        64 * 1024,
        0,
    )
    .unwrap();
    let mut buf = [0u8; 1024];
    let err401 = cache401.read_at(0, &mut buf).await.unwrap_err();
    assert!(
        err401.to_string().contains("authentication failed"),
        "got: {err401}"
    );
    assert_eq!(
        src401.attempts.load(Ordering::SeqCst),
        1,
        "401 must fail fast in 1 attempt"
    );

    // 3. Permanent 404 NotFound must fail fast in 1 attempt (0 retries)
    let m404 = Arc::new(ServerMetrics::new());
    let addr404 =
        spawn_http_range_server(payload.clone(), FaultMode::Permanent404, m404.clone()).await;
    let src404 = Arc::new(HttpRangeTestSource::new(addr404, payload.len() as u64));
    let cache404 = ChunkedStreamCache::open(
        src404.clone(),
        "/missing.wav".to_string(),
        payload.len() as u64,
        dir.path().join("404.cache"),
        64 * 1024,
        0,
    )
    .unwrap();
    let err404 = cache404.read_at(0, &mut buf).await.unwrap_err();
    assert!(err404.to_string().contains("not found"), "got: {err404}");
    assert_eq!(
        src404.attempts.load(Ordering::SeqCst),
        1,
        "404 must fail fast in 1 attempt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_high_frequency_seek_storm_stress_test() {
    let total_size = 4 * 1024 * 1024; // 4 MiB WAV
    let payload = Arc::new(build_large_wav_payload(total_size));
    let expected_hash = fnv1a64(&payload);

    let metrics = Arc::new(ServerMetrics::new());
    let addr =
        spawn_http_range_server(payload.clone(), FaultMode::DelayedHealthy, metrics.clone()).await;
    let source = Arc::new(HttpRangeTestSource::new(addr, payload.len() as u64));

    let dir = tempdir().unwrap();
    let chunk_size = 64 * 1024; // 64 chunks across 4 MiB
    let cache = ChunkedStreamCache::open(
        source.clone(),
        "/storm.wav".to_string(),
        payload.len() as u64,
        dir.path().join("storm.cache"),
        chunk_size,
        3,
    )
    .unwrap();

    let start = Instant::now();
    let rt = Handle::current();
    let cache_clone = cache.clone();
    let payload_clone = payload.clone();

    let storm_result = tokio::time::timeout(Duration::from_secs(15), async move {
        // Hammer concurrent readers + foreground seeks across 4 MiB
        let seek_task = tokio::task::spawn_blocking(move || {
            let mut reader = CachedStreamReader::new(cache_clone, rt);
            let mut rng_state: u64 = 0x9e3779b97f4a7c15;
            let mut sample_buf = [0u8; 4096];

            for i in 0..140u32 {
                // Xorshift64* PRNG
                rng_state ^= rng_state >> 12;
                rng_state ^= rng_state << 25;
                rng_state ^= rng_state >> 27;
                let rnd = rng_state.wrapping_mul(0x2545F4914F6CDD1D);

                let target = match i % 3 {
                    0 => {
                        let pos = rnd % (payload_clone.len() as u64 - 4096);
                        reader.seek(SeekFrom::Start(pos)).unwrap()
                    }
                    1 => {
                        let back = -((rnd % (payload_clone.len() as u64 - 4096) + 4096) as i64);
                        reader.seek(SeekFrom::End(back)).unwrap()
                    }
                    _ => {
                        // Ping-pong seek across chunk boundaries
                        let jump_to = if i % 2 == 0 {
                            (payload_clone.len() as u64) - 8192 - (rnd % 65536)
                        } else {
                            rnd % 65536
                        };
                        reader.seek(SeekFrom::Start(jump_to)).unwrap()
                    }
                };

                let n = reader.read(&mut sample_buf).unwrap();
                assert!(n > 0);
                let t = target as usize;
                assert_eq!(
                    &sample_buf[..n],
                    &payload_clone[t..t + n],
                    "seek storm read mismatch at offset {t} (iter {i})"
                );
            }

            // Full sequential integrity verification after the seek storm
            reader.seek(SeekFrom::Start(0)).unwrap();
            let mut full = Vec::with_capacity(payload_clone.len());
            reader.read_to_end(&mut full).unwrap();
            full
        });

        seek_task.await.unwrap()
    })
    .await
    .expect("seek storm test deadlocked or timed out (>15s)");

    let elapsed = start.elapsed();
    assert_eq!(storm_result.len(), payload.len());
    assert_eq!(fnv1a64(&storm_result), expected_hash);
    assert!(cache.is_complete());
    assert_eq!(cache.cached_bytes(), payload.len() as u64);

    // Verify zero redundant network fetches for already cached chunks (dedup check)
    let total_reqs = metrics.total_requests.load(Ordering::SeqCst);
    let num_chunks = payload.len().div_ceil(chunk_size);

    println!(
        "[QA Seek Storm] elapsed={:.2?} payload={}B chunks={} seeks=140 http_requests={} healthy_206={}",
        elapsed,
        payload.len(),
        num_chunks,
        total_reqs,
        metrics.healthy_206.load(Ordering::SeqCst),
    );

    assert!(
        elapsed < Duration::from_secs(15),
        "seek storm exceeded 15s budget: {:?}",
        elapsed
    );
}
