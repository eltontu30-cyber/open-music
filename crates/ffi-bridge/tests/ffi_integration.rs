use axum::extract::Form;
#[cfg(feature = "youtube-source")]
use axum::extract::{Query, Request};
#[cfg(feature = "youtube-source")]
use axum::http::HeaderMap;
use axum::http::StatusCode;
#[cfg(feature = "youtube-source")]
use axum::response::Response;
#[cfg(feature = "youtube-source")]
use axum::routing::get;
use axum::routing::post;
use axum::{Json, Router};
use core_model::{PlaylistId, SourceId, SourceKind, TokenProvider, TrackId};
use ffi_bridge::{api, resolve_extension_hint, OpenMusicApp, RepeatMode};
use serde_json::json;
use source_cloud::OAuthConfig;
use std::collections::HashMap;
#[cfg(feature = "youtube-source")]
use std::io::Read;
use std::path::Path;
#[cfg(feature = "youtube-source")]
use std::sync::Arc;
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

fn write_demo_wav(path: &Path, freq_hz: f32) {
    let sample_rate: u32 = 44_100;
    let frames = 4_410usize; // 0.1s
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

static API_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn test_api_lifecycle_sources_playlists_cloud_and_youtube() {
    let _api_guard = API_TEST_LOCK.lock().await;
    let data_dir = tempdir().unwrap();
    let music_dir = tempdir().unwrap();
    write_demo_wav(&music_dir.path().join("01_alpha.wav"), 440.0);
    write_demo_wav(&music_dir.path().join("02_beta.wav"), 523.25);

    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();

    // 1. Add local source & scan
    let local_src = api::add_local_source(
        "Local Test".into(),
        music_dir.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap();
    assert_eq!(local_src.kind, api::SourceKindDto::Local);

    // Scan via OpenMusicApp on the same data_dir OR test ScanProgress streaming directly
    // Note: api::scan_source requires frb StreamSink, so we verify scan streaming on OpenMusicApp
    // and verify the persisted tracks through api::list_tracks / api::search_tracks.
    let app = OpenMusicApp::open(data_dir.path()).unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    let scan_res = app
        .scan_source(&SourceId(local_src.id.clone()), Some(tx))
        .await
        .unwrap();
    assert!(scan_res.is_done);
    assert_eq!(scan_res.scanned_files, 2);
    assert_eq!(scan_res.updated_tracks, 2);

    let mut progress_events = Vec::new();
    while let Ok(p) = rx.try_recv() {
        progress_events.push(p);
    }
    assert!(!progress_events.is_empty());
    assert!(progress_events.last().unwrap().is_done);

    // Refresh sources via api and verify track_count from count_tracks_by_source
    let sources = api::list_sources().await.unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].track_count, 2);

    let tracks = api::list_tracks(50, 0).await.unwrap();
    assert_eq!(tracks.len(), 2);

    let search_hits = api::search_tracks("01_alpha".into(), 10).await.unwrap();
    assert_eq!(search_hits.len(), 1);
    assert_eq!(search_hits[0].title, "01_alpha");

    // 2. Playlist CRUD via api
    let playlist = api::create_playlist("Favorites".into(), Some("Test playlist".into()))
        .await
        .unwrap();
    assert_eq!(playlist.name, "Favorites");
    assert_eq!(api::list_playlists().await.unwrap().len(), 1);

    api::add_track_to_playlist(playlist.id.clone(), tracks[0].id.clone())
        .await
        .unwrap();
    api::add_track_to_playlist(playlist.id.clone(), tracks[1].id.clone())
        .await
        .unwrap();
    let pl_tracks = api::list_playlist_tracks(playlist.id.clone())
        .await
        .unwrap();
    assert_eq!(pl_tracks.len(), 2);

    api::remove_track_from_playlist(playlist.id.clone(), 0)
        .await
        .unwrap();
    let pl_tracks_after = api::list_playlist_tracks(playlist.id.clone())
        .await
        .unwrap();
    assert_eq!(pl_tracks_after.len(), 1);
    assert_eq!(pl_tracks_after[0].id, tracks[1].id);

    // Removing index 0 a second time succeeds cleanly because positions were compacted to 0..n
    api::remove_track_from_playlist(playlist.id.clone(), 0)
        .await
        .unwrap();
    let pl_tracks_after_second = api::list_playlist_tracks(playlist.id.clone())
        .await
        .unwrap();
    assert!(pl_tracks_after_second.is_empty());

    // Batch atomic add with deduplication
    let batch_added = api::add_tracks_to_playlist(
        playlist.id.clone(),
        vec![
            tracks[0].id.clone(),
            tracks[1].id.clone(),
            tracks[0].id.clone(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(batch_added, 2);
    let batch_added_dup = api::add_tracks_to_playlist(
        playlist.id.clone(),
        vec![tracks[0].id.clone(), tracks[1].id.clone()],
    )
    .await
    .unwrap();
    assert_eq!(batch_added_dup, 0);
    let pl_tracks_after_batch = api::list_playlist_tracks(playlist.id.clone())
        .await
        .unwrap();
    assert_eq!(pl_tracks_after_batch.len(), 2);

    // Rename playlist, reorder tracks, and batch remove positions
    let renamed = api::update_playlist(
        playlist.id.clone(),
        "Favorites Renamed".into(),
        Some("Updated desc".into()),
    )
    .await
    .unwrap();
    assert_eq!(renamed.name, "Favorites Renamed");
    assert_eq!(renamed.description.as_deref(), Some("Updated desc"));

    api::reorder_playlist_tracks(
        playlist.id.clone(),
        vec![tracks[1].id.clone(), tracks[0].id.clone()],
    )
    .await
    .unwrap();
    let reordered = api::list_playlist_tracks(playlist.id.clone())
        .await
        .unwrap();
    assert_eq!(reordered[0].id, tracks[1].id);
    assert_eq!(reordered[1].id, tracks[0].id);

    let batch_removed = api::remove_tracks_from_playlist(playlist.id.clone(), vec![0])
        .await
        .unwrap();
    assert_eq!(batch_removed, 1);
    let after_batch_remove = api::list_playlist_tracks(playlist.id.clone())
        .await
        .unwrap();
    assert_eq!(after_batch_remove.len(), 1);
    assert_eq!(after_batch_remove[0].id, tracks[0].id);

    api::delete_playlist(playlist.id.clone()).await.unwrap();
    assert!(api::list_playlists().await.unwrap().is_empty());

    // 3. Queue state & navigation via api
    let q = api::set_queue(vec![tracks[0].id.clone(), tracks[1].id.clone()], Some(0))
        .await
        .unwrap();
    assert_eq!(q.tracks.len(), 2);
    assert_eq!(q.current_index, Some(0));

    let q_mode = api::set_playback_mode(false, api::RepeatModeDto::All)
        .await
        .unwrap();
    assert!(!q_mode.shuffle);
    assert_eq!(q_mode.repeat_mode, api::RepeatModeDto::All);

    // Note: next_track / previous_track invoke play_track; in headless CI without audio hardware
    // AudioEngine::play_stream still returns Ok(()) immediately while spawning decode thread.
    let next = api::next_track().await.unwrap();
    assert_eq!(next.as_ref().map(|t| &t.id), Some(&tracks[1].id));
    let prev = api::previous_track().await.unwrap();
    assert_eq!(prev.as_ref().map(|t| &t.id), Some(&tracks[0].id));
    // Stop audio thread cleanly
    api::send_audio_command(api::AudioCommandDto::Stop)
        .await
        .unwrap();

    // 4. Cloud OAuth PKCE + S3 + Token Hydration via api
    let pkce = api::start_cloud_oauth(
        api::SourceKindDto::GoogleDrive,
        "My Drive".into(),
        "custom-client-id-123".into(),
        "http://127.0.0.1:42069/callback".into(),
        Some("/Music".into()),
    )
    .await
    .unwrap();
    assert!(pkce.authorize_url.contains("custom-client-id-123"));
    assert!(pkce.authorize_url.contains("code_challenge_method=S256"));

    // CSRF state mismatch must fail
    let mismatch = api::complete_cloud_oauth(
        pkce.session_id.clone(),
        "wrong-state".into(),
        "auth-code".into(),
    )
    .await;
    assert!(mismatch.is_err());

    // Valid completion via local Axum mock OAuth token endpoint + build_fs_source
    let oauth_app = Router::new().route(
        "/oauth/token",
        post(|Form(form): Form<HashMap<String, String>>| async move {
            assert_eq!(
                form.get("grant_type").map(String::as_str),
                Some("authorization_code")
            );
            assert!(
                form.get("code_verifier")
                    .map(|s| !s.is_empty())
                    .unwrap_or(false),
                "PKCE token exchange must send code_verifier"
            );
            assert!(!form.contains_key("client_secret"));
            (
                StatusCode::OK,
                Json(json!({
                    "access_token": "mock-dbx-access",
                    "refresh_token": "mock-dbx-refresh",
                    "expires_in": 3600,
                    "token_type": "Bearer"
                })),
            )
        }),
    );
    let oauth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let oauth_addr = oauth_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(oauth_listener, oauth_app).await.unwrap();
    });

    let pkce2 = app
        .start_cloud_oauth_with_config(
            SourceKind::Dropbox,
            "My Dropbox".into(),
            OAuthConfig {
                client_id: "dbx-client".into(),
                auth_endpoint: format!("http://{oauth_addr}/oauth/authorize"),
                token_endpoint: format!("http://{oauth_addr}/oauth/token"),
                redirect_uri: "http://127.0.0.1:42069/callback".into(),
                scopes: vec!["files.metadata.read".into()],
            },
            None,
        )
        .unwrap();
    let dbx_src = app
        .complete_cloud_oauth(pkce2.session_id, pkce2.state, "auth-code-ok".into())
        .await
        .unwrap();
    assert_eq!(dbx_src.kind, SourceKind::Dropbox);
    assert_eq!(
        app.token_provider()
            .get_access_token(&dbx_src.id)
            .await
            .unwrap(),
        "mock-dbx-access"
    );
    let dbx_fs = app.build_fs_source(&dbx_src).unwrap();
    assert_eq!(dbx_fs.kind(), SourceKind::Dropbox);

    // Export -> reopen -> hydrate -> build_fs_source for Dropbox
    let app_exported = app.export_source_tokens().unwrap();
    assert_eq!(app_exported.len(), 1);
    assert_eq!(app_exported[0].source_id, dbx_src.id.0);
    let app_reopened = OpenMusicApp::open(data_dir.path()).unwrap();
    assert!(app_reopened.export_source_tokens().unwrap().is_empty());
    app_reopened.hydrate_source_tokens(app_exported).unwrap();
    assert_eq!(app_reopened.export_source_tokens().unwrap().len(), 1);
    assert_eq!(
        app_reopened
            .token_provider()
            .get_access_token(&dbx_src.id)
            .await
            .unwrap(),
        "mock-dbx-access"
    );
    assert_eq!(
        app_reopened.build_fs_source(&dbx_src).unwrap().kind(),
        SourceKind::Dropbox
    );

    let s3_src = api::add_s3_source(
        "My S3".into(),
        "https://s3.example.com".into(),
        "us-east-1".into(),
        "music-bucket".into(),
        Some("flac/".into()),
        "AKIAEXAMPLE".into(),
        "super-secret-key-never-in-sqlite".into(),
        true,
    )
    .await
    .unwrap();
    assert_eq!(s3_src.kind, api::SourceKindDto::S3);

    // Verify S3 secret is NOT stored in SQLite sources.config_json
    let stored_s3 = app
        .db()
        .get_source(&SourceId(s3_src.id.clone()))
        .unwrap()
        .unwrap();
    assert!(!stored_s3
        .config_json
        .contains("super-secret-key-never-in-sqlite"));

    let exported = api::export_source_tokens().await.unwrap();
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].source_id, s3_src.id);

    // Re-init app and hydrate tokens
    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    assert!(api::export_source_tokens().await.unwrap().is_empty());
    api::hydrate_source_tokens(exported.clone()).await.unwrap();
    assert_eq!(api::export_source_tokens().await.unwrap().len(), 1);
    api::delete_source(s3_src.id).await.unwrap();
    assert!(api::export_source_tokens().await.unwrap().is_empty());

    // 5. YouTube feature flag behavior
    #[cfg(feature = "youtube-source")]
    let yt_source_id_for_cleanup: Option<SourceId> = {
        assert!(api::is_youtube_enabled());

        let yt_payload = Arc::new(
            (0..(128 * 1024usize))
                .map(|i| (i % 251) as u8)
                .collect::<Vec<u8>>(),
        );
        let yt_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let yt_addr = yt_listener.local_addr().unwrap();
        let yt_base = format!("http://{yt_addr}");
        let yt_base_watch = yt_base.clone();
        let yt_payload_watch = yt_payload.clone();
        let yt_payload_cdn = yt_payload.clone();

        let yt_router = Router::new()
            .route(
                "/playlist",
                get(|Query(params): Query<HashMap<String, String>>| async move {
                    assert_eq!(params.get("list").map(String::as_str), Some("PL1234567890"));
                    let data = json!({
                        "metadata": {
                            "playlistMetadataRenderer": {
                                "title": "YT Server Mix",
                                "description": "Offline mock YT playlist"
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
                                                                        "videoId": "yt_vid_01",
                                                                        "title": { "simpleText": "Mock YT Track" },
                                                                        "shortBylineText": { "runs": [{ "text": "Mock Artist" }] },
                                                                        "lengthSeconds": "60"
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
                    let base = yt_base_watch.clone();
                    let len_str = yt_payload_watch.len().to_string();
                    async move {
                        let vid = params.get("v").cloned().unwrap_or_default();
                        let expire_ts = chrono::Utc::now().timestamp() + 3600;
                        let player = json!({
                            "playabilityStatus": { "status": "OK" },
                            "streamingData": {
                                "adaptiveFormats": [{
                                    "itag": 140,
                                    "url": format!("{base}/cdn/{vid}?expire={expire_ts}"),
                                    "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                                    "bitrate": 128000,
                                    "contentLength": len_str
                                }]
                            }
                        });
                        format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>")
                    }
                }),
            )
            .route(
                "/cdn/:vid",
                get(move |req: Request| {
                    let data = yt_payload_cdn.clone();
                    async move {
                        let headers: &HeaderMap = req.headers();
                        if let Some(range) = headers.get("range").and_then(|v| v.to_str().ok()) {
                            let spec = range.trim_start_matches("bytes=");
                            let mut parts = spec.split('-');
                            let start: usize = parts.next().unwrap().parse().unwrap();
                            let end: usize = parts
                                .next()
                                .unwrap()
                                .parse::<usize>()
                                .unwrap()
                                .min(data.len() - 1);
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
            axum::serve(yt_listener, yt_router).await.unwrap();
        });

        let yt_pl = app
            .import_youtube_playlist_with_config(
                source_youtube::YouTubeConfig {
                    base_url: Some(yt_base.clone()),
                    user_agent: None,
                },
                "https://www.youtube.com/playlist?list=PL1234567890".into(),
                Some("YT Mix".into()),
            )
            .await
            .unwrap();
        assert_eq!(yt_pl.name, "YT Mix");
        assert_eq!(yt_pl.external_id.as_deref(), Some("PL1234567890"));

        // Re-importing the same YouTube playlist must reuse the existing SourceId (no duplicate source)
        let yt_pl_reimported = app
            .import_youtube_playlist_with_config(
                source_youtube::YouTubeConfig {
                    base_url: Some(yt_base),
                    user_agent: None,
                },
                "https://www.youtube.com/playlist?list=PL1234567890".into(),
                Some("YT Mix".into()),
            )
            .await
            .unwrap();
        assert_eq!(yt_pl_reimported.source_id, yt_pl.source_id);
        assert_eq!(yt_pl_reimported.id, yt_pl.id);
        let yt_sources_count = app
            .list_sources()
            .unwrap()
            .into_iter()
            .filter(|s| s.kind == SourceKind::YouTube)
            .count();
        assert_eq!(yt_sources_count, 1);

        let yt_tracks = app.list_playlist_tracks(&yt_pl.id).unwrap();
        assert_eq!(yt_tracks.len(), 1);
        assert_eq!(yt_tracks[0].remote_key, "yt_vid_01");

        let yt_src_id = yt_pl.source_id.clone().unwrap();
        let yt_src_rec = app.db().get_source(&yt_src_id).unwrap().unwrap();
        let yt_fs = app.build_fs_source(&yt_src_rec).unwrap();
        assert_eq!(yt_fs.kind(), SourceKind::YouTube);

        let yt_scan = app.scan_source(&yt_src_id, None).await.unwrap();
        assert!(yt_scan.is_done);

        let (mut reader, loaded_track) = app.open_track_reader(&yt_tracks[0].id).await.unwrap();
        assert_eq!(loaded_track.id, yt_tracks[0].id);
        let read_back = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            reader.read_to_end(&mut out).unwrap();
            out
        })
        .await
        .unwrap();
        assert_eq!(read_back, *yt_payload);

        Some(yt_src_id)
    };
    #[cfg(not(feature = "youtube-source"))]
    {
        assert!(!api::is_youtube_enabled());
        let yt_err = api::import_youtube_playlist(
            "https://www.youtube.com/playlist?list=PL1234567890".into(),
            None,
        )
        .await;
        assert!(yt_err.is_err());
    }

    // 6. Delete source cascades tracks
    api::delete_source(local_src.id).await.unwrap();
    #[cfg(feature = "youtube-source")]
    if let Some(yt_sid) = yt_source_id_for_cleanup {
        api::delete_source(yt_sid.0).await.unwrap();
    }
    assert!(api::list_tracks(50, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn test_open_music_app_queue_and_artwork_and_extension_hint() {
    let data_dir = tempdir().unwrap();
    let music_dir = tempdir().unwrap();
    write_demo_wav(&music_dir.path().join("t1.wav"), 440.0);
    write_demo_wav(&music_dir.path().join("t2.wav"), 660.0);

    let app = OpenMusicApp::open(data_dir.path()).unwrap();
    let src = app
        .add_local_source(
            "Local".into(),
            music_dir.path().to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    app.scan_source(&src.id, None).await.unwrap();
    let tracks = app.list_tracks(10, 0).unwrap();
    assert_eq!(tracks.len(), 2);

    // Artwork path check
    let art_hash = app.db().save_artwork(b"png-bytes").unwrap();
    assert!(app.artwork_file_path(&art_hash).is_some());
    assert!(app.artwork_file_path("nonexistent_hash").is_none());

    // Extension hint check
    assert_eq!(
        resolve_extension_hint("PL_ID_ONLY", Some("AAC")),
        Some("m4a".into())
    );
    assert_eq!(
        resolve_extension_hint("/a/b/song.FLAC", Some("FLAC")),
        Some("flac".into())
    );

    // Queue RepeatMode::All wrap-around check
    let ids: Vec<TrackId> = tracks.iter().map(|t| t.id.clone()).collect();
    let snap = app.set_queue(&ids, Some(1)).unwrap();
    assert_eq!(snap.current_index, Some(1));
    app.set_playback_mode(false, RepeatMode::All);

    let wrapped = app.next_track().await.unwrap();
    assert_eq!(wrapped.as_ref().map(|t| &t.id), Some(&ids[0]));
    app.send_audio_command(core_model::AudioCommand::Stop);

    // Playlist check with PlaylistId
    let pl = app.create_playlist("Queue Test".into(), None).unwrap();
    app.add_track_to_playlist(&pl.id, &ids[0]).unwrap();
    assert_eq!(app.list_playlist_tracks(&pl.id).unwrap().len(), 1);
    app.delete_playlist(&PlaylistId(pl.id.0)).unwrap();
}

#[tokio::test]
async fn test_phase3a_queue_ops_context_restore_and_dsp_persistence() {
    let _api_guard = API_TEST_LOCK.lock().await;
    let data_dir = tempdir().unwrap();
    let music_dir = tempdir().unwrap();
    write_demo_wav(&music_dir.path().join("01_one.wav"), 440.0);
    write_demo_wav(&music_dir.path().join("02_two.wav"), 554.37);
    write_demo_wav(&music_dir.path().join("03_three.wav"), 659.25);

    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let src = api::add_local_source(
        "Phase3A Local".into(),
        music_dir.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap();
    let app = OpenMusicApp::open(data_dir.path()).unwrap();
    app.scan_source(&SourceId(src.id.clone()), None)
        .await
        .unwrap();

    let tracks = api::list_tracks(10, 0).await.unwrap();
    assert_eq!(tracks.len(), 3);
    let id1 = tracks[0].id.clone();
    let id2 = tracks[1].id.clone();
    let id3 = tracks[2].id.clone();

    // Queue ops: set_queue([t1]), play_next(t3) -> [t1, t3], enqueue_tracks([t2]) -> [t1, t3, t2]
    let q0 = api::set_queue(vec![id1.clone()], Some(0)).await.unwrap();
    assert_eq!(q0.tracks.len(), 1);
    let q1 = api::play_next(id3.clone()).await.unwrap();
    assert_eq!(
        q1.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec![id1.as_str(), id3.as_str()]
    );
    let q2 = api::enqueue_tracks(vec![id2.clone()]).await.unwrap();
    assert_eq!(
        q2.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        vec![id1.as_str(), id3.as_str(), id2.as_str()]
    );

    // Set context & persist position
    let ctx_q =
        api::set_playback_context("playlist".into(), "pl-99".into(), "Audiophile Demo".into())
            .await
            .unwrap();
    assert_eq!(
        ctx_q.context.as_ref().map(|c| c.context_label.as_str()),
        Some("Audiophile Demo")
    );
    api::set_playback_mode(true, api::RepeatModeDto::All)
        .await
        .unwrap();
    api::set_playback_speed(1.5).await.unwrap();
    api::persist_playback_session(Some(42_000)).await.unwrap();

    // Configure DSP & custom EQ preset
    api::set_replay_gain_config(api::ReplayGainModeDto::Track, 1.5, -3.5, true)
        .await
        .unwrap();
    api::set_audio_dsp_options(false, 0, true).await.unwrap();
    let presets = api::save_custom_eq_preset(
        "my_warm".into(),
        "温暖人声".into(),
        -1.5,
        vec![2.0, 1.5, 1.0, 0.5, 0.0, 1.5, 2.0, 0.5, -0.5, -1.0],
    )
    .await
    .unwrap();
    assert!(presets.iter().any(|p| p.id == "my_warm" && !p.is_builtin));
    let selected = api::select_eq_preset("my_warm".into()).await.unwrap();
    assert_eq!(selected.active_preset_id.as_deref(), Some("my_warm"));
    assert!(selected.equalizer.enabled);

    // Set balance while keeping preset bands
    api::set_equalizer_config(
        true,
        selected.equalizer.preamp_db,
        selected.equalizer.bands_db.clone(),
        -0.35,
    )
    .await
    .unwrap();

    // Simulate cold restart by re-initializing app against the same data_dir
    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();

    let restored = api::restore_playback_session()
        .await
        .unwrap()
        .expect("session should be restored after restart");
    assert_eq!(
        restored
            .queue
            .tracks
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec![id1.as_str(), id3.as_str(), id2.as_str()]
    );
    assert_eq!(restored.queue.current_index, Some(0));
    assert_eq!(restored.position_ms, 42_000);
    assert!((restored.speed - 1.5).abs() < 1e-4);
    assert!(restored.queue.shuffle);
    assert_eq!(restored.queue.repeat_mode, api::RepeatModeDto::All);
    assert_eq!(
        restored.context.as_ref().map(|c| c.context_type.as_str()),
        Some("playlist")
    );
    assert_eq!(
        restored.context.as_ref().map(|c| c.context_id.as_str()),
        Some("pl-99")
    );

    let dsp = api::get_audio_dsp_snapshot().await.unwrap();
    assert_eq!(dsp.replay_gain.mode, api::ReplayGainModeDto::Track);
    assert!((dsp.replay_gain.preamp_db - 1.5).abs() < 1e-4);
    assert!((dsp.replay_gain.fallback_preamp_db - (-3.5)).abs() < 1e-4);
    assert!(dsp.replay_gain.prevent_clipping);
    assert!(dsp.equalizer.enabled);
    assert!((dsp.equalizer.balance - (-0.35)).abs() < 1e-4);
    assert_eq!(dsp.active_preset_id.as_deref(), Some("my_warm"));
    assert!((dsp.speed - 1.5).abs() < 1e-4);

    // Delete custom preset
    let after_del = api::delete_custom_eq_preset("my_warm".into())
        .await
        .unwrap();
    assert!(!after_del.iter().any(|p| p.id == "my_warm"));

    // remove_queue_item shifts indices, clear_queue empties and clears context
    let q_removed = api::remove_queue_item(1).await.unwrap();
    assert_eq!(q_removed.tracks.len(), 2);
    assert_eq!(
        q_removed
            .tracks
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        vec![id1.as_str(), id2.as_str()]
    );
    let q_cleared = api::clear_queue().await.unwrap();
    assert!(q_cleared.tracks.is_empty());
    assert!(q_cleared.current_index.is_none());
    assert!(q_cleared.context.is_none());
}

#[tokio::test]
async fn test_phase3a_restore_alignment_on_cascade_delete_and_per_track_speed_scope() {
    let _api_guard = API_TEST_LOCK.lock().await;
    let data_dir = tempdir().unwrap();
    let music_a = tempdir().unwrap();
    let music_b = tempdir().unwrap();
    write_demo_wav(&music_a.path().join("a1.wav"), 440.0);
    write_demo_wav(&music_b.path().join("b1.wav"), 554.37);
    write_demo_wav(&music_b.path().join("b2.wav"), 659.25);

    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let src_a = api::add_local_source(
        "Src A".into(),
        music_a.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap();
    let src_b = api::add_local_source(
        "Src B".into(),
        music_b.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap();
    let app = OpenMusicApp::open(data_dir.path()).unwrap();
    app.scan_source(&SourceId(src_a.id.clone()), None)
        .await
        .unwrap();
    app.scan_source(&SourceId(src_b.id.clone()), None)
        .await
        .unwrap();

    let all_tracks = api::list_tracks(10, 0).await.unwrap();
    let t_a1 = all_tracks
        .iter()
        .find(|t| t.source_id == src_a.id)
        .unwrap()
        .id
        .clone();
    let mut b_tracks: Vec<_> = all_tracks
        .iter()
        .filter(|t| t.source_id == src_b.id)
        .map(|t| t.id.clone())
        .collect();
    b_tracks.sort();
    let t_b1 = b_tracks[0].clone();
    let t_b2 = b_tracks[1].clone();

    // Put [t_a1, t_b1, t_b2] in queue with current_index = 1 (t_b1)
    api::set_queue(vec![t_a1.clone(), t_b1.clone(), t_b2.clone()], Some(1))
        .await
        .unwrap();
    api::persist_playback_session(Some(12_345)).await.unwrap();

    // Simulate out-of-band cascade delete of src_a (index 0) directly in SQLite
    app.db().delete_source(&SourceId(src_a.id)).unwrap();

    // Cold restart must re-align current_index to 0 (t_b1) instead of trusting stale index 1 (t_b2)
    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let restored = api::restore_playback_session()
        .await
        .unwrap()
        .expect("restored session should exist");
    assert_eq!(restored.queue.tracks.len(), 2);
    assert_eq!(restored.queue.current_index, Some(0));
    assert_eq!(
        restored.current_track.as_ref().map(|t| t.id.as_str()),
        Some(t_b1.as_str())
    );
    assert_eq!(restored.position_ms, 12_345);

    // Enable per-track speed scope and verify speed resets to 1.0x when switching tracks
    api::set_playback_speed_scope(true).await.unwrap();
    api::set_playback_speed(1.75).await.unwrap();
    let dsp_before = api::get_audio_dsp_snapshot().await.unwrap();
    assert!(dsp_before.speed_per_track);
    assert!((dsp_before.speed - 1.75).abs() < 1e-4);

    api::play_track(t_b2.clone()).await.unwrap();
    let dsp_after = api::get_audio_dsp_snapshot().await.unwrap();
    assert!(
        (dsp_after.speed - 1.0).abs() < 1e-4,
        "per-track speed must reset to 1.0x on track switch, got {}",
        dsp_after.speed
    );
    api::send_audio_command(api::AudioCommandDto::Stop)
        .await
        .unwrap();
}
