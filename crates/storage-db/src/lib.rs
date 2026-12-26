//! Embedded SQLite storage layer with FTS5 full-text search and BLAKE3 artwork deduplication.

use chrono::{DateTime, SecondsFormat, Utc};
use core_model::{Playlist, PlaylistId, SourceId, SourceKind, SourceRecord, Track, TrackId};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid data: {0}")]
    InvalidData(String),
}

pub type TrackFingerprint = (TrackId, Option<u64>, Option<String>, Option<i64>);

#[derive(Debug, Clone)]
pub struct TrackScanState {
    pub id: TrackId,
    pub file_size: Option<u64>,
    pub etag: Option<String>,
    pub mtime: Option<i64>,
    pub artwork_hash: Option<String>,
    pub rg_scanned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanNegativeEntry {
    pub remote_key: String,
    /// Negative-cache category: `"media_probe"` or `"sidecar_art"`.
    pub kind: String,
    pub file_size: Option<u64>,
    pub etag: Option<String>,
    pub mtime: Option<i64>,
    pub reason: Option<String>,
}

impl ScanNegativeEntry {
    /// Returns `true` when the remote object fingerprint still matches this cached failure
    /// (same size and matching `etag` or `mtime`). If the remote file changes, returns `false`.
    pub fn matches(&self, file_size: Option<u64>, etag: Option<&str>, mtime: Option<i64>) -> bool {
        self.file_size == file_size
            && ((etag.is_some() && self.etag.as_deref() == etag)
                || (mtime.is_some() && self.mtime == mtime))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRgTrack {
    pub id: TrackId,
    pub remote_key: String,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredPlaybackSession {
    pub current_track_id: Option<TrackId>,
    pub current_index: Option<usize>,
    pub position_ms: u64,
    pub shuffle: bool,
    pub repeat_mode: String,
    pub speed: f32,
    pub context_type: Option<String>,
    pub context_id: Option<String>,
    pub context_label: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub track_id: TrackId,
    pub local_path: String,
    pub total_bytes: Option<u64>,
    pub cached_bytes: u64,
    pub is_complete: bool,
    pub is_pinned: bool,
    pub last_accessed_at: DateTime<Utc>,
    pub pinned_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CacheUsageSummary {
    pub unpinned_bytes: u64,
    pub pinned_bytes: u64,
    pub total_bytes: u64,
    pub unpinned_track_count: u64,
    pub pinned_track_count: u64,
}

pub struct LibraryDb {
    conn: Mutex<Connection>,
    artwork_dir: PathBuf,
}

impl LibraryDb {
    /// Open or create the library SQLite database and artwork cache directory.
    pub fn open(
        db_path: impl AsRef<Path>,
        artwork_dir: impl AsRef<Path>,
    ) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::create_dir_all(artwork_dir.as_ref())?;

        let conn = Connection::open(db_path.as_ref())?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = NORMAL;",
        )?;

        let db = Self {
            conn: Mutex::new(conn),
            artwork_dir: artwork_dir.as_ref().to_path_buf(),
        };
        db.run_migrations()?;
        Ok(db)
    }

    pub fn open_in_memory(artwork_dir: impl AsRef<Path>) -> Result<Self, StorageError> {
        std::fs::create_dir_all(artwork_dir.as_ref())?;
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        let db = Self {
            conn: Mutex::new(conn),
            artwork_dir: artwork_dir.as_ref().to_path_buf(),
        };
        db.run_migrations()?;
        Ok(db)
    }

    fn run_migrations(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS sources (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                config_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                last_synced_at TEXT
            );

            CREATE TABLE IF NOT EXISTS tracks (
                id TEXT PRIMARY KEY,
                source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
                remote_key TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT,
                album TEXT,
                album_artist TEXT,
                track_no INTEGER,
                disc_no INTEGER,
                year INTEGER,
                genre TEXT,
                duration_ms INTEGER,
                codec TEXT,
                sample_rate INTEGER,
                bit_depth INTEGER,
                channels INTEGER,
                bitrate_kbps INTEGER,
                file_size INTEGER,
                etag TEXT,
                mtime INTEGER,
                artwork_hash TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(source_id, remote_key)
            );

            CREATE INDEX IF NOT EXISTS idx_tracks_source ON tracks(source_id);
            CREATE INDEX IF NOT EXISTS idx_tracks_album ON tracks(album);
            CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);
            DROP INDEX IF EXISTS idx_tracks_library_order;
            CREATE INDEX IF NOT EXISTS idx_tracks_library_order_v2 ON tracks(
                COALESCE(album_artist, artist, ''),
                COALESCE(album, ''),
                COALESCE(disc_no, 0),
                COALESCE(track_no, 0),
                title,
                id
            );

            CREATE TABLE IF NOT EXISTS playlists (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT,
                source_id TEXT REFERENCES sources(id) ON DELETE SET NULL,
                external_id TEXT,
                artwork_hash TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playlist_tracks (
                playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                added_at TEXT NOT NULL,
                PRIMARY KEY (playlist_id, position)
            );

            CREATE TABLE IF NOT EXISTS cache_entries (
                track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                local_path TEXT NOT NULL,
                total_bytes INTEGER,
                cached_bytes INTEGER NOT NULL DEFAULT 0,
                is_complete INTEGER NOT NULL DEFAULT 0,
                last_accessed_at TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING fts5(
                track_id UNINDEXED,
                title,
                artist,
                album,
                genre
            );

            CREATE TRIGGER IF NOT EXISTS tracks_ai AFTER INSERT ON tracks BEGIN
                INSERT INTO tracks_fts(track_id, title, artist, album, genre)
                VALUES (new.id, new.title, COALESCE(new.artist, ''), COALESCE(new.album, ''), COALESCE(new.genre, ''));
            END;

            CREATE TRIGGER IF NOT EXISTS tracks_ad AFTER DELETE ON tracks BEGIN
                DELETE FROM tracks_fts WHERE track_id = old.id;
            END;

            DROP TRIGGER IF EXISTS tracks_au;
            CREATE TRIGGER tracks_au AFTER UPDATE OF title, artist, album, genre ON tracks BEGIN
                DELETE FROM tracks_fts WHERE track_id = old.id;
                INSERT INTO tracks_fts(track_id, title, artist, album, genre)
                VALUES (new.id, new.title, COALESCE(new.artist, ''), COALESCE(new.album, ''), COALESCE(new.genre, ''));
            END;

            -- Phase 3 global settings store
            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            -- Phase 3 playback session, context memory & queue persistence
            CREATE TABLE IF NOT EXISTS playback_session (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                current_track_id TEXT,
                current_index INTEGER,
                position_ms INTEGER NOT NULL DEFAULT 0,
                shuffle INTEGER NOT NULL DEFAULT 0,
                repeat_mode TEXT NOT NULL DEFAULT 'off',
                speed REAL NOT NULL DEFAULT 1.0,
                context_type TEXT,
                context_id TEXT,
                context_label TEXT,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playback_queue_items (
                position INTEGER PRIMARY KEY,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE
            );

            -- Phase 3 play history & lyrics tables (schema pre-landed for 3B/3C)
            CREATE TABLE IF NOT EXISTS play_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                played_at TEXT NOT NULL,
                duration_listened_ms INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_play_history_played_at ON play_history(played_at DESC);

            CREATE TABLE IF NOT EXISTS track_lyrics (
                track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                is_synced INTEGER NOT NULL DEFAULT 0,
                content TEXT NOT NULL,
                source TEXT NOT NULL,
                offset_ms INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL
            );

            -- Phase 3 scanner negative cache (avoids repeatedly fetching corrupt/oversized files)
            CREATE TABLE IF NOT EXISTS scan_negative_cache (
                source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
                remote_key TEXT NOT NULL,
                kind TEXT NOT NULL,
                file_size INTEGER,
                etag TEXT,
                mtime INTEGER,
                reason TEXT,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (source_id, remote_key, kind)
            );
            CREATE INDEX IF NOT EXISTS idx_scan_negative_source ON scan_negative_cache(source_id);
            "#,
        )?;

        // Idempotent column migrations for Phase 2 databases
        for (col, def) in [
            ("rg_track_gain_db", "REAL"),
            ("rg_track_peak", "REAL"),
            ("rg_album_gain_db", "REAL"),
            ("rg_album_peak", "REAL"),
            ("rg_scanned", "INTEGER NOT NULL DEFAULT 0"),
            ("is_favorite", "INTEGER NOT NULL DEFAULT 0"),
            ("play_count", "INTEGER NOT NULL DEFAULT 0"),
            ("last_played_at", "TEXT"),
        ] {
            ensure_column_exists(&conn, "tracks", col, def)?;
        }

        for (col, def) in [
            ("is_pinned", "INTEGER NOT NULL DEFAULT 0"),
            ("pinned_at", "TEXT"),
        ] {
            ensure_column_exists(&conn, "cache_entries", col, def)?;
        }

        for (col, def) in [
            ("speed", "REAL NOT NULL DEFAULT 1.0"),
            ("context_type", "TEXT"),
            ("context_id", "TEXT"),
            ("context_label", "TEXT"),
        ] {
            ensure_column_exists(&conn, "playback_session", col, def)?;
        }

        ensure_column_exists(&conn, "sources", "sync_cursor", "TEXT")?;

        Ok(())
    }

    // ========================================================================
    // Artwork Deduplication Store (BLAKE3)
    // ========================================================================

    pub fn save_artwork(&self, bytes: &[u8]) -> Result<String, StorageError> {
        let hash = blake3::hash(bytes).to_hex().to_string();
        let path = self.artwork_path(&hash);
        if !path.exists() {
            std::fs::write(&path, bytes)?;
        }
        Ok(hash)
    }

    pub fn artwork_path(&self, hash: &str) -> PathBuf {
        self.artwork_dir.join(format!("{hash}.img"))
    }

    // ========================================================================
    // Sources CRUD
    // ========================================================================

    pub fn upsert_source(&self, source: &SourceRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            r#"
            INSERT INTO sources (id, kind, name, config_json, created_at, last_synced_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                config_json = excluded.config_json,
                last_synced_at = excluded.last_synced_at
            "#,
            params![
                source.id.0,
                source.kind.as_str(),
                source.name,
                source.config_json,
                source.created_at.to_rfc3339(),
                source.last_synced_at.map(|t| t.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn list_sources(&self) -> Result<Vec<SourceRecord>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, kind, name, config_json, created_at, last_synced_at FROM sources ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let kind_str: String = row.get(1)?;
            let created_str: String = row.get(4)?;
            let synced_str: Option<String> = row.get(5)?;
            Ok(SourceRecord {
                id: SourceId(row.get(0)?),
                kind: SourceKind::parse(&kind_str).unwrap_or(SourceKind::Local),
                name: row.get(2)?,
                config_json: row.get(3)?,
                created_at: parse_dt(&created_str),
                last_synced_at: synced_str.map(|s| parse_dt(&s)),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_source(&self, id: &SourceId) -> Result<Option<SourceRecord>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, kind, name, config_json, created_at, last_synced_at FROM sources WHERE id = ?1",
            params![id.0],
            |row| {
                let kind_str: String = row.get(1)?;
                let created_str: String = row.get(4)?;
                let synced_str: Option<String> = row.get(5)?;
                Ok(SourceRecord {
                    id: SourceId(row.get(0)?),
                    kind: SourceKind::parse(&kind_str).unwrap_or(SourceKind::Local),
                    name: row.get(2)?,
                    config_json: row.get(3)?,
                    created_at: parse_dt(&created_str),
                    last_synced_at: synced_str.map(|s| parse_dt(&s)),
                })
            },
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn delete_source(&self, id: &SourceId) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM sources WHERE id = ?1", params![id.0])?;
        Ok(())
    }

    pub fn mark_source_synced(&self, id: &SourceId) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE sources SET last_synced_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), id.0],
        )?;
        Ok(())
    }

    pub fn get_source_sync_cursor(&self, id: &SourceId) -> Result<Option<String>, StorageError> {
        let conn = self.conn.lock();
        let cursor: Option<Option<String>> = conn
            .query_row(
                "SELECT sync_cursor FROM sources WHERE id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(cursor.flatten().filter(|s| !s.trim().is_empty()))
    }

    pub fn set_source_sync_cursor(
        &self,
        id: &SourceId,
        cursor: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE sources SET sync_cursor = ?1 WHERE id = ?2",
            params![cursor, id.0],
        )?;
        Ok(())
    }

    // ========================================================================
    // Tracks CRUD & FTS5 Search
    // ========================================================================

    pub fn find_track_fingerprint(
        &self,
        source_id: &SourceId,
        remote_key: &str,
    ) -> Result<Option<TrackFingerprint>, StorageError> {
        let state = self.find_track_scan_state(source_id, remote_key)?;
        Ok(state.map(|s| (s.id, s.file_size, s.etag, s.mtime)))
    }

    pub fn find_track_scan_state(
        &self,
        source_id: &SourceId,
        remote_key: &str,
    ) -> Result<Option<TrackScanState>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, file_size, etag, mtime, artwork_hash, COALESCE(rg_scanned, 0) FROM tracks WHERE source_id = ?1 AND remote_key = ?2",
            params![source_id.0, remote_key],
            |row| {
                let id: String = row.get(0)?;
                let size: Option<i64> = row.get(1)?;
                let etag: Option<String> = row.get(2)?;
                let mtime: Option<i64> = row.get(3)?;
                let artwork_hash: Option<String> = row.get(4)?;
                let rg_scanned_int: i64 = row.get(5)?;
                Ok(TrackScanState {
                    id: TrackId(id),
                    file_size: size.map(|v| v as u64),
                    etag,
                    mtime,
                    artwork_hash,
                    rg_scanned: rg_scanned_int != 0,
                })
            },
        )
        .optional()
        .map_err(StorageError::from)
    }

    /// Bulk-load incremental scan state for every track belonging to `source_id` in a single query,
    /// eliminating per-file N+1 SQLite lookups during directory scans.
    pub fn load_source_scan_states(
        &self,
        source_id: &SourceId,
    ) -> Result<HashMap<String, TrackScanState>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT remote_key, id, file_size, etag, mtime, artwork_hash, COALESCE(rg_scanned, 0)
             FROM tracks
             WHERE source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id.0], |row| {
            let remote_key: String = row.get(0)?;
            let id: String = row.get(1)?;
            let size: Option<i64> = row.get(2)?;
            let etag: Option<String> = row.get(3)?;
            let mtime: Option<i64> = row.get(4)?;
            let artwork_hash: Option<String> = row.get(5)?;
            let rg_scanned_int: i64 = row.get(6)?;
            Ok((
                remote_key,
                TrackScanState {
                    id: TrackId(id),
                    file_size: size.map(|v| v as u64),
                    etag,
                    mtime,
                    artwork_hash,
                    rg_scanned: rg_scanned_int != 0,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            out.insert(k, v);
        }
        Ok(out)
    }

    pub fn update_track_artwork(
        &self,
        track_id: &TrackId,
        artwork_hash: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE tracks SET artwork_hash = ?1, updated_at = ?2 WHERE id = ?3",
            params![artwork_hash, Utc::now().to_rfc3339(), track_id.0],
        )?;
        Ok(())
    }

    pub fn update_track_replay_gain(
        &self,
        track_id: &TrackId,
        rg_track_gain_db: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain_db: Option<f32>,
        rg_album_peak: Option<f32>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE tracks SET
                rg_track_gain_db = COALESCE(?1, rg_track_gain_db),
                rg_track_peak = COALESCE(?2, rg_track_peak),
                rg_album_gain_db = COALESCE(?3, rg_album_gain_db),
                rg_album_peak = COALESCE(?4, rg_album_peak),
                updated_at = ?5
             WHERE id = ?6",
            params![
                rg_track_gain_db.map(|v| v as f64),
                rg_track_peak.map(|v| v as f64),
                rg_album_gain_db.map(|v| v as f64),
                rg_album_peak.map(|v| v as f64),
                Utc::now().to_rfc3339(),
                track_id.0,
            ],
        )?;
        Ok(())
    }

    pub fn mark_track_rg_scanned(
        &self,
        track_id: &TrackId,
        rg_track_gain_db: Option<f32>,
        rg_track_peak: Option<f32>,
        rg_album_gain_db: Option<f32>,
        rg_album_peak: Option<f32>,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE tracks SET
                rg_track_gain_db = COALESCE(?1, rg_track_gain_db),
                rg_track_peak = COALESCE(?2, rg_track_peak),
                rg_album_gain_db = COALESCE(?3, rg_album_gain_db),
                rg_album_peak = COALESCE(?4, rg_album_peak),
                rg_scanned = 1,
                updated_at = ?5
             WHERE id = ?6",
            params![
                rg_track_gain_db.map(|v| v as f64),
                rg_track_peak.map(|v| v as f64),
                rg_album_gain_db.map(|v| v as f64),
                rg_album_peak.map(|v| v as f64),
                Utc::now().to_rfc3339(),
                track_id.0,
            ],
        )?;
        Ok(())
    }

