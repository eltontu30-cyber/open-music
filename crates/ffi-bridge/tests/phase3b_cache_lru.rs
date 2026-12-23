use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Router;
use core_model::{AudioCommand, Track};
use ffi_bridge::{OpenMusicApp, DEFAULT_CACHE_QUOTA_BYTES};
use source_webdav::WebDavConfig;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio::net::TcpListener;

fn build_unique_wav(freq_hz: f32, seed: u8, min_bytes: usize) -> Vec<u8> {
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
        let base = (((i as f32 / sample_rate as f32) * freq_hz * std::f32::consts::TAU).sin()
            * 9_000.0) as i16;
        let v = base.wrapping_add((seed as i16) * 17);
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

async fn spawn_webdav_tracks_server(files: HashMap<String, Vec<u8>>) -> String {
    let files = Arc::new(files);
    let router = Router::new().fallback(move |req: Request| {
        let files = files.clone();
        async move {
            let method = req.method().as_str().to_string();
            let path = req.uri().path().to_string();
            let headers: HeaderMap = req.headers().clone();

            if method == "PROPFIND" {
                let mut entries_xml = String::from(
                    r#"  <d:response>
    <d:href>/dav/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>"#,
                );
                for (name, bytes) in files.iter() {
                    let href = format!("/dav/{}", name.trim_start_matches('/'));
                    entries_xml.push_str(&format!(
                        r#"
  <d:response>
    <d:href>{href}</d:href>
    <d:propstat><d:prop>
      <d:resourcetype/>
      <d:getcontentlength>{}</d:getcontentlength>
      <d:getetag>"etag-{name}"</d:getetag>
    </d:prop></d:propstat>
  </d:response>"#,
                        bytes.len()
                    ));
                }
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
{entries_xml}
</d:multistatus>"#
                );
                return Response::builder()
                    .status(StatusCode::MULTI_STATUS)
                    .header("Content-Type", "application/xml")
                    .body(axum::body::Body::from(xml))
                    .unwrap();
            }

            if method == "GET" {
                let key = path.trim_start_matches("/dav/").to_string();
                if let Some(data) = files.get(&key) {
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
                        .body(axum::body::Body::from(data.clone()))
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
    format!("http://{addr}/dav")
}

async fn setup_webdav_app(
    track_names: &[&str],
    track_size_bytes: usize,
) -> (tempfile::TempDir, OpenMusicApp, Vec<Track>, Vec<Vec<u8>>) {
    let mut files = HashMap::new();
    let mut payloads = Vec::new();
    for (idx, name) in track_names.iter().enumerate() {
        let wav = build_unique_wav(440.0 + (idx as f32) * 55.0, idx as u8 + 1, track_size_bytes);
        payloads.push(wav.clone());
        files.insert((*name).to_string(), wav);
    }

    let dav_url = spawn_webdav_tracks_server(files).await;
    let data_dir = tempdir().unwrap();
    let app = OpenMusicApp::open(data_dir.path()).unwrap();
    let src = app
        .add_webdav_source(
            "Cache Test WebDAV".into(),
            WebDavConfig {
                base_url: dav_url,
                username: None,
                password: None,
            },
        )
        .await
        .unwrap();
    let scan = app.scan_source(&src.id, None).await.unwrap();
    assert_eq!(scan.updated_tracks as usize, track_names.len());

    let mut tracks = app.list_tracks(50, 0).unwrap();
    tracks.sort_by(|a, b| a.remote_key.cmp(&b.remote_key));
    assert_eq!(tracks.len(), track_names.len());
    (data_dir, app, tracks, payloads)
}

#[tokio::test]
async fn test_pin_unpin_batch_and_cache_stats_accuracy() {
    let track_size = 100 * 1024;
    let (data_dir, app, tracks, payloads) = setup_webdav_app(
        &["01_a.wav", "02_b.wav", "03_c.wav", "04_d.wav"],
        track_size,
    )
    .await;
    let exact_len = payloads[0].len() as u64;

    // Initial empty cache stats
    let init_stats = app.get_cache_stats().unwrap();
    assert_eq!(init_stats.quota_bytes, DEFAULT_CACHE_QUOTA_BYTES);
    assert_eq!(init_stats.pinned_track_count, 0);
    assert_eq!(init_stats.unpinned_track_count, 0);
    assert_eq!(init_stats.pinned_bytes, 0);
    assert_eq!(init_stats.unpinned_bytes, 0);
    assert_eq!(init_stats.total_bytes, 0);
    assert!(app.list_pinned_track_ids().unwrap().is_empty());

    // Single pin_track
    let after_pin_0 = app.pin_track(&tracks[0].id).await.unwrap();
    assert_eq!(after_pin_0.pinned_track_count, 1);
    assert_eq!(after_pin_0.pinned_bytes, exact_len);
    assert_eq!(after_pin_0.unpinned_track_count, 0);
    assert_eq!(after_pin_0.total_bytes, exact_len);
    assert_eq!(
        app.list_pinned_track_ids().unwrap(),
        vec![tracks[0].id.clone()]
    );

    // Batch pin_tracks
    let after_batch = app
        .pin_tracks(&[tracks[1].id.clone(), tracks[2].id.clone()])
        .await
        .unwrap();
    assert_eq!(after_batch.pinned_track_count, 3);
    assert_eq!(after_batch.pinned_bytes, exact_len * 3);
    assert_eq!(after_batch.total_bytes, exact_len * 3);
    let pinned_ids = app.list_pinned_track_ids().unwrap();
    assert_eq!(pinned_ids.len(), 3);
    assert!(pinned_ids.contains(&tracks[0].id));
    assert!(pinned_ids.contains(&tracks[1].id));
    assert!(pinned_ids.contains(&tracks[2].id));

    // Unpin one track -> moves from pinned to unpinned (quota is large so it stays cached)
    let after_unpin = app.unpin_track(&tracks[1].id).await.unwrap();
    assert_eq!(after_unpin.pinned_track_count, 2);
    assert_eq!(after_unpin.pinned_bytes, exact_len * 2);
    assert_eq!(after_unpin.unpinned_track_count, 1);
    assert_eq!(after_unpin.unpinned_bytes, exact_len);
    assert_eq!(
        after_unpin.total_bytes,
        after_unpin.pinned_bytes + after_unpin.unpinned_bytes
    );

    // Quota persists across app reopen
    let custom_quota = 512 * 1024;
    let q_stats = app.set_cache_quota_bytes(custom_quota).unwrap();
    assert_eq!(q_stats.quota_bytes, custom_quota);
    drop(app);

    let reopened = OpenMusicApp::open(data_dir.path()).unwrap();
    let re_stats = reopened.get_cache_stats().unwrap();
    assert_eq!(re_stats.quota_bytes, custom_quota);
    assert_eq!(re_stats.pinned_track_count, 2);
    assert_eq!(re_stats.unpinned_track_count, 1);
}

#[tokio::test]
async fn test_lru_quota_eviction_order_and_pin_protection() {
    let track_size = 100 * 1024;
    let (_data_dir, app, tracks, payloads) = setup_webdav_app(
        &[
            "01_pin_a.wav",
            "02_pin_b.wav",
            "03_lru_oldest.wav",
            "04_lru_middle.wav",
            "05_lru_newest.wav",
        ],
        track_size,
    )
    .await;
    let exact_len = payloads[0].len() as u64;

    // Pin 2 tracks that must NEVER be evicted
    app.pin_tracks(&[tracks[0].id.clone(), tracks[1].id.clone()])
        .await
        .unwrap();

    // Populate 3 unpinned tracks in strict chronological order (oldest -> middle -> newest)
    for track in &tracks[2..5] {
        app.pin_track(&track.id).await.unwrap();
        app.unpin_track(&track.id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let before = app.get_cache_stats().unwrap();
    assert_eq!(before.pinned_track_count, 2);
    assert_eq!(before.unpinned_track_count, 3);
    assert_eq!(before.unpinned_bytes, exact_len * 3);

    // Lower quota to fit only 1 unpinned track (~1.5x single track size)
    let small_quota = exact_len + (exact_len / 2);
    let after_quota = app.set_cache_quota_bytes(small_quota).unwrap();

    // Verify unpinned usage is strictly within quota, and 100% of pinned tracks survived
    assert!(
        after_quota.unpinned_bytes <= small_quota,
        "unpinned_bytes ({}) must be <= quota ({})",
        after_quota.unpinned_bytes,
        small_quota
    );
    assert_eq!(
        after_quota.unpinned_track_count, 1,
        "exactly 1 newest unpinned track should survive quota eviction"
    );
    assert_eq!(
        after_quota.pinned_track_count, 2,
        "100% of pinned tracks must survive quota eviction"
    );
    assert_eq!(after_quota.pinned_bytes, exact_len * 2);

    let pinned_ids = app.list_pinned_track_ids().unwrap();
    assert!(pinned_ids.contains(&tracks[0].id));
    assert!(pinned_ids.contains(&tracks[1].id));

    // Strict LRU verification via storage-db CacheEntry rows + physical disk files:
    // oldest (tracks[2]) and middle (tracks[3]) MUST be evicted; newest (tracks[4]) MUST remain!
    assert!(
        app.db().get_cache_entry(&tracks[2].id).unwrap().is_none(),
        "oldest unpinned track must be evicted first (LRU)"
    );
    assert!(
        app.db().get_cache_entry(&tracks[3].id).unwrap().is_none(),
        "second-oldest unpinned track must be evicted second (LRU)"
    );
    let newest_entry = app
        .db()
        .get_cache_entry(&tracks[4].id)
        .unwrap()
        .expect("newest unpinned track must survive LRU eviction");
    assert!(!newest_entry.is_pinned);
    assert!(std::path::Path::new(&newest_entry.local_path).exists());

    // Verify 100% of pinned tracks' files remain intact on disk with exact BLAKE3 checksums
    for (idx, expected_bytes) in [(0usize, &payloads[0]), (1usize, &payloads[1])] {
        let entry = app
            .db()
            .get_cache_entry(&tracks[idx].id)
            .unwrap()
            .expect("pinned track must remain in cache_entries");
        assert!(entry.is_pinned);
        assert!(entry.is_complete);
        let disk_bytes =
            std::fs::read(&entry.local_path).expect("pinned track file must exist on disk");
        assert_eq!(
            blake3::hash(&disk_bytes),
            blake3::hash(expected_bytes),
            "pinned track {} bytes on disk must match ground truth",
            idx
        );
    }

    // Verify clear_unpinned_cache removes remaining unpinned entries while keeping 100% of pinned tracks
    let after_clear = app.clear_unpinned_cache().unwrap();
    assert_eq!(after_clear.unpinned_track_count, 0);
    assert_eq!(after_clear.unpinned_bytes, 0);
    assert_eq!(after_clear.pinned_track_count, 2);
    assert_eq!(after_clear.pinned_bytes, exact_len * 2);
    assert_eq!(app.list_pinned_track_ids().unwrap().len(), 2);
    assert!(app.db().get_cache_entry(&tracks[4].id).unwrap().is_none());
    assert!(!std::path::Path::new(&newest_entry.local_path).exists());
}

#[tokio::test]
async fn test_active_playing_track_protected_from_eviction_and_clear() {
    let track_size = 100 * 1024;
    let (_data_dir, app, tracks, payloads) =
        setup_webdav_app(&["01_active.wav", "02_old.wav", "03_newer.wav"], track_size).await;
    let exact_len = payloads[0].len() as u64;

    // Cache all 3 unpinned tracks with 01_active being the OLDEST accessed
    for track in &tracks {
        app.pin_track(&track.id).await.unwrap();
        app.unpin_track(&track.id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Start playing 01_active so it becomes active_track_id
    app.play_track(&tracks[0].id).await.unwrap();

    // Enforce tiny quota (smaller than 1 track): non-active tracks must be evicted,
    // while active playing track MUST be protected!
    let tiny_quota = 4096;
    let after_quota = app.set_cache_quota_bytes(tiny_quota).unwrap();
    assert_eq!(
        after_quota.unpinned_track_count, 1,
        "only the currently active playing track should remain after tiny quota eviction"
    );
    assert_eq!(after_quota.unpinned_bytes, exact_len);

    // clear_unpinned_cache while playing must ALSO protect the active playing track
    let after_clear_playing = app.clear_unpinned_cache().unwrap();
    assert_eq!(
        after_clear_playing.unpinned_track_count, 1,
        "clear_unpinned_cache must not delete the currently active playing track"
    );

    // Stop playback, then clear_unpinned_cache -> now active track is cleared cleanly
    app.send_audio_command(AudioCommand::Stop);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let after_stop_clear = app.clear_unpinned_cache().unwrap();
    assert_eq!(after_stop_clear.unpinned_track_count, 0);
    assert_eq!(after_stop_clear.unpinned_bytes, 0);
}
