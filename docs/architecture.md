# Open Music — System Architecture (Phase 1 Baseline)

- **Project Codename**: Open Music
- **License**: MIT
- **Target Platforms**: iOS, Android, Windows, macOS
- **Stack**: Flutter (UI & OS media session shell) + Rust Workspace (Core Engine) via `flutter_rust_bridge` v2

---

## 1. Architectural Decisions Record (ADR)

| ID | Topic | Decision | Rationale |
| :--- | :--- | :--- | :--- |
| **ADR-001** | Audio Output Pipeline | **Scheme A**: Rust owns `Range Cache -> Symphonia Decode -> PCM Ring Buffer -> cpal Output`; Flutter uses `audio_service` strictly for OS background keep-alive, AudioSession/AudioFocus, and lock-screen/system media controls. | Identical lossless decoding and streaming cache across all 4 platforms; zero friction for future Gapless, EQ, ReplayGain, and DSP. |
| **ADR-002** | Source Abstraction | **Dual Source Model**: `FileSystemSource` (Local, WebDAV, S3, Cloud Drives) + `CatalogSource` (YouTube Playlists, future Subsonic/Navidrome). | Avoids shoehorning catalog/playlist streaming providers into a fake directory tree. |
| **ADR-003** | YouTube Playlists | **Mode 2 (Direct Streaming via Isolated Optional Crate)**: `crates/source-youtube` implements `CatalogSource` behind feature flag `youtube-source`. | Keeps community-maintained YouTube stream extraction cleanly decoupled from the lossless core and easy to toggle per build target. |
| **ADR-004** | Remote Tag Scanning | **Sparse Range Reader + `lofty`**: Implement `Read + Seek` over HTTP Range chunks so scanning remote FLAC/ALAC only fetches header/footer slices. | Scanning 1,000 remote FLAC tracks transfers tens of MB instead of ~40 GB. |
| **ADR-005** | Cross-Platform TLS & DB | `rustls` (no OpenSSL) + bundled `rusqlite` with FTS5. | Eliminates C/OpenSSL cross-compilation issues across iOS, Android, Windows, and macOS. |
| **ADR-006** | Public Cloud Auth | OAuth 2.0 + PKCE + platform secure storage (`TokenProvider` callback). | No hardcoded `client_secret` in an MIT open-source repository; supports user-supplied credentials/keys. |

---

## 2. Layered Architecture

```mermaid
flowchart TD
    subgraph Flutter["app/ (Flutter Client)"]
        UI["Responsive UI (Mobile & Desktop)"]
        State["Riverpod State + GoRouter"]
        MediaBridge["OS Media Session Bridge (audio_service / SMTC)"]
        UI --> State
        State --> MediaBridge
    end

    subgraph Bridge["crates/ffi-bridge"]
        API["Async Command API & Playback/Scan Event Streams"]
    end

    subgraph Core["Rust Core Engine"]
        Model["crates/core-model (Frozen Traits & Domain Models)"]
        Audio["crates/audio-engine (Symphonia + RingBuf + cpal)"]
        Cache["crates/stream-cache (256KB Chunk Cache + Range Prefetch)"]
        Scanner["crates/metadata-scanner (lofty + Sparse Range Reader)"]
        DB["crates/storage-db (SQLite + FTS5 + Artwork Store)"]
    end

    subgraph Sources["Pluggable Source Crates"]
        Local["source-local"]
        WebDAV["source-webdav"]
        Cloud["source-cloud (GDrive / OneDrive / Dropbox / S3)"]
        YT["source-youtube (Optional Feature)"]
    end

    State <--> API
    MediaBridge <--> API
    API --> Audio
    API --> Scanner
    API --> DB
    Audio --> Cache
    Scanner --> Cache
    Scanner --> DB
    Cache --> Local
    Cache --> WebDAV
    Cache --> Cloud
    Audio --> YT
    Scanner --> YT
    Audio -.uses.-> Model
    Cache -.uses.-> Model
    Scanner -.uses.-> Model
    DB -.uses.-> Model
```

---

## 3. Core Contracts (`crates/core-model`)

`crates/core-model` is the frozen contract shared by every crate. Phase 2 Swarm workers code directly against these traits without editing them.

### 3.1 Domain Identifiers & Entities
- `SourceId(String)`: Stable UUID for a configured source (local folder, WebDAV mount, cloud account, YouTube playlist).
- `TrackId(String)`: Deterministic or UUID identifier mapped to `(source_id, remote_key)`.
- `Track`: Title, artist, album, album_artist, track_number, disc_number, year, genre, duration_ms, codec, sample_rate, bit_depth, channels, bitrate_kbps, file_size, artwork_hash, source_id, remote_key, etag/mtime.
- `Playlist`: ID, name, description, source_id (optional for external synced playlists like YouTube), artwork_hash, created_at, updated_at.

### 3.2 Dual Source Traits
```rust
#[async_trait]
pub trait FileSystemSource: Send + Sync {
    fn source_id(&self) -> &SourceId;
    async fn test_connection(&self) -> Result<(), SourceError>;
    async fn list_dir(&self, path: &str) -> Result<Vec<RemoteEntry>, SourceError>;
    async fn stat(&self, path: &str) -> Result<RemoteEntry, SourceError>;
    async fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Bytes, SourceError>;
}

#[async_trait]
pub trait CatalogSource: Send + Sync {
    fn source_id(&self) -> &SourceId;
    async fn fetch_playlist(&self, external_id: &str) -> Result<CatalogPlaylist, SourceError>;
    async fn resolve_stream(&self, item_key: &str) -> Result<ResolvedStream, SourceError>;
}
```
`ResolvedStream` contains `{ url, headers, content_length, mime_type, expires_at, supports_range }`, enabling seamless expiration detection and transparent re-resolution for YouTube or signed cloud URLs.

