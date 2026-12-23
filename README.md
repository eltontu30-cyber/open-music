# Open Music

An open-source, cross-platform lossless music streaming player (inspired by Flacbox) built with **Flutter + Rust**, targeting **iOS, Android, Windows, and macOS** under the **MIT License**.

## Highlights
- **Pure-Rust Lossless Core (Scheme A)**: `Stream Cache -> Symphonia (FLAC / ALAC / WAV / MP3 / AAC / Opus) -> Lock-Free Ring Buffer -> cpal` for identical audiophile playback across all platforms.
- **HTTP Range Streaming & Prefetch**: 256 KiB chunked disk cache with background prefetch and instant cancellation on seek.
- **Fast Remote Metadata Scanning**: `lofty` over `SparseRangeReader` reads tags and deduplicated BLAKE3 cover art via partial HTTP Range requests without downloading entire remote files.
- **Embedded SQLite + FTS5**: Fast offline-ready local library, playlists, and instant full-text search.
- **Pluggable Dual-Source Architecture**:
  - `FileSystemSource`: Local, WebDAV (Phase 1), Google Drive / OneDrive / Dropbox / S3 (Phase 2)
  - `CatalogSource`: Optional isolated YouTube Playlist direct streaming plugin (`crates/source-youtube`, Phase 2)

## Repository Layout
- `crates/core-model` — Frozen domain models, source traits, and audio command/event contracts
- `crates/storage-db` — SQLite + FTS5 library & BLAKE3 artwork deduplication store
- `crates/stream-cache` — Chunked Range disk cache + `SparseRangeReader`
- `crates/metadata-scanner` — Incremental `lofty` tag & artwork scanner
- `crates/audio-engine` — Symphonia lossless decoder + lock-free ring buffer + `cpal` sink
- `crates/source-local` — Local filesystem adapter
- `crates/source-webdav` — WebDAV adapter (PROPFIND + Range GET over `rustls`)
- `crates/ffi-bridge` — Unified async facade for `flutter_rust_bridge`
- `app/` — Cross-platform Flutter client (iOS / Android / Windows / macOS)
- `docs/` — [Architecture](docs/architecture.md) & [Roadmap](docs/roadmap.md)

## Quickstart

```bash
# Run all Rust core unit & mock-WebDAV end-to-end tests
cargo test --workspace

# Run Flutter client tests
cd app
flutter test
```

## Contributors
- [@eltontu30-cyber](https://github.com/eltontu30-cyber)
- **Gemini** (Google DeepMind)

## License
[MIT](LICENSE)
