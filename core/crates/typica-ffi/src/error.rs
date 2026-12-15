use thiserror::Error;

#[derive(Debug, Error, uniffi::Error)]
pub enum FfiError {
    #[error("{message}")]
    Storage { message: String },
    #[error("{message}")]
    Crypto { message: String },
    #[error("{message}")]
    Format { message: String },
    #[error("{message}")]
    Sync { message: String },
    #[error("{message}")]
    Auth { message: String },
    #[error("{message}")]
    NotFound { message: String },
    #[error("{message}")]
    Conflict { message: String },
    #[error("{message}")]
    InvalidInput { message: String },
    #[error("{message}")]
    VaultLocked { message: String },
}

impl From<typica_storage::StorageError> for FfiError {
    fn from(err: typica_storage::StorageError) -> Self {
        match &err {
            typica_storage::StorageError::NotFound { .. } => Self::NotFound {
                message: err.to_string(),
            },
            typica_storage::StorageError::RevisionConflict { .. } => Self::Conflict {
                message: err.to_string(),
            },
            typica_storage::StorageError::Validation(_) => Self::InvalidInput {
                message: err.to_string(),
            },
            typica_storage::StorageError::Unauthorized(_) => Self::Auth {
                message: err.to_string(),
            },
            typica_storage::StorageError::Crypto(_) => Self::Crypto {
                message: err.to_string(),
            },
            _ => Self::Storage {
                message: err.to_string(),
            },
        }
    }
}

impl From<typica_crypto::CryptoError> for FfiError {
    fn from(err: typica_crypto::CryptoError) -> Self {
        Self::Crypto {
            message: err.to_string(),
        }
    }
}

impl From<typica_formats::FormatError> for FfiError {
    fn from(err: typica_formats::FormatError) -> Self {
        Self::Format {
            message: err.to_string(),
        }
    }
}

impl From<typica_sync::SyncError> for FfiError {
    fn from(err: typica_sync::SyncError) -> Self {
        Self::Sync {
            message: err.to_string(),
        }
    }
}

impl From<typica_keymap::KeymapError> for FfiError {
    fn from(err: typica_keymap::KeymapError) -> Self {
        Self::InvalidInput {
            message: err.to_string(),
        }
    }
}

impl From<typica_theme::ThemeError> for FfiError {
    fn from(err: typica_theme::ThemeError) -> Self {
        Self::InvalidInput {
            message: err.to_string(),
        }
    }
}

impl From<typica_model::ModelError> for FfiError {
    fn from(err: typica_model::ModelError) -> Self {
        Self::InvalidInput {
            message: err.to_string(),
        }
    }
}

impl From<serde_json::Error> for FfiError {
    fn from(err: serde_json::Error) -> Self {
        Self::InvalidInput {
            message: err.to_string(),
        }
    }
}

impl From<std::io::Error> for FfiError {
    fn from(err: std::io::Error) -> Self {
        Self::Storage {
            message: err.to_string(),
        }
    }
}
