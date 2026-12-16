# AGENTS.md — Open Music Engineering Guide

Open Music is an open-source, cross-platform lossless music streaming player (inspired by Flacbox) targeting iOS, Android, Windows, and macOS under the MIT license.

## Tech Stack
- **UI & Shell**: Flutter (Dart) with `Riverpod` + `GoRouter` + `audio_service` (OS media controls & mobile background lifecycle only).
- **Core Engine**: Rust Workspace (`crates/*`) bridged to Flutter via `flutter_rust_bridge` v2.
- **Audio Pipeline (Scheme A)**: Rust owns the entire audio data path: `Source -> stream-cache (HTTP Range chunk cache) -> Symphonia decoder -> PCM ring buffer -> cpal output`. Flutter never decodes audio or proxies media streams.
- **Database**: Embedded SQLite via `rusqlite` (`bundled` + `fts5`).
- **Networking**: `reqwest` with `rustls-tls` only (**never** depend on native OpenSSL).

## Workspace Layout & Ownership Boundaries
To support parallel development (including Phase 2 Swarm workers) with minimal merge conflicts, respect these crate boundaries:

- `crates/core-model` (**FROZEN CONTRACT LAYER**): Shared domain types (`Track`, `Album`, `Artist`, `Playlist`, `SourceConfig`), core traits (`FileSystemSource`, `CatalogSource`, `ByteRangeReader`, `TokenProvider`), and `AudioEngineCommand` / `PlaybackEvent`. **Do not modify without coordinator alignment.**
- `crates/storage-db`: SQLite schema, migrations, DAOs, FTS5 search, artwork hash store.
- `crates/stream-cache`: Chunked HTTP Range cache, bitmap tracking, priority prefetching, seek cancellation, and `Read + Seek` adapter.
- `crates/metadata-scanner`: `lofty`-based tag & artwork extraction using sparse Range reads (never downloads full remote files just to read tags).
- `crates/audio-engine`: `symphonia` lossless decoding (FLAC/ALAC/WAV/MP3/AAC/Opus), playback state machine, PCM ring buffer, `cpal` audio sink, and event broadcast.
- `crates/source-local`: Local filesystem `FileSystemSource`.
- `crates/source-webdav`: WebDAV `FileSystemSource` (PROPFIND + Range GET).
- `crates/source-cloud`: Public cloud `FileSystemSource` adapters (Google Drive, OneDrive, Dropbox, S3) via OAuth 2.0 PKCE / user credentials.
- `crates/source-youtube`: **Optional isolated plugin crate** implementing `CatalogSource` for YouTube Playlist browsing and direct audio stream resolution (Mode 2). Must remain decoupled from lossless core crates via Cargo feature flag `youtube-source`.
- `crates/ffi-bridge`: Thin `flutter_rust_bridge` API surface exposing commands and event streams to `app/`.
- `app/`: Flutter cross-platform client.

## Hard Engineering Rules
1. **No Full-File Metadata Downloads**: Remote tag scanning MUST use sparse Range reads (`Read + Seek` backed by `stream-cache` / `ByteRangeReader`).
2. **No Hardcoded Secrets**: Never commit OAuth `client_secret` or API keys. Use OAuth 2.0 + PKCE and platform secure storage (`TokenProvider`).
3. **Pure-Rust Native Deps**: Prefer pure-Rust crates (`symphonia`, `lofty`, `rustls`, bundled `rusqlite`) so cross-compilation to iOS/Android/Windows/macOS stays frictionless.
4. **Non-Blocking Audio Thread**: Never perform disk I/O, network requests, or heap allocations on the real-time `cpal` audio callback thread. Communicate via lock-free ring buffer (`rtrb` / `ringbuf`) and channels.
5. **YouTube Isolation**: All YouTube playlist & stream resolution code lives strictly inside `crates/source-youtube` behind an optional Cargo feature flag.

## Common Commands
- Rust unit & integration tests: `cargo test --workspace`
- Rust lint & format check: `cargo clippy --workspace --all-targets` and `cargo fmt --check`
- Flutter tests: `cd app` then `flutter test`
- Reference docs:
  - `docs/architecture.md` — Full system architecture, traits, and SQLite schema
  - `docs/roadmap.md` — Phase 1 MVP, Phase 2 Swarm split, and Phase 3 milestones
