use crate::types::IncompleteVaultRotation;
use thiserror::Error;
use typica_crypto::CryptoError;
use typica_model::ModelError;
use typica_storage::StorageError;

#[derive(Debug, Error)]
pub enum SyncError {
    #[error("http client error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("websocket error: {0}")]
    WebSocket(#[from] Box<tokio_tungstenite::tungstenite::Error>),
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("model error: {0}")]
    Model(#[from] ModelError),
    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("url parse error: {0}")]
    Url(#[from] url::ParseError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unauthorized ({status}): {message}")]
    Unauthorized { status: u16, message: String },
    #[error("forbidden ({status}): {message}")]
    ScopeForbidden { status: u16, message: String },
    #[error("config conflict for '{key}': {message}")]
    ConfigConflict {
        key: String,
        base_revision: Option<u64>,
        current_revision: Option<u64>,
        etag: Option<String>,
        message: String,
    },
    #[error("http status {status}: {message}")]
    HttpStatus {
        status: u16,
        message: String,
        body: Option<serde_json::Value>,
        retry_after_ms: Option<i64>,
    },
    #[error("sha256 mismatch: expected {expected}, actual {actual}")]
    Sha256Mismatch { expected: String, actual: String },
    #[error("invalid byte range: {0}")]
    InvalidRange(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("vault item excluded: {0}")]
    VaultForbidden(String),
    #[error("{0}")]
    VaultParamsMismatch(String),
    #[error("{0}")]
    VaultConflict(String),
    #[error("{0}")]
    IncompleteVaultRotation(Box<IncompleteVaultRotation>),
    #[error("invalid server response: {0}")]
    InvalidResponse(String),
    #[error("sync loop stalled at seq {last_seq}")]
    SyncLoopStalled { last_seq: u64 },
}

impl SyncError {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Unauthorized { .. })
    }

    pub fn is_scope_forbidden(&self) -> bool {
        matches!(self, Self::ScopeForbidden { .. })
    }

    pub fn is_conflict(&self) -> bool {
        matches!(
            self,
            Self::ConfigConflict { .. }
                | Self::VaultParamsMismatch(_)
                | Self::VaultConflict(_)
                | Self::IncompleteVaultRotation(_)
        )
    }

    pub fn is_transient(&self) -> bool {
        match self {
            Self::Http(err) => {
                err.is_timeout() || err.is_connect() || err.is_request() || err.is_body()
            }
            Self::WebSocket(_) | Self::Io(_) => true,
            Self::HttpStatus { status, .. } => {
                *status == 408 || *status == 429 || (500..=599).contains(status)
            }
            _ => false,
        }
    }

    pub fn retry_after_ms(&self) -> Option<i64> {
        match self {
            Self::HttpStatus { retry_after_ms, .. } => *retry_after_ms,
            _ => None,
        }
    }
}

impl From<tokio_tungstenite::tungstenite::Error> for SyncError {
    fn from(err: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::WebSocket(Box::new(err))
    }
}
