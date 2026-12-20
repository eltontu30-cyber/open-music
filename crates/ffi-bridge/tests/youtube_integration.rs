#![cfg(feature = "youtube-source")]

use axum::extract::{Query, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use chrono::{Duration, Utc};
use core_model::{FileSystemSource, ResolvedStream, SourceId, SourceKind};
use ffi_bridge::youtube::{import_youtube_playlist, YouTubeRangeSource};
use serde_json::json;
use source_youtube::{YouTubeConfig, YouTubeSource};
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use storage_db::LibraryDb;
use stream_cache::{CachedStreamReader, ChunkedStreamCache};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::runtime::Handle;

#[tokio::test]
async fn test_import_youtube_playlist_persists_source_playlist_and_ordered_tracks() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let router = Router::new().route(
        "/playlist",
        get(|Query(params): Query<HashMap<String, String>>| async move {
            assert_eq!(params.get("list").map(String::as_str), Some("PL_INT_01"));
            let data = json!({
                "metadata": {
                    "playlistMetadataRenderer": {
                        "title": "Integration Mix",
                        "description": "End-to-end DB import"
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
                                                        "contents": [
                                                            {
                                                                "playlistVideoRenderer": {
                                                                    "videoId": "vid_alpha",
                                                                    "title": { "simpleText": "Alpha Song" },
                                                                    "shortBylineText": { "runs": [{ "text": "Artist Alpha" }] },
                                                                    "lengthSeconds": "120"
                                                                }
                                                            },
                                                            {
                                                                "playlistVideoRenderer": {
                                                                    "videoId": "vid_beta",
                                                                    "title": { "simpleText": "Beta Song" },
                                                                    "shortBylineText": { "runs": [{ "text": "Artist Beta" }] },
                                                                    "lengthSeconds": "240"
                                                                }
                                                            }
                                                        ]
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
    );

    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let dir = tempdir().unwrap();
    let db = LibraryDb::open_in_memory(dir.path()).unwrap();
    let source = YouTubeSource::new(
        SourceId::new(),
        YouTubeConfig {
            base_url: Some(base_url),
            user_agent: None,
        },
    )
    .unwrap();

    let (src_rec, playlist, tracks) = import_youtube_playlist(
        &db,
        &source,
        None,
        "https://www.youtube.com/playlist?list=PL_INT_01",
    )
    .await
    .unwrap();

    assert_eq!(src_rec.kind, SourceKind::YouTube);
    assert_eq!(src_rec.name, "Integration Mix");
    assert_eq!(playlist.external_id.as_deref(), Some("PL_INT_01"));
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].remote_key, "vid_alpha");
    assert_eq!(tracks[0].codec.as_deref(), Some("AAC"));
    assert_eq!(tracks[1].remote_key, "vid_beta");

    let db_tracks = db.list_playlist_tracks(&playlist.id).unwrap();
    assert_eq!(db_tracks.len(), 2);
    assert_eq!(db_tracks[0].title, "Alpha Song");
    assert_eq!(db_tracks[1].title, "Beta Song");

    // Re-importing updates cleanly without duplicating rows
    let (_src2, playlist2, tracks2) =
        import_youtube_playlist(&db, &source, Some("Custom Name".into()), "PL_INT_01")
            .await
            .unwrap();
    assert_eq!(playlist2.id, playlist.id);
    assert_eq!(playlist2.name, "Custom Name");
    assert_eq!(tracks2[0].id, tracks[0].id);
    assert_eq!(db.list_playlists().unwrap().len(), 1);
    assert_eq!(db.count_tracks_by_source(&src_rec.id).unwrap(), 2);
}

#[tokio::test]
async fn test_youtube_range_source_expiry_refresh_403_retry_and_stream_cache() {
    let payload: Vec<u8> = (0..(300 * 1024usize))
        .map(|i| ((i * 7 + 13) % 251) as u8)
        .collect();
    let payload_arc = Arc::new(payload.clone());

    let resolve_gen = Arc::new(AtomicUsize::new(0));
    let cdn_403_injected = Arc::new(AtomicUsize::new(0));
    let seen_ua_count = Arc::new(AtomicUsize::new(0));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let base_for_watch = base_url.clone();
    let resolve_gen_watch = resolve_gen.clone();
    let payload_cdn = payload_arc.clone();
    let cdn_403_clone = cdn_403_injected.clone();
    let seen_ua_clone = seen_ua_count.clone();

    let router = Router::new()
        .route(
            "/watch",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let gen = resolve_gen_watch.fetch_add(1, Ordering::SeqCst);
                let base = base_for_watch.clone();
                async move {
                    let vid = params.get("v").cloned().unwrap_or_default();
                    let expire_ts = Utc::now().timestamp() + 3600;
                    // Omit contentLength on gen 0 so stat() exercises HEAD / Range probe fallback!
                    let format_obj = if gen == 0 {
                        json!({
                            "itag": 140,
                            "url": format!("{base}/cdn/{vid}?gen={gen}&expire={expire_ts}"),
                            "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                            "bitrate": 128000
                        })
                    } else {
                        json!({
                            "itag": 140,
                            "url": format!("{base}/cdn/{vid}?gen={gen}&expire={expire_ts}"),
                            "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                            "bitrate": 128000,
                            "contentLength": payload_len_str()
                        })
                    };
                    let player = json!({
                        "playabilityStatus": { "status": "OK" },
                        "streamingData": {
                            "adaptiveFormats": [format_obj]
                        }
                    });
                    format!("<html><script>var ytInitialPlayerResponse = {player};</script></html>")
                }
            }),
        )
        .route(
            "/cdn/:vid",
            get(
                move |Query(params): Query<HashMap<String, String>>, req: Request| {
                    let data = payload_cdn.clone();
                    let injected = cdn_403_clone.clone();
                    let ua_counter = seen_ua_clone.clone();
                    async move {
                        let headers: &HeaderMap = req.headers();
                        if headers.get("user-agent").and_then(|v| v.to_str().ok())
                            == Some("OpenMusicBridgeUA/2.0")
                        {
                            ua_counter.fetch_add(1, Ordering::SeqCst);
                        }

                        let gen = params
                            .get("gen")
                            .and_then(|s| s.parse::<usize>().ok())
                            .unwrap_or(0);

                        // Inject one HTTP 403 on the very first gen=0 range GET (not HEAD / bytes=0-0 probe)
                        if let Some(range) = headers.get("range").and_then(|v| v.to_str().ok()) {
                            if gen == 0
                                && range != "bytes=0-0"
                                && injected.fetch_add(1, Ordering::SeqCst) == 0
                            {
                                return Response::builder()
                                    .status(StatusCode::FORBIDDEN)
                                    .body(axum::body::Body::empty())
                                    .unwrap();
                            }

                            let range_spec = range.trim_start_matches("bytes=");
                            let mut parts = range_spec.split('-');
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
                                .header(
                                    "Content-Range",
                                    format!("bytes {start}-{end}/{}", data.len()),
                                )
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
                },
            )
            .head(move |req: Request| {
                // Force HEAD to return 405 without Content-Length so stat() tests the GET bytes=0-0 Content-Range fallback!
                let _ = req;
                async move {
                    Response::builder()
                        .status(StatusCode::METHOD_NOT_ALLOWED)
                        .body(axum::body::Body::empty())
                        .unwrap()
                }
            }),
        );

    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let yt = Arc::new(
        YouTubeSource::new(
            SourceId::new(),
            YouTubeConfig {
                base_url: Some(base_url.clone()),
                user_agent: Some("OpenMusicBridgeUA/2.0".into()),
            },
        )
        .unwrap(),
    );

    let range_source = Arc::new(YouTubeRangeSource::new(yt));

    // Seed an already-near-expiry cached entry first to verify proactive expiry refresh!
    range_source.put_cached_stream(
        "vid_stream",
        ResolvedStream {
            url: format!("{base_url}/cdn/stale"),
            headers: HashMap::new(),
            content_length: Some(999),
            mime_type: Some("audio/mp4".into()),
            expires_at: Some(Utc::now() + Duration::seconds(10)), // <= 30s safety margin
            supports_range: true,
            loudness_db: None,
            rg_track_gain_db: None,
        },
    );

    // stat() must detect near-expiry, resolve gen=0, and probe length via GET bytes=0-0 Content-Range
    let entry = range_source.stat("vid_stream").await.unwrap();
    assert_eq!(entry.size, Some(payload.len() as u64));
    assert_eq!(entry.content_type.as_deref(), Some("audio/mp4"));
    assert_eq!(resolve_gen.load(Ordering::SeqCst), 1);

    // Feed YouTubeRangeSource into ChunkedStreamCache + CachedStreamReader;
    // first range read hits 403 on gen=0 -> refreshes to gen=1 -> retries & succeeds!
    let cache_dir = tempdir().unwrap();
    let cache = ChunkedStreamCache::open(
        range_source.clone(),
        "vid_stream".to_string(),
        payload.len() as u64,
        cache_dir.path().join("yt.cache"),
        64 * 1024,
        1,
    )
    .unwrap();

    let rt = Handle::current();
    let mut reader = CachedStreamReader::new(cache, rt);
    let read_back = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        out
    })
    .await
    .unwrap();

    assert_eq!(read_back, payload);
    assert_eq!(cdn_403_injected.load(Ordering::SeqCst), 1);
    assert_eq!(resolve_gen.load(Ordering::SeqCst), 2);
    assert!(seen_ua_count.load(Ordering::SeqCst) > 0);
}

fn payload_len_str() -> String {
    (300 * 1024usize).to_string()
}

#[tokio::test]
#[ignore = "requires live YouTube network access"]
async fn live_youtube_playlist_import_and_symphonia_decode() {
    let dir = tempdir().unwrap();
    let app = ffi_bridge::OpenMusicApp::open(dir.path()).unwrap();
    let target = std::env::var("OPEN_MUSIC_YT_PLAYLIST")
        .unwrap_or_else(|_| "PLMC9KNkIncKtPzgY-5rmhvj7fax8fdxoj".to_string());

    let playlist = app.import_youtube_playlist(target, None).await.unwrap();
    let tracks = app.list_playlist_tracks(&playlist.id).unwrap();
    println!(
        "[live YouTube] imported playlist '{}' with {} tracks; first='{}' ({})",
        playlist.name,
        tracks.len(),
        tracks[0].title,
        tracks[0].remote_key
    );
    assert!(!tracks.is_empty());

    // Decode a known unthrottled live YouTube M4A stream end-to-end via
    // YouTubeRangeSource -> ChunkedStreamCache -> Symphonia (44.1kHz stereo AAC).
    let sample_vid = std::env::var("OPEN_MUSIC_YT_VIDEO").unwrap_or_else(|_| "dQw4w9WgXcQ".into());
    let yt = Arc::new(YouTubeSource::new(SourceId::new(), YouTubeConfig::default()).unwrap());
    let range_source = Arc::new(YouTubeRangeSource::new(yt));
    let entry = range_source.stat(&sample_vid).await.unwrap();
    let total_size = entry.size.expect("YouTube stream should report length");
    let cache = ChunkedStreamCache::open(
        range_source,
        sample_vid.clone(),
        total_size,
        dir.path().join("live_yt.cache"),
        256 * 1024,
        2,
    )
    .unwrap();
    let reader = CachedStreamReader::new(cache, Handle::current());
    let (sample_rate, channels, frames) = tokio::task::spawn_blocking(move || {
        audio_engine::decode_stream_summary(reader, Some("m4a")).unwrap()
    })
    .await
    .unwrap();
    println!(
        "[live YouTube] decoded '{sample_vid}': size={total_size}B sample_rate={sample_rate}Hz channels={channels} total_frames={frames}"
    );
    assert!(sample_rate >= 22_050);
    assert!(channels >= 1);
    assert!(frames > 44_100);
}
