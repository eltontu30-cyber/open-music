//! OAuth 2.0 + PKCE (RFC 7636 S256) flow without hardcoded client secrets.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use core_model::SourceError;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// PKCE code verifier and S256 code challenge pair (RFC 7636).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PkceChallenge {
    pub code_verifier: String,
    pub code_challenge: String,
}

/// Public OAuth 2.0 client configuration (no `client_secret`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthConfig {
    pub client_id: String,
    pub auth_endpoint: String,
    pub token_endpoint: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
}

impl OAuthConfig {
    /// Preset OAuth 2.0 PKCE configuration for Google Drive (read-only audio access).
    pub fn google_drive(client_id: impl Into<String>, redirect_uri: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            auth_endpoint: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token_endpoint: "https://oauth2.googleapis.com/token".to_string(),
            redirect_uri: redirect_uri.into(),
            scopes: vec!["https://www.googleapis.com/auth/drive.readonly".to_string()],
        }
    }

    /// Preset OAuth 2.0 PKCE configuration for Microsoft OneDrive (Microsoft Graph).
    pub fn onedrive(client_id: impl Into<String>, redirect_uri: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            auth_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
                .to_string(),
            token_endpoint: "https://login.microsoftonline.com/common/oauth2/v2.0/token"
                .to_string(),
            redirect_uri: redirect_uri.into(),
            scopes: vec![
                "Files.Read".to_string(),
                "Files.Read.All".to_string(),
                "offline_access".to_string(),
            ],
        }
    }

    /// Preset OAuth 2.0 PKCE configuration for Dropbox API v2.
    pub fn dropbox(client_id: impl Into<String>, redirect_uri: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            auth_endpoint: "https://www.dropbox.com/oauth2/authorize".to_string(),
            token_endpoint: "https://api.dropboxapi.com/oauth2/token".to_string(),
            redirect_uri: redirect_uri.into(),
            scopes: vec![
                "files.metadata.read".to_string(),
                "files.content.read".to_string(),
            ],
        }
    }
}

/// OAuth 2.0 bearer + refresh token payload persisted via platform secure storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub token_type: String,
}

/// Generate a cryptographically random PKCE verifier (64 chars, RFC 7636) and S256 challenge.
pub fn generate_pkce() -> PkceChallenge {
    let mut bytes = [0u8; 48];
    rand::rng().fill_bytes(&mut bytes);
    let code_verifier = URL_SAFE_NO_PAD.encode(bytes);
    let digest = Sha256::digest(code_verifier.as_bytes());
    let code_challenge = URL_SAFE_NO_PAD.encode(digest);
    PkceChallenge {
        code_verifier,
        code_challenge,
    }
}

