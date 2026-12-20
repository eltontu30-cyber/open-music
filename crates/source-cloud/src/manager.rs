//! In-memory `TokenProvider` with secure-storage hydration hooks and PKCE session manager.

use crate::common::is_local_or_private_url_str;
use crate::oauth::{
    build_authorize_url, exchange_authorization_code, generate_oauth_state, generate_pkce,
    refresh_oauth_token, OAuthConfig, OAuthTokens,
};
use core_model::{SourceError, SourceId, SourceKind, TokenProvider};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// OAuth token payload bundled with its public `OAuthConfig` for autonomous refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenBundle {
    pub tokens: OAuthTokens,
    pub oauth_config: Option<OAuthConfig>,
}

/// Credential entry stored in `InMemoryTokenProvider` and hydrated from platform secure storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum TokenEntry {
    OAuth(TokenBundle),
    Secret(String),
}

/// Callback invoked whenever `InMemoryTokenProvider` refreshes an OAuth token bundle.
pub type TokenRefreshCallback = Arc<dyn Fn(&SourceId, &TokenEntry) + Send + Sync>;

/// Thread-safe in-memory `TokenProvider` backed by hydration/persistence hooks to secure storage.
pub struct InMemoryTokenProvider {
    entries: RwLock<HashMap<SourceId, TokenEntry>>,
    on_token_refreshed: RwLock<Option<TokenRefreshCallback>>,
    refresh_lock: tokio::sync::Mutex<()>,
    client: reqwest::Client,
    direct_client: reqwest::Client,
}

impl Default for InMemoryTokenProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryTokenProvider {
    pub fn new() -> Self {
        let direct_client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_default();
        Self {
            entries: RwLock::new(HashMap::new()),
            on_token_refreshed: RwLock::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            client: reqwest::Client::new(),
            direct_client,
        }
    }

    pub fn set_on_token_refreshed(&self, cb: TokenRefreshCallback) {
        *self
            .on_token_refreshed
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    pub fn set_oauth_tokens(
        &self,
        source_id: SourceId,
        tokens: OAuthTokens,
        oauth_config: OAuthConfig,
    ) {
        let entry = TokenEntry::OAuth(TokenBundle {
            tokens,
            oauth_config: Some(oauth_config),
        });
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(source_id, entry);
    }

    pub fn set_s3_secret(&self, source_id: SourceId, secret_access_key: String) {
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(source_id, TokenEntry::Secret(secret_access_key));
    }

    pub fn hydrate_source_tokens(&self, source_id: SourceId, entry: TokenEntry) {
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(source_id, entry);
    }

    pub fn hydrate_source_tokens_json(
        &self,
        source_id: SourceId,
        json: &str,
    ) -> Result<(), SourceError> {
        let entry: TokenEntry = serde_json::from_str(json)
            .map_err(|e| SourceError::InvalidConfig(format!("invalid token entry JSON: {e}")))?;
        self.hydrate_source_tokens(source_id, entry);
        Ok(())
    }

    pub fn export_source_tokens(&self, source_id: &SourceId) -> Option<TokenEntry> {
        self.entries
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(source_id)
            .cloned()
    }

    pub fn export_source_tokens_json(
        &self,
        source_id: &SourceId,
    ) -> Result<Option<String>, SourceError> {
        match self.export_source_tokens(source_id) {
            Some(entry) => serde_json::to_string(&entry)
                .map(Some)
                .map_err(|e| SourceError::Other(format!("failed serializing token entry: {e}"))),
            None => Ok(None),
        }
    }

    pub fn remove_tokens(&self, source_id: &SourceId) -> Option<TokenEntry> {
        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(source_id)
    }
}

#[async_trait::async_trait]
impl TokenProvider for InMemoryTokenProvider {
    async fn get_access_token(&self, source_id: &SourceId) -> Result<String, SourceError> {
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        match guard.get(source_id) {
            Some(TokenEntry::OAuth(bundle)) => Ok(bundle.tokens.access_token.clone()),
            Some(TokenEntry::Secret(secret)) => Ok(secret.clone()),
            None => Err(SourceError::Auth(format!(
                "no credentials hydrated for source {source_id}"
            ))),
        }
    }

