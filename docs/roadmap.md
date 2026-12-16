# Open Music — Development Roadmap

## Phase 1: Architecture, Contracts & Minimal Lossless Playback Loop (Current Session — Single Agent)
**Goal**: Freeze core interfaces, establish a clean Flutter + Rust Monorepo, and verify end-to-end lossless FLAC streaming over Local & WebDAV.

- [x] Finalize architecture decisions (Scheme A audio, Mode 2 YouTube plugin, MIT license)
- [x] Author `AGENTS.md`, `docs/architecture.md`, `docs/roadmap.md`, `LICENSE`
- [x] Set up Windows dev toolchain (Git, Visual Studio C++ Build Tools, Rust, Flutter)
- [x] Initialize Rust Workspace (`crates/core-model`, `storage-db`, `stream-cache`, `metadata-scanner`, `audio-engine`, `source-local`, `source-webdav`, `ffi-bridge`)
- [x] Initialize Flutter app (`app/`) with responsive Mobile/Desktop shell & `OpenMusicEngineClient` contract
- [x] Implement & unit-test `stream-cache` (256KB chunks, HTTP Range, Seek cancellation)
- [x] Implement & unit-test `source-local` + `source-webdav` (against a local mock WebDAV server)
- [x] Implement & unit-test `metadata-scanner` (`lofty` over `SparseRangeReader` + SQLite persistence + FTS5 search)
- [x] Implement `audio-engine` (Symphonia FLAC/ALAC/WAV decode + `cpal` output + play/pause/seek/volume)
- [x] Verify Phase 1 end-to-end test loop (`cargo test --workspace` + `flutter test`) and commit clean Phase 1 baseline to Git

> Note for Phase 2 UI Worker: Wire `flutter_rust_bridge` v2 codegen to swap `InMemoryEngineClient` in `app/lib/services/engine_client.dart` with live `crates/ffi-bridge` calls.

**Phase 1 Exit Criteria**:
1. `cargo test --workspace` passes (including mock WebDAV Range streaming + FLAC tag scan + Symphonia decode tests).
2. Desktop Windows build launches, scans a local folder or WebDAV endpoint, displays tags, and streams FLAC audio with seek support.

---

## Phase 2: Parallel Feature Expansion (Swarm `/teamwork` — Completed)
**Goal**: Expand sources, polish cross-platform UI, and harden streaming reliability in parallel across isolated worktrees.

Swarm Roster (4 workers):
1. **`worker-cloud`** (`crates/source-cloud`, `crates/ffi-bridge`):
   - [x] Implemented Google Drive, OneDrive, Dropbox, and S3 adapters (`FileSystemSource` with `rustls-tls` HTTP Range & directory listing)
   - [x] Implemented OAuth 2.0 PKCE (S256) + Windows DPAPI-encrypted `SecureTokenStore` vault (`cloud_tokens.vault`) with automatic token-refresh persistence
2. **`worker-youtube`** (`crates/source-youtube`):
   - [x] Implemented isolated `CatalogSource` for YouTube Playlist import & direct M4A/AAC audio stream resolution via `YouTubeRangeSource` (behind optional `youtube-source` feature flag)
   - [x] Implemented stream URL expiration detection and transparent refresh
3. **`worker-ui`** (`app/`):
   - [x] Wired `flutter_rust_bridge` v2 live FFI engine client and built responsive Mobile + Desktop UI (Library with debounced FTS5 search, Albums, Artists, Playlists, Now Playing, Queue Drawer, Source Setup Wizard with cloud OAuth PKCE & YouTube playlist import)
   - [x] Wired `audio_service` OS media session bridge for iOS/Android background playback & lock-screen / media controls
4. **`worker-qa`** (Read/Test across workspace — see `docs/qa-phase2-report.md`):
   - [x] Verified weak-network Range retry (57.9% injected faults recovered in 847 ms, zero corrupted cached chunks), 140-seek storm stress test (1.29 s, 0 panics/deadlocks, 1.02x chunk fetch deduplication), and 10,000-track SQLite batch upsert (`666.98 ms` release) & FTS5 query benchmarks (`p95 <= 2.31 ms` debug / `1.10 ms` release)
   - [x] Completed cross-crate code review, P1/P2 fixes, and frozen `crates/core-model` contract compliance verification

---

## Phase 3: Audiophile & Ecosystem Polish (Future)
- Gapless playback (pre-decoding next track's initial PCM frames)
- Offline download manager (reusing `stream-cache` complete-file pinning)
- 10-band Parametric EQ & ReplayGain DSP in `audio-engine`
- Synchronized lyrics (`.lrc` / embedded `USLT` / `LYRICS`)
- OpenSubsonic / Navidrome / Jellyfin & SMB sources
- CI/CD release pipelines (GitHub Actions for Windows, macOS, Android APK/AAB, iOS IPA)
