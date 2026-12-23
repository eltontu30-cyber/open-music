//! Phase 3B configuration & playlist backup/restore (local JSON and WebDAV).
//!
//! Ownership: Worker 2 (`crates/ffi-bridge/src/backup.rs`).
//! Security invariant: NEVER export plaintext OAuth tokens, WebDAV passwords, or S3 secrets.

use crate::cache_ops::SETTING_CACHE_QUOTA_BYTES;
use crate::network_policy::SETTING_STREAMING_POLICY;
use crate::{
    AppError, OpenMusicApp, SETTING_ACTIVE_PRESET, SETTING_CUSTOM_PRESETS, SETTING_DSP_OPTIONS,
    SETTING_EQ_CONFIG, SETTING_RG_CONFIG, SETTING_SPEED, SETTING_SPEED_PER_TRACK,
};
use chrono::{DateTime, Utc};
use core_model::{Playlist, PlaylistId, SourceId, SourceKind, SourceRecord, Track, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use source_webdav::{WebDavConfig, WebDavSource};
use std::collections::BTreeMap;
use url::Url;

pub const BACKUP_SCHEMA_VERSION: u32 = 1;

/// Non-sensitive `app_settings` keys included in backup exports.
pub const EXPORTABLE_SETTING_KEYS: &[&str] = &[
    SETTING_RG_CONFIG,
    SETTING_EQ_CONFIG,
    SETTING_SPEED,
    SETTING_SPEED_PER_TRACK,
    SETTING_DSP_OPTIONS,
    SETTING_ACTIVE_PRESET,
    SETTING_CUSTOM_PRESETS,
    SETTING_STREAMING_POLICY,
    SETTING_CACHE_QUOTA_BYTES,
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupImportSummary {
    pub settings_restored: u32,
    pub playlists_restored: u32,
    pub sources_restored: u32,
    pub skipped_sensitive_fields: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppBackupPayload {
    pub version: u32,
    pub exported_at: DateTime<Utc>,
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    #[serde(default)]
    pub playlists: Vec<BackupPlaylist>,
    #[serde(default)]
    pub sources: Vec<BackupSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPlaylist {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub tracks: Vec<BackupPlaylistTrackRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPlaylistTrackRef {
    pub track_id: String,
    pub source_id: String,
    pub remote_key: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupSource {
    pub id: String,
    pub kind: SourceKind,
    pub name: String,
    pub config: Value,
}

/// Returns `true` if a JSON key or setting key name looks like a credential, token,
/// password, or vault secret that MUST NEVER be exported or imported in plaintext.
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const SENSITIVE_FRAGMENTS: &[&str] = &[
        "password",
        "passwd",
        "pwd",
        "secret",
        "access_key_id",
        "access_key",
        "token",
        "vault",
        "private_key",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "session_key",
        "credential",
    ];
    SENSITIVE_FRAGMENTS.iter().any(|frag| lower.contains(frag))
}

/// Recursively strip all sensitive fields (and embedded URL passwords) from a JSON value.
/// Returns `(sanitized_value, stripped_field_count)`.
pub fn sanitize_json_value(value: &Value) -> (Value, u32) {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            let mut stripped = 0u32;
            for (k, v) in map {
                if is_sensitive_key(k) {
                    stripped = stripped.saturating_add(1);
                    continue;
                }
                if let Value::String(s) = v {
                    if is_url_like_key(k) {
                        let (clean_url, had_password) = strip_url_password(s);
                        if had_password {
                            stripped = stripped.saturating_add(1);
                        }
                        out.insert(k.clone(), Value::String(clean_url));
                        continue;
                    }
                }
                let (clean_v, child_stripped) = sanitize_json_value(v);
                stripped = stripped.saturating_add(child_stripped);
                out.insert(k.clone(), clean_v);
            }
            (Value::Object(out), stripped)
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            let mut stripped = 0u32;
            for item in arr {
                let (clean_item, child_stripped) = sanitize_json_value(item);
                stripped = stripped.saturating_add(child_stripped);
                out.push(clean_item);
            }
            (Value::Array(out), stripped)
        }
        other => (other.clone(), 0),
    }
}

fn is_url_like_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("url") || lower.contains("endpoint")
}

fn strip_url_password(raw: &str) -> (String, bool) {
    if let Ok(mut parsed) = Url::parse(raw) {
        if parsed.password().is_some() {
            let _ = parsed.set_password(None);
            return (parsed.to_string(), true);
        }
    }
    (raw.to_string(), false)
}

fn merge_non_sensitive_config(existing_json: &str, incoming_sanitized: &Value) -> Value {
    let existing_val = serde_json::from_str::<Value>(existing_json).ok();
    match (existing_val, incoming_sanitized) {
        (Some(Value::Object(mut existing_map)), Value::Object(incoming_map)) => {
            for (k, v) in incoming_map {
                if !is_sensitive_key(k) {
                    existing_map.insert(k.clone(), v.clone());
                }
            }
            Value::Object(existing_map)
        }
        _ => incoming_sanitized.clone(),
    }
}

fn normalize_webdav_backup_path(remote_path: &str) -> Result<String, AppError> {
    let trimmed = remote_path.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Err(AppError::InvalidConfig(
            "WebDAV backup remote_path must specify a file path".into(),
        ));
    }
    if trimmed.starts_with('/') {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("/{trimmed}"))
    }
}