    async fn refresh_access_token(&self, source_id: &SourceId) -> Result<String, SourceError> {
        let _refresh_guard = self.refresh_lock.lock().await;

        let current = {
            let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
            guard.get(source_id).cloned().ok_or_else(|| {
                SourceError::Auth(format!("no credentials hydrated for source {source_id}"))
            })?
        };

        let bundle = match current {
            TokenEntry::OAuth(b) => b,
            TokenEntry::Secret(_) => {
                return Err(SourceError::Auth(
                    "S3 static secret credentials do not support OAuth token refresh".into(),
                ));
            }
        };

        let cfg = bundle.oauth_config.ok_or_else(|| {
            SourceError::Auth(format!(
                "missing OAuthConfig for source {source_id}; cannot refresh"
            ))
        })?;
        let refresh_token = bundle.tokens.refresh_token.ok_or_else(|| {
            SourceError::Auth(format!(
                "missing refresh_token for source {source_id}; re-authentication required"
            ))
        })?;

        let http_client = if is_local_or_private_url_str(&cfg.token_endpoint) {
            &self.direct_client
        } else {
            &self.client
        };
        let new_tokens = refresh_oauth_token(http_client, &cfg, &refresh_token).await?;
        let new_access = new_tokens.access_token.clone();
        let updated_entry = TokenEntry::OAuth(TokenBundle {
            tokens: new_tokens,
            oauth_config: Some(cfg),
        });

        self.entries
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(source_id.clone(), updated_entry.clone());

        let cb = self
            .on_token_refreshed
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = cb {
            callback(source_id, &updated_entry);
        }

        Ok(new_access)
    }
}

/// In-progress OAuth 2.0 PKCE session awaiting callback completion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPkceSession {
    pub session_id: String,
    pub source_id: SourceId,
    pub kind: SourceKind,
    pub oauth_config: OAuthConfig,
    pub code_verifier: String,
    pub state: String,
}

/// Output returned to Flutter when initiating an OAuth 2.0 PKCE flow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PkceStartResult {
    pub session_id: String,
    pub source_id: SourceId,
    pub authorize_url: String,
    pub state: String,
}

/// Coordinates PKCE authorization start/finish with strict CSRF `state` verification.
pub struct CloudAuthManager {
    sessions: RwLock<HashMap<String, PendingPkceSession>>,
    tokens: Arc<InMemoryTokenProvider>,
    client: reqwest::Client,
    direct_client: reqwest::Client,
}

impl CloudAuthManager {
    pub fn new(tokens: Arc<InMemoryTokenProvider>) -> Self {
        let direct_client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap_or_default();
        Self {
            sessions: RwLock::new(HashMap::new()),
            tokens,
            client: reqwest::Client::new(),
            direct_client,
        }
    }

    pub fn tokens(&self) -> &Arc<InMemoryTokenProvider> {
        &self.tokens
    }

    pub fn start_cloud_pkce(
        &self,
        source_id: SourceId,
        kind: SourceKind,
        oauth_config: OAuthConfig,
    ) -> Result<PkceStartResult, SourceError> {
        if !matches!(
            kind,
            SourceKind::GoogleDrive | SourceKind::OneDrive | SourceKind::Dropbox
        ) {
            return Err(SourceError::InvalidConfig(format!(
                "source kind {kind:?} does not use OAuth PKCE"
            )));
        }

        let pkce = generate_pkce();
        let state = generate_oauth_state();
        let session_id = generate_oauth_state();
        let authorize_url = build_authorize_url(&oauth_config, &pkce, &state)?;

        let session = PendingPkceSession {
            session_id: session_id.clone(),
            source_id: source_id.clone(),
            kind,
            oauth_config,
            code_verifier: pkce.code_verifier,
            state: state.clone(),
        };
        self.sessions
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.clone(), session);

        Ok(PkceStartResult {
            session_id,
            source_id,
            authorize_url,
            state,
        })
    }

    pub async fn finish_cloud_pkce(
        &self,
        session_id_or_state: &str,
        returned_state: &str,
        code: &str,
    ) -> Result<(SourceId, SourceKind, OAuthTokens), SourceError> {
        let pending = {
            let mut sessions = self.sessions.write().unwrap_or_else(|e| e.into_inner());
            if let Some(s) = sessions.remove(session_id_or_state) {
                s
            } else {
                let matched_key = sessions
                    .iter()
                    .find(|(_, s)| s.state == session_id_or_state)
                    .map(|(k, _)| k.clone());
                match matched_key {
                    Some(k) => sessions.remove(&k).unwrap(),
                    None => {
                        return Err(SourceError::Auth(
                            "unknown or expired OAuth PKCE session".into(),
                        ))
                    }
                }
            }
        };

        if returned_state != pending.state {
            return Err(SourceError::Auth("OAuth state mismatch".into()));
        }

        let http_client = if is_local_or_private_url_str(&pending.oauth_config.token_endpoint) {
            &self.direct_client
        } else {
            &self.client
        };
        let tokens = exchange_authorization_code(
            http_client,
            &pending.oauth_config,
            code,
            &pending.code_verifier,
        )
        .await?;

        self.tokens.set_oauth_tokens(
            pending.source_id.clone(),
            tokens.clone(),
            pending.oauth_config,
        );

        Ok((pending.source_id, pending.kind, tokens))
    }
}
