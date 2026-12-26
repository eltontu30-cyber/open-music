//! Integration tests for `source-cloud` and `ffi-bridge::cloud` against local Axum mock servers.

use audio_engine::decode_stream_summary;
use axum::extract::{Form, Query, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use core_model::{SourceError, SourceId, SourceKind, SourceRecord, TokenProvider};
use ffi_bridge::cloud::{
    build_cloud_fs_source, CloudAuthManager, InMemoryTokenProvider, TokenEntry,
};
use metadata_scanner::MetadataScanner;
use serde_json::{json, Value};
use source_cloud::oauth::{OAuthConfig, OAuthTokens};
use source_cloud::{DropboxConfig, GoogleDriveConfig, OneDriveConfig, S3Config};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use storage_db::LibraryDb;
use stream_cache::{CachedStreamReader, ChunkedStreamCache, SparseRangeReader};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::runtime::Handle;

fn build_demo_wav() -> Vec<u8> {
    let sample_rate: u32 = 44_100;
    let frames = 22_050usize; // 0.5s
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
        let v = (((i as f32 / sample_rate as f32) * 440.0 * std::f32::consts::TAU).sin() * 10_000.0)
            as i16;
        out.extend_from_slice(&v.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn parse_range_header(headers: &HeaderMap, total_len: usize) -> Option<(usize, usize)> {
    let raw = headers.get("range")?.to_str().ok()?;
    let spec = raw.strip_prefix("bytes=")?;
    let (s, e) = spec.split_once('-')?;
    let start: usize = s.parse().ok()?;
    let end: usize = e.parse::<usize>().ok()?.min(total_len.saturating_sub(1));
    if start > end || start >= total_len {
        return None;
    }
    Some((start, end))
}

#[tokio::test]
async fn test_pkce_manager_csrf_state_and_token_hydration() {
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let refresh_calls_srv = refresh_calls.clone();

    let app = Router::new().route(
        "/oauth/token",
        post(move |Form(form): Form<HashMap<String, String>>| {
            let refresh_calls = refresh_calls_srv.clone();
            async move {
                assert!(
                    !form.contains_key("client_secret"),
                    "public PKCE flow must not transmit client_secret"
                );
                match form.get("grant_type").map(String::as_str) {
                    Some("authorization_code") => (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "initial-access",
                            "refresh_token": "refresh-tok-1",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        })),
                    ),
                    Some("refresh_token") => {
                        refresh_calls.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            Json(json!({
                                "access_token": "refreshed-access",
                                "refresh_token": "refresh-tok-2",
                                "expires_in": 3600,
                                "token_type": "Bearer"
                            })),
                        )
                    }
                    _ => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": "unsupported_grant_type"})),
                    ),
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let provider = Arc::new(InMemoryTokenProvider::new());
    let callback_count = Arc::new(AtomicUsize::new(0));
    let cb_count_clone = callback_count.clone();
    provider.set_on_token_refreshed(Arc::new(move |_sid, entry| {
        if let TokenEntry::OAuth(bundle) = entry {
            assert_eq!(bundle.tokens.access_token, "refreshed-access");
            cb_count_clone.fetch_add(1, Ordering::SeqCst);
        }
    }));

    let manager = CloudAuthManager::new(provider.clone());
    let oauth_cfg = OAuthConfig {
        client_id: "user-custom-client-id".into(),
        auth_endpoint: format!("http://{addr}/oauth/authorize"),
        token_endpoint: format!("http://{addr}/oauth/token"),
        redirect_uri: "openmusic://oauth".into(),
        scopes: vec!["drive.readonly".into()],
    };

    // 1. CSRF state mismatch MUST fail with SourceError::Auth
    let bad_sid = SourceId::new();
    let start_bad = manager
        .start_cloud_pkce(bad_sid.clone(), SourceKind::GoogleDrive, oauth_cfg.clone())
        .unwrap();
    let err = manager
        .finish_cloud_pkce(&start_bad.session_id, "tampered-state", "auth-code")
        .await
        .unwrap_err();
    assert!(
        matches!(err, SourceError::Auth(ref msg) if msg.contains("state mismatch")),
        "expected state mismatch Auth error, got: {err:?}"
    );
    assert!(provider.get_access_token(&bad_sid).await.is_err());

    // 2. Valid PKCE flow succeeds and hydrates InMemoryTokenProvider
    let sid = SourceId::new();
    let start_ok = manager
        .start_cloud_pkce(sid.clone(), SourceKind::GoogleDrive, oauth_cfg.clone())
        .unwrap();
    assert!(start_ok
        .authorize_url
        .contains("code_challenge_method=S256"));
    let (done_id, done_kind, tokens) = manager
        .finish_cloud_pkce(&start_ok.session_id, &start_ok.state, "auth-code")
        .await
        .unwrap();
    assert_eq!(done_id, sid);
    assert_eq!(done_kind, SourceKind::GoogleDrive);
    assert_eq!(tokens.access_token, "initial-access");

    // 3. Export -> new provider hydrate -> refresh triggers on_token_refreshed hook
    let exported_json = provider.export_source_tokens_json(&sid).unwrap().unwrap();
    let restored = Arc::new(InMemoryTokenProvider::new());
    let restored_cb_hits = Arc::new(AtomicUsize::new(0));
    let restored_cb_clone = restored_cb_hits.clone();
    restored.set_on_token_refreshed(Arc::new(move |_, _| {
        restored_cb_clone.fetch_add(1, Ordering::SeqCst);
    }));
    restored
        .hydrate_source_tokens_json(sid.clone(), &exported_json)
        .unwrap();
    assert_eq!(
        restored.get_access_token(&sid).await.unwrap(),
        "initial-access"
    );

    let new_tok = restored.refresh_access_token(&sid).await.unwrap();
    assert_eq!(new_tok, "refreshed-access");
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
    assert_eq!(restored_cb_hits.load(Ordering::SeqCst), 1);

    // 4. Remove tokens clears access
    assert!(restored.remove_tokens(&sid).is_some());
    assert!(restored.get_access_token(&sid).await.is_err());
}

#[tokio::test]
async fn test_google_drive_pagination_and_401_single_refresh() {
    let wav = Arc::new(build_demo_wav());
    let wav_dl = wav.clone();

    let app = Router::new()
        .route(
            "/oauth/token",
            post(|Form(form): Form<HashMap<String, String>>| async move {
                assert_eq!(
                    form.get("grant_type").map(String::as_str),
                    Some("refresh_token")
                );
                (
                    StatusCode::OK,
                    Json(json!({
                        "access_token": "gd-fresh-token",
                        "refresh_token": "gd-refresh",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    })),
                )
            }),
        )
        .route(
            "/drive/v3/files",
            get(
                |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != "Bearer gd-fresh-token" {
                        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})));
                    }
                    let query_str = q.get("q").cloned().unwrap_or_default();
                    if query_str.contains("name = '01_Track.wav'") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "files": [{
                                    "id": "file-wav-1",
                                    "name": "01_Track.wav",
                                    "mimeType": "audio/wav",
                                    "size": "88244",
                                    "md5Checksum": "etag-wav-1"
                                }]
                            })),
                        );
                    }
                    if q.get("pageToken").map(String::as_str) == Some("page-2") {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "files": [{
                                    "id": "file-wav-1",
                                    "name": "01_Track.wav",
                                    "mimeType": "audio/wav",
                                    "size": "88244",
                                    "md5Checksum": "etag-wav-1"
                                }]
                            })),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "nextPageToken": "page-2",
                                "files": [{
                                    "id": "dir-1",
                                    "name": "Albums",
                                    "mimeType": "application/vnd.google-apps.folder"
                                }]
                            })),
                        )
                    }
                },
            ),
        )
        .route(
            "/drive/v3/files/:file_id",
            get(
                move |headers: HeaderMap, Query(q): Query<HashMap<String, String>>| {
                    let data = wav_dl.clone();
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth != "Bearer gd-fresh-token" {
                            return Response::builder()
                                .status(StatusCode::UNAUTHORIZED)
                                .body(axum::body::Body::empty())
                                .unwrap();
                        }
                        if q.get("alt").map(String::as_str) == Some("media") {
                            if let Some((start, end)) = parse_range_header(&headers, data.len()) {
                                return Response::builder()
                                    .status(StatusCode::PARTIAL_CONTENT)
                                    .header(
                                        "Content-Range",
                                        format!("bytes {start}-{end}/{}", data.len()),
                                    )
                                    .body(axum::body::Body::from(data[start..=end].to_vec()))
                                    .unwrap();
                            }
                            return Response::builder()
                                .status(StatusCode::OK)
                                .body(axum::body::Body::from(data.to_vec()))
                                .unwrap();
                        }
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "application/json")
                            .body(axum::body::Body::from(
                                json!({
                                    "id": "file-wav-1",
                                    "name": "01_Track.wav",
                                    "mimeType": "audio/wav",
                                    "size": data.len().to_string(),
                                    "md5Checksum": "etag-wav-1"
                                })
                                .to_string(),
                            ))
                            .unwrap()
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let source_id = SourceId::new();
    let tokens = Arc::new(InMemoryTokenProvider::new());
    tokens.set_oauth_tokens(
        source_id.clone(),
        OAuthTokens {
            access_token: "gd-expired-token".into(),
            refresh_token: Some("gd-refresh".into()),
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig {
            client_id: "gd-cid".into(),
            auth_endpoint: format!("http://{addr}/oauth/auth"),
            token_endpoint: format!("http://{addr}/oauth/token"),
            redirect_uri: "openmusic://cb".into(),
            scopes: vec![],
        },
    );

    let record = SourceRecord {
        id: source_id.clone(),
        kind: SourceKind::GoogleDrive,
        name: "My GDrive".into(),
        config_json: serde_json::to_string(&GoogleDriveConfig {
            client_id: "gd-cid".into(),
            root_folder_id: Some("root".into()),
            api_base_url: Some(format!("http://{addr}/drive/v3")),
        })
        .unwrap(),
        created_at: Utc::now(),
        last_synced_at: None,
    };
    let src = build_cloud_fs_source(&record, tokens.clone()).unwrap();

    // First call triggers 401 -> single refresh -> retry succeeds!
    src.test_connection().await.unwrap();
    assert_eq!(
        tokens.get_access_token(&source_id).await.unwrap(),
        "gd-fresh-token"
    );

    // Pagination collects both pages
    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "01_Track.wav");
    assert_eq!(entries[0].size, Some(wav.len() as u64));
    assert_eq!(entries[1].name, "Albums");
    assert!(entries[1].is_dir);

    let st = src.stat("/01_Track.wav").await.unwrap();
    assert_eq!(st.size, Some(wav.len() as u64));

    let slice = src.read_range("/01_Track.wav", 0, 44).await.unwrap();
    assert_eq!(&slice[..], &wav[..44]);
}

#[tokio::test]
async fn test_double_401_returns_auth_error_after_single_refresh() {
    let refresh_count = Arc::new(AtomicUsize::new(0));
    let refresh_count_srv = refresh_count.clone();

    let app = Router::new()
        .route(
            "/oauth/token",
            post(move || {
                let count = refresh_count_srv.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "still-bad-token",
                            "refresh_token": "refresh-tok",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        })),
                    )
                }
            }),
        )
        .fallback(|| async { StatusCode::UNAUTHORIZED });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let sid = SourceId::new();
    let provider = Arc::new(InMemoryTokenProvider::new());
    provider.set_oauth_tokens(
        sid.clone(),
        OAuthTokens {
            access_token: "bad-token-1".into(),
            refresh_token: Some("refresh-tok".into()),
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

    let record = SourceRecord {
        id: sid,
        kind: SourceKind::OneDrive,
        name: "Always 401".into(),
        config_json: serde_json::to_string(&OneDriveConfig {
            client_id: "od-cid".into(),
            root_path: None,
            api_base_url: Some(format!("http://{addr}/v1.0")),
        })
        .unwrap(),
        created_at: Utc::now(),
        last_synced_at: None,
    };
    let src = build_cloud_fs_source(&record, provider).unwrap();
    let err = src.list_dir("/").await.unwrap_err();
    assert!(matches!(err, SourceError::Auth(_)), "got {err:?}");
    assert_eq!(
        refresh_count.load(Ordering::SeqCst),
        1,
        "must call refresh_access_token at most once per call"
    );
}

#[tokio::test]
async fn test_onedrive_nextlink_pagination_and_range() {
    let payload = Arc::new((0..8192u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
    let payload_dl = payload.clone();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let next_link = format!("http://{addr}/v1.0/me/drive/root/children?skiptoken=p2");

    let app = Router::new().fallback(move |req: Request| {
        let next_link = next_link.clone();
        let data = payload_dl.clone();
        async move {
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let headers = req.headers().clone();

            if path == "/v1.0/me/drive/root" {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(
                        json!({
                            "name": "root",
                            "folder": { "childCount": 2 }
                        })
                        .to_string(),
                    ))
                    .unwrap();
            }

            if path == "/v1.0/me/drive/root/children" {
                let body = if query.contains("skiptoken=p2") {
                    json!({
                        "value": [{
                            "name": "TrackB.flac",
                            "size": 8192,
                            "eTag": "\"od-etag-b\"",
                            "file": { "mimeType": "audio/flac" }
                        }]
                    })
                } else {
                    json!({
                        "@odata.nextLink": next_link,
                        "value": [{
                            "name": "TrackA.flac",
                            "size": 4096,
                            "eTag": "\"od-etag-a\"",
                            "file": { "mimeType": "audio/flac" }
                        }]
                    })
                };
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap();
            }

            if path == "/v1.0/me/drive/root:/TrackB.flac:/content" {
                let (start, end) = parse_range_header(&headers, data.len()).unwrap();
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(
                        "Content-Range",
                        format!("bytes {start}-{end}/{}", data.len()),
                    )
                    .body(axum::body::Body::from(data[start..=end].to_vec()))
                    .unwrap();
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
            access_token: "od-token".into(),
            refresh_token: None,
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig::onedrive("od-cid", "openmusic://cb"),
    );

    let record = SourceRecord {
        id: sid,
        kind: SourceKind::OneDrive,
        name: "My OneDrive".into(),
        config_json: serde_json::to_string(&OneDriveConfig {
            client_id: "od-cid".into(),
            root_path: None,
            api_base_url: Some(format!("http://{addr}/v1.0")),
        })
        .unwrap(),
        created_at: Utc::now(),
        last_synced_at: None,
    };

    let src = build_cloud_fs_source(&record, tokens).unwrap();
    src.test_connection().await.unwrap();
    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "/TrackA.flac");
    assert_eq!(entries[1].path, "/TrackB.flac");

    let chunk = src.read_range("/TrackB.flac", 128, 512).await.unwrap();
    assert_eq!(&chunk[..], &payload[128..640]);
}

#[tokio::test]
async fn test_dropbox_root_mapping_continue_pagination_and_range() {
    let payload = Arc::new((0..4096u32).map(|i| (i % 199) as u8).collect::<Vec<u8>>());
    let payload_dl = payload.clone();
    let seen_root_empty = Arc::new(AtomicUsize::new(0));
    let seen_root_clone = seen_root_empty.clone();

    let app = Router::new()
        .route(
            "/2/files/list_folder",
            post(move |Json(body): Json<Value>| {
                let seen_root = seen_root_clone.clone();
                async move {
                    let path_val = body.get("path").and_then(Value::as_str).unwrap();
                    assert_eq!(
                        path_val, "",
                        "Dropbox logical '/' MUST map to empty string ''"
                    );
                    seen_root.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "entries": [{
                            ".tag": "folder",
                            "name": "Jazz",
                            "path_display": "/Jazz",
                            "path_lower": "/jazz"
                        }],
                        "cursor": "dbx-cursor-1",
                        "has_more": true
                    }))
                }
            }),
        )
        .route(
            "/2/files/list_folder/continue",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(
                    body.get("cursor").and_then(Value::as_str),
                    Some("dbx-cursor-1")
                );
                Json(json!({
                    "entries": [{
                        ".tag": "file",
                        "name": "BlueTrain.flac",
                        "path_display": "/BlueTrain.flac",
                        "path_lower": "/bluetrain.flac",
                        "size": 4096,
                        "rev": "rev123"
                    }],
                    "cursor": "dbx-cursor-2",
                    "has_more": false
                }))
            }),
        )
        .route(
            "/2/files/get_metadata",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(
                    body.get("path").and_then(Value::as_str),
                    Some("/BlueTrain.flac")
                );
                Json(json!({
                    ".tag": "file",
                    "name": "BlueTrain.flac",
                    "path_display": "/BlueTrain.flac",
                    "size": 4096,
                    "rev": "rev123"
                }))
            }),
        )
        .route(
            "/2/files/download",
            post(move |headers: HeaderMap| {
                let data = payload_dl.clone();
                async move {
                    let arg_raw = headers
                        .get("dropbox-api-arg")
                        .and_then(|v| v.to_str().ok())
                        .unwrap();
                    let arg: Value = serde_json::from_str(arg_raw).unwrap();
                    assert_eq!(
                        arg.get("path").and_then(Value::as_str),
                        Some("/BlueTrain.flac")
                    );

                    let (start, end) = parse_range_header(&headers, data.len()).unwrap();
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(
                            "Content-Range",
                            format!("bytes {start}-{end}/{}", data.len()),
                        )
                        .body(axum::body::Body::from(data[start..=end].to_vec()))
                        .unwrap()
                }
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
            access_token: "dbx-token".into(),
            refresh_token: None,
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig::dropbox("dbx-cid", "openmusic://cb"),
    );

    let record = SourceRecord {
        id: sid,
        kind: SourceKind::Dropbox,
        name: "My Dropbox".into(),
        config_json: serde_json::to_string(&DropboxConfig {
            client_id: "dbx-cid".into(),
            root_path: None,
            api_base_url: Some(format!("http://{addr}/2")),
            content_base_url: Some(format!("http://{addr}/2")),
        })
        .unwrap(),
        created_at: Utc::now(),
        last_synced_at: None,
    };

    let src = build_cloud_fs_source(&record, tokens).unwrap();
    src.test_connection().await.unwrap();
    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(seen_root_empty.load(Ordering::SeqCst), 2);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "/BlueTrain.flac");
    assert_eq!(entries[1].path, "/Jazz");
    assert!(entries[1].is_dir);

    let st = src.stat("/BlueTrain.flac").await.unwrap();
    assert_eq!(st.size, Some(4096));

    let part = src.read_range("/BlueTrain.flac", 200, 300).await.unwrap();
    assert_eq!(&part[..], &payload[200..500]);
}

