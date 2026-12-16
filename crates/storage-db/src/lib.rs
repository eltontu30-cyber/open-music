//! Embedded SQLite storage layer with FTS5 full-text search and BLAKE3 artwork deduplication.

use chrono::{DateTime, Utc};
use core_model::{Playlist, PlaylistId, SourceId, SourceKind, SourceRecord, Track, TrackId};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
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
            CREATE INDEX IF NOT EXISTS idx_tracks_library_order ON tracks(
                COALESCE(album_artist, artist, ''),
                COALESCE(album, ''),
                COALESCE(disc_no, 0),
                COALESCE(track_no, 0),
                title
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

            CREATE TRIGGER IF NOT EXISTS tracks_au AFTER UPDATE ON tracks BEGIN
                DELETE FROM tracks_fts WHERE track_id = old.id;
                INSERT INTO tracks_fts(track_id, title, artist, album, genre)
                VALUES (new.id, new.title, COALESCE(new.artist, ''), COALESCE(new.album, ''), COALESCE(new.genre, ''));
            END;
            "#,
        )?;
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

    // ========================================================================
    // Tracks CRUD & FTS5 Search
    // ========================================================================

    pub fn find_track_fingerprint(
        &self,
        source_id: &SourceId,
        remote_key: &str,
    ) -> Result<Option<TrackFingerprint>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, file_size, etag, mtime FROM tracks WHERE source_id = ?1 AND remote_key = ?2",
            params![source_id.0, remote_key],
            |row| {
                let id: String = row.get(0)?;
                let size: Option<i64> = row.get(1)?;
                let etag: Option<String> = row.get(2)?;
                let mtime: Option<i64> = row.get(3)?;
                Ok((TrackId(id), size.map(|v| v as u64), etag, mtime))
            },
        )
        .optional()
        .map_err(StorageError::from)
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

    pub fn get_track(&self, id: &TrackId) -> Result<Option<Track>, StorageError> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, source_id, remote_key, title, artist, album, album_artist,
                    track_no, disc_no, year, genre, duration_ms, codec,
                    sample_rate, bit_depth, channels, bitrate_kbps,
                    file_size, etag, mtime, artwork_hash, created_at, updated_at
             FROM tracks WHERE id = ?1",
            params![id.0],
            row_to_track,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn list_tracks(&self, limit: u32, offset: u32) -> Result<Vec<Track>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, source_id, remote_key, title, artist, album, album_artist,
                    track_no, disc_no, year, genre, duration_ms, codec,
                    sample_rate, bit_depth, channels, bitrate_kbps,
                    file_size, etag, mtime, artwork_hash, created_at, updated_at
             FROM tracks
             ORDER BY COALESCE(album_artist, artist, ''), COALESCE(album, ''), COALESCE(disc_no, 0), COALESCE(track_no, 0), title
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
                    t.file_size, t.etag, t.mtime, t.artwork_hash, t.created_at, t.updated_at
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

    pub fn list_playlist_tracks(
        &self,
        playlist_id: &PlaylistId,
    ) -> Result<Vec<Track>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT t.id, t.source_id, t.remote_key, t.title, t.artist, t.album, t.album_artist,
                    t.track_no, t.disc_no, t.year, t.genre, t.duration_ms, t.codec,
                    t.sample_rate, t.bit_depth, t.channels, t.bitrate_kbps,
                    t.file_size, t.etag, t.mtime, t.artwork_hash, t.created_at, t.updated_at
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
}

const UPSERT_TRACK_SQL: &str = r#"
INSERT INTO tracks (
    id, source_id, remote_key, title, artist, album, album_artist,
    track_no, disc_no, year, genre, duration_ms, codec,
    sample_rate, bit_depth, channels, bitrate_kbps,
    file_size, etag, mtime, artwork_hash, created_at, updated_at
) VALUES (
    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
    ?8, ?9, ?10, ?11, ?12, ?13,
    ?14, ?15, ?16, ?17,
    ?18, ?19, ?20, ?21, ?22, ?23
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
        track.created_at.to_rfc3339(),
        track.updated_at.to_rfc3339(),
    ])
}

fn parse_dt(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn row_to_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
    let duration: Option<i64> = row.get(11)?;
    let bit_depth: Option<u32> = row.get(14)?;
    let channels: Option<u32> = row.get(15)?;
    let file_size: Option<i64> = row.get(17)?;
    let created_str: String = row.get(21)?;
    let updated_str: String = row.get(22)?;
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
}
