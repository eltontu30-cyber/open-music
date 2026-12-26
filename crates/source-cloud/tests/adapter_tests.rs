//! Adapter-level Axum mock tests for Dropbox, OneDrive, Google Drive, and S3.

use axum::extract::{Form, Query, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use core_model::{FileSystemSource, SourceError, SourceId, TokenProvider};
use serde_json::{json, Value};
use source_cloud::oauth::{OAuthConfig, OAuthTokens};
use source_cloud::{
    DropboxConfig, DropboxSource, GoogleDriveConfig, GoogleDriveSource, InMemoryTokenProvider,
    OneDriveConfig, OneDriveSource, S3Config, S3Source,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::test]
async fn test_dropbox_non_root_path_and_401_refresh_retry() {
    let refresh_hits = Arc::new(AtomicUsize::new(0));
    let refresh_hits_srv = refresh_hits.clone();

    let app = Router::new()
        .route(
            "/oauth/token",
            post(move |Form(form): Form<HashMap<String, String>>| {
                let hits = refresh_hits_srv.clone();
                async move {
                    assert_eq!(
                        form.get("grant_type").map(String::as_str),
                        Some("refresh_token")
                    );
                    hits.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "dbx-fresh",
                            "refresh_token": "dbx-rt",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        })),
                    )
                }
            }),
        )
        .route(
            "/2/files/list_folder",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer dbx-fresh" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})));
                }
                assert_eq!(body.get("path").and_then(Value::as_str), Some("/Music"));
                (
                    StatusCode::OK,
                    Json(json!({
                        "entries": [{
                            ".tag": "file",
                            "name": "Track.flac",
                            "path_display": "/Music/Track.flac",
                            "size": 1024
                        }],
                        "cursor": "c1",
                        "has_more": false
                    })),
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let sid = SourceId::new();
    let tokens = Arc::new(InMemoryTokenProvider::new());
    tokens.set_oauth_tokens(
        sid.clone(),
        OAuthTokens {
            access_token: "dbx-stale".into(),
            refresh_token: Some("dbx-rt".into()),
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig {
            client_id: "dbx-cid".into(),
            auth_endpoint: format!("http://{addr}/oauth/auth"),
            token_endpoint: format!("http://{addr}/oauth/token"),
            redirect_uri: "openmusic://cb".into(),
            scopes: vec![],
        },
    );

    let src = DropboxSource::new(
        sid.clone(),
        DropboxConfig {
            client_id: "dbx-cid".into(),
            root_path: Some("/Music/".into()),
            api_base_url: Some(format!("http://{addr}/2")),
            content_base_url: Some(format!("http://{addr}/2")),
        },
        tokens.clone(),
    )
    .unwrap();

    assert_eq!(src.to_dropbox_path("/"), "/Music");
    assert_eq!(src.to_dropbox_path("/Jazz/01.flac"), "/Music/Jazz/01.flac");

    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "/Track.flac");
    assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
    assert_eq!(tokens.get_access_token(&sid).await.unwrap(), "dbx-fresh");
}