#[tokio::test]
async fn test_s3_sigv4_pagination_no_refresh_and_stream_cache_scanner() {
    let wav = Arc::new(build_demo_wav());
    let wav_srv = wav.clone();
    let sigv4_seen = Arc::new(AtomicUsize::new(0));
    let sigv4_srv = sigv4_seen.clone();
    let force_403 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let force_403_srv = force_403.clone();

    let app = Router::new().fallback(move |req: Request| {
        let data = wav_srv.clone();
        let sigv4_counter = sigv4_srv.clone();
        let deny = force_403_srv.clone();
        async move {
            let method = req.method().as_str().to_string();
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let headers = req.headers().clone();

            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIAOPENMUSIC/"),
                "missing/invalid AWS SigV4 header: {auth}"
            );
            assert!(auth.contains("SignedHeaders="));
            assert!(auth.contains("Signature="));
            assert!(headers.contains_key("x-amz-date"));
            assert!(headers.contains_key("x-amz-content-sha256"));
            sigv4_counter.fetch_add(1, Ordering::SeqCst);

            if deny.load(Ordering::SeqCst) {
                return Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(axum::body::Body::empty())
                    .unwrap();
            }

            if method == "GET" && path == "/lossless-bucket/" && query.contains("list-type=2") {
                let xml = if query.contains("continuation-token=tok-2") {
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult>
  <IsTruncated>false</IsTruncated>
  <Contents>
    <Key>music/Nocturne_S3.wav</Key>
    <Size>88244</Size>
    <ETag>"s3-etag-1"</ETag>
    <LastModified>2026-12-16T08:00:00Z</LastModified>
  </Contents>
</ListBucketResult>"#
                } else {
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult>
  <IsTruncated>true</IsTruncated>
  <NextContinuationToken>tok-2</NextContinuationToken>
  <CommonPrefixes>
    <Prefix>music/Classical/</Prefix>
  </CommonPrefixes>
</ListBucketResult>"#
                };
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/xml")
                    .body(axum::body::Body::from(xml))
                    .unwrap();
            }

            if path == "/lossless-bucket/music/Nocturne_S3.wav" {
                if method == "HEAD" {
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Length", data.len().to_string())
                        .header("ETag", "\"s3-etag-1\"")
                        .body(axum::body::Body::empty())
                        .unwrap();
                }
                if method == "GET" {
                    if let Some((start, end)) = parse_range_header(&headers, data.len()) {
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(
                                "Content-Range",
                                format!("bytes {start}-{end}/{}", data.len()),
                            )
                            .body(axum::body::Body::from(data[start..=end].to_vec()))
                            .unwrap();
                    }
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
        axum::serve(listener, app).await.unwrap();
    });

    let s3_cfg = S3Config {
        endpoint: format!("http://{addr}"),
        region: "us-east-1".into(),
        bucket: "lossless-bucket".into(),
        prefix: Some("music".into()),
        access_key_id: "AKIAOPENMUSIC".into(),
        path_style: true,
    };
    let config_json = serde_json::to_string(&s3_cfg).unwrap();
    assert!(!config_json.contains("secret"));

    let sid = SourceId::new();
    let tokens = Arc::new(InMemoryTokenProvider::new());
    let refresh_hook_hits = Arc::new(AtomicUsize::new(0));
    let hook_clone = refresh_hook_hits.clone();
    tokens.set_on_token_refreshed(Arc::new(move |_, _| {
        hook_clone.fetch_add(1, Ordering::SeqCst);
    }));
    tokens.set_s3_secret(
        sid.clone(),
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
    );

    let record = SourceRecord {
        id: sid.clone(),
        kind: SourceKind::S3,
        name: "My S3".into(),
        config_json,
        created_at: Utc::now(),
        last_synced_at: None,
    };
    let src = build_cloud_fs_source(&record, tokens.clone()).unwrap();

    // 1. Test connection, pagination, stat, Range read
    src.test_connection().await.unwrap();
    let entries = src.list_dir("/").await.unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "/Classical");
    assert!(entries[0].is_dir);
    assert_eq!(entries[1].path, "/Nocturne_S3.wav");
    assert_eq!(entries[1].size, Some(wav.len() as u64));

    let st = src.stat("/Nocturne_S3.wav").await.unwrap();
    assert_eq!(st.size, Some(wav.len() as u64));

    // 2. SparseRangeReader + MetadataScanner + ChunkedStreamCache + Symphonia decode compatibility
    let dir = tempdir().unwrap();
    let db = Arc::new(LibraryDb::open(dir.path().join("lib.db"), dir.path().join("art")).unwrap());
    db.upsert_source(&record).unwrap();
    let scanner = MetadataScanner::new(db.clone());
    let scan = scanner.scan_source(src.clone(), "/", None).await.unwrap();
    assert_eq!(scan.updated_tracks, 1);

    let tracks = db.list_tracks(10, 0).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].sample_rate, Some(44_100));

    let rt = Handle::current();
    let sparse_src = src.clone();
    let sparse_len = wav.len() as u64;
    let sparse_bytes = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut r = SparseRangeReader::new(sparse_src, "/Nocturne_S3.wav".into(), sparse_len, rt);
        let mut hdr = [0u8; 12];
        r.read_exact(&mut hdr).unwrap();
        assert_eq!(&hdr[..4], b"RIFF");
        r.bytes_fetched()
    })
    .await
    .unwrap();
    assert!(sparse_bytes <= 64 * 1024);

    let cache = ChunkedStreamCache::open(
        src.clone(),
        "/Nocturne_S3.wav".into(),
        wav.len() as u64,
        dir.path().join("s3.cache"),
        16 * 1024,
        2,
    )
    .unwrap();
    let reader = CachedStreamReader::new(cache, Handle::current());
    let (sr, ch, frames) =
        tokio::task::spawn_blocking(move || decode_stream_summary(reader, Some("wav")).unwrap())
            .await
            .unwrap();
    assert_eq!(sr, 44_100);
    assert_eq!(ch, 2);
    assert_eq!(frames, 22_050);
    assert!(sigv4_seen.load(Ordering::SeqCst) >= 5);

    // 3. 403 on S3 must fail immediately without calling OAuth refresh
    force_403.store(true, Ordering::SeqCst);
    let err = src.read_range("/Nocturne_S3.wav", 0, 16).await.unwrap_err();
    assert!(matches!(err, SourceError::Auth(_)));
    assert_eq!(refresh_hook_hits.load(Ordering::SeqCst), 0);
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn mp4_full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(4 + payload.len());
    body.push(version);
    body.extend_from_slice(&flags.to_be_bytes()[1..4]);
    body.extend_from_slice(payload);
    mp4_box(fourcc, &body)
}