    pub fn upsert_track(&self, track: &Track) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(UPSERT_TRACK_SQL)?;
        execute_track_upsert(&mut stmt, track)?;
        Ok(())
    }

    pub fn upsert_tracks_batch(&self, tracks: &[Track]) -> Result<usize, StorageError> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(UPSERT_TRACK_SQL)?;
            for track in tracks {
                execute_track_upsert(&mut stmt, track)?;
            }
        }
        tx.commit()?;
        Ok(tracks.len())
    }

    /// Batch upsert freshly scanned tracks in a single SQLite transaction while setting
    /// `rg_scanned = 1` atomically (avoiding a second per-track UPDATE and FTS5 rewrite).
    pub fn upsert_tracks_batch_scanned(&self, tracks: &[Track]) -> Result<usize, StorageError> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(UPSERT_TRACK_SCANNED_SQL)?;
            for track in tracks {
                execute_track_upsert(&mut stmt, track)?;
            }
        }
        tx.commit()?;
        Ok(tracks.len())
    }

    /// Batch update `artwork_hash` for multiple tracks in a single SQLite transaction.
    pub fn update_track_artworks_batch(
        &self,
        updates: &[(TrackId, String)],
    ) -> Result<usize, StorageError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt =
                tx.prepare("UPDATE tracks SET artwork_hash = ?1, updated_at = ?2 WHERE id = ?3")?;
            for (track_id, artwork_hash) in updates {
                stmt.execute(params![artwork_hash, now, track_id.0])?;
            }
        }
        tx.commit()?;
        Ok(updates.len())
    }

    /// Batch mark tracks as ReplayGain-scanned in a single SQLite transaction.
    #[allow(clippy::type_complexity)]
    pub fn mark_tracks_rg_scanned_batch(
        &self,
        updates: &[(TrackId, Option<f32>, Option<f32>, Option<f32>, Option<f32>)],
    ) -> Result<usize, StorageError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE tracks SET
                    rg_track_gain_db = COALESCE(?1, rg_track_gain_db),
                    rg_track_peak = COALESCE(?2, rg_track_peak),
                    rg_album_gain_db = COALESCE(?3, rg_album_gain_db),
                    rg_album_peak = COALESCE(?4, rg_album_peak),
                    rg_scanned = 1,
                    updated_at = ?5
                 WHERE id = ?6",
            )?;
            for (track_id, tg, tp, ag, ap) in updates {
                stmt.execute(params![
                    tg.map(|v| v as f64),
                    tp.map(|v| v as f64),
                    ag.map(|v| v as f64),
                    ap.map(|v| v as f64),
                    now,
                    track_id.0,
                ])?;
            }
        }
        tx.commit()?;
        Ok(updates.len())
    }

    /// Atomically rename `remote_key` values for a source (preserving `track.id`, playlists,
    /// cached artwork, ReplayGain, and play history without re-probing remote media).
    pub fn rename_track_remote_keys(
        &self,
        source_id: &SourceId,
        renames: &[(String, String)],
    ) -> Result<usize, StorageError> {
        if renames.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let mut updated = 0usize;
        {
            let mut del_target =
                tx.prepare("DELETE FROM tracks WHERE source_id = ?1 AND remote_key = ?2")?;
            let mut upd = tx.prepare(
                "UPDATE tracks SET remote_key = ?1, updated_at = ?2
                 WHERE source_id = ?3 AND remote_key = ?4",
            )?;
            for (old_key, new_key) in renames {
                if old_key == new_key {
                    continue;
                }
                // Check if old_key exists before removing a colliding target row.
                let exists: bool = tx
                    .query_row(
                        "SELECT 1 FROM tracks WHERE source_id = ?1 AND remote_key = ?2",
                        params![source_id.0, old_key],
                        |_| Ok(true),
                    )
                    .optional()?
                    .unwrap_or(false);
                if !exists {
                    continue;
                }
                del_target.execute(params![source_id.0, new_key])?;
                updated += upd.execute(params![new_key, now, source_id.0, old_key])?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Batch-delete tracks for `source_id` whose `remote_key` is in `remote_keys`
    /// (pruning tracks deleted or moved out of scope on remote cloud storage).
    pub fn delete_tracks_by_remote_keys(
        &self,
        source_id: &SourceId,
        remote_keys: &[String],
    ) -> Result<usize, StorageError> {
        if remote_keys.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let mut deleted = 0usize;
        {
            let mut stmt =
                tx.prepare("DELETE FROM tracks WHERE source_id = ?1 AND remote_key = ?2")?;
            for key in remote_keys {
                deleted += stmt.execute(params![source_id.0, key])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    // ========================================================================
    // Scanner Negative Cache & Deferred ReplayGain Backfill Queries
    // ========================================================================

    pub fn load_source_negative_cache(
        &self,
        source_id: &SourceId,
    ) -> Result<HashMap<(String, String), ScanNegativeEntry>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT remote_key, kind, file_size, etag, mtime, reason
             FROM scan_negative_cache
             WHERE source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id.0], |row| {
            let remote_key: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let size: Option<i64> = row.get(2)?;
            let etag: Option<String> = row.get(3)?;
            let mtime: Option<i64> = row.get(4)?;
            let reason: Option<String> = row.get(5)?;
            Ok((
                (remote_key.clone(), kind.clone()),
                ScanNegativeEntry {
                    remote_key,
                    kind,
                    file_size: size.map(|v| v.max(0) as u64),
                    etag,
                    mtime,
                    reason,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, v) = r?;
            out.insert(k, v);
        }
        Ok(out)
    }

    pub fn upsert_negative_cache_batch(
        &self,
        source_id: &SourceId,
        entries: &[ScanNegativeEntry],
    ) -> Result<usize, StorageError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO scan_negative_cache (
                    source_id, remote_key, kind, file_size, etag, mtime, reason, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(source_id, remote_key, kind) DO UPDATE SET
                    file_size = excluded.file_size,
                    etag = excluded.etag,
                    mtime = excluded.mtime,
                    reason = excluded.reason,
                    updated_at = excluded.updated_at",
            )?;
            for e in entries {
                stmt.execute(params![
                    source_id.0,
                    e.remote_key,
                    e.kind,
                    e.file_size.map(|v| v as i64),
                    e.etag,
                    e.mtime,
                    e.reason,
                    now,
                ])?;
            }
        }
        tx.commit()?;
        Ok(entries.len())
    }

    pub fn delete_negative_cache_batch(
        &self,
        source_id: &SourceId,
        keys: &[(String, String)],
    ) -> Result<usize, StorageError> {
        if keys.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let mut deleted = 0usize;
        {
            let mut stmt = tx.prepare(
                "DELETE FROM scan_negative_cache
                 WHERE source_id = ?1 AND remote_key = ?2 AND kind = ?3",
            )?;
            for (remote_key, kind) in keys {
                deleted += stmt.execute(params![source_id.0, remote_key, kind])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn list_tracks_pending_rg_scan(
        &self,
        source_id: &SourceId,
        limit: usize,
    ) -> Result<Vec<PendingRgTrack>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, remote_key, file_size
             FROM tracks
             WHERE source_id = ?1 AND COALESCE(rg_scanned, 0) = 0
             ORDER BY created_at ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![source_id.0, limit as i64], |row| {
            let id: String = row.get(0)?;
            let remote_key: String = row.get(1)?;
            let size: Option<i64> = row.get(2)?;
            Ok(PendingRgTrack {
                id: TrackId(id),
                remote_key,
                file_size: size.map(|v| v.max(0) as u64),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_track(&self, id: &TrackId) -> Result<Option<Track>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, source_id, remote_key, title, artist, album, album_artist,
                    track_no, disc_no, year, genre, duration_ms, codec,
                    sample_rate, bit_depth, channels, bitrate_kbps,
                    file_size, etag, mtime, artwork_hash,
                    rg_track_gain_db, rg_track_peak, rg_album_gain_db, rg_album_peak,
                    created_at, updated_at
             FROM tracks WHERE id = ?1",
            params![id.0],
            row_to_track,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn list_tracks(&self, limit: u32, offset: u32) -> Result<Vec<Track>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, source_id, remote_key, title, artist, album, album_artist,
                    track_no, disc_no, year, genre, duration_ms, codec,
                    sample_rate, bit_depth, channels, bitrate_kbps,
                    file_size, etag, mtime, artwork_hash,
                    rg_track_gain_db, rg_track_peak, rg_album_gain_db, rg_album_peak,
                    created_at, updated_at
             FROM tracks
             ORDER BY COALESCE(album_artist, artist, ''), COALESCE(album, ''), COALESCE(disc_no, 0), COALESCE(track_no, 0), title, id
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit, offset], row_to_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<Track>, StorageError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.list_tracks(limit, 0);
        }
        // Build safe FTS5 prefix match query
        let fts_query = trimmed
            .split_whitespace()
            .map(|tok| {
                let clean: String = tok.chars().filter(|c| *c != '"').collect();
                format!("\"{clean}\"*")
            })
            .collect::<Vec<_>>()
            .join(" ");

        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.source_id, t.remote_key, t.title, t.artist, t.album, t.album_artist,
                    t.track_no, t.disc_no, t.year, t.genre, t.duration_ms, t.codec,
                    t.sample_rate, t.bit_depth, t.channels, t.bitrate_kbps,
                    t.file_size, t.etag, t.mtime, t.artwork_hash,
                    t.rg_track_gain_db, t.rg_track_peak, t.rg_album_gain_db, t.rg_album_peak,
                    t.created_at, t.updated_at
             FROM tracks_fts f
             JOIN tracks t ON t.id = f.track_id
             WHERE tracks_fts MATCH ?1
             ORDER BY rank
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_query, limit], row_to_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn count_tracks_by_source(&self, source_id: &SourceId) -> Result<u64, StorageError> {
        let conn = self.conn.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM tracks WHERE source_id = ?1",
            params![source_id.0],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    // ========================================================================
    // Playlists CRUD
    // ========================================================================

    pub fn upsert_playlist(&self, playlist: &Playlist) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            r#"
            INSERT INTO playlists (id, name, description, source_id, external_id, artwork_hash, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                artwork_hash = excluded.artwork_hash,
                updated_at = excluded.updated_at
            "#,
            params![
                playlist.id.0,
                playlist.name,
                playlist.description,
                playlist.source_id.as_ref().map(|s| &s.0),
                playlist.external_id,
                playlist.artwork_hash,
                playlist.created_at.to_rfc3339(),
                playlist.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_playlists(&self) -> Result<Vec<Playlist>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, source_id, external_id, artwork_hash, created_at, updated_at
             FROM playlists ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let sid: Option<String> = row.get(3)?;
            let created_str: String = row.get(6)?;
            let updated_str: String = row.get(7)?;
            Ok(Playlist {
                id: PlaylistId(row.get(0)?),
                name: row.get(1)?,
                description: row.get(2)?,
                source_id: sid.map(SourceId),
                external_id: row.get(4)?,
                artwork_hash: row.get(5)?,
                created_at: parse_dt(&created_str),
                updated_at: parse_dt(&updated_str),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_playlist(&self, playlist_id: &PlaylistId) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM playlists WHERE id = ?1",
            params![playlist_id.0],
        )?;
        Ok(())
    }

    /// Updates a playlist's name and description atomically, returning the
    /// updated record if the playlist exists.
    pub fn update_playlist(
        &self,
        playlist_id: &PlaylistId,
        name: &str,
        description: Option<&str>,
    ) -> Result<Option<Playlist>, StorageError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.conn.lock();
        let updated = conn.execute(
            "UPDATE playlists SET name = ?1, description = ?2, updated_at = ?3 WHERE id = ?4",
            params![name, description, now_str, playlist_id.0],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let playlist = conn
            .query_row(
                "SELECT id, name, description, source_id, external_id, artwork_hash, created_at, updated_at
                 FROM playlists WHERE id = ?1",
                params![playlist_id.0],
                |row| {
                    let sid: Option<String> = row.get(3)?;
                    let created_str: String = row.get(6)?;
                    let updated_str: String = row.get(7)?;
                    Ok(Playlist {
                        id: PlaylistId(row.get(0)?),
                        name: row.get(1)?,
                        description: row.get(2)?,
                        source_id: sid.map(SourceId),
                        external_id: row.get(4)?,
                        artwork_hash: row.get(5)?,
                        created_at: parse_dt(&created_str),
                        updated_at: parse_dt(&updated_str),
                    })
                },
            )
            .optional()?;
        Ok(playlist)
    }

    pub fn replace_playlist_tracks(
        &self,
        playlist_id: &PlaylistId,
        track_ids: &[TrackId],
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.0],
        )?;
        let now = Utc::now().to_rfc3339();
        {
            let mut stmt = tx.prepare(
                "INSERT INTO playlist_tracks (playlist_id, track_id, position, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (pos, track_id) in track_ids.iter().enumerate() {
                stmt.execute(params![playlist_id.0, track_id.0, pos as i64, now])?;
            }
        }
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![now, playlist_id.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn add_track_to_playlist(
        &self,
        playlist_id: &PlaylistId,
        track_id: &TrackId,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.0],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO playlist_tracks (playlist_id, track_id, position, added_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![playlist_id.0, track_id.0, next_pos, Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically appends multiple tracks to a playlist in a single SQLite
    /// transaction, skipping tracks already present in the playlist (and
    /// duplicates within `track_ids`). Returns the number of newly inserted rows.
    pub fn add_tracks_to_playlist(
        &self,
        playlist_id: &PlaylistId,
        track_ids: &[TrackId],
    ) -> Result<usize, StorageError> {
        if track_ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let mut existing: HashSet<String> = {
            let mut stmt =
                tx.prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1")?;
            let rows = stmt.query_map(params![playlist_id.0], |row| row.get::<_, String>(0))?;
            let mut set = HashSet::new();
            for r in rows {
                set.insert(r?);
            }
            set
        };

        let mut next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.0],
            |row| row.get(0),
        )?;

        let now = Utc::now().to_rfc3339();
        let mut inserted = 0usize;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO playlist_tracks (playlist_id, track_id, position, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for track_id in track_ids {
                if existing.insert(track_id.0.clone()) {
                    stmt.execute(params![playlist_id.0, track_id.0, next_pos, now])?;
                    next_pos += 1;
                    inserted += 1;
                }
            }
        }

        if inserted > 0 {
            tx.execute(
                "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                params![now, playlist_id.0],
            )?;
        }

        tx.commit()?;
        Ok(inserted)
    }

    pub fn remove_track_from_playlist(
        &self,
        playlist_id: &PlaylistId,
        position: i64,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let deleted = tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND position = ?2",
            params![playlist_id.0, position],
        )?;
        if deleted > 0 {
            let remaining: Vec<(String, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT track_id, added_at FROM playlist_tracks
                     WHERE playlist_id = ?1
                     ORDER BY position ASC",
                )?;
                let rows = stmt.query_map(params![playlist_id.0], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                let mut items = Vec::new();
                for r in rows {
                    items.push(r?);
                }
                items
            };
            tx.execute(
                "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
                params![playlist_id.0],
            )?;
            {
                let mut insert_stmt = tx.prepare(
                    "INSERT INTO playlist_tracks (playlist_id, track_id, position, added_at)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (new_pos, (track_id, added_at)) in remaining.into_iter().enumerate() {
                    insert_stmt.execute(params![
                        playlist_id.0,
                        track_id,
                        new_pos as i64,
                        added_at
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Atomically removes multiple track positions from a playlist in a single
    /// SQLite transaction and compacts remaining positions to `0..N-1`.
    pub fn remove_tracks_from_playlist(
        &self,
        playlist_id: &PlaylistId,
        positions: &[i64],
    ) -> Result<usize, StorageError> {
        if positions.is_empty() {
            return Ok(0);
        }
        let remove_set: HashSet<i64> = positions.iter().copied().collect();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let all_rows: Vec<(i64, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT position, track_id, added_at FROM playlist_tracks
                 WHERE playlist_id = ?1
                 ORDER BY position ASC",
            )?;
            let rows = stmt.query_map(params![playlist_id.0], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            let mut items = Vec::new();
            for r in rows {
                items.push(r?);
            }
            items
        };

        let mut remaining = Vec::with_capacity(all_rows.len());
        let mut removed = 0usize;
        for (pos, track_id, added_at) in all_rows {
            if remove_set.contains(&pos) {
                removed += 1;
            } else {
                remaining.push((track_id, added_at));
            }
        }

        if removed == 0 {
            return Ok(0);
        }

        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id.0],
        )?;
        {
            let mut insert_stmt = tx.prepare(
                "INSERT INTO playlist_tracks (playlist_id, track_id, position, added_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (new_pos, (track_id, added_at)) in remaining.into_iter().enumerate() {
                insert_stmt.execute(params![playlist_id.0, track_id, new_pos as i64, added_at])?;
            }
        }

        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), playlist_id.0],
        )?;
        tx.commit()?;
        Ok(removed)
    }

    pub fn list_playlist_tracks(
        &self,
        playlist_id: &PlaylistId,
    ) -> Result<Vec<Track>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.source_id, t.remote_key, t.title, t.artist, t.album, t.album_artist,
                    t.track_no, t.disc_no, t.year, t.genre, t.duration_ms, t.codec,
                    t.sample_rate, t.bit_depth, t.channels, t.bitrate_kbps,
                    t.file_size, t.etag, t.mtime, t.artwork_hash,
                    t.rg_track_gain_db, t.rg_track_peak, t.rg_album_gain_db, t.rg_album_peak,
                    t.created_at, t.updated_at
             FROM playlist_tracks pt
             JOIN tracks t ON t.id = pt.track_id
             WHERE pt.playlist_id = ?1
             ORDER BY pt.position ASC",
        )?;
        let rows = stmt.query_map(params![playlist_id.0], row_to_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ========================================================================
    // App Settings & Playback Session / Queue Persistence (Phase 3A)
    // ========================================================================

    pub fn get_setting(&self, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn set_setting(&self, key: &str, value_json: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO app_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value_json = excluded.value_json,
                 updated_at = excluded.updated_at",
            params![key, value_json, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM app_settings WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn save_playback_session(
        &self,
        session: &StoredPlaybackSession,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO playback_session (
                 id, current_track_id, current_index, position_ms, shuffle,
                 repeat_mode, speed, context_type, context_id, context_label, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                 current_track_id = excluded.current_track_id,
                 current_index = excluded.current_index,
                 position_ms = excluded.position_ms,
                 shuffle = excluded.shuffle,
                 repeat_mode = excluded.repeat_mode,
                 speed = excluded.speed,
                 context_type = excluded.context_type,
                 context_id = excluded.context_id,
                 context_label = excluded.context_label,
                 updated_at = excluded.updated_at",
            params![
                session.current_track_id.as_ref().map(|id| &id.0),
                session.current_index.map(|i| i as i64),
                session.position_ms as i64,
                if session.shuffle { 1i64 } else { 0i64 },
                session.repeat_mode,
                session.speed as f64,
                session.context_type,
                session.context_id,
                session.context_label,
                session.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn load_playback_session(&self) -> Result<Option<StoredPlaybackSession>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT current_track_id, current_index, position_ms, shuffle,
                    repeat_mode, speed, context_type, context_id, context_label, updated_at
             FROM playback_session WHERE id = 1",
            [],
            |row| {
                let tid: Option<String> = row.get(0)?;
                let idx: Option<i64> = row.get(1)?;
                let pos_ms: i64 = row.get(2)?;
                let shuffle_int: i64 = row.get(3)?;
                let repeat_mode: String = row.get(4)?;
                let speed: f64 = row.get(5)?;
                let context_type: Option<String> = row.get(6)?;
                let context_id: Option<String> = row.get(7)?;
                let context_label: Option<String> = row.get(8)?;
                let updated_str: String = row.get(9)?;
                Ok(StoredPlaybackSession {
                    current_track_id: tid.map(TrackId),
                    current_index: idx.filter(|&i| i >= 0).map(|i| i as usize),
                    position_ms: pos_ms.max(0) as u64,
                    shuffle: shuffle_int != 0,
                    repeat_mode,
                    speed: (speed as f32).clamp(0.5, 2.0),
                    context_type,
                    context_id,
                    context_label,
                    updated_at: parse_dt(&updated_str),
                })
            },
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn save_playback_queue(&self, track_ids: &[TrackId]) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM playback_queue_items", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO playback_queue_items (position, track_id)
                 SELECT ?1, id FROM tracks WHERE id = ?2",
            )?;
            let mut pos = 0i64;
            for tid in track_ids {
                let inserted = stmt.execute(params![pos, tid.0])?;
                if inserted > 0 {
                    pos += 1;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Atomically persist both the playback queue and playback session inside a single
    /// SQLite transaction so crashes or concurrent writers can never tear `current_index`.
    pub fn save_playback_state_atomic(
        &self,
        track_ids: &[TrackId],
        session: &StoredPlaybackSession,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM playback_queue_items", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO playback_queue_items (position, track_id)
                 SELECT ?1, id FROM tracks WHERE id = ?2",
            )?;
            let mut pos = 0i64;
            for tid in track_ids {
                let inserted = stmt.execute(params![pos, tid.0])?;
                if inserted > 0 {
                    pos += 1;
                }
            }
        }
        tx.execute(
            "INSERT INTO playback_session (
                 id, current_track_id, current_index, position_ms, shuffle,
                 repeat_mode, speed, context_type, context_id, context_label, updated_at
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
                 current_track_id = excluded.current_track_id,
                 current_index = excluded.current_index,
                 position_ms = excluded.position_ms,
                 shuffle = excluded.shuffle,
                 repeat_mode = excluded.repeat_mode,
                 speed = excluded.speed,
                 context_type = excluded.context_type,
                 context_id = excluded.context_id,
                 context_label = excluded.context_label,
                 updated_at = excluded.updated_at",
            params![
                session.current_track_id.as_ref().map(|id| &id.0),
                session.current_index.map(|i| i as i64),
                session.position_ms as i64,
                if session.shuffle { 1i64 } else { 0i64 },
                session.repeat_mode,
                session.speed as f64,
                session.context_type,
                session.context_id,
                session.context_label,
                session.updated_at.to_rfc3339(),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Lightweight update for periodic position/speed persistence without rewriting queue rows.
    /// Returns `Ok(true)` if a `playback_session` row existed and was updated.
    pub fn update_playback_position(
        &self,
        position_ms: u64,
        speed: Option<f32>,
    ) -> Result<bool, StorageError> {
        let conn = self.conn.lock();
        let affected = conn.execute(
            "UPDATE playback_session
             SET position_ms = ?1,
                 speed = COALESCE(?2, speed),
                 updated_at = ?3
             WHERE id = 1",
            params![
                position_ms as i64,
                speed.map(|s| s as f64),
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(affected > 0)
    }

    pub fn load_playback_queue(&self) -> Result<Vec<Track>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.source_id, t.remote_key, t.title, t.artist, t.album, t.album_artist,
                    t.track_no, t.disc_no, t.year, t.genre, t.duration_ms, t.codec,
                    t.sample_rate, t.bit_depth, t.channels, t.bitrate_kbps,
                    t.file_size, t.etag, t.mtime, t.artwork_hash,
                    t.rg_track_gain_db, t.rg_track_peak, t.rg_album_gain_db, t.rg_album_peak,
                    t.created_at, t.updated_at
             FROM playback_queue_items pqi
             JOIN tracks t ON t.id = pqi.track_id
             ORDER BY pqi.position ASC",
        )?;
        let rows = stmt.query_map([], row_to_track)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ========================================================================
    // Cache Entries (Phase 3B Quota, LRU & Offline Pin)
    // ========================================================================

    pub fn upsert_cache_entry(&self, entry: &CacheEntry) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            r#"
            INSERT INTO cache_entries (
                track_id, local_path, total_bytes, cached_bytes,
                is_complete, is_pinned, last_accessed_at, pinned_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(track_id) DO UPDATE SET
                local_path = excluded.local_path,
                total_bytes = excluded.total_bytes,
                cached_bytes = excluded.cached_bytes,
                is_complete = excluded.is_complete,
                is_pinned = excluded.is_pinned,
                last_accessed_at = excluded.last_accessed_at,
                pinned_at = excluded.pinned_at
            "#,
            params![
                entry.track_id.0,
                entry.local_path,
                entry.total_bytes.map(|v| v as i64),
                entry.cached_bytes as i64,
                if entry.is_complete { 1i64 } else { 0i64 },
                if entry.is_pinned { 1i64 } else { 0i64 },
                format_dt_sortable(&entry.last_accessed_at),
                entry.pinned_at.as_ref().map(format_dt_sortable),
            ],
        )?;
        Ok(())
    }

    pub fn get_cache_entry(&self, track_id: &TrackId) -> Result<Option<CacheEntry>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT track_id, local_path, total_bytes, cached_bytes,
                    is_complete, is_pinned, last_accessed_at, pinned_at
             FROM cache_entries
             WHERE track_id = ?1",
            params![track_id.0],
            row_to_cache_entry,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn touch_cache_entry(&self, track_id: &TrackId) -> Result<bool, StorageError> {
        let conn = self.conn.lock();
        let now = format_dt_sortable(&Utc::now());
        let affected = conn.execute(
            "UPDATE cache_entries SET last_accessed_at = ?1 WHERE track_id = ?2",
            params![now, track_id.0],
        )?;
        Ok(affected > 0)
    }

    pub fn set_cache_pinned(&self, track_id: &TrackId, pinned: bool) -> Result<bool, StorageError> {
        let conn = self.conn.lock();
        let affected = if pinned {
            let now = format_dt_sortable(&Utc::now());
            conn.execute(
                "UPDATE cache_entries
                 SET is_pinned = 1,
                     pinned_at = COALESCE(pinned_at, ?1),
                     last_accessed_at = ?1
                 WHERE track_id = ?2",
                params![now, track_id.0],
            )?
        } else {
            conn.execute(
                "UPDATE cache_entries
                 SET is_pinned = 0,
                     pinned_at = NULL
                 WHERE track_id = ?1",
                params![track_id.0],
            )?
        };
        Ok(affected > 0)
    }

    pub fn list_pinned_track_ids(&self) -> Result<Vec<TrackId>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT track_id
             FROM cache_entries
             WHERE is_pinned = 1
             ORDER BY COALESCE(pinned_at, last_accessed_at) DESC, track_id ASC",
        )?;
        let rows = stmt.query_map([], |row| Ok(TrackId(row.get(0)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_unpinned_cache_entries_lru(&self) -> Result<Vec<CacheEntry>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT track_id, local_path, total_bytes, cached_bytes,
                    is_complete, is_pinned, last_accessed_at, pinned_at
             FROM cache_entries
             WHERE is_pinned = 0
             ORDER BY last_accessed_at ASC, track_id ASC",
        )?;
        let rows = stmt.query_map([], row_to_cache_entry)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_cache_entry(&self, track_id: &TrackId) -> Result<bool, StorageError> {
        let conn = self.conn.lock();
        let affected = conn.execute(
            "DELETE FROM cache_entries WHERE track_id = ?1",
            params![track_id.0],
        )?;
        Ok(affected > 0)
    }

    pub fn get_cache_usage_summary(&self) -> Result<CacheUsageSummary, StorageError> {
        let conn = self.conn.lock();
        let (unpinned_bytes, pinned_bytes, unpinned_count, pinned_count): (i64, i64, i64, i64) =
            conn.query_row(
                "SELECT
                    COALESCE(SUM(CASE WHEN is_pinned = 0 THEN cached_bytes ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN is_pinned != 0 THEN cached_bytes ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN is_pinned = 0 THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN is_pinned != 0 THEN 1 ELSE 0 END), 0)
                 FROM cache_entries",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let unpinned_bytes = unpinned_bytes.max(0) as u64;
        let pinned_bytes = pinned_bytes.max(0) as u64;
        Ok(CacheUsageSummary {
            unpinned_bytes,
            pinned_bytes,
            total_bytes: unpinned_bytes.saturating_add(pinned_bytes),
            unpinned_track_count: unpinned_count.max(0) as u64,
            pinned_track_count: pinned_count.max(0) as u64,
        })
    }
}

fn ensure_column_exists(
    conn: &Connection,
    table: &str,
    col_name: &str,
    col_def: &str,
) -> Result<(), StorageError> {
    let pragma_sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma_sql)?;
    let exists = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .any(|name| name.eq_ignore_ascii_case(col_name));
    drop(stmt);
    if !exists {
        let alter_sql = format!("ALTER TABLE {table} ADD COLUMN {col_name} {col_def}");
        conn.execute(&alter_sql, [])?;
    }
    Ok(())
}

const UPSERT_TRACK_SQL: &str = r#"
INSERT INTO tracks (
    id, source_id, remote_key, title, artist, album, album_artist,
    track_no, disc_no, year, genre, duration_ms, codec,
    sample_rate, bit_depth, channels, bitrate_kbps,
    file_size, etag, mtime, artwork_hash,
    rg_track_gain_db, rg_track_peak, rg_album_gain_db, rg_album_peak,
    created_at, updated_at
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
    ?8, ?9, ?10, ?11, ?12, ?13,
    ?14, ?15, ?16, ?17,
    ?18, ?19, ?20, ?21,
    ?22, ?23, ?24, ?25,
    ?26, ?27
)
ON CONFLICT(source_id, remote_key) DO UPDATE SET
    title = excluded.title,
    artist = excluded.artist,
    album = excluded.album,
    album_artist = excluded.album_artist,
    track_no = excluded.track_no,
    disc_no = excluded.disc_no,
    year = excluded.year,
    genre = excluded.genre,
    duration_ms = excluded.duration_ms,
    codec = excluded.codec,
    sample_rate = excluded.sample_rate,
    bit_depth = excluded.bit_depth,
    channels = excluded.channels,
    bitrate_kbps = excluded.bitrate_kbps,
    file_size = excluded.file_size,
    etag = excluded.etag,
    mtime = excluded.mtime,
    artwork_hash = excluded.artwork_hash,
    rg_track_gain_db = COALESCE(excluded.rg_track_gain_db, tracks.rg_track_gain_db),
    rg_track_peak = COALESCE(excluded.rg_track_peak, tracks.rg_track_peak),
    rg_album_gain_db = COALESCE(excluded.rg_album_gain_db, tracks.rg_album_gain_db),
    rg_album_peak = COALESCE(excluded.rg_album_peak, tracks.rg_album_peak),
    updated_at = excluded.updated_at
"#;

const UPSERT_TRACK_SCANNED_SQL: &str = r#"
INSERT INTO tracks (
    id, source_id, remote_key, title, artist, album, album_artist,
    track_no, disc_no, year, genre, duration_ms, codec,
    sample_rate, bit_depth, channels, bitrate_kbps,
    file_size, etag, mtime, artwork_hash,
    rg_track_gain_db, rg_track_peak, rg_album_gain_db, rg_album_peak,
    rg_scanned, created_at, updated_at
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
    ?8, ?9, ?10, ?11, ?12, ?13,
    ?14, ?15, ?16, ?17,
    ?18, ?19, ?20, ?21,
    ?22, ?23, ?24, ?25,
    1, ?26, ?27
)
ON CONFLICT(source_id, remote_key) DO UPDATE SET
    title = excluded.title,
    artist = excluded.artist,
    album = excluded.album,
    album_artist = excluded.album_artist,
    track_no = excluded.track_no,
    disc_no = excluded.disc_no,
    year = excluded.year,
    genre = excluded.genre,
    duration_ms = excluded.duration_ms,
    codec = excluded.codec,
    sample_rate = excluded.sample_rate,
    bit_depth = excluded.bit_depth,
    channels = excluded.channels,
    bitrate_kbps = excluded.bitrate_kbps,
    file_size = excluded.file_size,
    etag = excluded.etag,
    mtime = excluded.mtime,
    artwork_hash = excluded.artwork_hash,
    rg_track_gain_db = COALESCE(excluded.rg_track_gain_db, tracks.rg_track_gain_db),
    rg_track_peak = COALESCE(excluded.rg_track_peak, tracks.rg_track_peak),
    rg_album_gain_db = COALESCE(excluded.rg_album_gain_db, tracks.rg_album_gain_db),
    rg_album_peak = COALESCE(excluded.rg_album_peak, tracks.rg_album_peak),
    rg_scanned = 1,
    updated_at = excluded.updated_at
"#;

fn execute_track_upsert(
    stmt: &mut rusqlite::Statement<'_>,
    track: &Track,
) -> rusqlite::Result<usize> {
    stmt.execute(params![
        track.id.0,
        track.source_id.0,
        track.remote_key,
        track.title,
        track.artist,
        track.album,
        track.album_artist,
        track.track_number,
        track.disc_number,
        track.year,
        track.genre,
        track.duration_ms.map(|v| v as i64),
        track.codec,
        track.sample_rate,
        track.bit_depth.map(|v| v as u32),
        track.channels.map(|v| v as u32),
        track.bitrate_kbps,
        track.file_size.map(|v| v as i64),
        track.etag,
        track.mtime,
        track.artwork_hash,
        track.rg_track_gain_db.map(|v| v as f64),
        track.rg_track_peak.map(|v| v as f64),
        track.rg_album_gain_db.map(|v| v as f64),
        track.rg_album_peak.map(|v| v as f64),
        track.created_at.to_rfc3339(),
        track.updated_at.to_rfc3339(),
    ])
}

fn format_dt_sortable(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn row_to_cache_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<CacheEntry> {
    let total_bytes: Option<i64> = row.get(2)?;
    let cached_bytes: i64 = row.get(3)?;
    let is_complete: i64 = row.get(4)?;
    let is_pinned: i64 = row.get(5)?;
    let last_accessed_str: String = row.get(6)?;
    let pinned_at_str: Option<String> = row.get(7)?;
    Ok(CacheEntry {
        track_id: TrackId(row.get(0)?),
        local_path: row.get(1)?,
        total_bytes: total_bytes.map(|v| v.max(0) as u64),
        cached_bytes: cached_bytes.max(0) as u64,
        is_complete: is_complete != 0,
        is_pinned: is_pinned != 0,
        last_accessed_at: parse_dt(&last_accessed_str),
        pinned_at: pinned_at_str.map(|s| parse_dt(&s)),
    })
}

fn row_to_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let duration: Option<i64> = row.get(11)?;
    let bit_depth: Option<u32> = row.get(14)?;
    let channels: Option<u32> = row.get(15)?;
    let file_size: Option<i64> = row.get(17)?;
    let rg_track_gain: Option<f64> = row.get(21)?;
    let rg_track_peak: Option<f64> = row.get(22)?;
    let rg_album_gain: Option<f64> = row.get(23)?;
    let rg_album_peak: Option<f64> = row.get(24)?;
    let created_str: String = row.get(25)?;
    let updated_str: String = row.get(26)?;
    Ok(Track {
        id: TrackId(row.get(0)?),
        source_id: SourceId(row.get(1)?),
        remote_key: row.get(2)?,
        title: row.get(3)?,
        artist: row.get(4)?,
        album: row.get(5)?,
        album_artist: row.get(6)?,
        track_number: row.get(7)?,
        disc_number: row.get(8)?,
        year: row.get(9)?,
        genre: row.get(10)?,
        duration_ms: duration.map(|v| v as u64),
        codec: row.get(12)?,
        sample_rate: row.get(13)?,
        bit_depth: bit_depth.map(|v| v as u8),
        channels: channels.map(|v| v as u8),
        bitrate_kbps: row.get(16)?,
        file_size: file_size.map(|v| v as u64),
        etag: row.get(18)?,
        mtime: row.get(19)?,
        artwork_hash: row.get(20)?,
        rg_track_gain_db: rg_track_gain.map(|v| v as f32),
        rg_track_peak: rg_track_peak.map(|v| v as f32),
        rg_album_gain_db: rg_album_gain.map(|v| v as f32),
        rg_album_peak: rg_album_peak.map(|v| v as f32),
        created_at: parse_dt(&created_str),
        updated_at: parse_dt(&updated_str),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_source_track_fts5_and_artwork_dedup() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let source = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::WebDav,
            name: "Home NAS".into(),
            config_json: r#"{"base_url":"https://nas.local/dav"}"#.into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&source).unwrap();
        assert_eq!(db.list_sources().unwrap().len(), 1);

        let art_hash1 = db.save_artwork(b"fake-png-bytes").unwrap();
        let art_hash2 = db.save_artwork(b"fake-png-bytes").unwrap();
        assert_eq!(art_hash1, art_hash2);
        assert!(db.artwork_path(&art_hash1).exists());

        let track = Track {
            id: TrackId::new(),
            source_id: source.id.clone(),
            remote_key: "/flac/01_echoes.flac".into(),
            title: "Echoes (Hi-Res)".into(),
            artist: Some("Pink Floyd".into()),
            album: Some("Meddle".into()),
            album_artist: Some("Pink Floyd".into()),
            track_number: Some(6),
            disc_number: Some(1),
            year: Some(1971),
            genre: Some("Progressive Rock".into()),
            duration_ms: Some(1_412_000),
            codec: Some("FLAC".into()),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            bitrate_kbps: Some(2850),
            file_size: Some(480_000_000),
            etag: Some("\"etag-1\"".into()),
            mtime: Some(1_700_000_000),
            artwork_hash: Some(art_hash1),
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        db.upsert_track(&track).unwrap();

        let hits = db.search_tracks("Pink Medd", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Echoes (Hi-Res)");
        assert_eq!(hits[0].sample_rate, Some(96_000));
    }

    fn make_test_track(source_id: &SourceId, remote_key: &str, title: &str) -> Track {
        Track {
            id: TrackId::new(),
            source_id: source_id.clone(),
            remote_key: remote_key.into(),
            title: title.into(),
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: Some(180_000),
            codec: Some("FLAC".into()),
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            channels: Some(2),
            bitrate_kbps: None,
            file_size: Some(10_000_000),
            etag: None,
            mtime: None,
            artwork_hash: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn test_playlist_tracks_crud_non_collision_and_count_by_source() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src1 = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Local 1".into(),
            config_json: r#"{"root_path":"/music"}"#.into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        let src2 = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::WebDav,
            name: "NAS".into(),
            config_json: r#"{"base_url":"https://nas.local/dav"}"#.into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src1).unwrap();
        db.upsert_source(&src2).unwrap();

        let t1 = make_test_track(&src1.id, "/01.flac", "Track One");
        let t2 = make_test_track(&src1.id, "/02.flac", "Track Two");
        let t3 = make_test_track(&src1.id, "/03.flac", "Track Three");
        let t4 = make_test_track(&src2.id, "/04.flac", "Track Four");
        db.upsert_track(&t1).unwrap();
        db.upsert_track(&t2).unwrap();
        db.upsert_track(&t3).unwrap();
        db.upsert_track(&t4).unwrap();

        assert_eq!(db.count_tracks_by_source(&src1.id).unwrap(), 3);
        assert_eq!(db.count_tracks_by_source(&src2.id).unwrap(), 1);
        assert_eq!(db.count_tracks_by_source(&SourceId::new()).unwrap(), 0);

        let playlist = Playlist {
            id: PlaylistId::new(),
            name: "Favorites".into(),
            description: Some("Lossless favorites".into()),
            source_id: None,
            external_id: None,
            artwork_hash: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        db.upsert_playlist(&playlist).unwrap();
        assert_eq!(db.list_playlists().unwrap().len(), 1);

        // Add 3 tracks -> positions 0, 1, 2
        db.add_track_to_playlist(&playlist.id, &t1.id).unwrap();
        db.add_track_to_playlist(&playlist.id, &t2.id).unwrap();
        db.add_track_to_playlist(&playlist.id, &t3.id).unwrap();

        // Remove middle track (position 1) -> compacts remaining tracks to positions 0, 1
        db.remove_track_from_playlist(&playlist.id, 1).unwrap();

        // Adding another track appends cleanly at compacted position 2
        db.add_track_to_playlist(&playlist.id, &t4.id).unwrap();
        let listed = db.list_playlist_tracks(&playlist.id).unwrap();
        let titles: Vec<&str> = listed.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, vec!["Track One", "Track Three", "Track Four"]);

        // Removing index 0 twice shifts subsequent tracks down to 0, 1, ... each time
        db.remove_track_from_playlist(&playlist.id, 0).unwrap();
        let after_first_pop = db.list_playlist_tracks(&playlist.id).unwrap();
        let after_first_titles: Vec<&str> =
            after_first_pop.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(after_first_titles, vec!["Track Three", "Track Four"]);

        db.remove_track_from_playlist(&playlist.id, 0).unwrap();
        let after_second_pop = db.list_playlist_tracks(&playlist.id).unwrap();
        let after_second_titles: Vec<&str> =
            after_second_pop.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(after_second_titles, vec!["Track Four"]);

        // replace_playlist_tracks replaces all tracks atomically at 0..len
        db.replace_playlist_tracks(&playlist.id, &[t4.id.clone(), t1.id.clone()])
            .unwrap();
        let replaced = db.list_playlist_tracks(&playlist.id).unwrap();
        let replaced_titles: Vec<&str> = replaced.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(replaced_titles, vec!["Track Four", "Track One"]);

        // delete_playlist cascades cleanly
        db.delete_playlist(&playlist.id).unwrap();
        assert!(db.list_playlists().unwrap().is_empty());
        assert!(db.list_playlist_tracks(&playlist.id).unwrap().is_empty());
    }

    #[test]
    fn test_upsert_tracks_batch() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        assert_eq!(db.upsert_tracks_batch(&[]).unwrap(), 0);

        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Batch Source".into(),
            config_json: r#"{"root_path":"/music"}"#.into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src).unwrap();

        let t1 = make_test_track(&src.id, "/batch/01.flac", "Batch Alpha");
        let t2 = make_test_track(&src.id, "/batch/02.flac", "Batch Beta");
        let t3 = make_test_track(&src.id, "/batch/03.flac", "Batch Gamma");

        let count = db
            .upsert_tracks_batch(&[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(db.count_tracks_by_source(&src.id).unwrap(), 3);

        // Re-upsert with updated title on conflict (source_id, remote_key)
        let mut t2_updated = make_test_track(&src.id, "/batch/02.flac", "Batch Beta Remastered");
        t2_updated.id = TrackId::new();
        let updated_count = db.upsert_tracks_batch(&[t2_updated]).unwrap();
        assert_eq!(updated_count, 1);
        assert_eq!(db.count_tracks_by_source(&src.id).unwrap(), 3);

        let hits = db.search_tracks("Remastered", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Batch Beta Remastered");
        assert_eq!(hits[0].id, t2.id);
    }

    fn table_columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn table_exists(conn: &Connection, table: &str) -> bool {
        let found: Option<String> = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        found.is_some()
    }

    #[test]
    fn test_phase2_legacy_db_idempotent_migration() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("legacy_phase2.db");
        let art_dir = dir.path().join("artwork");

        // Create a Phase 2 schema database with existing data (no Phase 3 columns/tables)
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                r#"
                PRAGMA foreign_keys = ON;
                CREATE TABLE sources (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    config_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    last_synced_at TEXT
                );
                CREATE TABLE tracks (
                    id TEXT PRIMARY KEY,
                    source_id TEXT NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
                    remote_key TEXT NOT NULL,
                    title TEXT NOT NULL,
                    artist TEXT,
                    album TEXT,
                    album_artist TEXT,
                    track_no INTEGER,
                    disc_no INTEGER,
                    year INTEGER,
                    genre TEXT,
                    duration_ms INTEGER,
                    codec TEXT,
                    sample_rate INTEGER,
                    bit_depth INTEGER,
                    channels INTEGER,
                    bitrate_kbps INTEGER,
                    file_size INTEGER,
                    etag TEXT,
                    mtime INTEGER,
                    artwork_hash TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    UNIQUE(source_id, remote_key)
                );
                CREATE TABLE playlists (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    description TEXT,
                    source_id TEXT REFERENCES sources(id) ON DELETE SET NULL,
                    external_id TEXT,
                    artwork_hash TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE playlist_tracks (
                    playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                    position INTEGER NOT NULL,
                    added_at TEXT NOT NULL,
                    PRIMARY KEY (playlist_id, position)
                );
                CREATE TABLE cache_entries (
                    track_id TEXT PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                    local_path TEXT NOT NULL,
                    total_bytes INTEGER,
                    cached_bytes INTEGER NOT NULL DEFAULT 0,
                    is_complete INTEGER NOT NULL DEFAULT 0,
                    last_accessed_at TEXT NOT NULL
                );
                CREATE VIRTUAL TABLE tracks_fts USING fts5(
                    track_id UNINDEXED, title, artist, album, genre
                );
                INSERT INTO sources VALUES ('s1', 'local', 'Old Local', '{"root_path":"/m"}', '2025-01-01T00:00:00Z', NULL);
                INSERT INTO tracks VALUES (
                    't1', 's1', '/old.flac', 'Old Song', 'Old Artist', 'Old Album', NULL,
                    1, 1, 2020, 'Jazz', 200000, 'FLAC', 96000, 24, 2, 2400, 1024, NULL, NULL, NULL,
                    '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z'
                );
                INSERT INTO tracks_fts VALUES ('t1', 'Old Song', 'Old Artist', 'Old Album', 'Jazz');
                INSERT INTO playlists VALUES ('p1', 'Old Playlist', NULL, NULL, NULL, NULL, '2025-01-01T00:00:00Z', '2025-01-01T00:00:00Z');
                INSERT INTO playlist_tracks VALUES ('p1', 't1', 0, '2025-01-01T00:00:00Z');
                INSERT INTO cache_entries VALUES ('t1', '/tmp/t1.cache', 1024, 1024, 1, '2025-01-01T00:00:00Z');
                "#,
            )
            .unwrap();
        }

        // First open triggers lossless incremental upgrade
        {
            let db = LibraryDb::open(&db_path, &art_dir).unwrap();
            let sources = db.list_sources().unwrap();
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0].name, "Old Local");

            let track = db.get_track(&TrackId("t1".into())).unwrap().unwrap();
            assert_eq!(track.title, "Old Song");
            assert_eq!(track.rg_track_gain_db, None);
            assert_eq!(track.rg_album_peak, None);

            let pls = db.list_playlist_tracks(&PlaylistId("p1".into())).unwrap();
            assert_eq!(pls.len(), 1);

            let conn = db.conn.lock();
            let track_cols = table_columns(&conn, "tracks");
            for col in [
                "rg_track_gain_db",
                "rg_track_peak",
                "rg_album_gain_db",
                "rg_album_peak",
                "is_favorite",
                "play_count",
                "last_played_at",
            ] {
                assert!(
                    track_cols.iter().any(|c| c == col),
                    "missing tracks.{col} after migration"
                );
            }
            let cache_cols = table_columns(&conn, "cache_entries");
            assert!(cache_cols.iter().any(|c| c == "is_pinned"));
            assert!(cache_cols.iter().any(|c| c == "pinned_at"));

            for tbl in [
                "app_settings",
                "playback_session",
                "playback_queue_items",
                "play_history",
                "track_lyrics",
            ] {
                assert!(table_exists(&conn, tbl), "missing table {tbl}");
            }
        }

        // Re-opening must be strictly idempotent
        let db2 = LibraryDb::open(&db_path, &art_dir).unwrap();
        assert_eq!(db2.list_tracks(10, 0).unwrap().len(), 1);
        assert_eq!(db2.list_playlists().unwrap().len(), 1);
    }

    #[test]
    fn test_app_settings_and_playback_session_context_roundtrip() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        // app_settings CRUD
        assert!(db.get_setting("dsp.speed").unwrap().is_none());
        db.set_setting("dsp.speed", "1.25").unwrap();
        assert_eq!(
            db.get_setting("dsp.speed").unwrap().as_deref(),
            Some("1.25")
        );
        db.set_setting("dsp.speed", "1.5").unwrap();
        assert_eq!(db.get_setting("dsp.speed").unwrap().as_deref(), Some("1.5"));
        db.delete_setting("dsp.speed").unwrap();
        assert!(db.get_setting("dsp.speed").unwrap().is_none());

        // Seed tracks
        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Session Src".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src).unwrap();
        let mut t1 = make_test_track(&src.id, "/01.flac", "One");
        t1.rg_track_gain_db = Some(-3.5);
        t1.rg_track_peak = Some(0.92);
        let t2 = make_test_track(&src.id, "/02.flac", "Two");
        let t3 = make_test_track(&src.id, "/03.flac", "Three");
        db.upsert_tracks_batch(&[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();

        // COALESCE preserves existing ReplayGain if re-upsert passes None
        let mut t1_no_rg = t1.clone();
        t1_no_rg.rg_track_gain_db = None;
        t1_no_rg.rg_track_peak = None;
        db.upsert_track(&t1_no_rg).unwrap();
        let fetched_t1 = db.get_track(&t1.id).unwrap().unwrap();
        assert_eq!(fetched_t1.rg_track_gain_db, Some(-3.5));
        assert_eq!(fetched_t1.rg_track_peak, Some(0.92));

        // Save queue (including a nonexistent track ID which should be skipped cleanly)
        db.save_playback_queue(&[
            t2.id.clone(),
            TrackId("missing".into()),
            t1.id.clone(),
            t3.id.clone(),
        ])
        .unwrap();
        let loaded_q = db.load_playback_queue().unwrap();
        assert_eq!(
            loaded_q
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Two", "One", "Three"]
        );

        // Save and reload playback_session with context
        let session = StoredPlaybackSession {
            current_track_id: Some(t1.id.clone()),
            current_index: Some(1),
            position_ms: 87_500,
            shuffle: true,
            repeat_mode: "all".into(),
            speed: 1.5,
            context_type: Some("playlist".into()),
            context_id: Some("pl-42".into()),
            context_label: Some("Late Night Hi-Res".into()),
            updated_at: Utc::now(),
        };
        db.save_playback_session(&session).unwrap();
        let loaded = db.load_playback_session().unwrap().unwrap();
        assert_eq!(loaded.current_track_id, Some(t1.id.clone()));
        assert_eq!(loaded.current_index, Some(1));
        assert_eq!(loaded.position_ms, 87_500);
        assert!(loaded.shuffle);
        assert_eq!(loaded.repeat_mode, "all");
        assert!((loaded.speed - 1.5).abs() < 1e-6);
        assert_eq!(loaded.context_type.as_deref(), Some("playlist"));
        assert_eq!(loaded.context_id.as_deref(), Some("pl-42"));
        assert_eq!(loaded.context_label.as_deref(), Some("Late Night Hi-Res"));

        // Deleting source cascades playback_queue_items
        db.delete_source(&src.id).unwrap();
        assert!(db.load_playback_queue().unwrap().is_empty());
    }

    #[test]
    fn test_save_playback_state_atomic_and_update_playback_position() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Atomic Src".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src).unwrap();
        let t1 = make_test_track(&src.id, "/a.flac", "Alpha");
        let t2 = make_test_track(&src.id, "/b.flac", "Beta");
        db.upsert_tracks_batch(&[t1.clone(), t2.clone()]).unwrap();

        // update_playback_position returns false before any session row exists
        assert!(!db.update_playback_position(1234, Some(1.25)).unwrap());

        let session = StoredPlaybackSession {
            current_track_id: Some(t2.id.clone()),
            current_index: Some(1),
            position_ms: 10_000,
            shuffle: false,
            repeat_mode: "all".into(),
            speed: 1.0,
            context_type: Some("album".into()),
            context_id: Some("alb-1".into()),
            context_label: Some("Album One".into()),
            updated_at: Utc::now(),
        };
        db.save_playback_state_atomic(&[t1.id.clone(), t2.id.clone()], &session)
            .unwrap();

        assert!(db.update_playback_position(55_000, Some(1.75)).unwrap());
        let loaded = db.load_playback_session().unwrap().unwrap();
        assert_eq!(loaded.position_ms, 55_000);
        assert!((loaded.speed - 1.75).abs() < 1e-6);
        assert_eq!(loaded.current_track_id, Some(t2.id.clone()));
        assert_eq!(loaded.current_index, Some(1));
        assert_eq!(loaded.context_id.as_deref(), Some("alb-1"));

        let q = db.load_playback_queue().unwrap();
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].id, t1.id);
        assert_eq!(q[1].id, t2.id);
    }

    #[test]
    fn test_cache_entries_crud_lru_pinning_and_usage_summary() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::WebDav,
            name: "Cache NAS".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src).unwrap();

        let t1 = make_test_track(&src.id, "/01.flac", "Track 1");
        let t2 = make_test_track(&src.id, "/02.flac", "Track 2");
        let t3 = make_test_track(&src.id, "/03.flac", "Track 3");
        db.upsert_tracks_batch(&[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();

        let base_time = Utc::now() - chrono::Duration::seconds(300);

        let e1 = CacheEntry {
            track_id: t1.id.clone(),
            local_path: "/cache/t1.cache".into(),
            total_bytes: Some(1000),
            cached_bytes: 1000,
            is_complete: true,
            is_pinned: false,
            last_accessed_at: base_time,
            pinned_at: None,
        };
        let e2 = CacheEntry {
            track_id: t2.id.clone(),
            local_path: "/cache/t2.cache".into(),
            total_bytes: Some(2000),
            cached_bytes: 2000,
            is_complete: true,
            is_pinned: true,
            last_accessed_at: base_time + chrono::Duration::seconds(10),
            pinned_at: Some(base_time + chrono::Duration::seconds(10)),
        };
        let e3 = CacheEntry {
            track_id: t3.id.clone(),
            local_path: "/cache/t3.cache".into(),
            total_bytes: Some(3000),
            cached_bytes: 1500,
            is_complete: false,
            is_pinned: false,
            last_accessed_at: base_time + chrono::Duration::seconds(20),
            pinned_at: None,
        };

        db.upsert_cache_entry(&e1).unwrap();
        db.upsert_cache_entry(&e2).unwrap();
        db.upsert_cache_entry(&e3).unwrap();

        let got_e2 = db.get_cache_entry(&t2.id).unwrap().unwrap();
        assert!(got_e2.is_pinned);
        assert!(got_e2.pinned_at.is_some());
        assert_eq!(got_e2.cached_bytes, 2000);

        let summary = db.get_cache_usage_summary().unwrap();
        assert_eq!(summary.unpinned_bytes, 2500);
        assert_eq!(summary.pinned_bytes, 2000);
        assert_eq!(summary.total_bytes, 4500);
        assert_eq!(summary.unpinned_track_count, 2);
        assert_eq!(summary.pinned_track_count, 1);

        assert_eq!(db.list_pinned_track_ids().unwrap(), vec![t2.id.clone()]);

        // LRU order must exclude pinned entries and return oldest unpinned first (t1 then t3)
        let lru = db.list_unpinned_cache_entries_lru().unwrap();
        let lru_ids: Vec<TrackId> = lru.iter().map(|e| e.track_id.clone()).collect();
        assert_eq!(lru_ids, vec![t1.id.clone(), t3.id.clone()]);

        // Touching t1 makes it newest, so LRU order flips to [t3, t1]
        assert!(db.touch_cache_entry(&t1.id).unwrap());
        let lru_after_touch = db.list_unpinned_cache_entries_lru().unwrap();
        let lru_ids_after: Vec<TrackId> =
            lru_after_touch.iter().map(|e| e.track_id.clone()).collect();
        assert_eq!(lru_ids_after, vec![t3.id.clone(), t1.id.clone()]);

        // Unpin t2 and pin t3
        assert!(db.set_cache_pinned(&t2.id, false).unwrap());
        assert!(db.set_cache_pinned(&t3.id, true).unwrap());
        assert_eq!(db.list_pinned_track_ids().unwrap(), vec![t3.id.clone()]);
        let t2_after = db.get_cache_entry(&t2.id).unwrap().unwrap();
        assert!(!t2_after.is_pinned);
        assert!(t2_after.pinned_at.is_none());

        // Delete entry
        assert!(db.delete_cache_entry(&t1.id).unwrap());
        assert!(!db.delete_cache_entry(&t1.id).unwrap());
        assert!(db.get_cache_entry(&t1.id).unwrap().is_none());

        let final_summary = db.get_cache_usage_summary().unwrap();
        assert_eq!(final_summary.unpinned_bytes, 2000);
        assert_eq!(final_summary.pinned_bytes, 1500);
        assert_eq!(final_summary.total_bytes, 3500);
        assert_eq!(final_summary.unpinned_track_count, 1);
        assert_eq!(final_summary.pinned_track_count, 1);
    }

    #[test]
    fn test_add_tracks_to_playlist_atomic_dedup() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Playlist Src".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src).unwrap();

        let t1 = make_test_track(&src.id, "/01.flac", "One");
        let t2 = make_test_track(&src.id, "/02.flac", "Two");
        let t3 = make_test_track(&src.id, "/03.flac", "Three");
        db.upsert_tracks_batch(&[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();

        let now = Utc::now();
        let pl = Playlist {
            id: PlaylistId::new(),
            name: "Batch Mix".into(),
            description: None,
            source_id: None,
            external_id: None,
            artwork_hash: None,
            created_at: now,
            updated_at: now,
        };
        db.upsert_playlist(&pl).unwrap();

        // Empty batch is a no-op
        assert_eq!(db.add_tracks_to_playlist(&pl.id, &[]).unwrap(), 0);

        // Seed t1 first
        db.add_track_to_playlist(&pl.id, &t1.id).unwrap();

        // Batch includes already-existing t1, duplicate t2, and new t3
        let inserted = db
            .add_tracks_to_playlist(
                &pl.id,
                &[t1.id.clone(), t2.id.clone(), t2.id.clone(), t3.id.clone()],
            )
            .unwrap();
        assert_eq!(inserted, 2);

        let listed = db.list_playlist_tracks(&pl.id).unwrap();
        let listed_ids: Vec<TrackId> = listed.into_iter().map(|t| t.id).collect();
        assert_eq!(
            listed_ids,
            vec![t1.id.clone(), t2.id.clone(), t3.id.clone()]
        );

        // Re-adding all existing tracks inserts 0
        let inserted_again = db
            .add_tracks_to_playlist(&pl.id, &[t1.id, t2.id, t3.id])
            .unwrap();
        assert_eq!(inserted_again, 0);
    }

    #[test]
    fn test_playlist_update_batch_remove_and_deterministic_pagination() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::Local,
            name: "Edit Src".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        db.upsert_source(&src).unwrap();

        // Create 5 tracks (including two sharing the exact same title) to test deterministic pagination.
        let t1 = make_test_track(&src.id, "/01.flac", "Same Title");
        let t2 = make_test_track(&src.id, "/02.flac", "Same Title");
        let t3 = make_test_track(&src.id, "/03.flac", "Gamma");
        let t4 = make_test_track(&src.id, "/04.flac", "Delta");
        let t5 = make_test_track(&src.id, "/05.flac", "Epsilon");
        db.upsert_tracks_batch(&[t1.clone(), t2.clone(), t3.clone(), t4.clone(), t5.clone()])
            .unwrap();

        let p1 = db.list_tracks(2, 0).unwrap();
        let p2 = db.list_tracks(2, 2).unwrap();
        let p3 = db.list_tracks(2, 4).unwrap();
        assert_eq!(p1.len(), 2);
        assert_eq!(p2.len(), 2);
        assert_eq!(p3.len(), 1);
        let paginated_ids: HashSet<TrackId> =
            p1.into_iter().chain(p2).chain(p3).map(|t| t.id).collect();
        assert_eq!(paginated_ids.len(), 5);

        // Playlist rename & description update
        let now = Utc::now();
        let pl = Playlist {
            id: PlaylistId::new(),
            name: "Original".into(),
            description: Some("Old desc".into()),
            source_id: None,
            external_id: None,
            artwork_hash: None,
            created_at: now,
            updated_at: now,
        };
        db.upsert_playlist(&pl).unwrap();

        let updated = db
            .update_playlist(&pl.id, "Renamed Mix", Some("New desc"))
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "Renamed Mix");
        assert_eq!(updated.description.as_deref(), Some("New desc"));
        assert!(db
            .update_playlist(&PlaylistId::new(), "Ghost", None)
            .unwrap()
            .is_none());

        // Batch add 4 tracks, reorder, then batch remove indices 0 and 2
        db.add_tracks_to_playlist(
            &pl.id,
            &[t1.id.clone(), t2.id.clone(), t3.id.clone(), t4.id.clone()],
        )
        .unwrap();
        db.replace_playlist_tracks(
            &pl.id,
            &[t4.id.clone(), t3.id.clone(), t2.id.clone(), t1.id.clone()],
        )
        .unwrap();
        let removed = db.remove_tracks_from_playlist(&pl.id, &[0, 2, 99]).unwrap();
        assert_eq!(removed, 2);

        let remaining: Vec<TrackId> = db
            .list_playlist_tracks(&pl.id)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(remaining, vec![t3.id, t1.id]);
    }

    #[test]
    fn test_load_source_scan_states_scanned_batch_upsert_and_fts_trigger() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src_a = SourceId::new();
        let src_b = SourceId::new();
        for (id, name) in [(&src_a, "Cloud A"), (&src_b, "Cloud B")] {
            db.upsert_source(&SourceRecord {
                id: id.clone(),
                kind: SourceKind::GoogleDrive,
                name: name.into(),
                config_json: "{}".into(),
                created_at: Utc::now(),
                last_synced_at: None,
            })
            .unwrap();
        }

        let mut t1 = make_test_track(&src_a, "/Album1/01.flac", "Starlight");
        t1.file_size = Some(1000);
        t1.etag = Some("etag-1".into());
        let mut t2 = make_test_track(&src_a, "/Album1/02.flac", "Moonbeam");
        t2.file_size = Some(2000);
        t2.etag = Some("etag-2".into());
        let t_other = make_test_track(&src_b, "/Other/01.flac", "OtherSource");

        // Batch upsert with rg_scanned=1 atomically
        assert_eq!(
            db.upsert_tracks_batch_scanned(&[t1.clone(), t2.clone()])
                .unwrap(),
            2
        );
        db.upsert_track(&t_other).unwrap();

        // Bulk load returns only src_a tracks with rg_scanned=true
        let states = db.load_source_scan_states(&src_a).unwrap();
        assert_eq!(states.len(), 2);
        assert!(states["/Album1/01.flac"].rg_scanned);
        assert_eq!(states["/Album1/01.flac"].file_size, Some(1000));
        assert!(states["/Album1/02.flac"].rg_scanned);
        assert!(!states.contains_key("/Other/01.flac"));

        // Non-FTS batch updates preserve FTS5 search integrity
        assert_eq!(
            db.update_track_artworks_batch(&[(t1.id.clone(), "hash-abc".into())])
                .unwrap(),
            1
        );
        assert_eq!(
            db.mark_tracks_rg_scanned_batch(&[(
                t_other.id.clone(),
                Some(-4.5),
                Some(0.95),
                None,
                None
            )])
            .unwrap(),
            1
        );
        let states_after = db.load_source_scan_states(&src_a).unwrap();
        assert_eq!(
            states_after["/Album1/01.flac"].artwork_hash.as_deref(),
            Some("hash-abc")
        );
        let other_state = db
            .find_track_scan_state(&src_b, "/Other/01.flac")
            .unwrap()
            .unwrap();
        assert!(other_state.rg_scanned);

        assert_eq!(db.search_tracks("Starlight", 10).unwrap().len(), 1);
        assert_eq!(db.search_tracks("OtherSource", 10).unwrap().len(), 1);
    }

    #[test]
    fn test_source_sync_cursor_and_track_rename_and_delete_by_remote_key() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: src.clone(),
            kind: SourceKind::GoogleDrive,
            name: "GDrive".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        assert_eq!(db.get_source_sync_cursor(&src).unwrap(), None);
        db.set_source_sync_cursor(&src, Some("page-tok-42"))
            .unwrap();
        assert_eq!(
            db.get_source_sync_cursor(&src).unwrap().as_deref(),
            Some("page-tok-42")
        );

        let t1 = make_test_track(&src, "/OldAlbum/01.flac", "Echoes");
        let t2 = make_test_track(&src, "/OldAlbum/02.flac", "Time");
        let t3 = make_test_track(&src, "/Keep/03.flac", "Money");
        db.upsert_tracks_batch_scanned(&[t1.clone(), t2.clone(), t3.clone()])
            .unwrap();

        let pl = Playlist {
            id: PlaylistId::new(),
            name: "Favs".into(),
            description: None,
            source_id: None,
            external_id: None,
            artwork_hash: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        db.upsert_playlist(&pl).unwrap();
        db.add_track_to_playlist(&pl.id, &t1.id).unwrap();

        // Rename t1 in place -> TrackId & playlist association must survive
        let renamed = db
            .rename_track_remote_keys(
                &src,
                &[("/OldAlbum/01.flac".into(), "/NewAlbum/01.flac".into())],
            )
            .unwrap();
        assert_eq!(renamed, 1);
        let t1_after = db.get_track(&t1.id).unwrap().unwrap();
        assert_eq!(t1_after.remote_key, "/NewAlbum/01.flac");
        let pl_tracks = db.list_playlist_tracks(&pl.id).unwrap();
        assert_eq!(pl_tracks.len(), 1);
        assert_eq!(pl_tracks[0].id, t1.id);

        // Delete t2 by remote_key -> removed from tracks & FTS5, others intact
        let deleted = db
            .delete_tracks_by_remote_keys(&src, &["/OldAlbum/02.flac".into()])
            .unwrap();
        assert_eq!(deleted, 1);
        assert!(db.get_track(&t2.id).unwrap().is_none());
        assert!(db.search_tracks("Time", 10).unwrap().is_empty());
        assert_eq!(db.list_tracks(10, 0).unwrap().len(), 2);
    }

    #[test]
    fn test_negative_cache_and_pending_rg_scan_queries() {
        let dir = tempdir().unwrap();
        let db = LibraryDb::open_in_memory(dir.path()).unwrap();

        let src = SourceId::new();
        db.upsert_source(&SourceRecord {
            id: src.clone(),
            kind: SourceKind::GoogleDrive,
            name: "GDrive".into(),
            config_json: "{}".into(),
            created_at: Utc::now(),
            last_synced_at: None,
        })
        .unwrap();

        let neg = ScanNegativeEntry {
            remote_key: "/Bad/Cover.jpg".into(),
            kind: "sidecar_art".into(),
            file_size: Some(128),
            etag: Some("etag-bad".into()),
            mtime: Some(1_700_000_000),
            reason: Some("invalid signature".into()),
        };
        assert_eq!(
            db.upsert_negative_cache_batch(&src, std::slice::from_ref(&neg))
                .unwrap(),
            1
        );

        let loaded = db.load_source_negative_cache(&src).unwrap();
        let cached = &loaded[&("/Bad/Cover.jpg".to_string(), "sidecar_art".to_string())];
        assert!(cached.matches(Some(128), Some("etag-bad"), Some(1_700_000_000)));
        assert!(!cached.matches(Some(256), Some("etag-good"), Some(1_700_000_001)));

        assert_eq!(
            db.delete_negative_cache_batch(
                &src,
                &[("/Bad/Cover.jpg".into(), "sidecar_art".into())]
            )
            .unwrap(),
            1
        );
        assert!(db.load_source_negative_cache(&src).unwrap().is_empty());

        // Legacy track with rg_scanned=0 vs freshly scanned track with rg_scanned=1
        let t_legacy = make_test_track(&src, "/Legacy.flac", "Legacy");
        let t_fresh = make_test_track(&src, "/Fresh.flac", "Fresh");
        db.upsert_track(&t_legacy).unwrap();
        db.upsert_tracks_batch_scanned(&[t_fresh]).unwrap();

        let pending = db.list_tracks_pending_rg_scan(&src, 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, t_legacy.id);
        assert_eq!(pending[0].remote_key, "/Legacy.flac");
    }
}
