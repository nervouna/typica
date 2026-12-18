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
        let message = err.to_string();
        match err {
            typica_sync::SyncError::Unauthorized { .. }
            | typica_sync::SyncError::ScopeForbidden { .. }
            | typica_sync::SyncError::HttpStatus {
                status: 401 | 403, ..
            } => Self::Auth { message },
            typica_sync::SyncError::HttpStatus { status: 404, .. } => Self::NotFound { message },
            typica_sync::SyncError::ConfigConflict { .. }
            | typica_sync::SyncError::HttpStatus { status: 409, .. }
            | typica_sync::SyncError::VaultParamsMismatch(_)
            | typica_sync::SyncError::VaultConflict(_)
            | typica_sync::SyncError::IncompleteVaultRotation(_) => Self::Conflict { message },
            typica_sync::SyncError::Crypto(crypto_err) => crypto_err.into(),
            typica_sync::SyncError::HttpStatus {
                status: 400 | 413 | 416 | 422,
                ..
            }
            | typica_sync::SyncError::InvalidRequest(_)
            | typica_sync::SyncError::VaultForbidden(_)
            | typica_sync::SyncError::InvalidRange(_)
            | typica_sync::SyncError::Url(_) => Self::InvalidInput { message },
            typica_sync::SyncError::Storage(storage_err) => storage_err.into(),
            typica_sync::SyncError::Model(model_err) => model_err.into(),
            _ => Self::Sync { message },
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