impl OpenMusicApp {
    /// Export non-sensitive app settings, custom playlists, and sanitized source structures
    /// into a versioned JSON payload. NEVER exports plaintext passwords, OAuth tokens, or S3 keys.
    pub fn export_app_backup_json(&self) -> Result<String, AppError> {
        let mut settings = BTreeMap::new();
        for &key in EXPORTABLE_SETTING_KEYS {
            if is_sensitive_key(key) {
                continue;
            }
            if let Some(raw) = self.inner.db.get_setting(key)? {
                let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
                let (sanitized, _) = sanitize_json_value(&parsed);
                settings.insert(key.to_string(), sanitized);
            }
        }

        let mut playlists = Vec::new();
        for pl in self.inner.db.list_playlists()? {
            // Only export user-created custom playlists (source_id == None)
            if pl.source_id.is_some() {
                continue;
            }
            let tracks = self
                .inner
                .db
                .list_playlist_tracks(&pl.id)?
                .into_iter()
                .map(|t| BackupPlaylistTrackRef {
                    track_id: t.id.0,
                    source_id: t.source_id.0,
                    remote_key: t.remote_key,
                    title: t.title,
                    artist: t.artist,
                    album: t.album,
                })
                .collect();
            playlists.push(BackupPlaylist {
                id: pl.id.0,
                name: pl.name,
                description: pl.description,
                tracks,
            });
        }

        let mut sources = Vec::new();
        for rec in self.inner.db.list_sources()? {
            let parsed_cfg = serde_json::from_str::<Value>(&rec.config_json)
                .unwrap_or_else(|_| Value::Object(Map::new()));
            let (sanitized_cfg, _) = sanitize_json_value(&parsed_cfg);
            sources.push(BackupSource {
                id: rec.id.0,
                kind: rec.kind,
                name: rec.name,
                config: sanitized_cfg,
            });
        }

        let payload = AppBackupPayload {
            version: BACKUP_SCHEMA_VERSION,
            exported_at: Utc::now(),
            settings,
            playlists,
            sources,
        };

        serde_json::to_string_pretty(&payload)
            .map_err(|e| AppError::InvalidConfig(format!("failed to serialize backup JSON: {e}")))
    }

