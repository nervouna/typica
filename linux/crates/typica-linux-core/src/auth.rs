use reqwest::Method;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::LinuxCoreError;

pub struct EndpointValidator;

impl EndpointValidator {
    pub fn is_loopback_host(host: &str) -> bool {
        let normalized = host.trim().to_ascii_lowercase();
        matches!(
            normalized.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "[::1]"
        )
    }

    pub fn normalize(raw: &str) -> Result<String, LinuxCoreError> {
        let mut trimmed = raw.trim().to_string();
        while trimmed.ends_with('/') {
            trimmed.pop();
        }
        if trimmed.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "endpoint URL must not be empty".to_string(),
            ));
        }
        let parsed =
            Url::parse(&trimmed).map_err(|e| LinuxCoreError::InvalidInput(e.to_string()))?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        let host = parsed.host_str().unwrap_or("").trim();
        if host.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "endpoint URL must contain a valid host".to_string(),
            ));
        }
        match scheme.as_str() {
            "https" => Ok(parsed.to_string().trim_end_matches('/').to_string()),
            "http" => {
                if Self::is_loopback_host(host) {
                    Ok(parsed.to_string().trim_end_matches('/').to_string())
                } else {
                    Err(LinuxCoreError::InvalidInput(
                        "non-loopback sync endpoint must use HTTPS".to_string(),
                    ))
                }
            }
            other => Err(LinuxCoreError::InvalidInput(format!(
                "unsupported endpoint scheme: {other}"
            ))),
        }
    }
}

pub struct PinRateLimitPolicy;

impl PinRateLimitPolicy {
    pub const MAX_UNTHROTTLED_ATTEMPTS: u32 = 5;
    pub const COOLDOWN_SCHEDULE_SECONDS: [u64; 6] = [5, 15, 30, 60, 120, 300];

    pub fn cooldown_seconds_for_attempts(failed_attempts: u32) -> Option<u64> {
        if failed_attempts < Self::MAX_UNTHROTTLED_ATTEMPTS {
            return None;
        }
        let idx = ((failed_attempts - Self::MAX_UNTHROTTLED_ATTEMPTS) as usize)
            .min(Self::COOLDOWN_SCHEDULE_SECONDS.len() - 1);
        Some(Self::COOLDOWN_SCHEDULE_SECONDS[idx])
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinRateLimitState {
    pub failed_attempts: u32,
    pub locked_until_ms: Option<i64>,
}

impl PinRateLimitState {
    pub fn remaining_lockout_seconds(&self, now_ms: i64) -> u64 {
        let Some(until) = self.locked_until_ms else {
            return 0;
        };
        if until <= now_ms {
            return 0;
        }
        ((until - now_ms) as u64).div_ceil(1000).max(1)
    }

    pub fn record_failure(&mut self, now_ms: i64) {
        self.failed_attempts = self.failed_attempts.saturating_add(1);
        if let Some(secs) = PinRateLimitPolicy::cooldown_seconds_for_attempts(self.failed_attempts)
        {
            self.locked_until_ms = Some(now_ms.saturating_add((secs * 1000) as i64));
        } else {
            self.locked_until_ms = None;
        }
    }

    pub fn reset(&mut self) {
        self.failed_attempts = 0;
        self.locked_until_ms = None;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultSetupOutput {
    pub vault_kdf_salt: String,
    pub vault_key_check: String,
    pub wrapped_vmk_by_recovery: String,
    pub recovery_words: Vec<String>,
    pub recovery_base32_grouped: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthOwnerInfo {
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    pub owner: AuthOwnerInfo,
    pub token: String,
    pub token_id: String,
    pub token_type: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultParamsResponse {
    pub configured: bool,
    pub vault_kdf_salt: Option<String>,
    pub vault_key_check: Option<String>,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: Option<String>,
    message: Option<String>,
}

pub struct AuthHttpClient {
    http: reqwest::Client,
}

impl Default for AuthHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthHttpClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    pub async fn login_with_password(
        &self,
        endpoint: &str,
        username: &str,
        password: &str,
        device_name: Option<&str>,
    ) -> Result<AuthSessionResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let url = format!("{base}/v1/auth/login/password");
        let mut body = serde_json::json!({
            "username": username.trim(),
            "password": password,
        });
        if let Some(dev) = device_name.map(str::trim).filter(|s| !s.is_empty()) {
            body["device_name"] = serde_json::Value::String(dev.to_string());
        }
        self.send_json(Method::POST, &url, None, Some(body)).await
    }

    pub async fn setup_owner(
        &self,
        endpoint: &str,
        username: &str,
        password: &str,
        bootstrap_secret: Option<&str>,
        device_name: Option<&str>,
    ) -> Result<AuthSessionResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let url = format!("{base}/v1/auth/setup");
        let mut body = serde_json::json!({
            "username": username.trim(),
            "password": password,
        });
        if let Some(dev) = device_name.map(str::trim).filter(|s| !s.is_empty()) {
            body["device_name"] = serde_json::Value::String(dev.to_string());
        }
        if let Some(secret) = bootstrap_secret.map(str::trim).filter(|s| !s.is_empty()) {
            body["bootstrap_secret"] = serde_json::Value::String(secret.to_string());
        }
        self.send_json(Method::POST, &url, None, Some(body)).await
    }

    pub async fn logout(&self, endpoint: &str, token: &str) -> Result<(), LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let url = format!("{base}/v1/auth/logout");
        let resp = self
            .http
            .request(Method::POST, &url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| LinuxCoreError::Auth(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(LinuxCoreError::Auth(format!(
                "logout failed with status {}",
                resp.status()
            )));
        }
        Ok(())
    }

    pub async fn fetch_vault_params(
        &self,
        endpoint: &str,
        token: &str,
    ) -> Result<VaultParamsResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let url = format!("{base}/v1/auth/vault/params");
        self.send_json(Method::GET, &url, Some(token), None).await
    }

    pub async fn setup_vault_params(
        &self,
        endpoint: &str,
        token: &str,
        vault_kdf_salt: &str,
        vault_key_check: &str,
        overwrite: bool,
    ) -> Result<VaultParamsResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let url = format!("{base}/v1/auth/vault/setup");
        let body = serde_json::json!({
            "vault_kdf_salt": vault_kdf_salt,
            "vault_key_check": vault_key_check,
            "overwrite": overwrite,
        });
        self.send_json(Method::PUT, &url, Some(token), Some(body))
            .await
    }

    async fn send_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        url: &str,
        token: Option<&str>,
        body: Option<serde_json::Value>,
    ) -> Result<T, LinuxCoreError> {
        let mut req = self
            .http
            .request(method, url)
            .header("Accept", "application/json");
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        if let Some(json_body) = body {
            req = req.json(&json_body);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| LinuxCoreError::Auth(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| LinuxCoreError::Auth(e.to_string()))?;
        if !status.is_success() {
            let msg = serde_json::from_str::<ErrorBody>(&text)
                .ok()
                .and_then(|b| b.error.or(b.message))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("HTTP {status}: {text}"));
            return Err(LinuxCoreError::Auth(msg));
        }
        serde_json::from_str(&text).map_err(|e| LinuxCoreError::Auth(e.to_string()))
    }
}
