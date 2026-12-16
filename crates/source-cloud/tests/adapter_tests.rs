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
