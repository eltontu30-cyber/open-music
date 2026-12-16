# Open Music — Phase 2 QA Review & Benchmark Report (`worker-qa`)

**Date**: 2026-12-16  
**Branch**: `main` (post-fix verification)  
**Scope**: Cross-module code review, frozen `core-model` contract compliance, weak-network HTTP Range drop/retry, high-frequency seek storm stress test, 10,000-track SQLite + FTS5 query benchmark, and P1/P2 fix verification.

---

## 1. Contract Compliance & Engineering Rules Matrix

| Check | Command / Evidence | Result | Status |
| :--- | :--- | :--- | :--- |
| Frozen `crates/core-model` invariant | `git diff 78c537a -- crates/core-model` | Empty diff (0 lines modified) | **PASS** |
| Zero OpenSSL / `native-tls` across workspace | `cargo tree --all-features -e features \| Select-String "openssl\|native-tls"` | 0 matches; `reqwest` uses `rustls-tls` exclusively | **PASS** |
| Zero hardcoded `client_secret` / API keys | `Select-String` across `crates/source-cloud/src/**`, `crates/ffi-bridge/src/**`, `app/lib/**` | 0 hardcoded secrets; PKCE S256 with user-supplied `client_id`; S3 secret stored via `TokenProvider` + DPAPI `SecureTokenStore` (`cloud_tokens.vault`) | **PASS** |
| `source-youtube` isolation & feature gate | `crates/source-youtube/Cargo.toml` + `cargo tree -p source-youtube --depth 2` | Zero dependencies on `audio-engine`, `stream-cache`, `metadata-scanner`, `storage-db`, `source-local`, `source-webdav`, `source-cloud` | **PASS** |
| `ffi-bridge` builds with & without `youtube-source` | `cargo check -p ffi-bridge` and `cargo check -p ffi-bridge --features youtube-source` | Both compile cleanly with 0 errors | **PASS** |
| Non-blocking real-time `cpal` callback | Inspection of `crates/audio-engine/src/lib.rs:292-303` | Only atomic loads (`paused`, `stop_flag`, `volume`) and lock-free `ringbuf::Consumer::try_pop`; zero disk/network/locks/allocations | **PASS** |
| Clippy strict lint (`stream-cache`, `storage-db`) | `cargo clippy -p stream-cache -p storage-db --all-targets -- -D warnings` | 0 warnings / 0 errors | **PASS** |
| Test formatting check | `rustfmt --edition 2021 --check crates/stream-cache/tests/qa_weak_network_and_seek_storm.rs crates/storage-db/tests/qa_fts5_10k_benchmark.rs` | Formatted cleanly (exit code 0) | **PASS** |

---

## 2. Cross-Module Code Review Findings & Resolution Status

No **P0** issues were found. All **P1/P2** findings identified during Phase 2 review have been verified as **RESOLVED**:

| Severity | Finding & Location | Fix Applied & Verified | Status |
| :---: | :--- | :--- | :---: |
| **P1** | `LibraryDb` lacked transactional batch track upsert (`crates/storage-db/src/lib.rs:296`), causing 10k autocommit inserts to take ~16.1–16.8s. | Added `LibraryDb::upsert_tracks_batch(&self, tracks: &[Track]) -> Result<usize, StorageError>` (`crates/storage-db/src/lib.rs:303-317`) using a single SQLite transaction + prepared statement (`test_upsert_tracks_batch`). 10k insert dropped to **719.43 ms** (debug) / **666.98 ms** (release). | **RESOLVED** |
| **P1** | `PlaylistsView` passed visual `index` to `removeTrackFromPlaylist` while `LibraryDb::remove_track_from_playlist` left gaps in `position` (`crates/storage-db/src/lib.rs:511`). | Updated `LibraryDb::remove_track_from_playlist` (`crates/storage-db/src/lib.rs:511-559`) to compact remaining `position` values to `0..len` inside a transaction (`test_playlist_tracks_crud_non_collision_and_count_by_source` verifies consecutive `position = 0` removals). | **RESOLVED** |
| **P2** | Refreshed OAuth tokens were not auto-persisted to `cloud_tokens.vault` (`crates/ffi-bridge/src/lib.rs:197`). | `OpenMusicApp::open` (`crates/ffi-bridge/src/lib.rs:217-241`) now registers `token_provider.set_on_token_refreshed(...)` to export and write `cloud_tokens.vault` on token refresh. | **RESOLVED** |
| **P2** | `LibraryView` search used client-side filtering over the first 5,000 tracks instead of SQLite FTS5 (`app/lib/views/library_view.dart`). | `LibraryView` (`app/lib/views/library_view.dart:46-96`) now uses debounced `engine.searchTracksAsync(query)` (wired to `rust_api.searchTracks` FTS5) with sequence-guarded async updates. | **RESOLVED** |
| **P2** | Re-importing a YouTube playlist via `OpenMusicApp::import_youtube_playlist_with_config` generated a new `SourceId` every time (`crates/ffi-bridge/src/lib.rs:577`). | Added `find_existing_youtube_source_id` (`crates/ffi-bridge/src/lib.rs:583-620+`) to reuse the existing `SourceId` on re-import, preventing duplicate sources/playlists/tracks. | **RESOLVED** |
| **P2** | `RepeatMode::Off` + `shuffle` termination & `_pkceSession` error recovery (`crates/ffi-bridge/src/lib.rs`, `app/lib/views/sources_view.dart`). | Verified `played_indices` tracking in `PlaybackQueue` and `_pkceSession = null` reset in `sources_view.dart:654-656` on `completeCloudOAuth` failure. | **RESOLVED** |