    /// Validate and restore an exported backup JSON payload into this app instance.
    /// Re-hydrates DSP, network policy, and cache quota live, re-links matching tracks
    /// in restored custom playlists, and strips/counts any sensitive fields without
    /// overwriting existing local credentials.
    pub fn import_app_backup_json(&self, payload: &str) -> Result<BackupImportSummary, AppError> {
        let backup: AppBackupPayload = serde_json::from_str(payload)
            .map_err(|e| AppError::InvalidConfig(format!("invalid backup JSON: {e}")))?;

        if backup.version == 0 || backup.version > BACKUP_SCHEMA_VERSION {
            return Err(AppError::InvalidConfig(format!(
                "unsupported backup schema version: {} (supported: 1..={BACKUP_SCHEMA_VERSION})",
                backup.version
            )));
        }

        let mut summary = BackupImportSummary::default();

        // 1. Restore non-sensitive app settings
        for (key, value) in &backup.settings {
            if is_sensitive_key(key) {
                summary.skipped_sensitive_fields =
                    summary.skipped_sensitive_fields.saturating_add(1);
                continue;
            }
            let (sanitized_val, stripped) = sanitize_json_value(value);
            summary.skipped_sensitive_fields =
                summary.skipped_sensitive_fields.saturating_add(stripped);

            let serialized = serde_json::to_string(&sanitized_val)
                .map_err(|e| AppError::InvalidConfig(e.to_string()))?;
            self.inner.db.set_setting(key, &serialized)?;
            summary.settings_restored = summary.settings_restored.saturating_add(1);
        }

        // Re-hydrate live subsystems from restored settings
        self.inner.hydrate_dsp_settings();
        self.inner.hydrate_network_policy();
        self.inner.hydrate_cache_quota_setting();

        // 2. Restore non-sensitive source definitions (preserving existing local secrets)
        let now = Utc::now();
        for src in &backup.sources {
            if src.name.trim().is_empty() {
                continue;
            }
            let (sanitized_cfg, stripped) = sanitize_json_value(&src.config);
            summary.skipped_sensitive_fields =
                summary.skipped_sensitive_fields.saturating_add(stripped);

            let sid = if src.id.trim().is_empty() {
                SourceId::new()
            } else {
                SourceId(src.id.clone())
            };

            let existing = self.inner.db.get_source(&sid)?;
            let final_cfg = match existing.as_ref() {
                Some(ex) => merge_non_sensitive_config(&ex.config_json, &sanitized_cfg),
                None => sanitized_cfg,
            };
            let config_json = serde_json::to_string(&final_cfg)
                .map_err(|e| AppError::InvalidConfig(e.to_string()))?;

            let record = SourceRecord {
                id: sid,
                kind: src.kind,
                name: src.name.clone(),
                config_json,
                created_at: existing.as_ref().map(|e| e.created_at).unwrap_or(now),
                last_synced_at: existing.as_ref().and_then(|e| e.last_synced_at),
            };
            self.inner.db.upsert_source(&record)?;
            summary.sources_restored = summary.sources_restored.saturating_add(1);
        }

        // 3. Restore custom playlists and re-link matching tracks in DB
        let existing_playlists = self.inner.db.list_playlists()?;
        let mut all_tracks_cache: Option<Vec<Track>> = None;

        for pl in &backup.playlists {
            let trimmed_name = pl.name.trim();
            if trimmed_name.is_empty() {
                continue;
            }
            let pid = if pl.id.trim().is_empty() {
                PlaylistId::new()
            } else {
                PlaylistId(pl.id.clone())
            };
            let created_at = existing_playlists
                .iter()
                .find(|ep| ep.id == pid)
                .map(|ep| ep.created_at)
                .unwrap_or(now);

            let playlist = Playlist {
                id: pid.clone(),
                name: trimmed_name.to_string(),
                description: pl.description.clone(),
                source_id: None,
                external_id: None,
                artwork_hash: None,
                created_at,
                updated_at: now,
            };
            self.inner.db.upsert_playlist(&playlist)?;

            let mut matched_ids = Vec::with_capacity(pl.tracks.len());
            for tref in &pl.tracks {
                if let Some(tid) = self.resolve_backup_track_ref(tref, &mut all_tracks_cache)? {
                    matched_ids.push(tid);
                }
            }
            self.inner.db.replace_playlist_tracks(&pid, &matched_ids)?;
            summary.playlists_restored = summary.playlists_restored.saturating_add(1);
        }

        Ok(summary)
    }

    fn resolve_backup_track_ref(
        &self,
        tref: &BackupPlaylistTrackRef,
        all_tracks_cache: &mut Option<Vec<Track>>,
    ) -> Result<Option<TrackId>, AppError> {
        if !tref.track_id.trim().is_empty() {
            let candidate = TrackId(tref.track_id.clone());
            if self.inner.db.get_track(&candidate)?.is_some() {
                return Ok(Some(candidate));
            }
        }
        if !tref.source_id.trim().is_empty() && !tref.remote_key.trim().is_empty() {
            if let Some((existing_id, _, _, _)) = self
                .inner
                .db
                .find_track_fingerprint(&SourceId(tref.source_id.clone()), &tref.remote_key)?
            {
                return Ok(Some(existing_id));
            }
        }

        // Fallback across local DB tracks (useful when restoring onto a newly scanned device
        // where sources were re-added with fresh UUIDs).
        let tracks = match all_tracks_cache {
            Some(ref list) => list,
            None => {
                let loaded = self.inner.db.list_tracks(100_000, 0)?;
                all_tracks_cache.insert(loaded)
            }
        };

        if !tref.remote_key.trim().is_empty() {
            if let Some(found) = tracks.iter().find(|t| t.remote_key == tref.remote_key) {
                return Ok(Some(found.id.clone()));
            }
        }
        if let Some(found) = tracks.iter().find(|t| {
            t.title.eq_ignore_ascii_case(&tref.title)
                && t.artist.as_deref().map(str::to_ascii_lowercase)
                    == tref.artist.as_deref().map(str::to_ascii_lowercase)
                && t.album.as_deref().map(str::to_ascii_lowercase)
                    == tref.album.as_deref().map(str::to_ascii_lowercase)
        }) {
            return Ok(Some(found.id.clone()));
        }

        Ok(None)
    }