/// Generate a cryptographically random CSRF `state` token.
pub fn generate_oauth_state() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Build the user-facing OAuth 2.0 authorization URL with PKCE S256 parameters.
pub fn build_authorize_url(
    cfg: &OAuthConfig,
    pkce: &PkceChallenge,
    state: &str,
) -> Result<String, SourceError> {
    if cfg.client_id.trim().is_empty() {
        return Err(SourceError::InvalidConfig(
            "OAuth client_id must not be empty".into(),
        ));
    }
    if cfg.redirect_uri.trim().is_empty() {
        return Err(SourceError::InvalidConfig(
            "OAuth redirect_uri must not be empty".into(),
        ));
    }
    if state.trim().is_empty() {
        return Err(SourceError::InvalidConfig(
            "OAuth state must not be empty".into(),
        ));
    }
    if pkce.code_challenge.trim().is_empty() {
        return Err(SourceError::InvalidConfig(
            "PKCE code_challenge must not be empty".into(),
        ));
    }

    let mut url = Url::parse(&cfg.auth_endpoint)
        .map_err(|e| SourceError::InvalidConfig(format!("invalid auth_endpoint URL: {e}")))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("response_type", "code");
        qp.append_pair("client_id", cfg.client_id.trim());
        qp.append_pair("redirect_uri", cfg.redirect_uri.trim());
        qp.append_pair("code_challenge", &pkce.code_challenge);
        qp.append_pair("code_challenge_method", "S256");
        qp.append_pair("state", state);
        if !cfg.scopes.is_empty() {
            qp.append_pair("scope", &cfg.scopes.join(" "));
        }
        if cfg.auth_endpoint.contains("accounts.google.com") {
            qp.append_pair("access_type", "offline");
            qp.append_pair("prompt", "consent");
        } else if cfg.auth_endpoint.contains("dropbox.com") {
            qp.append_pair("token_access_type", "offline");
        }
    }
    Ok(url.to_string())
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    token_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthErrorResponse {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

/// Exchange an authorization code + PKCE `code_verifier` for OAuth tokens (public client, no secret).
pub async fn exchange_authorization_code(
    client: &reqwest::Client,
    cfg: &OAuthConfig,
    code: &str,
    code_verifier: &str,
) -> Result<OAuthTokens, SourceError> {
    if cfg.client_id.trim().is_empty() {
        return Err(SourceError::InvalidConfig(
            "OAuth client_id must not be empty".into(),
        ));
    }
    if code.trim().is_empty() {
        return Err(SourceError::Auth(
            "authorization code must not be empty".into(),
        ));
    }
    if code_verifier.trim().is_empty() {
        return Err(SourceError::Auth(
            "PKCE code_verifier must not be empty".into(),
        ));
    }
    let _ = Url::parse(&cfg.token_endpoint)
        .map_err(|e| SourceError::InvalidConfig(format!("invalid token_endpoint URL: {e}")))?;

    let params = [
        ("grant_type", "authorization_code"),
        ("client_id", cfg.client_id.trim()),
        ("code", code.trim()),
        ("redirect_uri", cfg.redirect_uri.trim()),
        ("code_verifier", code_verifier.trim()),
    ];

    let resp = client
        .post(&cfg.token_endpoint)
        .form(&params)
        .send()
        .await
        .map_err(|e| SourceError::Network(format!("token exchange request failed: {e}")))?;

    parse_token_response(resp, None).await
}

/// Refresh an access token using a refresh token (public client, no secret).
pub async fn refresh_oauth_token(
    client: &reqwest::Client,
    cfg: &OAuthConfig,
    refresh_token: &str,
) -> Result<OAuthTokens, SourceError> {
    if cfg.client_id.trim().is_empty() {
        return Err(SourceError::InvalidConfig(
            "OAuth client_id must not be empty".into(),
        ));
    }
    if refresh_token.trim().is_empty() {
        return Err(SourceError::Auth("refresh_token must not be empty".into()));
    }
    let _ = Url::parse(&cfg.token_endpoint)
        .map_err(|e| SourceError::InvalidConfig(format!("invalid token_endpoint URL: {e}")))?;

    let params = [
        ("grant_type", "refresh_token"),
        ("client_id", cfg.client_id.trim()),
        ("refresh_token", refresh_token.trim()),
    ];

    let resp = client
        .post(&cfg.token_endpoint)
        .form(&params)
        .send()
        .await
        .map_err(|e| SourceError::Network(format!("token refresh request failed: {e}")))?;

    parse_token_response(resp, Some(refresh_token)).await
}

async fn parse_token_response(
    resp: reqwest::Response,
    fallback_refresh_token: Option<&str>,
) -> Result<OAuthTokens, SourceError> {
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| SourceError::Network(format!("failed reading token response body: {e}")))?;

    if !status.is_success() {
        let detail = if let Ok(err_json) = serde_json::from_str::<OAuthErrorResponse>(&body) {
            match (err_json.error, err_json.error_description) {
                (Some(e), Some(d)) => format!("{e}: {d}"),
                (Some(e), None) => e,
                (None, Some(d)) => d,
                (None, None) => body,
            }
        } else {
            body
        };
        if matches!(
            status,
            reqwest::StatusCode::BAD_REQUEST
                | reqwest::StatusCode::UNAUTHORIZED
                | reqwest::StatusCode::FORBIDDEN
        ) {
            return Err(SourceError::Auth(format!(
                "OAuth token endpoint returned HTTP {status}: {detail}"
            )));
        }
        return Err(SourceError::Network(format!(
            "OAuth token endpoint returned HTTP {status}: {detail}"
        )));
    }

    let parsed: TokenEndpointResponse = serde_json::from_str(&body)
        .map_err(|e| SourceError::Auth(format!("invalid OAuth token JSON: {e}")))?;

    if parsed.access_token.is_empty() {
        return Err(SourceError::Auth(
            "OAuth token response missing access_token".into(),
        ));
    }

    let expires_at = parsed
        .expires_in
        .filter(|&s| s > 0)
        .map(|s| Utc::now() + Duration::seconds(s));

    Ok(OAuthTokens {
        access_token: parsed.access_token,
        refresh_token: parsed
            .refresh_token
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_refresh_token.map(ToOwned::to_owned)),
        expires_at,
        token_type: parsed
            .token_type
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Bearer".to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Form;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::json;
    use std::collections::HashMap;
    use tokio::net::TcpListener;

    #[test]
    fn test_pkce_s256_rfc7636_properties() {
        let pkce = generate_pkce();
        assert!((43..=128).contains(&pkce.code_verifier.len()));
        assert!(!pkce.code_challenge.contains('='));
        assert!(!pkce.code_verifier.contains('='));

        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(pkce.code_verifier.as_bytes()));
        assert_eq!(pkce.code_challenge, expected);
    }

    #[test]
    fn test_presets_and_build_authorize_url() {
        let gd = OAuthConfig::google_drive("cid-gd", "openmusic://oauth/callback");
        let od = OAuthConfig::onedrive("cid-od", "openmusic://oauth/callback");
        let dbx = OAuthConfig::dropbox("cid-dbx", "openmusic://oauth/callback");

        assert!(gd.auth_endpoint.contains("accounts.google.com"));
        assert!(od.auth_endpoint.contains("login.microsoftonline.com"));
        assert!(dbx.auth_endpoint.contains("dropbox.com"));

        let pkce = generate_pkce();
        let url_str = build_authorize_url(&gd, &pkce, "csrf-state-123").unwrap();
        let parsed = Url::parse(&url_str).unwrap();
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(params.get("response_type").unwrap(), "code");
        assert_eq!(params.get("client_id").unwrap(), "cid-gd");
        assert_eq!(params.get("code_challenge").unwrap(), &pkce.code_challenge);
        assert_eq!(params.get("code_challenge_method").unwrap(), "S256");
        assert_eq!(params.get("state").unwrap(), "csrf-state-123");
        assert!(!params.contains_key("client_secret"));
    }

    #[tokio::test]
    async fn test_exchange_and_refresh_against_mock_token_server() {
        let pkce = generate_pkce();
        let expected_verifier = pkce.code_verifier.clone();

        let app = Router::new().route(
            "/token",
            post(move |Form(form): Form<HashMap<String, String>>| {
                let expected_verifier = expected_verifier.clone();
                async move {
                    assert!(
                        !form.contains_key("client_secret"),
                        "PKCE public client must never send client_secret"
                    );
                    match form.get("grant_type").map(String::as_str) {
                        Some("authorization_code") => {
                            if form.get("code_verifier") != Some(&expected_verifier) {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": "acc-1",
                                    "refresh_token": "ref-1",
                                    "expires_in": 3600,
                                    "token_type": "Bearer"
                                })),
                            )
                        }
                        Some("refresh_token") => {
                            if form.get("refresh_token").map(String::as_str) != Some("ref-1") {
                                return (
                                    StatusCode::UNAUTHORIZED,
                                    Json(json!({"error": "invalid_grant"})),
                                );
                            }
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "access_token": "acc-2",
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

        let cfg = OAuthConfig {
            client_id: "user-client-id".into(),
            auth_endpoint: format!("http://{addr}/authorize"),
            token_endpoint: format!("http://{addr}/token"),
            redirect_uri: "http://127.0.0.1:9999/cb".into(),
            scopes: vec!["read".into()],
        };

        let client = crate::common::build_http_client_for_url(&cfg.token_endpoint).unwrap();
        let tokens = exchange_authorization_code(&client, &cfg, "auth-code", &pkce.code_verifier)
            .await
            .unwrap();
        assert_eq!(tokens.access_token, "acc-1");
        assert_eq!(tokens.refresh_token.as_deref(), Some("ref-1"));
        assert!(tokens.expires_at.is_some());

        let refreshed = refresh_oauth_token(&client, &cfg, "ref-1").await.unwrap();
        assert_eq!(refreshed.access_token, "acc-2");
        assert_eq!(refreshed.refresh_token.as_deref(), Some("ref-1"));
    }
}