---

## 3. Weak-Network HTTP Range Drop/Retry & Seek Storm Stress Test

**Test File**: `crates/stream-cache/tests/qa_weak_network_and_seek_storm.rs`  
**Command**: `cargo test -p stream-cache --test qa_weak_network_and_seek_storm -- --nocapture`

### Test 1: Weak-Network HTTP Range Drop/Retry & Fast-Fail
- **Setup**: Raw `tokio::net::TcpListener` HTTP/1.1 Range fault-injecting server serving a **1 MiB** WAV payload (`16 x 64 KiB` chunks, `prefetch = 2`) with deterministic faults across `>= 30%` of requests:
  - HTTP `503 Service Unavailable`
  - Abrupt TCP connection drop mid-response (`206` header claiming 65,536 bytes followed by immediate socket close after 3 bytes)
  - Truncated chunk body (`206` with `Content-Length: 8` shorter than requested 64 KiB range)
  - Separate fast-fail probes for permanent HTTP `401` and `404`.
- **Measured Results**:
  - Elapsed time: **847.24 ms** (Threshold: `< 10,000 ms`) — **PASS**
  - Total Range requests: `38` (`healthy_206 = 16`, `faults = 22`: `503 = 11`, `drops = 6`, `truncated = 5`, **57.9% fault ratio** `>= 30%`)
  - Recovery: `<= 3` retries per chunk (`MAX_RANGE_RETRIES = 3`) — **PASS**
  - Data integrity: 100% byte-exact FNV-1a checksum match (`1,048,576` bytes); zero corrupted chunks cached on disk (verified by disabling network and re-reading entire stream from cache) — **PASS**
  - Fast-fail: HTTP `401` (`SourceError::Auth`) and HTTP `404` (`SourceError::NotFound`) each failed in **1** attempt (0 retries) — **PASS**

### Test 2: High-Frequency Seek Storm Stress Test
- **Setup**: **4 MiB** (`4,194,304` bytes, `64 x 64 KiB` chunks, `prefetch = 3`) valid RIFF/WAV stream served over HTTP/1.1 Range with **5–25 ms** per-request latency; **140** rapid `SeekFrom::{Start, End}` random + ping-pong cross-boundary seeks + reads, followed by full sequential stream read & FNV-1a verification.
- **Measured Results**:
  - Elapsed time: **1.29 s** (Threshold: `< 15,000 ms`) — **PASS**
  - Seeks executed: `140` (`0` panics, `0` deadlocks) — **PASS**
  - `in_flight` deduplication efficiency: `65` HTTP requests for `64` chunks (`1.02x` under concurrent prefetch cancellation) — **PASS**
  - Full sequential post-storm verification: `4,194,304` bytes, 100% checksum match, `cache.is_complete() == true` — **PASS**

---

## 4. 10,000-Track SQLite + FTS5 Query Benchmark

**Test File**: `crates/storage-db/tests/qa_fts5_10k_benchmark.rs`  
**Setup**: File-backed SQLite (`PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;`), seeded with `10,000` realistic `Track` records via `LibraryDb::upsert_tracks_batch(&tracks)`, `60` measured iterations per query after 1 warmup pass.

| Metric | Debug Profile | Release Profile | `SPEC.md` §4.2 Pass Line | Status |
| :--- | :---: | :---: | :---: | :---: |
| **10,000-track batch insert (`upsert_tracks_batch`)** | **`952.08 ms`** | **`846.66 ms`** | `<= 5,000 ms` | **PASS** |
| **Single-term FTS5 (`"Symphony"`, limit 50)** | p50: `2.390 ms` · p95: **`2.797 ms`** · max: `3.215 ms` | p50: `1.138 ms` · p95: **`1.626 ms`** · max: `2.107 ms` | `p95 <= 25 ms` (target `< 10 ms`) | **PASS** |
| **Multi-term FTS5 (`"Pink Medd"`, limit 50)** | p50: `1.484 ms` · p95: **`1.881 ms`** · max: `1.994 ms` | p50: `0.682 ms` · p95: **`0.764 ms`** · max: `0.919 ms` | `p95 <= 25 ms` (target `< 10 ms`) | **PASS** |
| **Paginated Browse (`list_tracks(100, 0)`)** | p50: `0.416 ms` · p95: **`0.590 ms`** · max: `0.932 ms` | p50: `0.092 ms` · p95: **`0.136 ms`** · max: `0.164 ms` | `p95 <= 20 ms` | **PASS** |
| **Deep Paginated Browse (`list_tracks(100, 5000)`)** | p50: `0.540 ms` · p95: **`0.825 ms`** · max: `1.157 ms` | p50: `0.157 ms` · p95: **`0.192 ms`** · max: `0.532 ms` | `p95 <= 20 ms` | **PASS** |

*Note*: Adding the `idx_tracks_library_order` expression index on `tracks` eliminated the 10k-row temp B-tree sort in `list_tracks`, cutting deep-offset browse `p95` from `18.76 ms` -> `0.825 ms` (debug) and `12.35 ms` -> `0.192 ms` (release).

All benchmark metrics pass every `SPEC.md` §4.2 threshold in both **debug** and **release** profiles.
