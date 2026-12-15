use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use zeroize::Zeroizing;

pub const KEYRING_APPLICATION_ID: &str = "io.damao.typica";
pub const KEYRING_ACCOUNT_VAULT_PASSPHRASE: &str = "vault_passphrase";
pub const KEYRING_ACCOUNT_SYNC_TOKEN: &str = "sync_bearer_token";
pub const KEYRING_ACCOUNT_LOCAL_PIN: &str = "local_pin";

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum KeyringError {
    #[error("invalid keyring account: {0}")]
    InvalidAccount(String),
    #[error("keyring unavailable: {0}")]
    Unavailable(String),
    #[error("keyring backend error: {0}")]
    Backend(String),
}

pub trait SecretKeyring: Send + Sync {
    fn service_name(&self) -> &str;
    fn store_secret(&self, account: &str, secret: &str) -> Result<(), KeyringError>;
    fn load_secret(&self, account: &str) -> Result<Option<String>, KeyringError>;
    fn delete_secret(&self, account: &str) -> Result<bool, KeyringError>;
}

#[derive(Debug, Default)]
pub struct InMemoryKeyring {
    service: String,
    entries: Mutex<HashMap<String, Zeroizing<String>>>,
}

impl InMemoryKeyring {
    pub fn new() -> Self {
        Self::with_service(KEYRING_APPLICATION_ID)
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn len(&self) -> usize {
        self.entries.lock().expect("keyring lock").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn validate_account(account: &str) -> Result<&str, KeyringError> {
    let trimmed = account.trim();
    if trimmed.is_empty() {
        return Err(KeyringError::InvalidAccount(
            "account must not be empty".to_string(),
        ));
    }
    Ok(trimmed)
}

impl SecretKeyring for InMemoryKeyring {
    fn service_name(&self) -> &str {
        &self.service
    }

    fn store_secret(&self, account: &str, secret: &str) -> Result<(), KeyringError> {
        let key = validate_account(account)?.to_string();
        let mut guard = self.entries.lock().expect("keyring lock");
        guard.insert(key, Zeroizing::new(secret.to_string()));
        Ok(())
    }

    fn load_secret(&self, account: &str) -> Result<Option<String>, KeyringError> {
        let key = validate_account(account)?;
        let guard = self.entries.lock().expect("keyring lock");
        Ok(guard.get(key).map(|v| v.as_str().to_string()))
    }

    fn delete_secret(&self, account: &str) -> Result<bool, KeyringError> {
        let key = validate_account(account)?;
        let mut guard = self.entries.lock().expect("keyring lock");
        Ok(guard.remove(key).is_some())
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone)]
pub struct SecretServiceKeyring {
    service: String,
}

#[cfg(target_os = "linux")]
impl Default for SecretServiceKeyring {
    fn default() -> Self {
        Self::new(KEYRING_APPLICATION_ID)
    }
}

#[cfg(target_os = "linux")]
impl SecretServiceKeyring {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn connect<'a>() -> Result<secret_service::blocking::SecretService<'a>, KeyringError> {
        secret_service::blocking::SecretService::connect(secret_service::EncryptionType::Dh)
            .map_err(|e| KeyringError::Unavailable(e.to_string()))
    }

    fn attributes<'a>(service: &'a str, account: &'a str) -> HashMap<&'a str, &'a str> {
        let mut attrs = HashMap::with_capacity(2);
        attrs.insert("application", service);
        attrs.insert("account", account);
        attrs
    }
}

#[cfg(target_os = "linux")]
impl SecretKeyring for SecretServiceKeyring {
    fn service_name(&self) -> &str {
        &self.service
    }

    fn store_secret(&self, account: &str, secret: &str) -> Result<(), KeyringError> {
        let account = validate_account(account)?;
        let ss = Self::connect()?;
        let collection = ss
            .get_default_collection()
            .map_err(|e| KeyringError::Backend(e.to_string()))?;
        if collection
            .is_locked()
            .map_err(|e| KeyringError::Backend(e.to_string()))?
        {
            collection
                .unlock()
                .map_err(|e| KeyringError::Backend(e.to_string()))?;
        }
        let label = format!("{} ({account})", self.service);
        collection
            .create_item(
                &label,
                Self::attributes(&self.service, account),
                secret.as_bytes(),
                true,
                "text/plain",
            )
            .map_err(|e| KeyringError::Backend(e.to_string()))?;
        Ok(())
    }

    fn load_secret(&self, account: &str) -> Result<Option<String>, KeyringError> {
        let account = validate_account(account)?;
        let ss = Self::connect()?;
        let found = ss
            .search_items(Self::attributes(&self.service, account))
            .map_err(|e| KeyringError::Backend(e.to_string()))?;
        let item = if let Some(unlocked) = found.unlocked.into_iter().next() {
            unlocked
        } else if let Some(locked) = found.locked.into_iter().next() {
            locked
                .unlock()
                .map_err(|e| KeyringError::Backend(e.to_string()))?;
            locked
        } else {
            return Ok(None);
        };
        let bytes = item
            .get_secret()
            .map_err(|e| KeyringError::Backend(e.to_string()))?;
        String::from_utf8(bytes)
            .map(Some)
            .map_err(|e| KeyringError::Backend(e.to_string()))
    }

    fn delete_secret(&self, account: &str) -> Result<bool, KeyringError> {
        let account = validate_account(account)?;
        let ss = Self::connect()?;
        let found = ss
            .search_items(Self::attributes(&self.service, account))
            .map_err(|e| KeyringError::Backend(e.to_string()))?;
        let mut deleted = false;
        for item in found.unlocked.into_iter().chain(found.locked.into_iter()) {
            item.delete()
                .map_err(|e| KeyringError::Backend(e.to_string()))?;
            deleted = true;
        }
        Ok(deleted)
    }
}

pub fn default_keyring() -> Arc<dyn SecretKeyring> {
    #[cfg(target_os = "linux")]
    {
        Arc::new(SecretServiceKeyring::default())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Arc::new(InMemoryKeyring::new())
    }
}
