use core_model::{PlaylistId, SourceId, TrackId};
use ffi_bridge::{api, resolve_extension_hint, OpenMusicApp, RepeatMode};
use std::path::Path;
use tempfile::tempdir;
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

#[tokio::test]
async fn test_api_lifecycle_sources_playlists_cloud_and_youtube() {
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

    // Valid completion succeeds (using a fresh session since failed attempt consumed it, or re-start)
    let pkce2 = api::start_cloud_oauth(
        api::SourceKindDto::Dropbox,
        "My Dropbox".into(),
        "dbx-client".into(),
        "http://127.0.0.1:42069/callback".into(),
        None,
    )
    .await
    .unwrap();
    let dbx_src = api::complete_cloud_oauth(pkce2.session_id, pkce2.state, "auth-code-ok".into())
        .await
        .unwrap();
    assert_eq!(dbx_src.kind, api::SourceKindDto::Dropbox);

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
    assert_eq!(exported.len(), 2);

    // Re-init app and hydrate tokens
    api::init_app(data_dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    assert!(api::export_source_tokens().await.unwrap().is_empty());
    api::hydrate_source_tokens(exported.clone()).await.unwrap();
    assert_eq!(api::export_source_tokens().await.unwrap().len(), 2);

    // 5. YouTube feature flag behavior
    #[cfg(feature = "youtube-source")]
    {
        assert!(api::is_youtube_enabled());
        let yt_pl = api::import_youtube_playlist(
            "https://www.youtube.com/playlist?list=PL1234567890".into(),
            Some("YT Mix".into()),
        )
        .await
        .unwrap();
        assert_eq!(yt_pl.name, "YT Mix");
        assert_eq!(yt_pl.external_id.as_deref(), Some("PL1234567890"));
    }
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
