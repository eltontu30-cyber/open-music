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

## Phase 2: Parallel Feature Expansion (New Session — Swarm `/teamwork`)
**Goal**: Expand sources, polish cross-platform UI, and harden streaming reliability in parallel across isolated worktrees.

Suggested Swarm Roster (4 workers):
1. **`worker-cloud`** (`crates/source-cloud`):
   - Implement Google Drive, OneDrive, Dropbox, and S3 adapters (`FileSystemSource`)
   - Implement OAuth 2.0 PKCE + platform secure credential storage bridge
2. **`worker-youtube`** (`crates/source-youtube`):
   - Implement `CatalogSource` for YouTube Playlist import & direct audio stream resolution (behind `youtube-source` feature flag)
   - Handle stream expiration and transparent refresh
3. **`worker-ui`** (`app/`):
   - Full responsive Mobile + Desktop UI (Library, Albums, Artists, Playlists, Now Playing, Queue Drawer, Source Setup Wizard)
   - Wire `audio_service` for iOS/Android background playback & lock-screen / desktop media controls
4. **`worker-qa`** (Read/Test across workspace):
   - Weak-network Range failure/retry tests, seek storm tests, 10,000-track SQLite & FTS5 benchmarks
   - Cross-crate code review and contract compliance verification

---

## Phase 3: Audiophile & Ecosystem Polish (Future)
- Gapless playback (pre-decoding next track's initial PCM frames)
- Offline download manager (reusing `stream-cache` complete-file pinning)
- 10-band Parametric EQ & ReplayGain DSP in `audio-engine`
- Synchronized lyrics (`.lrc` / embedded `USLT` / `LYRICS`)
- OpenSubsonic / Navidrome / Jellyfin & SMB sources
- CI/CD release pipelines (GitHub Actions for Windows, macOS, Android APK/AAB, iOS IPA)