#[tokio::test]
async fn test_onedrive_root_prefix_and_401_refresh() {
    let refresh_hits = Arc::new(AtomicUsize::new(0));
    let refresh_hits_srv = refresh_hits.clone();

    let app = Router::new()
        .route(
            "/oauth/token",
            post(move || {
                let hits = refresh_hits_srv.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "access_token": "od-fresh",
                        "refresh_token": "od-rt",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    }))
                }
            }),
        )
        .fallback(|req: Request| async move {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if auth != "Bearer od-fresh" {
                return Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .body(axum::body::Body::empty())
                    .unwrap();
            }
            if req.uri().path() == "/v1.0/me/drive/root:/Music/FLAC:/children" {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(
                        json!({
                            "value": [{
                                "name": "Song.flac",
                                "size": 2048,
                                "file": { "mimeType": "audio/flac" }
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(axum::body::Body::empty())
                .unwrap()
        });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let sid = SourceId::new();
    let tokens = Arc::new(InMemoryTokenProvider::new());
    tokens.set_oauth_tokens(
        sid.clone(),
        OAuthTokens {
            access_token: "od-stale".into(),
            refresh_token: Some("od-rt".into()),
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig {
            client_id: "od-cid".into(),
            auth_endpoint: format!("http://{addr}/oauth/auth"),
            token_endpoint: format!("http://{addr}/oauth/token"),
            redirect_uri: "openmusic://cb".into(),
            scopes: vec![],
        },
    );

    let src = OneDriveSource::new(
        sid,
        OneDriveConfig {
            client_id: "od-cid".into(),
            root_path: Some("/Music/FLAC".into()),
            api_base_url: Some(format!("http://{addr}/v1.0")),
        },
        tokens,
    )
    .unwrap();

    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, "/Song.flac");
    assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_gdrive_nested_folder_resolution_and_s3_401_no_refresh() {
    let app = Router::new().fallback(
        |Query(q): Query<HashMap<String, String>>, req: Request| async move {
            let query_q = q.get("q").map(String::as_str).unwrap_or("");
            if req.uri().path() == "/drive/v3/files" {
                let body = if query_q.contains("'root'") && query_q.contains("Albums") {
                    json!({
                        "files": [{
                            "id": "folder-albums",
                            "name": "Albums",
                            "mimeType": "application/vnd.google-apps.folder"
                        }]
                    })
                } else if query_q.contains("'folder-albums'") {
                    json!({
                        "files": [{
                            "id": "file-nested",
                            "name": "Nested.flac",
                            "mimeType": "audio/flac",
                            "size": 512
                        }]
                    })
                } else {
                    json!({ "files": [] })
                };
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .body(axum::body::Body::empty())
                .unwrap()
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let tokens = Arc::new(InMemoryTokenProvider::new());
    let gd_id = SourceId::new();
    tokens.set_oauth_tokens(
        gd_id.clone(),
        OAuthTokens {
            access_token: "gd-ok".into(),
            refresh_token: None,
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig::google_drive("gd-cid", "openmusic://cb"),
    );

    let gd = GoogleDriveSource::new(
        gd_id,
        GoogleDriveConfig {
            client_id: "gd-cid".into(),
            root_folder_id: None,
            api_base_url: Some(format!("http://{addr}/drive/v3")),
        },
        tokens.clone(),
    )
    .unwrap();

    let nested = gd.list_dir("/Albums").await.unwrap();
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0].path, "/Albums/Nested.flac");

    let s3_id = SourceId::new();
    tokens.set_s3_secret(s3_id.clone(), "secret-key".into());
    let s3 = S3Source::new(
        s3_id,
        S3Config {
            endpoint: format!("http://{addr}"),
            region: "us-east-1".into(),
            bucket: "bkt".into(),
            prefix: None,
            access_key_id: "AKIA".into(),
            path_style: true,
        },
        tokens,
    )
    .unwrap();
    let err = s3.list_dir("/").await.unwrap_err();
    assert!(matches!(err, SourceError::Auth(_)));
}

#[tokio::test]
async fn test_onedrive_caches_download_url_and_falls_back_on_expiry() {
    let payload = Arc::new((0..4096u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
    let cdn_hits = Arc::new(AtomicUsize::new(0));
    let content_hits = Arc::new(AtomicUsize::new(0));
    let expire_cdn = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cdn_url = format!("http://{addr}/cdn/direct-file-1");

    let payload_srv = payload.clone();
    let cdn_hits_srv = cdn_hits.clone();
    let content_hits_srv = content_hits.clone();
    let expire_cdn_srv = expire_cdn.clone();
    let cdn_url_srv = cdn_url.clone();

    let app = Router::new().fallback(move |req: Request| {
        let data = payload_srv.clone();
        let cdn_hits = cdn_hits_srv.clone();
        let content_hits = content_hits_srv.clone();
        let expire_cdn = expire_cdn_srv.clone();
        let cdn_url = cdn_url_srv.clone();
        async move {
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let headers = req.headers().clone();

            if path == "/v1.0/me/drive/root/children" {
                assert!(query.contains("$top=999"), "missing $top=999 in {query}");
                assert!(
                    query.contains("$select="),
                    "missing $select projection in {query}"
                );
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(
                        json!({
                            "value": [{
                                "name": "FastTrack.flac",
                                "size": 4096,
                                "eTag": "\"od-etag-fast\"",
                                "file": { "mimeType": "audio/flac" },
                                "@microsoft.graph.downloadUrl": cdn_url
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap();
            }

            let serve_range = |hdrs: &HeaderMap, bytes: &[u8]| {
                let raw = hdrs.get("range").unwrap().to_str().unwrap();
                let (s, e) = raw.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                let start: usize = s.parse().unwrap();
                let end: usize = e.parse::<usize>().unwrap().min(bytes.len() - 1);
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(
                        "Content-Range",
                        format!("bytes {start}-{end}/{}", bytes.len()),
                    )
                    .body(axum::body::Body::from(bytes[start..=end].to_vec()))
                    .unwrap()
            };

            if path == "/cdn/direct-file-1" {
                assert!(
                    !headers.contains_key("authorization"),
                    "pre-authenticated downloadUrl must not send Authorization header"
                );
                cdn_hits.fetch_add(1, Ordering::SeqCst);
                if expire_cdn.load(Ordering::SeqCst) {
                    return Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(axum::body::Body::empty())
                        .unwrap();
                }
                return serve_range(&headers, &data);
            }

            if path == "/v1.0/me/drive/root:/FastTrack.flac:/content" {
                content_hits.fetch_add(1, Ordering::SeqCst);
                return serve_range(&headers, &data);
            }

            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(axum::body::Body::empty())
                .unwrap()
        }
    });

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let sid = SourceId::new();
    let tokens = Arc::new(InMemoryTokenProvider::new());
    tokens.set_oauth_tokens(
        sid.clone(),
        OAuthTokens {
            access_token: "od-ok".into(),
            refresh_token: None,
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig::onedrive("od-cid", "openmusic://cb"),
    );

    let src = OneDriveSource::new(
        sid,
        OneDriveConfig {
            client_id: "od-cid".into(),
            root_path: None,
            api_base_url: Some(format!("http://{addr}/v1.0")),
        },
        tokens,
    )
    .unwrap();

    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(entries.len(), 1);

    // 1. Direct CDN hit avoids /content
    let slice1 = src.read_range("/FastTrack.flac", 0, 256).await.unwrap();
    assert_eq!(&slice1[..], &payload[..256]);
    assert_eq!(cdn_hits.load(Ordering::SeqCst), 1);
    assert_eq!(content_hits.load(Ordering::SeqCst), 0);

    // 2. When downloadUrl expires (401), automatically evicts and falls back to /content
    expire_cdn.store(true, Ordering::SeqCst);
    let slice2 = src.read_range("/FastTrack.flac", 256, 256).await.unwrap();
    assert_eq!(&slice2[..], &payload[256..512]);
    assert_eq!(cdn_hits.load(Ordering::SeqCst), 2);
    assert_eq!(content_hits.load(Ordering::SeqCst), 1);

    // 3. Subsequent read skips evicted downloadUrl and hits /content directly
    let slice3 = src.read_range("/FastTrack.flac", 512, 128).await.unwrap();
    assert_eq!(&slice3[..], &payload[512..640]);
    assert_eq!(cdn_hits.load(Ordering::SeqCst), 2);
    assert_eq!(content_hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_gdrive_path_cache_batch_guard_flushes_once_and_429_recovers() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = calls.clone();

    let app = Router::new().fallback(
        move |Query(q): Query<HashMap<String, String>>, req: Request| {
            let calls = calls_srv.clone();
            async move {
                if req.uri().path() != "/drive/v3/files" {
                    return Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(axum::body::Body::empty())
                        .unwrap();
                }
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Simulate 429 rate-limit with Retry-After: 0 on first call
                    return Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header("Retry-After", "0")
                        .body(axum::body::Body::empty())
                        .unwrap();
                }
                let query_q = q.get("q").map(String::as_str).unwrap_or("");
                let body = if query_q.contains("'root'") {
                    json!({
                        "files": [
                            { "id": "f-a", "name": "DirA", "mimeType": "application/vnd.google-apps.folder" },
                            { "id": "f-b", "name": "DirB", "mimeType": "application/vnd.google-apps.folder" }
                        ]
                    })
                } else if query_q.contains("'f-a'") {
                    json!({
                        "files": [
                            { "id": "t-1", "name": "01.flac", "mimeType": "audio/flac", "size": "100" }
                        ]
                    })
                } else {
                    json!({
                        "files": [
                            { "id": "t-2", "name": "02.flac", "mimeType": "audio/flac", "size": "200" }
                        ]
                    })
                };
                Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap()
            }
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let tokens = Arc::new(InMemoryTokenProvider::new());
    let gd_id = SourceId::new();
    tokens.set_oauth_tokens(
        gd_id.clone(),
        OAuthTokens {
            access_token: "gd-ok".into(),
            refresh_token: None,
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig::google_drive("gd-cid", "openmusic://cb"),
    );

    let gd = Arc::new(
        GoogleDriveSource::new(
            gd_id,
            GoogleDriveConfig {
                client_id: "gd-cid".into(),
                root_folder_id: None,
                api_base_url: Some(format!("http://{addr}/drive/v3")),
            },
            tokens,
        )
        .unwrap(),
    );

    let persist_calls = Arc::new(AtomicUsize::new(0));
    let persist_last_len = Arc::new(AtomicUsize::new(0));
    let persist_calls_cb = persist_calls.clone();
    let persist_last_len_cb = persist_last_len.clone();
    gd.set_on_path_cache_changed(Arc::new(move |map| {
        persist_calls_cb.fetch_add(1, Ordering::SeqCst);
        persist_last_len_cb.store(map.len(), Ordering::SeqCst);
    }));

    {
        let _guard = gd.begin_path_cache_batch();
        let root_entries = gd.list_dir("/").await.unwrap();
        assert_eq!(root_entries.len(), 2);
        let a_entries = gd.list_dir("/DirA").await.unwrap();
        assert_eq!(a_entries.len(), 1);
        let b_entries = gd.list_dir("/DirB").await.unwrap();
        assert_eq!(b_entries.len(), 1);
        // Zero persist callbacks fired while batch guard is active
        assert_eq!(persist_calls.load(Ordering::SeqCst), 0);
    }

    // Exactly one flush after dropping the batch guard, containing all 4 entries
    assert_eq!(persist_calls.load(Ordering::SeqCst), 1);
    assert_eq!(persist_last_len.load(Ordering::SeqCst), 4);
    assert!(
        calls.load(Ordering::SeqCst) >= 4,
        "429 retry should have run"
    );
}
