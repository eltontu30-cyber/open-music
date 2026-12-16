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