    fn build_webdav_source_for_backup(
        &self,
        source_id: &SourceId,
    ) -> Result<WebDavSource, AppError> {
        let record = self
            .inner
            .db
            .get_source(source_id)?
            .ok_or_else(|| AppError::NotFound(format!("source {source_id}")))?;
        if record.kind != SourceKind::WebDav {
            return Err(AppError::InvalidConfig(format!(
                "source {} is {:?}, expected WebDav for config backup",
                record.id, record.kind
            )));
        }
        let cfg: WebDavConfig = serde_json::from_str(&record.config_json)
            .map_err(|e| AppError::InvalidConfig(format!("invalid WebDavConfig: {e}")))?;
        Ok(WebDavSource::new(record.id, cfg)?)
    }

    /// Export the app backup JSON and upload it to `remote_path` on the configured WebDAV source.
    pub async fn backup_config_to_webdav(
        &self,
        source_id: &SourceId,
        remote_path: &str,
    ) -> Result<String, AppError> {
        let normalized_path = normalize_webdav_backup_path(remote_path)?;
        let webdav = self.build_webdav_source_for_backup(source_id)?;
        let json = self.export_app_backup_json()?;
        webdav
            .put_bytes(
                &normalized_path,
                json.as_bytes(),
                Some("application/json; charset=utf-8"),
            )
            .await?;
        Ok(normalized_path)
    }

