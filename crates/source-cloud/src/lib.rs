//! Public cloud storage `FileSystemSource` adapters (Google Drive, OneDrive, Dropbox, S3).

pub mod common;
pub mod dropbox;
pub mod gdrive;
pub mod manager;
pub mod oauth;
pub mod onedrive;
pub mod s3;

pub use dropbox::{DropboxConfig, DropboxSource};
pub use gdrive::{
    DriveFileNode, DriveFolderNode, DriveTreeIndex, GoogleDriveConfig, GoogleDriveSource,
    PathCacheBatchGuard, PathCachePersistCallback, TreeIndexPersistCallback,
};
pub use manager::{
    CloudAuthManager, InMemoryTokenProvider, PendingPkceSession, PkceStartResult, TokenBundle,
    TokenEntry, TokenRefreshCallback,
};
pub use oauth::{
    build_authorize_url, exchange_authorization_code, generate_oauth_state, generate_pkce,
    refresh_oauth_token, OAuthConfig, OAuthTokens, PkceChallenge,
};
pub use onedrive::{OneDriveConfig, OneDriveSource};
pub use s3::{sign_s3_request_headers, S3Config, S3Source};
