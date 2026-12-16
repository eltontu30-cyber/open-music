//! Cloud OAuth 2.0 PKCE, token hydration, and `FileSystemSource` bridge helpers.

use core_model::{FileSystemSource, SourceError, SourceKind, SourceRecord, TokenProvider};
use source_cloud::{
    DropboxConfig, DropboxSource, GoogleDriveConfig, GoogleDriveSource, OneDriveConfig,
    OneDriveSource, S3Config, S3Source,
};
use std::sync::Arc;

pub use source_cloud::{
    CloudAuthManager, InMemoryTokenProvider, PendingPkceSession, PkceStartResult, TokenBundle,
    TokenEntry, TokenRefreshCallback,
};

/// Construct a cloud `FileSystemSource` from a persisted `SourceRecord` and `TokenProvider`.
pub fn build_cloud_fs_source(
    record: &SourceRecord,
    tokens: Arc<dyn TokenProvider>,
) -> Result<Arc<dyn FileSystemSource>, SourceError> {
    match record.kind {
        SourceKind::GoogleDrive => {
            let cfg: GoogleDriveConfig =
                serde_json::from_str(&record.config_json).map_err(|e| {
                    SourceError::InvalidConfig(format!("invalid GoogleDriveConfig: {e}"))
                })?;
            Ok(Arc::new(GoogleDriveSource::new(
                record.id.clone(),
                cfg,
                tokens,
            )?))
        }
        SourceKind::OneDrive => {
            let cfg: OneDriveConfig = serde_json::from_str(&record.config_json)
                .map_err(|e| SourceError::InvalidConfig(format!("invalid OneDriveConfig: {e}")))?;
            Ok(Arc::new(OneDriveSource::new(
                record.id.clone(),
                cfg,
                tokens,
            )?))
        }
        SourceKind::Dropbox => {
            let cfg: DropboxConfig = serde_json::from_str(&record.config_json)
                .map_err(|e| SourceError::InvalidConfig(format!("invalid DropboxConfig: {e}")))?;
            Ok(Arc::new(DropboxSource::new(
                record.id.clone(),
                cfg,
                tokens,
            )?))
        }
        SourceKind::S3 => {
            let cfg: S3Config = serde_json::from_str(&record.config_json)
                .map_err(|e| SourceError::InvalidConfig(format!("invalid S3Config: {e}")))?;
            Ok(Arc::new(S3Source::new(record.id.clone(), cfg, tokens)?))
        }
        other => Err(SourceError::InvalidConfig(format!(
            "source kind {other:?} is not a cloud FileSystemSource"
        ))),
    }
}