    /// Download a backup JSON file from `remote_path` on the configured WebDAV source
    /// and restore it into this app instance.
    pub async fn restore_config_from_webdav(
        &self,
        source_id: &SourceId,
        remote_path: &str,
    ) -> Result<BackupImportSummary, AppError> {
        let normalized_path = normalize_webdav_backup_path(remote_path)?;
        let webdav = self.build_webdav_source_for_backup(source_id)?;
        let bytes = webdav.get_bytes(&normalized_path).await?;
        let payload = String::from_utf8(bytes.to_vec()).map_err(|e| {
            AppError::InvalidConfig(format!("WebDAV backup is not valid UTF-8: {e}"))
        })?;
        self.import_app_backup_json(&payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NetworkState, QualityTier, StreamingQualityPolicy};
    use audio_engine::{AudioDspOptions, EqualizerConfig, ReplayGainConfig, ReplayGainMode};
    use axum::body::to_bytes;
    use axum::extract::Request;
    use axum::http::StatusCode as AxumStatus;
    use axum::response::Response;
    use axum::Router;
    use parking_lot::Mutex;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::net::TcpListener;

    fn make_sample_track(source_id: SourceId, key: &str, title: &str) -> Track {
        let now = Utc::now();
        Track {
            id: TrackId::new(),
            source_id,
            remote_key: key.into(),
            title: title.into(),
            artist: Some("Test Artist".into()),
            album: Some("Test Album".into()),
            album_artist: None,
            track_number: Some(1),
            disc_number: Some(1),
            year: Some(2025),
            genre: Some("Jazz".into()),
            duration_ms: Some(180_000),
            codec: Some("FLAC".into()),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            bitrate_kbps: None,
            file_size: Some(40_000_000),
            etag: None,
            mtime: None,
            artwork_hash: None,
            rg_track_gain_db: None,
            rg_track_peak: None,
            rg_album_gain_db: None,
            rg_album_peak: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn test_export_strips_all_secrets_and_roundtrips_into_fresh_app() {
        let dir1 = tempdir().unwrap();
        let app1 = OpenMusicApp::open(dir1.path()).unwrap();

        // Seed sensitive sources: WebDAV (with password), S3 (with access_key_id & secret), OAuth cloud
        let webdav_src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::WebDav,
            name: "Home NAS".into(),
            config_json: serde_json::json!({
                "base_url": "https://alice:url-embedded-pass@nas.local/music",
                "username": "alice",
                "password": "SUPER_SECRET_WEBDAV_PASSWORD"
            })
            .to_string(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app1.db().upsert_source(&webdav_src).unwrap();

        let s3_src = app1
            .add_s3_source(
                "My S3".into(),
                "https://s3.example.com".into(),
                "us-east-1".into(),
                "lossless-bucket".into(),
                Some("flac/".into()),
                "AKIA_SUPER_SECRET_ACCESS_KEY".into(),
                "ULTRA_SECRET_AWS_KEY_12345".into(),
                true,
            )
            .await
            .unwrap();

        let gdrive_src = SourceRecord {
            id: SourceId::new(),
            kind: SourceKind::GoogleDrive,
            name: "My Drive".into(),
            config_json: serde_json::json!({
                "client_id": "public-pkce-client-id",
                "root_folder_id": "folder-123",
                "access_token": "ya29.SECRET_OAUTH_ACCESS_TOKEN",
                "refresh_token": "1//SECRET_OAUTH_REFRESH_TOKEN",
                "client_secret": "SECRET_CLIENT_SECRET"
            })
            .to_string(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app1.db().upsert_source(&gdrive_src).unwrap();

        // Configure DSP, custom EQ preset, active preset, streaming policy, cache quota
        app1.set_replay_gain_config(ReplayGainConfig {
            mode: ReplayGainMode::Album,
            preamp_db: 1.5,
            fallback_preamp_db: -3.5,
            prevent_clipping: true,
        })
        .unwrap();
        app1.save_custom_eq_preset(
            "custom_warm".into(),
            "Warm Studio".into(),
            -1.0,
            vec![3.0, 2.0, 1.0, 0.0, 0.0, -0.5, -1.0, 0.5, 1.5, 2.0],
        )
        .unwrap();
        app1.select_eq_preset("custom_warm").unwrap();
        app1.set_playback_speed(1.25).unwrap();
        app1.set_audio_dsp_options(AudioDspOptions {
            gapless: true,
            crossfade_ms: 2500,
            high_quality_resampler: false,
        })
        .unwrap();
        let expected_policy = StreamingQualityPolicy {
            wifi_quality: QualityTier::Auto,
            cellular_quality: QualityTier::Low,
            wifi_only_prefetch: true,
            wifi_only_metadata_scan: false,
            cellular_hires_warning_mb: 35,
            prefer_offline_cache: true,
        };
        app1.set_streaming_quality_policy(expected_policy.clone())
            .unwrap();
        app1.set_cache_quota_bytes(512 * 1024 * 1024).unwrap();

        // Create a custom playlist with ordered tracks and a remote playlist (which must NOT be exported)
        let t1 = make_sample_track(webdav_src.id.clone(), "/a.flac", "Track Alpha");
        let t2 = make_sample_track(s3_src.id.clone(), "/b.flac", "Track Beta");
        app1.db()
            .upsert_tracks_batch(&[t1.clone(), t2.clone()])
            .unwrap();
        let custom_pl = app1
            .create_playlist("Late Night Jazz".into(), Some("Curated".into()))
            .unwrap();
        app1.add_track_to_playlist(&custom_pl.id, &t1.id).unwrap();
        app1.add_track_to_playlist(&custom_pl.id, &t2.id).unwrap();

        let remote_pl = Playlist {
            id: PlaylistId::new(),
            name: "Imported YT".into(),
            description: None,
            source_id: Some(gdrive_src.id.clone()),
            external_id: Some("PL_EXT".into()),
            artwork_hash: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        app1.db().upsert_playlist(&remote_pl).unwrap();

        // Export JSON and verify ZERO plaintext secrets
        let exported = app1.export_app_backup_json().unwrap();
        for forbidden in [
            "SUPER_SECRET_WEBDAV_PASSWORD",
            "url-embedded-pass",
            "AKIA_SUPER_SECRET_ACCESS_KEY",
            "ULTRA_SECRET_AWS_KEY_12345",
            "ya29.SECRET_OAUTH_ACCESS_TOKEN",
            "1//SECRET_OAUTH_REFRESH_TOKEN",
            "SECRET_CLIENT_SECRET",
            "\"password\"",
            "\"access_key_id\"",
            "\"secret_access_key\"",
            "\"access_token\"",
            "\"refresh_token\"",
            "\"client_secret\"",
        ] {
            assert!(
                !exported.contains(forbidden),
                "exported backup JSON leaked sensitive token/field: {forbidden}"
            );
        }

        // Restore into a fresh OpenMusicApp instance that already has the matching tracks indexed
        let dir2 = tempdir().unwrap();
        let app2 = OpenMusicApp::open(dir2.path()).unwrap();
        // First import sources & settings
        let summary = app2.import_app_backup_json(&exported).unwrap();
        assert!(summary.settings_restored >= 7);
        assert_eq!(summary.sources_restored, 3);
        assert_eq!(summary.playlists_restored, 1);
        assert_eq!(summary.skipped_sensitive_fields, 0);

        // Verify live DSP & NetworkPolicy & CacheQuota re-hydration
        let dsp = app2.get_audio_dsp_snapshot().unwrap();
        assert_eq!(dsp.replay_gain.mode, ReplayGainMode::Album);
        assert!((dsp.replay_gain.preamp_db - 1.5).abs() < 1e-4);
        assert_eq!(dsp.active_preset_id.as_deref(), Some("custom_warm"));
        assert!(dsp
            .presets
            .iter()
            .any(|p| p.id == "custom_warm" && !p.is_builtin));
        assert!((dsp.speed - 1.25).abs() < 1e-4);
        assert_eq!(dsp.options.crossfade_ms, 2500);
        assert!(!dsp.options.high_quality_resampler);

        let net = app2.get_network_policy_snapshot().unwrap();
        assert_eq!(net.policy, expected_policy);
        assert_eq!(
            app2.get_cache_stats().unwrap().quota_bytes,
            512 * 1024 * 1024
        );

        // Now index the tracks in app2 and re-import to verify playlist track re-linking
        app2.db()
            .upsert_tracks_batch(&[t1.clone(), t2.clone()])
            .unwrap();
        let _ = app2.import_app_backup_json(&exported).unwrap();
        let pls = app2.list_playlists().unwrap();
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].name, "Late Night Jazz");
        let pl_tracks = app2.list_playlist_tracks(&pls[0].id).unwrap();
        assert_eq!(pl_tracks.len(), 2);
        assert_eq!(pl_tracks[0].title, "Track Alpha");
        assert_eq!(pl_tracks[1].title, "Track Beta");
    }

    #[test]
    fn test_import_strips_sensitive_fields_and_preserves_existing_local_secrets() {
        let dir = tempdir().unwrap();
        let app = OpenMusicApp::open(dir.path()).unwrap();

        let existing_id = SourceId("nas-1".into());
        let existing = SourceRecord {
            id: existing_id.clone(),
            kind: SourceKind::WebDav,
            name: "NAS".into(),
            config_json: serde_json::json!({
                "base_url": "https://nas.local/dav",
                "username": "alice",
                "password": "LOCAL_SECRET_PASSWORD"
            })
            .to_string(),
            created_at: Utc::now(),
            last_synced_at: None,
        };
        app.db().upsert_source(&existing).unwrap();

        let tainted_payload = serde_json::json!({
            "version": 1,
            "exported_at": Utc::now().to_rfc3339(),
            "settings": {
                "dsp.speed": 1.5,
                "auth.access_token": "should-be-skipped"
            },
            "playlists": [],
            "sources": [{
                "id": "nas-1",
                "kind": "web_dav",
                "name": "NAS Renamed",
                "config": {
                    "base_url": "https://nas2.local/dav",
                    "username": "alice",
                    "password": "ATTACKER_OVERWRITE_PASSWORD",
                    "refresh_token": "BAD_TOKEN"
                }
            }]
        })
        .to_string();

        let summary = app.import_app_backup_json(&tainted_payload).unwrap();
        assert_eq!(summary.settings_restored, 1);
        assert_eq!(summary.sources_restored, 1);
        assert_eq!(summary.skipped_sensitive_fields, 3);

        // Existing local WebDAV password must remain intact while non-sensitive base_url updated
        let updated = app.db().get_source(&existing_id).unwrap().unwrap();
        assert_eq!(updated.name, "NAS Renamed");
        let cfg: Value = serde_json::from_str(&updated.config_json).unwrap();
        assert_eq!(
            cfg.get("base_url").and_then(Value::as_str),
            Some("https://nas2.local/dav")
        );
        assert_eq!(
            cfg.get("password").and_then(Value::as_str),
            Some("LOCAL_SECRET_PASSWORD")
        );
        assert!(cfg.get("refresh_token").is_none());
    }

    #[tokio::test]
    async fn test_webdav_backup_and_restore_end_to_end() {
        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let store_clone = store.clone();

        let router = Router::new().fallback(move |req: Request| {
            let store = store_clone.clone();
            async move {
                let method = req.method().as_str().to_string();
                let path = req.uri().path().to_string();
                match method.as_str() {
                    "PROPFIND" => {
                        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response><d:href>/dav/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response>
</d:multistatus>"#;
                        Response::builder()
                            .status(207)
                            .header("Content-Type", "application/xml")
                            .body(axum::body::Body::from(xml))
                            .unwrap()
                    }
                    "MKCOL" => Response::builder()
                        .status(AxumStatus::CREATED)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                    "PUT" => {
                        let body = to_bytes(req.into_body(), 2 * 1024 * 1024).await.unwrap();
                        store.lock().insert(path, body.to_vec());
                        Response::builder()
                            .status(AxumStatus::CREATED)
                            .body(axum::body::Body::empty())
                            .unwrap()
                    }
                    "GET" => match store.lock().get(&path).cloned() {
                        Some(bytes) => Response::builder()
                            .status(AxumStatus::OK)
                            .header("Content-Type", "application/json")
                            .body(axum::body::Body::from(bytes))
                            .unwrap(),
                        None => Response::builder()
                            .status(AxumStatus::NOT_FOUND)
                            .body(axum::body::Body::empty())
                            .unwrap(),
                    },
                    _ => Response::builder()
                        .status(AxumStatus::METHOD_NOT_ALLOWED)
                        .body(axum::body::Body::empty())
                        .unwrap(),
                }
            }
        });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let webdav_cfg = WebDavConfig {
            base_url: format!("http://{addr}/dav"),
            username: Some("syncuser".into()),
            password: Some("syncpass_never_export".into()),
        };

        let dir1 = tempdir().unwrap();
        let app1 = OpenMusicApp::open(dir1.path()).unwrap();
        let src1 = app1
            .add_webdav_source("Backup NAS".into(), webdav_cfg.clone())
            .await
            .unwrap();
        app1.set_equalizer_config(EqualizerConfig {
            enabled: true,
            preamp_db: -2.0,
            bands_db: [2.0, 1.5, 1.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.5, 2.0],
            balance: -0.25,
        })
        .unwrap();
        app1.update_network_state(NetworkState::Cellular).unwrap();
        app1.create_playlist("Road Trip".into(), None).unwrap();

        let uploaded_path = app1
            .backup_config_to_webdav(&src1.id, "/openmusic/backup.json")
            .await
            .unwrap();
        assert_eq!(uploaded_path, "/openmusic/backup.json");

        // Verify uploaded bytes contain zero plaintext password
        let stored_bytes = store
            .lock()
            .get("/dav/openmusic/backup.json")
            .cloned()
            .expect("backup must be uploaded to WebDAV");
        let stored_text = String::from_utf8(stored_bytes).unwrap();
        assert!(!stored_text.contains("syncpass_never_export"));

        // Restore into a second fresh app instance
        let dir2 = tempdir().unwrap();
        let app2 = OpenMusicApp::open(dir2.path()).unwrap();
        let src2 = app2
            .add_webdav_source("Backup NAS".into(), webdav_cfg)
            .await
            .unwrap();
        let summary = app2
            .restore_config_from_webdav(&src2.id, "/openmusic/backup.json")
            .await
            .unwrap();
        assert!(summary.settings_restored >= 1);
        assert_eq!(summary.playlists_restored, 1);

        let dsp2 = app2.get_audio_dsp_snapshot().unwrap();
        assert!(dsp2.equalizer.enabled);
        assert!((dsp2.equalizer.balance - (-0.25)).abs() < 1e-4);
        assert_eq!(app2.list_playlists().unwrap()[0].name, "Road Trip");
    }
}
