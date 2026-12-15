use thiserror::Error;
use typica_crypto::CryptoError;
use typica_model::ModelError;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("model error: {0}")]
    Model(#[from] ModelError),
    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("{entity} not found: {id}")]
    NotFound { entity: &'static str, id: String },
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("revision conflict: expected {expected}, actual {actual}")]
    RevisionConflict { expected: u64, actual: u64 },
    #[error("validation error: {0}")]
    Validation(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("duplicate client_mutation_id: {0}")]
    DuplicateMutationId(String),
    #[error("sha256 mismatch: expected {expected}, actual {actual}")]
    Sha256Mismatch { expected: String, actual: String },
    #[error("blob size {byte_size} exceeds cache budget {max_bytes}")]
    CacheBudgetExceeded { byte_size: u64, max_bytes: u64 },
    #[error("internal storage lock poisoned")]
    PoisonedLock,
}