fn build_demo_video_mp4(title: Option<&str>, embedded_png: Option<&[u8]>) -> Vec<u8> {
    const AAC_SILENT_FRAME: [u8; 7] = [0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0E];
    let audio_frames: u32 = 4;
    let video_sample = [0x00u8, 0x00, 0x00, 0x02, 0x09, 0x10];

    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(b"isom");
    ftyp_payload.extend_from_slice(&0x0000_0200u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"isomiso2mp41");
    let ftyp = mp4_box(b"ftyp", &ftyp_payload);

    let mut mdat_payload = Vec::new();
    mdat_payload.extend_from_slice(&video_sample);
    let audio_rel_offset = mdat_payload.len() as u32;
    for _ in 0..audio_frames {
        mdat_payload.extend_from_slice(&AAC_SILENT_FRAME);
    }
    let mdat = mp4_box(b"mdat", &mdat_payload);

    let mdat_data_start = (ftyp.len() + 8) as u32;
    let sample_rate: u32 = 44_100;
    let total_audio_samples = audio_frames * 1024;
    let duration_ms = (total_audio_samples * 1000) / sample_rate;

    let mut mvhd_p = Vec::new();
    mvhd_p.extend_from_slice(&0u32.to_be_bytes());
    mvhd_p.extend_from_slice(&0u32.to_be_bytes());
    mvhd_p.extend_from_slice(&1000u32.to_be_bytes());
    mvhd_p.extend_from_slice(&duration_ms.to_be_bytes());
    mvhd_p.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    mvhd_p.extend_from_slice(&0x0100u16.to_be_bytes());
    mvhd_p.extend_from_slice(&[0u8; 10]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        mvhd_p.extend_from_slice(&v.to_be_bytes());
    }
    mvhd_p.extend_from_slice(&[0u8; 24]);
    mvhd_p.extend_from_slice(&3u32.to_be_bytes());
    let mvhd = mp4_full_box(b"mvhd", 0, 0, &mvhd_p);

    let url_box = mp4_full_box(b"url ", 0, 1, &[]);
    let dinf = mp4_box(
        b"dinf",
        &mp4_full_box(
            b"dref",
            0,
            0,
            &[1u32.to_be_bytes().to_vec(), url_box].concat(),
        ),
    );

    // Track 1: Video (vide / avc1)
    let mut v_tkhd_p = Vec::new();
    v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
    v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
    v_tkhd_p.extend_from_slice(&1u32.to_be_bytes());
    v_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
    v_tkhd_p.extend_from_slice(&duration_ms.to_be_bytes());
    v_tkhd_p.extend_from_slice(&[0u8; 16]);
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        v_tkhd_p.extend_from_slice(&v.to_be_bytes());
    }
    v_tkhd_p.extend_from_slice(&(1280u32 << 16).to_be_bytes());
    v_tkhd_p.extend_from_slice(&(720u32 << 16).to_be_bytes());
    let v_tkhd = mp4_full_box(b"tkhd", 0, 3, &v_tkhd_p);

    let mut v_mdhd_p = [0u32, 0, 30, 30]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
    v_mdhd_p.extend_from_slice(&[0x55, 0xC4, 0, 0]);
    let v_mdhd = mp4_full_box(b"mdhd", 0, 0, &v_mdhd_p);

    let mut v_hdlr_p = vec![0u8; 4];
    v_hdlr_p.extend_from_slice(b"vide");
    v_hdlr_p.extend_from_slice(&[0u8; 12]);
    v_hdlr_p.extend_from_slice(b"VideoHandler\0");
    let v_hdlr = mp4_full_box(b"hdlr", 0, 0, &v_hdlr_p);
    let vmhd = mp4_full_box(b"vmhd", 0, 1, &[0u8; 8]);

    let mut avc1_p = vec![0u8; 6];
    avc1_p.extend_from_slice(&1u16.to_be_bytes());
    avc1_p.extend_from_slice(&[0u8; 16]);
    avc1_p.extend_from_slice(&1280u16.to_be_bytes());
    avc1_p.extend_from_slice(&720u16.to_be_bytes());
    avc1_p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    avc1_p.extend_from_slice(&0x0048_0000u32.to_be_bytes());
    avc1_p.extend_from_slice(&0u32.to_be_bytes());
    avc1_p.extend_from_slice(&1u16.to_be_bytes());
    avc1_p.extend_from_slice(&[0u8; 32]);
    avc1_p.extend_from_slice(&0x0018u16.to_be_bytes());
    avc1_p.extend_from_slice(&0xFFFFu16.to_be_bytes());
    let avc1 = mp4_box(b"avc1", &avc1_p);

    let v_stsd = mp4_full_box(b"stsd", 0, 0, &[1u32.to_be_bytes().to_vec(), avc1].concat());
    let v_stts = mp4_full_box(
        b"stts",
        0,
        0,
        &[1u32.to_be_bytes(), 1u32.to_be_bytes(), 30u32.to_be_bytes()].concat(),
    );
    let v_stsc = mp4_full_box(
        b"stsc",
        0,
        0,
        &[1u32, 1, 1, 1]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let v_stsz = mp4_full_box(
        b"stsz",
        0,
        0,
        &[video_sample.len() as u32, 1]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let v_stco = mp4_full_box(
        b"stco",
        0,
        0,
        &[1u32, mdat_data_start]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let v_stbl = mp4_box(b"stbl", &[v_stsd, v_stts, v_stsc, v_stsz, v_stco].concat());
    let v_minf = mp4_box(b"minf", &[vmhd, dinf.clone(), v_stbl].concat());
    let v_mdia = mp4_box(b"mdia", &[v_mdhd, v_hdlr, v_minf].concat());
    let v_trak = mp4_box(b"trak", &[v_tkhd, v_mdia].concat());

    // Track 2: Audio (soun / mp4a AAC-LC 44.1 kHz stereo)
    let mut a_tkhd_p = Vec::new();
    a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
    a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
    a_tkhd_p.extend_from_slice(&2u32.to_be_bytes());
    a_tkhd_p.extend_from_slice(&0u32.to_be_bytes());
    a_tkhd_p.extend_from_slice(&duration_ms.to_be_bytes());
    a_tkhd_p.extend_from_slice(&[0u8; 12]);
    a_tkhd_p.extend_from_slice(&0x0100u16.to_be_bytes());
    a_tkhd_p.extend_from_slice(&0u16.to_be_bytes());
    for v in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        a_tkhd_p.extend_from_slice(&v.to_be_bytes());
    }
    a_tkhd_p.extend_from_slice(&[0u8; 8]);
    let a_tkhd = mp4_full_box(b"tkhd", 0, 3, &a_tkhd_p);

    let mut a_mdhd_p = [0u32, 0, sample_rate, total_audio_samples]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
    a_mdhd_p.extend_from_slice(&[0x55, 0xC4, 0, 0]);
    let a_mdhd = mp4_full_box(b"mdhd", 0, 0, &a_mdhd_p);

    let mut a_hdlr_p = vec![0u8; 4];
    a_hdlr_p.extend_from_slice(b"soun");
    a_hdlr_p.extend_from_slice(&[0u8; 12]);
    a_hdlr_p.extend_from_slice(b"SoundHandler\0");
    let a_hdlr = mp4_full_box(b"hdlr", 0, 0, &a_hdlr_p);
    let smhd = mp4_full_box(b"smhd", 0, 0, &[0u8; 4]);

    let esds_payload: [u8; 27] = [
        0x03, 0x19, 0x00, 0x02, 0x00, 0x04, 0x11, 0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0xF4,
        0x00, 0x00, 0x01, 0xF4, 0x00, 0x05, 0x02, 0x12, 0x10, 0x06, 0x01, 0x02,
    ];
    let esds = mp4_full_box(b"esds", 0, 0, &esds_payload);
    let mut mp4a_p = vec![0u8; 6];
    mp4a_p.extend_from_slice(&1u16.to_be_bytes());
    mp4a_p.extend_from_slice(&[0u8; 8]);
    mp4a_p.extend_from_slice(&2u16.to_be_bytes());
    mp4a_p.extend_from_slice(&16u16.to_be_bytes());
    mp4a_p.extend_from_slice(&[0u8; 4]);
    mp4a_p.extend_from_slice(&(sample_rate << 16).to_be_bytes());
    mp4a_p.extend_from_slice(&esds);
    let mp4a = mp4_box(b"mp4a", &mp4a_p);

    let a_stsd = mp4_full_box(b"stsd", 0, 0, &[1u32.to_be_bytes().to_vec(), mp4a].concat());
    let a_stts = mp4_full_box(
        b"stts",
        0,
        0,
        &[1u32, audio_frames, 1024]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let a_stsc = mp4_full_box(
        b"stsc",
        0,
        0,
        &[1u32, 1, audio_frames, 1]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let a_stsz = mp4_full_box(
        b"stsz",
        0,
        0,
        &[AAC_SILENT_FRAME.len() as u32, audio_frames]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let a_stco = mp4_full_box(
        b"stco",
        0,
        0,
        &[1u32, mdat_data_start + audio_rel_offset]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>(),
    );
    let a_stbl = mp4_box(b"stbl", &[a_stsd, a_stts, a_stsc, a_stsz, a_stco].concat());
    let a_minf = mp4_box(b"minf", &[smhd, dinf, a_stbl].concat());
    let a_mdia = mp4_box(b"mdia", &[a_mdhd, a_hdlr, a_minf].concat());
    let a_trak = mp4_box(b"trak", &[a_tkhd, a_mdia].concat());

    let mut moov_children = vec![mvhd, v_trak, a_trak];
    let mut ilst_items = Vec::new();
    if let Some(t) = title {
        let mut dp = vec![0, 0, 0, 1, 0, 0, 0, 0];
        dp.extend_from_slice(t.as_bytes());
        ilst_items.extend_from_slice(&mp4_box(&[0xA9, b'n', b'a', b'm'], &mp4_box(b"data", &dp)));
    }
    if let Some(png) = embedded_png {
        let mut dp = vec![0, 0, 0, 14, 0, 0, 0, 0];
        dp.extend_from_slice(png);
        ilst_items.extend_from_slice(&mp4_box(b"covr", &mp4_box(b"data", &dp)));
    }
    if !ilst_items.is_empty() {
        let mut mdir_p = vec![0u8; 4];
        mdir_p.extend_from_slice(b"mdirappl");
        mdir_p.extend_from_slice(&[0u8; 9]);
        let mdir_hdlr = mp4_full_box(b"hdlr", 0, 0, &mdir_p);
        let ilst = mp4_box(b"ilst", &ilst_items);
        let meta = mp4_full_box(b"meta", 0, 0, &[mdir_hdlr, ilst].concat());
        moov_children.push(mp4_box(b"udta", &meta));
    }

    let moov = mp4_box(b"moov", &moov_children.concat());
    [ftyp, mdat, moov].concat()
}

#[tokio::test]
async fn test_google_drive_mp4_embedded_and_sidecar_artwork_and_playback() {
    let embedded_png: Vec<u8> = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR_EMBEDDED_MV".to_vec();
    let unused_sidecar_jpg: Vec<u8> = [
        &[0xFFu8, 0xD8, 0xFF, 0xE0][..],
        b"UNUSED_SIDECAR",
        &[0xFF, 0xD9],
    ]
    .concat();
    let active_sidecar_jpg: Vec<u8> = [
        &[0xFFu8, 0xD8, 0xFF, 0xE0][..],
        b"DRIVE_SIDECAR_COVER",
        &[0xFF, 0xD9],
    ]
    .concat();

    let mp4_with_art = Arc::new(build_demo_video_mp4(
        Some("MV Embedded"),
        Some(&embedded_png),
    ));
    let mp4_no_art = Arc::new(build_demo_video_mp4(Some("Live Session"), None));

    let files_map: Arc<HashMap<String, Vec<u8>>> = Arc::new(HashMap::from([
        ("id-mv-art".to_string(), (*mp4_with_art).clone()),
        ("id-mv-art-jpg".to_string(), unused_sidecar_jpg.clone()),
        ("id-live-mp4".to_string(), (*mp4_no_art).clone()),
        ("id-live-jpg".to_string(), active_sidecar_jpg.clone()),
    ]));
    let files_meta = json!({
        "files": [
            {
                "id": "id-mv-art",
                "name": "MV_With_Cover.mp4",
                "mimeType": "video/mp4",
                "size": mp4_with_art.len().to_string(),
                "md5Checksum": "md5-mv-1"
            },
            {
                "id": "id-mv-art-jpg",
                "name": "MV_With_Cover.jpg",
                "mimeType": "image/jpeg",
                "size": unused_sidecar_jpg.len().to_string(),
                "md5Checksum": "md5-mv-jpg-1"
            },
            {
                "id": "id-live-mp4",
                "name": "Live_No_Cover.mp4",
                "mimeType": "video/mp4",
                "size": mp4_no_art.len().to_string(),
                "md5Checksum": "md5-live-1"
            },
            {
                "id": "id-live-jpg",
                "name": "Live_No_Cover.jpg",
                "mimeType": "image/jpeg",
                "size": active_sidecar_jpg.len().to_string(),
                "md5Checksum": "md5-live-jpg-1"
            }
        ]
    });

    let files_meta_list = files_meta.clone();
    let files_map_dl = files_map.clone();
    let app = Router::new()
        .route(
            "/drive/v3/files",
            get(move || {
                let body = files_meta_list.clone();
                async move { (StatusCode::OK, Json(body)) }
            }),
        )
        .route(
            "/drive/v3/files/:file_id",
            get(
                move |axum::extract::Path(file_id): axum::extract::Path<String>,
                      headers: HeaderMap,
                      Query(q): Query<HashMap<String, String>>| {
                    let map = files_map_dl.clone();
                    async move {
                        let Some(data) = map.get(&file_id) else {
                            return Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(axum::body::Body::empty())
                                .unwrap();
                        };
                        if q.get("alt").map(String::as_str) == Some("media") {
                            if let Some((start, end)) = parse_range_header(&headers, data.len()) {
                                return Response::builder()
                                    .status(StatusCode::PARTIAL_CONTENT)
                                    .header(
                                        "Content-Range",
                                        format!("bytes {start}-{end}/{}", data.len()),
                                    )
                                    .body(axum::body::Body::from(data[start..=end].to_vec()))
                                    .unwrap();
                            }
                            return Response::builder()
                                .status(StatusCode::OK)
                                .body(axum::body::Body::from(data.clone()))
                                .unwrap();
                        }
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "application/json")
                            .body(axum::body::Body::from(
                                json!({
                                    "id": file_id,
                                    "name": file_id,
                                    "size": data.len().to_string()
                                })
                                .to_string(),
                            ))
                            .unwrap()
                    }
                },
            ),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let source_id = SourceId::new();
    let tokens = Arc::new(InMemoryTokenProvider::new());
    tokens.set_oauth_tokens(
        source_id.clone(),
        OAuthTokens {
            access_token: "gd-valid-token".into(),
            refresh_token: None,
            expires_at: None,
            token_type: "Bearer".into(),
        },
        OAuthConfig::google_drive("gd-cid", "openmusic://cb"),
    );

    let record = SourceRecord {
        id: source_id,
        kind: SourceKind::GoogleDrive,
        name: "My Video Drive".into(),
        config_json: serde_json::to_string(&GoogleDriveConfig {
            client_id: "gd-cid".into(),
            root_folder_id: Some("root".into()),
            api_base_url: Some(format!("http://{addr}/drive/v3")),
        })
        .unwrap(),
        created_at: Utc::now(),
        last_synced_at: None,
    };
    let src = build_cloud_fs_source(&record, tokens).unwrap();

    let dir = tempdir().unwrap();
    let db = Arc::new(LibraryDb::open(dir.path().join("lib.db"), dir.path().join("art")).unwrap());
    db.upsert_source(&record).unwrap();

    let scanner = MetadataScanner::new(db.clone());
    let scan = scanner.scan_source(src.clone(), "/", None).await.unwrap();
    assert_eq!(scan.scanned_files, 2);
    assert_eq!(scan.updated_tracks, 2);
    assert_eq!(scan.failed_files, 0);

    let tracks_by_key: HashMap<String, core_model::Track> = db
        .list_tracks(10, 0)
        .unwrap()
        .into_iter()
        .map(|t| (t.remote_key.clone(), t))
        .collect();

    // 1. Embedded cover in MV_With_Cover.mp4 takes precedence over MV_With_Cover.jpg
    let mv_track = &tracks_by_key["/MV_With_Cover.mp4"];
    assert_eq!(mv_track.title, "MV Embedded");
    assert_eq!(mv_track.sample_rate, Some(44_100));
    let expected_emb_hash = blake3::hash(&embedded_png).to_hex().to_string();
    assert_eq!(
        mv_track.artwork_hash.as_deref(),
        Some(expected_emb_hash.as_str())
    );
    assert!(db.artwork_path(&expected_emb_hash).exists());

    // 2. Live_No_Cover.mp4 automatically loads same-directory Live_No_Cover.jpg
    let live_track = &tracks_by_key["/Live_No_Cover.mp4"];
    assert_eq!(live_track.title, "Live Session");
    assert_eq!(live_track.sample_rate, Some(44_100));
    let expected_sidecar_hash = blake3::hash(&active_sidecar_jpg).to_hex().to_string();
    assert_eq!(
        live_track.artwork_hash.as_deref(),
        Some(expected_sidecar_hash.as_str())
    );
    assert!(db.artwork_path(&expected_sidecar_hash).exists());

    // 3. Stream-cache + Symphonia decode audio directly from Google Drive MP4
    let cache = ChunkedStreamCache::open(
        src,
        "/Live_No_Cover.mp4".into(),
        mp4_no_art.len() as u64,
        dir.path().join("live_mp4.cache"),
        64 * 1024,
        2,
    )
    .unwrap();
    let reader = CachedStreamReader::new(cache, Handle::current());
    let (sr, ch, frames) =
        tokio::task::spawn_blocking(move || decode_stream_summary(reader, Some("mp4")).unwrap())
            .await
            .unwrap();
    assert_eq!(sr, 44_100);
    assert_eq!(ch, 2);
    assert_eq!(frames, 4 * 1024);
}

#[tokio::test]
async fn test_google_drive_persisted_path_cache_skips_directory_queries_and_recovers_stale_id() {
    use axum::body::Body;
    use axum::extract::Path as AxumPath;
    use core_model::Track;
    use ffi_bridge::cloud::TokenBundle;
    use ffi_bridge::{OpenMusicApp, TokenHydrationEntry};
    use std::sync::atomic::AtomicBool;

    let wav = Arc::new(build_demo_wav());
    let wav_len = wav.len();
    let wav_dl = wav.clone();
    let list_queries = Arc::new(AtomicUsize::new(0));
    let list_queries_srv = list_queries.clone();
    let rotate_file_id = Arc::new(AtomicBool::new(false));
    let rotate_srv_list = rotate_file_id.clone();
    let rotate_srv_dl = rotate_file_id.clone();

    let app_router = Router::new()
        .route(
            "/drive/v3/files",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let list_queries = list_queries_srv.clone();
                let rotate = rotate_srv_list.clone();
                async move {
                    list_queries.fetch_add(1, Ordering::SeqCst);
                    let query_str = q.get("q").cloned().unwrap_or_default();
                    let active_file_id = if rotate.load(Ordering::SeqCst) {
                        "file-wav-v2"
                    } else {
                        "file-wav-v1"
                    };
                    if query_str.contains("'root' in parents")
                        && query_str.contains("name = 'Music'")
                    {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "files": [{
                                    "id": "folder-music",
                                    "name": "Music",
                                    "mimeType": "application/vnd.google-apps.folder"
                                }]
                            })),
                        )
                    } else if query_str.contains("'folder-music' in parents")
                        && query_str.contains("name = 'Lossless'")
                    {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "files": [{
                                    "id": "folder-lossless",
                                    "name": "Lossless",
                                    "mimeType": "application/vnd.google-apps.folder"
                                }]
                            })),
                        )
                    } else if query_str.contains("'folder-lossless' in parents")
                        && query_str.contains("name = '01_Track.wav'")
                    {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "files": [{
                                    "id": active_file_id,
                                    "name": "01_Track.wav",
                                    "mimeType": "audio/wav",
                                    "size": wav_len.to_string(),
                                    "md5Checksum": "etag-v1"
                                }]
                            })),
                        )
                    } else {
                        (StatusCode::OK, Json(json!({ "files": [] })))
                    }
                }
            }),
        )
        .route(
            "/drive/v3/files/:id",
            get(move |AxumPath(id): AxumPath<String>, headers: HeaderMap| {
                let wav = wav_dl.clone();
                let rotate = rotate_srv_dl.clone();
                async move {
                    let expected_id = if rotate.load(Ordering::SeqCst) {
                        "file-wav-v2"
                    } else {
                        "file-wav-v1"
                    };
                    if id != expected_id {
                        return Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .body(Body::empty())
                            .unwrap();
                    }
                    if let Some((s, e)) = parse_range_header(&headers, wav.len()) {
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header("content-range", format!("bytes {s}-{e}/{}", wav.len()))
                            .body(Body::from(wav[s..=e].to_vec()))
                            .unwrap()
                    } else {
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(Body::from(wav.as_ref().clone()))
                            .unwrap()
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app_router).await.unwrap();
    });
    let dir = tempdir().unwrap();
    let source_id = SourceId::new();
    let now = Utc::now();
    let token_entry = TokenEntry::OAuth(TokenBundle {
        oauth_config: Some(OAuthConfig {
            client_id: "gd-client".into(),
            auth_endpoint: format!("http://{addr}/oauth/authorize"),
            token_endpoint: format!("http://{addr}/oauth/token"),
            redirect_uri: "openmusic://oauth".into(),
            scopes: vec!["drive.readonly".into()],
        }),
        tokens: OAuthTokens {
            access_token: "gd-valid-token".into(),
            refresh_token: Some("gd-refresh".into()),
            expires_at: Some(now + chrono::Duration::hours(1)),
            token_type: "Bearer".into(),
        },
    });
    let token_json = serde_json::to_string(&token_entry).unwrap();

    // 1. Cold instance #1 resolves /Music/Lossless/01_Track.wav (3 directory queries) and persists IDs
    let track_id = core_model::TrackId::new();
    {
        let app1 = OpenMusicApp::open(dir.path()).unwrap();
        let rec = SourceRecord {
            id: source_id.clone(),
            kind: SourceKind::GoogleDrive,
            name: "My Google Drive".into(),
            config_json: serde_json::to_string(&GoogleDriveConfig {
                client_id: "gd-client".into(),
                root_folder_id: Some("root".into()),
                api_base_url: Some(format!("http://{addr}/drive/v3")),
            })
            .unwrap(),
            created_at: now,
            last_synced_at: Some(now),
        };
        app1.db().upsert_source(&rec).unwrap();
        app1.hydrate_source_tokens(vec![TokenHydrationEntry {
            source_id: source_id.0.clone(),
            token_json: token_json.clone(),
        }])
        .unwrap();
        app1.db()
            .upsert_track(&Track {
                id: track_id.clone(),
                source_id: source_id.clone(),
                remote_key: "/Music/Lossless/01_Track.wav".into(),
                title: "01 Track".into(),
                artist: None,
                album: None,
                album_artist: None,
                track_number: Some(1),
                disc_number: None,
                year: None,
                genre: None,
                duration_ms: Some(1000),
                codec: Some("WAV".into()),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                channels: Some(2),
                bitrate_kbps: Some(1411),
                file_size: Some(wav.len() as u64),
                etag: Some("etag-v1".into()),
                mtime: None,
                artwork_hash: None,
                rg_track_gain_db: None,
                rg_track_peak: None,
                rg_album_gain_db: None,
                rg_album_peak: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();

        let src = app1.build_fs_source(&rec).unwrap();
        let slice = src
            .read_range("/Music/Lossless/01_Track.wav", 0, 64)
            .await
            .unwrap();
        assert_eq!(slice.as_ref(), &wav[..64]);
        assert_eq!(
            list_queries.load(Ordering::SeqCst),
            3,
            "initial cold resolution should walk 3 path segments"
        );
    }

    // 2. Reopen brand-new OpenMusicApp #2 (simulating iOS app restart): 0 directory queries!
    list_queries.store(0, Ordering::SeqCst);
    {
        let app2 = OpenMusicApp::open(dir.path()).unwrap();
        app2.hydrate_source_tokens(vec![TokenHydrationEntry {
            source_id: source_id.0.clone(),
            token_json: token_json.clone(),
        }])
        .unwrap();
        let rec = app2.db().get_source(&source_id).unwrap().unwrap();
        let src = app2.build_fs_source(&rec).unwrap();
        let slice = src
            .read_range("/Music/Lossless/01_Track.wav", 0, 64)
            .await
            .unwrap();
        assert_eq!(slice.as_ref(), &wav[..64]);
        assert_eq!(
            list_queries.load(Ordering::SeqCst),
            0,
            "persisted Google Drive path_cache must skip all /files?q=... lookups after restart"
        );

        // 3. If the cached file_id becomes stale (404), read_range invalidates and re-resolves once
        rotate_file_id.store(true, Ordering::SeqCst);
        let recovered = src
            .read_range("/Music/Lossless/01_Track.wav", 64, 64)
            .await
            .unwrap();
        assert_eq!(recovered.as_ref(), &wav[64..128]);
        assert!(
            list_queries.load(Ordering::SeqCst) >= 1,
            "stale 404 file_id must trigger re-resolution"
        );
    }
}

#[tokio::test]
async fn test_google_drive_delta_sync_end_to_end_across_restarts() {
    use axum::body::Body;
    use axum::extract::Path as AxumPath;
    use ffi_bridge::cloud::TokenBundle;
    use ffi_bridge::{OpenMusicApp, TokenHydrationEntry};
    use parking_lot::Mutex;
    use std::sync::atomic::AtomicBool;

    let wav = Arc::new(build_demo_wav());
    let wav_len = wav.len();
    let cover_jpg: Arc<Vec<u8>> = Arc::new(
        [
            &[0xFFu8, 0xD8, 0xFF, 0xE0][..],
            b"DELTA_SIDECAR_COVER",
            &[0xFF, 0xD9],
        ]
        .concat(),
    );

    #[derive(Default)]
    struct MockDriveState {
        stage: usize,
        files_list_calls: usize,
        changes_calls: usize,
        range_calls_by_id: HashMap<String, usize>,
        force_410_once: bool,
    }

    let state = Arc::new(Mutex::new(MockDriveState::default()));
    let st_token = state.clone();
    let st_files = state.clone();
    let st_changes = state.clone();
    let st_dl = state.clone();
    let wav_dl = wav.clone();
    let cover_dl = cover_jpg.clone();
    let cover_len = cover_jpg.len();
    let recovered_410 = Arc::new(AtomicBool::new(false));
    let recovered_410_srv = recovered_410.clone();

    let app_router = Router::new()
        .route(
            "/drive/v3/changes/startPageToken",
            get(move || {
                let st = st_token.clone();
                async move {
                    let s = st.lock();
                    let tok = if s.stage >= 4 { "tok-200" } else { "tok-100" };
                    (StatusCode::OK, Json(json!({ "startPageToken": tok })))
                }
            }),
        )
        .route(
            "/drive/v3/files/root",
            get(|| async { (StatusCode::OK, Json(json!({ "id": "0AMyDriveRealRoot" }))) }),
        )
        .route(
            "/drive/v3/files",
            get(move |Query(_q): Query<HashMap<String, String>>| {
                let st = st_files.clone();
                async move {
                    let stage = {
                        let mut s = st.lock();
                        s.files_list_calls += 1;
                        s.stage
                    };
                    if stage < 4 {
                        // Initial flat snapshot: 3 nested folders + 2 WAVs + 1 out-of-scope file
                        (
                            StatusCode::OK,
                            Json(json!({
                                "files": [
                                    {
                                        "id": "f-music",
                                        "name": "Music",
                                        "parents": ["0AMyDriveRealRoot"],
                                        "mimeType": "application/vnd.google-apps.folder"
                                    },
                                    {
                                        "id": "f-pf",
                                        "name": "PinkFloyd",
                                        "parents": ["f-music"],
                                        "mimeType": "application/vnd.google-apps.folder"
                                    },
                                    {
                                        "id": "f-miles",
                                        "name": "MilesDavis",
                                        "parents": ["f-music"],
                                        "mimeType": "application/vnd.google-apps.folder"
                                    },
                                    {
                                        "id": "t-echoes",
                                        "name": "01_Echoes.wav",
                                        "parents": ["f-pf"],
                                        "mimeType": "audio/wav",
                                        "size": wav_len.to_string(),
                                        "md5Checksum": "md5-echoes",
                                        "modifiedTime": "2026-12-20T00:00:00Z"
                                    },
                                    {
                                        "id": "t-miles-1",
                                        "name": "01_SoWhat.wav",
                                        "parents": ["f-miles"],
                                        "mimeType": "audio/wav",
                                        "size": wav_len.to_string(),
                                        "md5Checksum": "md5-sowhat",
                                        "modifiedTime": "2026-12-20T00:00:00Z"
                                    },
                                    {
                                        "id": "t-orphan",
                                        "name": "OutsideRoot.wav",
                                        "parents": ["some-other-shared-folder"],
                                        "mimeType": "audio/wav",
                                        "size": wav_len.to_string(),
                                        "md5Checksum": "md5-orphan"
                                    }
                                ]
                            })),
                        )
                    } else {
                        // Stage 4 snapshot after 410 Gone recovery: only PinkFloyd_HiRes/01_Echoes.wav remains
                        (
                            StatusCode::OK,
                            Json(json!({
                                "files": [
                                    {
                                        "id": "f-music",
                                        "name": "Music",
                                        "parents": ["0AMyDriveRealRoot"],
                                        "mimeType": "application/vnd.google-apps.folder"
                                    },
                                    {
                                        "id": "f-pf",
                                        "name": "PinkFloyd_HiRes",
                                        "parents": ["f-music"],
                                        "mimeType": "application/vnd.google-apps.folder"
                                    },
                                    {
                                        "id": "t-echoes",
                                        "name": "01_Echoes.wav",
                                        "parents": ["f-pf"],
                                        "mimeType": "audio/wav",
                                        "size": wav_len.to_string(),
                                        "md5Checksum": "md5-echoes",
                                        "modifiedTime": "2026-12-20T00:00:00Z"
                                    }
                                ]
                            })),
                        )
                    }
                }
            }),
        )
        .route(
            "/drive/v3/changes",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let st = st_changes.clone();
                let rec410 = recovered_410_srv.clone();
                async move {
                    let page_token = q.get("pageToken").cloned().unwrap_or_default();
                    let (stage, do_410) = {
                        let mut s = st.lock();
                        s.changes_calls += 1;
                        let f = s.force_410_once;
                        s.force_410_once = false;
                        (s.stage, f)
                    };

                    if do_410 {
                        rec410.store(true, Ordering::SeqCst);
                        return (StatusCode::GONE, Json(json!({ "error": "expired_token" })));
                    }

                    match stage {
                        // Stage 1: zero changes
                        1 => {
                            assert_eq!(page_token, "tok-100");
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "newStartPageToken": "tok-101",
                                    "changes": []
                                })),
                            )
                        }
                        // Stage 2: folder renamed + sidecar added + new track added + old track trashed
                        2 => {
                            assert_eq!(page_token, "tok-101");
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "newStartPageToken": "tok-102",
                                    "changes": [
                                        {
                                            "fileId": "f-pf",
                                            "removed": false,
                                            "file": {
                                                "id": "f-pf",
                                                "name": "PinkFloyd_HiRes",
                                                "parents": ["f-music"],
                                                "mimeType": "application/vnd.google-apps.folder",
                                                "trashed": false
                                            }
                                        },
                                        {
                                            "fileId": "img-echoes",
                                            "removed": false,
                                            "file": {
                                                "id": "img-echoes",
                                                "name": "01_Echoes.jpg",
                                                "parents": ["f-pf"],
                                                "mimeType": "image/jpeg",
                                                "size": cover_len.to_string(),
                                                "md5Checksum": "md5-cover"
                                            }
                                        },
                                        {
                                            "fileId": "t-miles-1",
                                            "removed": false,
                                            "file": {
                                                "id": "t-miles-1",
                                                "name": "01_SoWhat.wav",
                                                "parents": ["f-miles"],
                                                "mimeType": "audio/wav",
                                                "trashed": true
                                            }
                                        },
                                        {
                                            "fileId": "t-miles-2",
                                            "removed": false,
                                            "file": {
                                                "id": "t-miles-2",
                                                "name": "02_Freddie.wav",
                                                "parents": ["f-miles"],
                                                "mimeType": "audio/wav",
                                                "size": wav_len.to_string(),
                                                "md5Checksum": "md5-freddie",
                                                "modifiedTime": "2026-12-21T00:00:00Z"
                                            }
                                        }
                                    ]
                                })),
                            )
                        }
                        // Stage 3: entire MilesDavis folder trashed (descendant t-miles-2 must be pruned!)
                        3 => {
                            assert_eq!(page_token, "tok-102");
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "newStartPageToken": "tok-103",
                                    "changes": [
                                        {
                                            "fileId": "f-miles",
                                            "removed": true
                                        }
                                    ]
                                })),
                            )
                        }
                        _ => (
                            StatusCode::OK,
                            Json(json!({
                                "newStartPageToken": page_token,
                                "changes": []
                            })),
                        ),
                    }
                }
            }),
        )
        .route(
            "/drive/v3/files/:id",
            get(move |AxumPath(id): AxumPath<String>, headers: HeaderMap| {
                let st = st_dl.clone();
                let wav = wav_dl.clone();
                let cover = cover_dl.clone();
                async move {
                    *st.lock().range_calls_by_id.entry(id.clone()).or_insert(0) += 1;
                    let bytes = if id == "img-echoes" {
                        cover.as_slice()
                    } else if matches!(id.as_str(), "t-echoes" | "t-miles-1" | "t-miles-2") {
                        wav.as_slice()
                    } else {
                        return Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .body(Body::empty())
                            .unwrap();
                    };
                    if let Some((s, e)) = parse_range_header(&headers, bytes.len()) {
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header("content-range", format!("bytes {s}-{e}/{}", bytes.len()))
                            .body(Body::from(bytes[s..=e].to_vec()))
                            .unwrap()
                    } else {
                        Response::builder()
                            .status(StatusCode::OK)
                            .body(Body::from(bytes.to_vec()))
                            .unwrap()
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app_router).await.unwrap();
    });

    let dir = tempdir().unwrap();
    let source_id = SourceId::new();
    let now = Utc::now();
    let token_entry = TokenEntry::OAuth(TokenBundle {
        oauth_config: Some(OAuthConfig {
            client_id: "gd-delta".into(),
            auth_endpoint: format!("http://{addr}/oauth/authorize"),
            token_endpoint: format!("http://{addr}/oauth/token"),
            redirect_uri: "openmusic://oauth".into(),
            scopes: vec!["drive.readonly".into()],
        }),
        tokens: OAuthTokens {
            access_token: "gd-valid-token".into(),
            refresh_token: Some("gd-refresh".into()),
            expires_at: Some(now + chrono::Duration::hours(1)),
            token_type: "Bearer".into(),
        },
    });
    let token_json = serde_json::to_string(&token_entry).unwrap();

    // 1. Initial scan: single flat /files request indexes all 2 in-scope tracks and persists cursor + tree
    let (echoes_id, playlist_id) = {
        let app1 = OpenMusicApp::open(dir.path()).unwrap();
        let rec = SourceRecord {
            id: source_id.clone(),
            kind: SourceKind::GoogleDrive,
            name: "GDrive Delta".into(),
            config_json: serde_json::to_string(&GoogleDriveConfig {
                client_id: "gd-delta".into(),
                root_folder_id: Some("root".into()),
                api_base_url: Some(format!("http://{addr}/drive/v3")),
            })
            .unwrap(),
            created_at: now,
            last_synced_at: None,
        };
        app1.db().upsert_source(&rec).unwrap();
        app1.hydrate_source_tokens(vec![TokenHydrationEntry {
            source_id: source_id.0.clone(),
            token_json: token_json.clone(),
        }])
        .unwrap();

        let scan1 = app1.scan_source(&source_id, None).await.unwrap();
        assert_eq!(scan1.scanned_files, 2);
        assert_eq!(scan1.updated_tracks, 2);
        assert_eq!(scan1.failed_files, 0);
        assert_eq!(
            state.lock().files_list_calls,
            1,
            "initial flat snapshot must use 1 /files page instead of per-folder list_dir"
        );
        assert_eq!(
            app1.db()
                .get_source_sync_cursor(&source_id)
                .unwrap()
                .as_deref(),
            Some("tok-100")
        );

        let tracks = app1.list_tracks(20, 0).unwrap();
        assert_eq!(tracks.len(), 2);
        let echoes = tracks
            .iter()
            .find(|t| t.remote_key == "/Music/PinkFloyd/01_Echoes.wav")
            .unwrap()
            .clone();
        let pl = app1.create_playlist("Favorites".into(), None).unwrap();
        app1.add_track_to_playlist(&pl.id, &echoes.id).unwrap();
        (echoes.id, pl.id)
    };

    // 2. Cold restart + zero changes -> 1 single /changes call, 0 /files calls, 0 Range reads!
    {
        let mut s = state.lock();
        s.stage = 1;
        s.files_list_calls = 0;
        s.changes_calls = 0;
        s.range_calls_by_id.clear();
    }
    let app2 = OpenMusicApp::open(dir.path()).unwrap();
    app2.hydrate_source_tokens(vec![TokenHydrationEntry {
        source_id: source_id.0.clone(),
        token_json: token_json.clone(),
    }])
    .unwrap();

    let scan2 = app2.scan_source(&source_id, None).await.unwrap();
    assert_eq!(scan2.scanned_files, 0);
    assert_eq!(scan2.updated_tracks, 0);
    assert_eq!(state.lock().changes_calls, 1);
    assert_eq!(state.lock().files_list_calls, 0);
    assert!(state.lock().range_calls_by_id.is_empty());
    assert_eq!(
        app2.db()
            .get_source_sync_cursor(&source_id)
            .unwrap()
            .as_deref(),
        Some("tok-101")
    );

    // 3. Delta with folder rename + sidecar cover backfill + file add + file delete
    {
        let mut s = state.lock();
        s.stage = 2;
        s.files_list_calls = 0;
        s.changes_calls = 0;
        s.range_calls_by_id.clear();
    }
    let scan3 = app2.scan_source(&source_id, None).await.unwrap();
    assert_eq!(scan3.failed_files, 0);
    assert_eq!(state.lock().changes_calls, 1);
    assert_eq!(state.lock().files_list_calls, 0);
    // Renamed track's WAV must NOT be re-read! Only the new track and new sidecar cover are read.
    assert_eq!(
        *state.lock().range_calls_by_id.get("t-echoes").unwrap_or(&0),
        0,
        "folder rename + sidecar backfill must not re-probe unchanged WAV audio"
    );
    assert!(
        *state
            .lock()
            .range_calls_by_id
            .get("img-echoes")
            .unwrap_or(&0)
            >= 1
    );
    assert!(
        *state
            .lock()
            .range_calls_by_id
            .get("t-miles-2")
            .unwrap_or(&0)
            >= 1
    );

    let echoes_after = app2.db().get_track(&echoes_id).unwrap().unwrap();
    assert_eq!(
        echoes_after.remote_key,
        "/Music/PinkFloyd_HiRes/01_Echoes.wav"
    );
    assert_eq!(
        echoes_after.artwork_hash.as_deref(),
        Some(blake3::hash(&cover_jpg).to_hex().as_str())
    );
    // Playlist still points to the preserved TrackId!
    let pl_tracks = app2.list_playlist_tracks(&playlist_id).unwrap();
    assert_eq!(pl_tracks.len(), 1);
    assert_eq!(pl_tracks[0].id, echoes_id);

    let keys: Vec<String> = app2
        .list_tracks(20, 0)
        .unwrap()
        .into_iter()
        .map(|t| t.remote_key)
        .collect();
    assert!(keys.contains(&"/Music/PinkFloyd_HiRes/01_Echoes.wav".to_string()));
    assert!(keys.contains(&"/Music/MilesDavis/02_Freddie.wav".to_string()));
    assert!(!keys.contains(&"/Music/MilesDavis/01_SoWhat.wav".to_string()));

    // Verify path_cache updated for renamed path -> 0 /files queries on playback read_range
    let rec = app2.db().get_source(&source_id).unwrap().unwrap();
    let src = app2.build_fs_source(&rec).unwrap();
    let slice = src
        .read_range("/Music/PinkFloyd_HiRes/01_Echoes.wav", 0, 16)
        .await
        .unwrap();
    assert_eq!(&slice[..], &wav[..16]);
    assert_eq!(state.lock().files_list_calls, 0);

    // 4. Folder deletion prunes all descendant tracks with 0 extra /files requests
    {
        let mut s = state.lock();
        s.stage = 3;
        s.files_list_calls = 0;
        s.changes_calls = 0;
    }
    let scan4 = app2.scan_source(&source_id, None).await.unwrap();
    assert_eq!(scan4.updated_tracks, 1); // 1 pruned track
    assert_eq!(state.lock().files_list_calls, 0);
    let remaining = app2.list_tracks(20, 0).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, echoes_id);

    // 5. Expired token (410 Gone) auto-recovers via fresh snapshot without failing scan
    {
        let mut s = state.lock();
        s.stage = 4;
        s.force_410_once = true;
        s.files_list_calls = 0;
        s.range_calls_by_id.clear();
    }
    let scan5 = app2.scan_source(&source_id, None).await.unwrap();
    assert!(recovered_410.load(Ordering::SeqCst));
    assert_eq!(scan5.skipped_files, 1);
    assert_eq!(scan5.updated_tracks, 0);
    assert!(state.lock().range_calls_by_id.is_empty());
    assert_eq!(
        app2.db()
            .get_source_sync_cursor(&source_id)
            .unwrap()
            .as_deref(),
        Some("tok-200")
    );
}