### 3.3 Audio Engine Command & Event Contract
- **Commands (`AudioCommand`)**: `PlayTrack(TrackPlaybackSpec)`, `Pause`, `Resume`, `Stop`, `Seek(u64 /* ms */)`, `SetVolume(f32)`, `SetQueue(...)`, `Next`, `Previous`.
- **Events (`PlaybackEvent`)**: `StateChanged(PlaybackState)`, `PositionUpdated { position_ms, duration_ms, buffered_ms }`, `TrackChanged(Option<TrackId>)`, `Error(PlaybackError)`.

---

## 4. Key Subsystem Designs

### 4.1 Streaming Range Cache (`crates/stream-cache`)
- **Chunk Size**: Default `256 KiB` per chunk (configurable).
- **Storage**: Per-track cache file + lightweight chunk presence bitmap in memory/meta file.
- **Read Path**:
  1. Decoder requests `[offset, offset + len)`.
  2. Calculate intersecting chunk indices.
  3. Serve cached chunks immediately from local disk; fetch missing chunks with **high priority** via `FileSystemSource::read_range` (or HTTP Range GET for `ResolvedStream`).
  4. Spawn background **prefetch** for the next `N` (default `3`) sequential chunks.
- **Seek Cancellation**: On seek, cancel in-flight sequential prefetches via `CancellationToken` and immediately prioritize the target chunk.
- **Eviction**: Track last-accessed timestamps in `storage-db`; evict least-recently-used cache files when exceeding configured disk quota (default e.g. 2 GiB).

### 4.2 Audio Pipeline (`crates/audio-engine`, Scheme A)
```text
[StreamCacheReader (Read+Seek)]
        │
        ▼ (Decode Worker Thread)
[Symphonia FormatReader + Decoder] ──► Interleaved f32 PCM
        │
        ▼ (Lock-Free Ring Buffer: ~200–500ms)
[cpal Audio Output Callback (Real-Time, No Locks/Alloc)]
```
- Supports **FLAC, ALAC (MP4/M4A), WAV, MP3, AAC, Ogg Vorbis, Opus**.
- Resampling (via `rubato` or lightweight linear/sinc resampler) aligns decoded sample rate to the output device stream rate when needed.
- On mobile (iOS/Android), Flutter's `audio_service` handler manages OS background service, `AVAudioSession` / `AudioFocus` interruptions, and lock-screen buttons, forwarding play/pause/seek/next commands to `crates/ffi-bridge`.

### 4.3 Sparse Range Metadata Scanner (`crates/metadata-scanner`)
- Walks `FileSystemSource` recursively (filtering by audio extensions: `.flac`, `.m4a`, `.alac`, `.wav`, `.mp3`, `.ogg`, `.opus`, `.aac`, `.wv`, `.aiff`).
- Compares `(remote_key, file_size, etag/mtime)` against `storage-db` to skip unchanged files (incremental scan).
- Opens a `SparseRangeReader` (caches small head/tail windows, e.g., 64 KiB pages) and passes it to `lofty::Probe::new(reader).guess_file_type()?.read()`.
- Extracts tags + embedded picture; hashes picture bytes with `blake3` and writes deduplicated image to `<app_cache>/artwork/<hash>.img`.

### 4.4 SQLite Schema (`crates/storage-db`)
- `sources`: `id`, `kind` (`local` | `webdav` | `gdrive` | `onedrive` | `dropbox` | `s3` | `youtube`), `name`, `config_json`, `created_at`, `last_synced_at`.
- `tracks`: `id`, `source_id`, `remote_key`, `title`, `artist`, `album`, `album_artist`, `track_no`, `disc_no`, `year`, `genre`, `duration_ms`, `codec`, `sample_rate`, `bit_depth`, `channels`, `bitrate_kbps`, `file_size`, `etag`, `mtime`, `artwork_hash`, `created_at`, `updated_at`.
- `playlists`: `id`, `name`, `description`, `source_id`, `external_id`, `artwork_hash`, `created_at`, `updated_at`.
- `playlist_tracks`: `playlist_id`, `track_id`, `position`, `added_at`.
- `cache_entries`: `track_id`, `local_path`, `total_bytes`, `cached_bytes`, `is_complete`, `last_accessed_at`.
- `tracks_fts`: SQLite FTS5 virtual table indexing `title`, `artist`, `album`, `genre` synced via triggers.

### 4.5 Optional YouTube Playlist Module (`crates/source-youtube`)
- Enabled via Cargo feature `youtube-source`.
- Implements `CatalogSource`:
  - `fetch_playlist(url_or_id)`: Parses playlist metadata and ordered track list (title, channel/artist, duration, thumbnail URL, video ID).
  - `resolve_stream(video_id)`: Resolves direct audio stream URL (preferring Opus/M4A high-bitrate audio-only streams) with explicit `expires_at` timestamp.
- Integrates into the same `audio-engine` + `stream-cache` pipeline; when a stream URL expires mid-queue or on resume, `audio-engine` transparently calls `resolve_stream` again.
