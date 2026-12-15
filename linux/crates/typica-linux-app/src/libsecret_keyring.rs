use std::collections::HashMap;
use typica_linux_core::{KEYRING_APPLICATION_ID, KeyringError, SecretKeyring};

pub struct LibsecretKeyring {
    service: String,
    schema: libsecret::Schema,
}

impl Default for LibsecretKeyring {
    fn default() -> Self {
        Self::new(KEYRING_APPLICATION_ID)
    }
}

impl LibsecretKeyring {
    pub fn new(service: impl Into<String>) -> Self {
        let service = service.into();
        let mut attrs = HashMap::new();
        attrs.insert("application", libsecret::SchemaAttributeType::String);
        attrs.insert("account", libsecret::SchemaAttributeType::String);
        let schema = libsecret::Schema::new(&service, libsecret::SchemaFlags::NONE, attrs);
        Self { service, schema }
    }

    fn attributes<'a>(&'a self, account: &'a str) -> HashMap<&'a str, &'a str> {
        let mut attrs = HashMap::with_capacity(2);
        attrs.insert("application", self.service.as_str());
        attrs.insert("account", account);
        attrs
    }
}

unsafe impl Send for LibsecretKeyring {}
unsafe impl Sync for LibsecretKeyring {}

impl SecretKeyring for LibsecretKeyring {
    fn service_name(&self) -> &str {
        &self.service
    }

    fn store_secret(&self, account: &str, secret: &str) -> Result<(), KeyringError> {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            return Err(KeyringError::InvalidAccount(
                "account must not be empty".to_string(),
            ));
        }
        let label = format!("{} ({trimmed})", self.service);
        let collection = libsecret::COLLECTION_DEFAULT;
        libsecret::password_store_sync(
            Some(&self.schema),
            self.attributes(trimmed),
            Some(&collection),
            &label,
            secret,
            gtk4::gio::Cancellable::NONE,
        )
        .map_err(|e| KeyringError::Backend(e.to_string()))
    }

    fn load_secret(&self, account: &str) -> Result<Option<String>, KeyringError> {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            return Err(KeyringError::InvalidAccount(
                "account must not be empty".to_string(),
            ));
        }
        let res = libsecret::password_lookup_sync(
            Some(&self.schema),
            self.attributes(trimmed),
            gtk4::gio::Cancellable::NONE,
        )
        .map_err(|e| KeyringError::Backend(e.to_string()))?;
        Ok(res.map(|s| s.to_string()))
    }

    fn delete_secret(&self, account: &str) -> Result<bool, KeyringError> {
        let trimmed = account.trim();
        if trimmed.is_empty() {
            return Err(KeyringError::InvalidAccount(
                "account must not be empty".to_string(),
            ));
        }
        let existed = self.load_secret(trimmed)?.is_some();
        libsecret::password_clear_sync(
            Some(&self.schema),
            self.attributes(trimmed),
            gtk4::gio::Cancellable::NONE,
        )
        .map_err(|e| KeyringError::Backend(e.to_string()))?;
        Ok(existed)
    }
}
