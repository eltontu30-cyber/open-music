use audio_engine::{AudioDspOptions, EqualizerConfig, ReplayGainConfig, ReplayGainMode};
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use core_model::{SourceKind, Track};
use ffi_bridge::{
    AppPlaybackEvent, NetworkState, OpenMusicApp, QualityTier, StreamingQualityPolicy,
};
use parking_lot::RwLock;
use serde_json::json;
use source_cloud::OAuthConfig;
use source_webdav::WebDavConfig;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio::net::TcpListener;

fn write_demo_wav(path: &Path, freq_hz: f32, frames: usize) {
    let sample_rate: u32 = 44_100;
    let data_size = (frames * 4) as u32;
    let mut out = Vec::with_capacity(44 + data_size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..frames {
        let v = (((i as f32 / sample_rate as f32) * freq_hz * std::f32::consts::TAU).sin()
            * 10_000.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, out).unwrap();
}

fn build_wav_bytes(freq_hz: f32, min_bytes: usize) -> Vec<u8> {
    let sample_rate: u32 = 44_100;
    let frames = min_bytes.saturating_sub(44).div_ceil(4);
    let data_size = (frames * 4) as u32;
    let mut out = Vec::with_capacity(44 + data_size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_size.to_le_bytes());
    for i in 0..frames {
        let v = (((i as f32 / sample_rate as f32) * freq_hz * std::f32::consts::TAU).sin()
            * 8_000.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

struct MockWebDavState {
    files: RwLock<HashMap<String, Vec<u8>>>,
    expected_basic_auth: Option<String>,
    put_count: std::sync::atomic::AtomicUsize,
    get_count: std::sync::atomic::AtomicUsize,
}

async fn spawn_mock_webdav_server(
    expected_basic_auth: Option<String>,
    initial_files: HashMap<String, Vec<u8>>,
) -> (String, Arc<MockWebDavState>) {
    let state = Arc::new(MockWebDavState {
        files: RwLock::new(initial_files),
        expected_basic_auth,
        put_count: std::sync::atomic::AtomicUsize::new(0),
        get_count: std::sync::atomic::AtomicUsize::new(0),
    });

    let state_clone = state.clone();
    let router = Router::new().fallback(move |req: Request| {
        let st = state_clone.clone();
        async move {
            let method = req.method().as_str().to_string();
            let path = req.uri().path().to_string();
            let headers: HeaderMap = req.headers().clone();

            if let Some(ref expected) = st.expected_basic_auth {
                let got = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if got != expected {
                    return Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(axum::body::Body::empty())
                        .unwrap();
                }
            }

            if method == "PROPFIND" {
                let files = st.files.read();
                let mut responses = String::from(
                    r#"  <d:response>
    <d:href>/dav/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>"#,
                );
                for (file_path, bytes) in files.iter() {
                    let href = if file_path.starts_with("/dav/") {
                        file_path.clone()
                    } else {
                        format!("/dav/{}", file_path.trim_start_matches('/'))
                    };
                    responses.push_str(&format!(
                        r#"
  <d:response>
    <d:href>{href}</d:href>
    <d:propstat><d:prop>
      <d:resourcetype/>
      <d:getcontentlength>{}</d:getcontentlength>
      <d:getetag>"etag-{}"</d:getetag>
    </d:prop></d:propstat>
  </d:response>"#,
                        bytes.len(),
                        bytes.len()
                    ));
                }
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
{responses}
</d:multistatus>"#
                );
                return Response::builder()
                    .status(StatusCode::MULTI_STATUS)
                    .header("Content-Type", "application/xml")
                    .body(axum::body::Body::from(xml))
                    .unwrap();
            }

            if method == "MKCOL" {
                return Response::builder()
                    .status(StatusCode::CREATED)
                    .body(axum::body::Body::empty())
                    .unwrap();
            }

            if method == "PUT" {
                let body_bytes = to_bytes(req.into_body(), 16 * 1024 * 1024)
                    .await
                    .unwrap_or_default()
                    .to_vec();
                st.files.write().insert(path, body_bytes);
                st.put_count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                return Response::builder()
                    .status(StatusCode::CREATED)
                    .body(axum::body::Body::empty())
                    .unwrap();
            }

            if method == "GET" {
                let maybe_data = st.files.read().get(&path).cloned();
                if let Some(data) = maybe_data {
                    st.get_count
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if let Some(range) = headers.get("range").and_then(|v| v.to_str().ok()) {
                        let spec = range.trim_start_matches("bytes=");
                        let mut parts = spec.split('-');
                        let start: usize = parts.next().unwrap_or("0").parse().unwrap_or(0);
                        let end: usize = parts
                            .next()
                            .unwrap_or("")
                            .parse::<usize>()
                            .unwrap_or(data.len().saturating_sub(1))
                            .min(data.len().saturating_sub(1));
                        let slice = data[start..=end].to_vec();
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(
                                "Content-Range",
                                format!("bytes {start}-{end}/{}", data.len()),
                            )
                            .header("Content-Length", slice.len().to_string())
                            .body(axum::body::Body::from(slice))
                            .unwrap();
                    }
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Length", data.len().to_string())
                        .body(axum::body::Body::from(data))
                        .unwrap();
                }
            }

            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(axum::body::Body::empty())
                .unwrap()
        }
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}/dav"), state)
}

#[tokio::test]
async fn test_export_backup_strips_all_plaintext_secrets_and_import_restores_losslessly() {
    let data_dir_a = tempdir().unwrap();
    let music_dir = tempdir().unwrap();
    write_demo_wav(&music_dir.path().join("01_prelude.wav"), 440.0, 4410);
    write_demo_wav(&music_dir.path().join("02_nocturne.wav"), 523.25, 4410);

    let app_a = OpenMusicApp::open(data_dir_a.path()).unwrap();

    // 1. Add Local source and scan tracks
    let local_src = app_a
        .add_local_source(
            "Local Lossless".into(),
            music_dir.path().to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    app_a.scan_source(&local_src.id, None).await.unwrap();
    let tracks_a: Vec<Track> = app_a.list_tracks(20, 0).unwrap();
    assert_eq!(tracks_a.len(), 2);

    // 2. Add WebDAV source with secret password
    let webdav_secret = "WEBDAV_SUPER_SECRET_PASSWORD_778899";
    let (dav_url, _dav_state) = spawn_mock_webdav_server(None, HashMap::new()).await;
    let _dav_src = app_a
        .add_webdav_source(
            "NAS WebDAV".into(),
            WebDavConfig {
                base_url: dav_url.clone(),
                username: Some("nas-user".into()),
                password: Some(webdav_secret.into()),
            },
        )
        .await
        .unwrap();

    // 3. Add S3 source with sensitive access_key_id and secret_access_key
    let s3_access_key = "AKIA_SECRET_KEY_ID_PHASE3B";
    let s3_secret_key = "S3_SUPER_SECRET_ACCESS_KEY_PHASE3B";
    let _s3_src = app_a
        .add_s3_source(
            "Archive S3".into(),
            "https://s3.example.internal".into(),
            "us-west-2".into(),
            "hires-archive".into(),
            Some("flac/".into()),
            s3_access_key.into(),
            s3_secret_key.into(),
            true,
        )
        .await
        .unwrap();

    // 4. Add OAuth Cloud source (Dropbox) with access_token & refresh_token
    let oauth_access_secret = "OAUTH_ACCESS_TOKEN_SECRET_PHASE3B";
    let oauth_refresh_secret = "OAUTH_REFRESH_TOKEN_SECRET_PHASE3B";
    let oauth_router = Router::new().route(
        "/oauth/token",
        post(move || async move {
            (
                StatusCode::OK,
                Json(json!({
                    "access_token": oauth_access_secret,
                    "refresh_token": oauth_refresh_secret,
                    "expires_in": 3600,
                    "token_type": "Bearer"
                })),
            )
        }),
    );
    let oauth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let oauth_addr = oauth_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(oauth_listener, oauth_router).await.unwrap();
    });
    let pkce = app_a
        .start_cloud_oauth_with_config(
            SourceKind::Dropbox,
            "My Cloud Dropbox".into(),
            OAuthConfig {
                client_id: "public-pkce-client-id".into(),
                auth_endpoint: format!("http://{oauth_addr}/oauth/authorize"),
                token_endpoint: format!("http://{oauth_addr}/oauth/token"),
                redirect_uri: "http://127.0.0.1:42069/callback".into(),
                scopes: vec!["files.metadata.read".into()],
            },
            Some("/Music".into()),
        )
        .unwrap();
    let _dbx_src = app_a
        .complete_cloud_oauth(pkce.session_id, pkce.state, "auth-code-ok".into())
        .await
        .unwrap();

    // 5. Configure DSP, custom EQ presets, active preset, streaming policy, and custom playlist
    app_a
        .set_replay_gain_config(ReplayGainConfig {
            mode: ReplayGainMode::Album,
            preamp_db: 1.5,
            fallback_preamp_db: -3.5,
            prevent_clipping: true,
        })
        .unwrap();
    app_a
        .save_custom_eq_preset(
            "custom_studio".into(),
            "Studio Reference".into(),
            -1.0,
            vec![2.0, 1.5, 0.5, 0.0, -0.5, 0.5, 1.0, 1.5, 2.0, 1.0],
        )
        .unwrap();
    app_a
        .save_custom_eq_preset(
            "custom_night".into(),
            "Night Warmth".into(),
            -2.0,
            vec![3.0, 2.0, 1.0, 0.0, 0.0, -1.0, -1.5, -2.0, -2.5, -3.0],
        )
        .unwrap();
    app_a.select_eq_preset("custom_studio").unwrap();
    app_a
        .set_equalizer_config(EqualizerConfig {
            enabled: true,
            preamp_db: -1.0,
            bands_db: [2.0, 1.5, 0.5, 0.0, -0.5, 0.5, 1.0, 1.5, 2.0, 1.0],
            balance: -0.25,
        })
        .unwrap();
    app_a.set_playback_speed_scope(false).unwrap();
    app_a.set_playback_speed(1.25).unwrap();
    app_a
        .set_audio_dsp_options(AudioDspOptions {
            gapless: true,
            crossfade_ms: 4000,
            high_quality_resampler: true,
        })
        .unwrap();

    let custom_policy = StreamingQualityPolicy {
        wifi_quality: QualityTier::Lossless,
        cellular_quality: QualityTier::Low,
        wifi_only_prefetch: true,
        wifi_only_metadata_scan: false,
        cellular_hires_warning_mb: 35,
        prefer_offline_cache: true,
    };
    app_a
        .set_streaming_quality_policy(custom_policy.clone())
        .unwrap();

    let pl = app_a
        .create_playlist(
            "Audiophile Showcase".into(),
            Some("Custom Phase 3B playlist".into()),
        )
        .unwrap();
    app_a
        .add_track_to_playlist(&pl.id, &tracks_a[1].id)
        .unwrap();
    app_a
        .add_track_to_playlist(&pl.id, &tracks_a[0].id)
        .unwrap();

    // 6. Export backup JSON and verify ZERO plaintext secrets exist anywhere in the output!
    let backup_json = app_a.export_app_backup_json().unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&backup_json).expect("exported backup must be valid JSON");
    assert!(parsed.is_object(), "backup root must be a JSON object");

    for secret in [
        webdav_secret,
        s3_access_key,
        s3_secret_key,
        oauth_access_secret,
        oauth_refresh_secret,
    ] {
        assert!(
            !backup_json.contains(secret),
            "SECURITY VIOLATION: exported backup JSON leaked plaintext secret '{secret}'!"
        );
    }

    // 7. Restore into a completely fresh OpenMusicApp instance that has the same local music scanned
    let data_dir_b = tempdir().unwrap();
    let app_b = OpenMusicApp::open(data_dir_b.path()).unwrap();
    let local_src_b = app_b
        .add_local_source(
            "Local Lossless".into(),
            music_dir.path().to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    app_b.scan_source(&local_src_b.id, None).await.unwrap();

    let summary = app_b.import_app_backup_json(&backup_json).unwrap();
    assert!(
        summary.settings_restored >= 5,
        "expected >= 5 settings restored, got {:?}",
        summary
    );
    assert!(
        summary.playlists_restored >= 1,
        "expected >= 1 playlist restored, got {:?}",
        summary
    );

    // Verify DSP snapshot, custom presets, active preset, and balance restored accurately
    let dsp_b = app_b.get_audio_dsp_snapshot().unwrap();
    assert_eq!(dsp_b.replay_gain.mode, ReplayGainMode::Album);
    assert!((dsp_b.replay_gain.preamp_db - 1.5).abs() < 1e-4);
    assert!((dsp_b.replay_gain.fallback_preamp_db - (-3.5)).abs() < 1e-4);
    assert!(dsp_b.replay_gain.prevent_clipping);

    assert!(dsp_b.equalizer.enabled);
    assert!((dsp_b.equalizer.preamp_db - (-1.0)).abs() < 1e-4);
    assert!((dsp_b.equalizer.balance - (-0.25)).abs() < 1e-4);
    assert_eq!(
        dsp_b.equalizer.bands_db,
        [2.0, 1.5, 0.5, 0.0, -0.5, 0.5, 1.0, 1.5, 2.0, 1.0]
    );
    assert_eq!(dsp_b.active_preset_id.as_deref(), Some("custom_studio"));
    assert!(dsp_b
        .presets
        .iter()
        .any(|p| p.id == "custom_studio" && !p.is_builtin));
    assert!(dsp_b
        .presets
        .iter()
        .any(|p| p.id == "custom_night" && !p.is_builtin));
    assert!((dsp_b.speed - 1.25).abs() < 1e-4);
    assert!(!dsp_b.speed_per_track);
    assert!(dsp_b.options.gapless);
    assert_eq!(dsp_b.options.crossfade_ms, 4000);
    assert!(dsp_b.options.high_quality_resampler);

    // Verify streaming quality policy restored live & persisted
    let net_b = app_b.get_network_policy_snapshot().unwrap();
    assert_eq!(net_b.policy, custom_policy);

    // Verify custom playlist restored with ordered tracks
    let playlists_b = app_b.list_playlists().unwrap();
    let restored_pl = playlists_b
        .iter()
        .find(|p| p.name == "Audiophile Showcase")
        .expect("custom playlist must be restored");
    assert_eq!(
        restored_pl.description.as_deref(),
        Some("Custom Phase 3B playlist")
    );
    let restored_pl_tracks = app_b.list_playlist_tracks(&restored_pl.id).unwrap();
    assert_eq!(restored_pl_tracks.len(), 2);
    assert_eq!(restored_pl_tracks[0].title, tracks_a[1].title);
    assert_eq!(restored_pl_tracks[1].title, tracks_a[0].title);

    // Hand-crafted backup containing sensitive fields must strip & count them into skipped_sensitive_fields
    let mut poisoned: serde_json::Value = serde_json::from_str(&backup_json).unwrap();
    if let Some(sources) = poisoned.get_mut("sources").and_then(|v| v.as_array_mut()) {
        if let Some(first_cfg) = sources
            .iter_mut()
            .find_map(|s| s.get_mut("config").and_then(|c| c.as_object_mut()))
        {
            first_cfg.insert("password".into(), json!("leaked-pw-123"));
            first_cfg.insert("secret_access_key".into(), json!("leaked-s3-secret"));
            first_cfg.insert("access_token".into(), json!("leaked-oauth-token"));
        }
    }
    let poisoned_summary = app_b
        .import_app_backup_json(&serde_json::to_string(&poisoned).unwrap())
        .unwrap();
    assert!(
        poisoned_summary.skipped_sensitive_fields >= 3,
        "expected >= 3 sensitive fields stripped and counted, got {:?}",
        poisoned_summary
    );

    // Invalid JSON must return an error cleanly
    assert!(app_b.import_app_backup_json("{not valid json").is_err());
}

#[tokio::test]
async fn test_webdav_backup_and_restore_end_to_end() {
    // Basic Auth header for "backupuser:topsecret-dav-pw"
    // base64("backupuser:topsecret-dav-pw") = "YmFja3VwdXNlcjp0b3BzZWNyZXQtZGF2LXB3"
    let expected_auth = "Basic YmFja3VwdXNlcjp0b3BzZWNyZXQtZGF2LXB3".to_string();
    let (dav_url, dav_state) = spawn_mock_webdav_server(Some(expected_auth), HashMap::new()).await;

    let data_dir_a = tempdir().unwrap();
    let app_a = OpenMusicApp::open(data_dir_a.path()).unwrap();
    let dav_src_a = app_a
        .add_webdav_source(
            "Backup NAS".into(),
            WebDavConfig {
                base_url: dav_url.clone(),
                username: Some("backupuser".into()),
                password: Some("topsecret-dav-pw".into()),
            },
        )
        .await
        .unwrap();

    // Configure settings & playlist in App A
    app_a
        .save_custom_eq_preset(
            "dav_preset".into(),
            "WebDAV EQ".into(),
            -0.5,
            vec![1.0, 0.5, 0.0, 0.0, 0.0, 0.5, 1.0, 1.5, 1.0, 0.5],
        )
        .unwrap();
    app_a.select_eq_preset("dav_preset").unwrap();
    app_a
        .set_streaming_quality_policy(StreamingQualityPolicy {
            wifi_quality: QualityTier::High,
            cellular_quality: QualityTier::Low,
            wifi_only_prefetch: true,
            wifi_only_metadata_scan: true,
            cellular_hires_warning_mb: 25,
            prefer_offline_cache: true,
        })
        .unwrap();
    let _pl = app_a
        .create_playlist(
            "Cloud Synced Mix".into(),
            Some("Backed up via WebDAV".into()),
        )
        .unwrap();

    // Backup to mock WebDAV server
    let remote_path = "/open-music-backup.json";
    let uploaded_path = app_a
        .backup_config_to_webdav(&dav_src_a.id, remote_path)
        .await
        .unwrap();
    assert!(uploaded_path.contains("open-music-backup.json"));
    assert_eq!(
        dav_state
            .put_count
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "WebDAV PUT must be called once"
    );

    // Inspect uploaded bytes on the mock WebDAV server: must contain ZERO plaintext passwords
    let uploaded_bytes = dav_state
        .files
        .read()
        .get("/dav/open-music-backup.json")
        .cloned()
        .expect("backup file must be stored at /dav/open-music-backup.json");
    let uploaded_text = String::from_utf8(uploaded_bytes).unwrap();
    assert!(
        !uploaded_text.contains("topsecret-dav-pw"),
        "WebDAV backup payload must never leak WebDAV password"
    );

    // Restore from WebDAV into a brand new App B instance
    let data_dir_b = tempdir().unwrap();
    let app_b = OpenMusicApp::open(data_dir_b.path()).unwrap();
    let dav_src_b = app_b
        .add_webdav_source(
            "Backup NAS".into(),
            WebDavConfig {
                base_url: dav_url,
                username: Some("backupuser".into()),
                password: Some("topsecret-dav-pw".into()),
            },
        )
        .await
        .unwrap();

    let summary = app_b
        .restore_config_from_webdav(&dav_src_b.id, remote_path)
        .await
        .unwrap();
    assert!(summary.settings_restored >= 1);
    assert!(summary.playlists_restored >= 1);
    assert!(
        dav_state
            .get_count
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1
    );

    let dsp_b = app_b.get_audio_dsp_snapshot().unwrap();
    assert_eq!(dsp_b.active_preset_id.as_deref(), Some("dav_preset"));
    assert!(dsp_b.presets.iter().any(|p| p.id == "dav_preset"));

    let net_b = app_b.get_network_policy_snapshot().unwrap();
    assert_eq!(net_b.policy.wifi_quality, QualityTier::High);
    assert_eq!(net_b.policy.cellular_quality, QualityTier::Low);
    assert_eq!(net_b.policy.cellular_hires_warning_mb, 25);

    let pls_b = app_b.list_playlists().unwrap();
    assert!(pls_b.iter().any(|p| p.name == "Cloud Synced Mix"));
}

#[tokio::test]
async fn test_network_policy_state_ewma_persistence_and_cellular_hires_warning() {
    let data_dir = tempdir().unwrap();
    let app = OpenMusicApp::open(data_dir.path()).unwrap();

    // 1. Policy persistence across restart
    let custom_policy = StreamingQualityPolicy {
        wifi_quality: QualityTier::Auto,
        cellular_quality: QualityTier::Auto,
        wifi_only_prefetch: true,
        wifi_only_metadata_scan: true,
        cellular_hires_warning_mb: 1, // 1 MiB threshold so test WAV triggers warning
        prefer_offline_cache: true,
    };
    let snap = app
        .set_streaming_quality_policy(custom_policy.clone())
        .unwrap();
    assert_eq!(snap.policy, custom_policy);

    let reopened = OpenMusicApp::open(data_dir.path()).unwrap();
    let hydrated = reopened.get_network_policy_snapshot().unwrap();
    assert_eq!(
        hydrated.policy, custom_policy,
        "streaming policy must hydrate across OpenMusicApp::open"
    );

    // 2. Network state transitions & prefetch depth
    let wifi_snap = reopened.update_network_state(NetworkState::Wifi).unwrap();
    assert_eq!(wifi_snap.network_state, NetworkState::Wifi);
    assert_eq!(wifi_snap.recommended_prefetch_chunks, 3);

    let cell_snap = reopened
        .update_network_state(NetworkState::Cellular)
        .unwrap();
    assert_eq!(cell_snap.network_state, NetworkState::Cellular);
    assert_eq!(cell_snap.recommended_prefetch_chunks, 1);

    let off_snap = reopened
        .update_network_state(NetworkState::Offline)
        .unwrap();
    assert_eq!(off_snap.network_state, NetworkState::Offline);
    assert_eq!(off_snap.recommended_prefetch_chunks, 0);

    // 3. EWMA throughput estimation smooths samples and updates kbps
    reopened.update_network_state(NetworkState::Wifi).unwrap();
    // 500 KiB in 0.5s => 500*1024*8 / (0.5*1000) = 8192 kbps
    reopened.record_range_throughput(500 * 1024, Duration::from_millis(500));
    let s1 = reopened.get_network_policy_snapshot().unwrap();
    assert!(
        s1.ewma_throughput_kbps >= 7000 && s1.ewma_throughput_kbps <= 9000,
        "expected ~8192 kbps after first sample, got {}",
        s1.ewma_throughput_kbps
    );

    // Feed several slow weak-network samples (8 KiB in 1s = ~65.5 kbps) -> EWMA drops sharply
    for _ in 0..12 {
        reopened.record_range_throughput(8 * 1024, Duration::from_secs(1));
    }
    let s2 = reopened.get_network_policy_snapshot().unwrap();
    assert!(
        s2.ewma_throughput_kbps < 500,
        "expected EWMA to drop under 500 kbps after sustained slow samples, got {}",
        s2.ewma_throughput_kbps
    );

    // 4. Cellular Hi-Res warning notice when playing remote track > cellular_hires_warning_mb
    let hires_wav = build_wav_bytes(440.0, 1_300_000); // ~1.3 MiB > 1 MiB threshold
    let mut files = HashMap::new();
    files.insert("/dav/hires_master.wav".to_string(), hires_wav);
    let (dav_url, _dav_state) = spawn_mock_webdav_server(None, files).await;

    let dav_src = reopened
        .add_webdav_source(
            "HiRes DAV".into(),
            WebDavConfig {
                base_url: dav_url,
                username: None,
                password: None,
            },
        )
        .await
        .unwrap();

    // Remote scan on Cellular MUST be blocked when wifi_only_metadata_scan = true
    reopened
        .update_network_state(NetworkState::Cellular)
        .unwrap();
    let blocked_scan = reopened.scan_source(&dav_src.id, None).await;
    assert!(
        blocked_scan.is_err(),
        "remote WebDAV metadata scan must be blocked on Cellular when wifi_only_metadata_scan = true"
    );

    // Scan while on Wi-Fi (succeeds even with wifi_only_metadata_scan = true)
    reopened.update_network_state(NetworkState::Wifi).unwrap();
    let scan = reopened.scan_source(&dav_src.id, None).await.unwrap();
    assert_eq!(scan.updated_tracks, 1);
    let tracks = reopened.list_tracks(10, 0).unwrap();
    assert_eq!(tracks.len(), 1);
    let hires_track = &tracks[0];

    // Switch to Cellular and play the >1 MiB remote track -> expect cellular_hires_warning notice
    reopened
        .update_network_state(NetworkState::Cellular)
        .unwrap();
    let mut rx = reopened.subscribe_app_playback();
    reopened.play_track(&hires_track.id).await.unwrap();

    let mut saw_hires_notice = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            Ok(Ok(AppPlaybackEvent::Notice { code, message })) => {
                if code == "cellular_hires_warning" {
                    assert!(!message.is_empty());
                    saw_hires_notice = true;
                    break;
                }
            }
            Ok(Ok(_)) => continue,
            _ => break,
        }
    }
    reopened.send_audio_command(core_model::AudioCommand::Stop);
    assert!(
        saw_hires_notice,
        "expected AppPlaybackEvent::Notice {{ code: \"cellular_hires_warning\" }} when playing >1 MiB track on Cellular"
    );
}

#[cfg(feature = "youtube-source")]
#[tokio::test]
async fn test_youtube_buffering_timeout_downgrade_seeks_and_emits_notice() {
    use axum::extract::Query;
    use axum::routing::get;
    use source_youtube::{AudioQualityPreference, YouTubeConfig};

    let wav_payload = Arc::new(build_wav_bytes(440.0, 96 * 1024));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    let base_watch = base_url.clone();
    let payload_watch_len = wav_payload.len().to_string();
    let payload_cdn = wav_payload.clone();

    let router = Router::new()
        .route(
            "/playlist",
            get(|| async move {
                let data = json!({
                    "metadata": {
                        "playlistMetadataRenderer": {
                            "title": "ABR Downgrade Mix",
                            "description": "Mock YouTube ABR test"
                        }
                    },
                    "contents": {
                        "twoColumnBrowseResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "sectionListRenderer": {
                                            "contents": [{
                                                "itemSectionRenderer": {
                                                    "contents": [{
                                                        "playlistVideoListRenderer": {
                                                            "contents": [{
                                                                "playlistVideoRenderer": {
                                                                    "videoId": "yt_abr_seek",
                                                                    "title": { "simpleText": "ABR Test Track" },
                                                                    "shortBylineText": { "runs": [{ "text": "QA Artist" }] },
                                                                    "lengthSeconds": "180"
                                                                }
                                                            }]
                                                        }
                                                    }]
                                                }
                                            }]
                                        }
                                    }
                                }
                            }]
                        }
                    }
                });
                format!("<html><script>var ytInitialData = {data};</script></html>")
            }),
        )
        .route(
            "/watch",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let base = base_watch.clone();
                let len_str = payload_watch_len.clone();
                async move {
                    let vid = params.get("v").cloned().unwrap_or_default();
                    let expire_ts = chrono::Utc::now().timestamp() + 3600;
                    let player = json!({
                        "playabilityStatus": { "status": "OK" },
                        "streamingData": {
                            "adaptiveFormats": [
                                {
                                    "itag": 141,
                                    "url": format!("{base}/cdn/{vid}?itag=141&expire={expire_ts}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 256000,
                                    "contentLength": len_str
                                },
                                {
                                    "itag": 140,
                                    "url": format!("{base}/cdn/{vid}?itag=140&expire={expire_ts}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 128000,
                                    "contentLength": len_str
                                },
                                {
                                    "itag": 139,
                                    "url": format!("{base}/cdn/{vid}?itag=139&expire={expire_ts}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 48000,
                                    "contentLength": len_str
                                }
                            ]
                        }
                    });
                    format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>")
                }
            }),
        )
        .route(
            "/cdn/:vid",
            get(move |req: Request| {
                let data = payload_cdn.clone();
                async move {
                    if let Some(range) = req.headers().get("range").and_then(|v| v.to_str().ok()) {
                        let spec = range.trim_start_matches("bytes=");
                        let mut parts = spec.split('-');
                        let start: usize = parts.next().unwrap_or("0").parse().unwrap_or(0);
                        let end: usize = parts
                            .next()
                            .unwrap_or("")
                            .parse::<usize>()
                            .unwrap_or(data.len().saturating_sub(1))
                            .min(data.len().saturating_sub(1));
                        let slice = data[start..=end].to_vec();
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header("Content-Range", format!("bytes {start}-{end}/{}", data.len()))
                            .header("Content-Length", slice.len().to_string())
                            .body(axum::body::Body::from(slice))
                            .unwrap();
                    }
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Length", data.len().to_string())
                        .body(axum::body::Body::from(data.as_ref().clone()))
                        .unwrap()
                }
            }),
        );

    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let data_dir = tempdir().unwrap();
    let app = OpenMusicApp::open(data_dir.path()).unwrap();
    let pl = app
        .import_youtube_playlist_with_config(
            YouTubeConfig {
                base_url: Some(base_url),
                user_agent: None,
            },
            "PL_ABR_TEST".into(),
            Some("ABR Mix".into()),
        )
        .await
        .unwrap();
    let tracks = app.list_playlist_tracks(&pl.id).unwrap();
    assert_eq!(tracks.len(), 1);
    let track = &tracks[0];

    let mut rx = app.subscribe_app_playback();
    let result = app
        .downgrade_youtube_track_at_position(&track.id, AudioQualityPreference::High, 67_500)
        .await
        .unwrap()
        .expect("downgrade from High must return DowngradeResult");
    assert_eq!(result.track_id, track.id);
    assert_eq!(result.from_quality, AudioQualityPreference::High);
    assert_eq!(result.to_quality, AudioQualityPreference::Standard);
    assert_eq!(result.resume_position_ms, 67_500);
    assert!(result.resolved_url.contains("itag=140"));
    assert_eq!(
        app.active_youtube_quality(),
        Some(AudioQualityPreference::Standard)
    );

    let mut saw_downgrade_notice = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(250), rx.recv()).await {
            Ok(Ok(AppPlaybackEvent::Notice { code, message })) => {
                if code == "youtube_quality_downgraded" {
                    assert!(!message.is_empty());
                    saw_downgrade_notice = true;
                    break;
                }
            }
            Ok(Ok(_)) => continue,
            _ => break,
        }
    }
    app.send_audio_command(core_model::AudioCommand::Stop);
    assert!(
        saw_downgrade_notice,
        "expected AppPlaybackEvent::Notice {{ code: \"youtube_quality_downgraded\" }}"
    );
}
