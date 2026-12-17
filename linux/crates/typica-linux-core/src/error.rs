use thiserror::Error;
use typica_crypto::CryptoError;
use typica_formats::FormatError;
use typica_keymap::KeymapError;
use typica_model::ModelError;
use typica_storage::StorageError;
use typica_sync::SyncError;
use typica_theme::ThemeError;

use crate::keyring::KeyringError;

#[derive(Debug, Error)]
pub enum LinuxCoreError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("sync error: {0}")]
    Sync(#[from] SyncError),
    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("format error: {0}")]
    Format(#[from] FormatError),
    #[error("model error: {0}")]
    Model(#[from] ModelError),
    #[error("keymap error: {0}")]
    Keymap(#[from] KeymapError),
    #[error("theme error: {0}")]
    Theme(#[from] ThemeError),
    #[error("keyring error: {0}")]
    Keyring(#[from] KeyringError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("vault locked: {0}")]
    VaultLocked(String),
    #[error("encrypted Privacy Vault items (e2ee_v1) cannot be publicly shared")]
    VaultItemNotShareable,
    #[error("server returned HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("auth error: {0}")]
    Auth(String),
}
