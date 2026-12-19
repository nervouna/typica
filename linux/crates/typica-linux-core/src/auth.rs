use std::fmt;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use url::Url;
use zeroize::Zeroize;

use crate::error::LinuxCoreError;
use crate::tokens::{
    AuthTokenListResponse, AuthTokenRecord, CreateAuthTokenRequest, CreatedAuthTokenResponse,
    PasskeyLoadTicket, PasskeyRevokeTicket, PasswordChangeTicket, RevokeAuthTokenResponse,
    TokenCreateTicket, TokenLoadTicket, TokenRevokeTicket,
};

pub(crate) fn redact_secret(raw: &str, secret: &str) -> String {
    let trimmed = secret.trim();
    let mut out = if !secret.is_empty() {
        raw.replace(secret, "[REDACTED]")
    } else {
        raw.to_string()
    };
    if !trimmed.is_empty() && trimmed != secret {
        out = out.replace(trimmed, "[REDACTED]");
    }
    out
}

fn redact_opt_secret(raw: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) => redact_secret(raw, s),
        None => raw.to_string(),
    }
}

fn redact_error_with_secret(err: LinuxCoreError, secret: &str) -> LinuxCoreError {
    match err {
        LinuxCoreError::Auth(msg) => LinuxCoreError::Auth(redact_secret(&msg, secret)),
        LinuxCoreError::Http { status, message } => LinuxCoreError::Http {
            status,
            message: redact_secret(&message, secret),
        },
        other => other,
    }
}

fn redact_error_with_opt_secret(err: LinuxCoreError, secret: Option<&str>) -> LinuxCoreError {
    match secret {
        Some(s) => redact_error_with_secret(err, s),
        None => err,
    }
}

fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSessionResponse {
    pub owner: AuthOwnerInfo,
    pub token: String,
    pub token_id: String,
    pub token_type: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<i64>,
}

impl fmt::Debug for AuthSessionResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthSessionResponse")
            .field("owner", &self.owner)
            .field("token", &"[REDACTED]")
            .field("token_id", &self.token_id)
            .field("token_type", &self.token_type)
            .field("scopes", &self.scopes)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl Drop for AuthSessionResponse {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultParamsResponse {
    pub configured: bool,
    pub vault_kdf_salt: Option<String>,
    pub vault_key_check: Option<String>,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyRecord {
    pub credential_id: String,
    pub device_name: String,
    pub transports: Vec<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyListResponse {
    pub passkeys: Vec<PasskeyRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokePasskeyResponse {
    pub ok: bool,
    pub credential_id: String,
    pub deleted: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
    pub revoke_other_sessions: bool,
}

impl ChangePasswordRequest {
    pub fn new(
        current_password: impl Into<String>,
        new_password: impl Into<String>,
        revoke_other_sessions: bool,
    ) -> Self {
        Self {
            current_password: current_password.into(),
            new_password: new_password.into(),
            revoke_other_sessions,
        }
    }

    pub fn validate(&self) -> Result<(), LinuxCoreError> {
        let current_len = self.current_password.chars().count();
        if current_len == 0 || current_len > 1024 {
            return Err(LinuxCoreError::InvalidInput(
                "Current password must be between 1 and 1024 characters.".to_string(),
            ));
        }
        let new_len = self.new_password.chars().count();
        if !(8..=1024).contains(&new_len) {
            return Err(LinuxCoreError::InvalidInput(
                "New password must be between 8 and 1024 characters.".to_string(),
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for ChangePasswordRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangePasswordRequest")
            .field("current_password", &"[REDACTED]")
            .field("new_password", &"[REDACTED]")
            .field("revoke_other_sessions", &self.revoke_other_sessions)
            .finish()
    }
}

impl Drop for ChangePasswordRequest {
    fn drop(&mut self) {
        self.current_password.zeroize();
        self.new_password.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangePasswordResponse {
    pub ok: bool,
    pub updated_at: i64,
    pub revoked_sessions: u64,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: Option<String>,
    message: Option<String>,
    retry_after_seconds: Option<u64>,
}

pub struct AuthHttpClient {
    http: reqwest::Client,
}

pub type AuthClient = AuthHttpClient;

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
        self.send_json(Method::POST, &url, None, Some(body))
            .await
            .map_err(|e| redact_error_with_secret(e, password))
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
        self.send_json(Method::POST, &url, None, Some(body))
            .await
            .map_err(|e| {
                let err = redact_error_with_secret(e, password);
                redact_error_with_opt_secret(err, bootstrap_secret)
            })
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
            .map_err(|e| {
                LinuxCoreError::Auth(redact_secret(&e.without_url().to_string(), token))
            })?;
        if !resp.status().is_success() {
            return Err(LinuxCoreError::Auth(format!(
                "logout failed with status {}",
                resp.status()
            )));
        }
        Ok(())
    }

    pub async fn list_tokens(
        &self,
        endpoint: &str,
        token: &str,
    ) -> Result<Vec<AuthTokenRecord>, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Err(LinuxCoreError::Auth(
                "Bearer token is required to list API tokens.".to_string(),
            ));
        }
        let url = format!("{base}/v1/auth/tokens");
        let resp: AuthTokenListResponse =
            self.send_json(Method::GET, &url, Some(token), None).await?;
        Ok(resp.tokens)
    }

    pub async fn create_token(
        &self,
        endpoint: &str,
        token: &str,
        request: &CreateAuthTokenRequest,
    ) -> Result<CreatedAuthTokenResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Err(LinuxCoreError::Auth(
                "Bearer token is required to create API tokens.".to_string(),
            ));
        }
        let payload = request.normalized()?;
        let body = serde_json::to_value(&payload)?;
        let url = format!("{base}/v1/auth/tokens");
        self.send_json(Method::POST, &url, Some(token), Some(body))
            .await
    }

    pub async fn revoke_token(
        &self,
        endpoint: &str,
        token: &str,
        token_id: &str,
    ) -> Result<RevokeAuthTokenResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed_token = token.trim();
        if trimmed_token.is_empty() {
            return Err(LinuxCoreError::Auth(
                "Bearer token is required to revoke API tokens.".to_string(),
            ));
        }
        let trimmed_id = token_id.trim();
        if trimmed_id.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "Token ID must not be empty.".to_string(),
            ));
        }
        let id = encode_path_segment(trimmed_id);
        let url = format!("{base}/v1/auth/tokens/{id}");
        self.send_json(Method::DELETE, &url, Some(token), None)
            .await
    }

    pub async fn execute_load_tokens(
        &self,
        ticket: &TokenLoadTicket,
    ) -> Result<Vec<AuthTokenRecord>, LinuxCoreError> {
        self.list_tokens(&ticket.endpoint, &ticket.token).await
    }

    pub async fn execute_create_token(
        &self,
        ticket: &TokenCreateTicket,
    ) -> Result<CreatedAuthTokenResponse, LinuxCoreError> {
        self.create_token(&ticket.endpoint, &ticket.token, &ticket.request)
            .await
    }

    pub async fn execute_revoke_token(
        &self,
        ticket: &TokenRevokeTicket,
    ) -> Result<RevokeAuthTokenResponse, LinuxCoreError> {
        self.revoke_token(&ticket.endpoint, &ticket.token, &ticket.token_id)
            .await
    }

    pub async fn list_passkeys(
        &self,
        endpoint: &str,
        token: &str,
    ) -> Result<Vec<PasskeyRecord>, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Err(LinuxCoreError::Auth(
                "Bearer token is required to list passkeys.".to_string(),
            ));
        }
        let url = format!("{base}/v1/auth/passkeys");
        let resp: PasskeyListResponse =
            self.send_json(Method::GET, &url, Some(token), None).await?;
        Ok(resp.passkeys)
    }

    pub async fn revoke_passkey(
        &self,
        endpoint: &str,
        token: &str,
        credential_id: &str,
    ) -> Result<RevokePasskeyResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed_token = token.trim();
        if trimmed_token.is_empty() {
            return Err(LinuxCoreError::Auth(
                "Bearer token is required to revoke passkeys.".to_string(),
            ));
        }
        let trimmed_id = credential_id.trim();
        if trimmed_id.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "Passkey credential ID must not be empty.".to_string(),
            ));
        }
        let id = encode_path_segment(trimmed_id);
        let url = format!("{base}/v1/auth/passkeys/{id}");
        self.send_json(Method::DELETE, &url, Some(token), None)
            .await
    }

    pub async fn change_password(
        &self,
        endpoint: &str,
        token: &str,
        request: &ChangePasswordRequest,
    ) -> Result<ChangePasswordResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed_token = token.trim();
        if trimmed_token.is_empty() {
            return Err(LinuxCoreError::Auth(
                "Bearer token is required to rotate owner password.".to_string(),
            ));
        }
        request.validate()?;
        let body = serde_json::to_value(request)?;
        let url = format!("{base}/v1/auth/password");
        self.send_json(Method::PUT, &url, Some(token), Some(body))
            .await
            .map_err(|e| {
                let err = redact_error_with_secret(e, &request.current_password);
                redact_error_with_secret(err, &request.new_password)
            })
    }

    pub async fn execute_load_passkeys(
        &self,
        ticket: &PasskeyLoadTicket,
    ) -> Result<Vec<PasskeyRecord>, LinuxCoreError> {
        self.list_passkeys(&ticket.endpoint, &ticket.token).await
    }

    pub async fn execute_revoke_passkey(
        &self,
        ticket: &PasskeyRevokeTicket,
    ) -> Result<RevokePasskeyResponse, LinuxCoreError> {
        self.revoke_passkey(&ticket.endpoint, &ticket.token, &ticket.credential_id)
            .await
    }

    pub async fn execute_change_password(
        &self,
        ticket: &PasswordChangeTicket,
    ) -> Result<ChangePasswordResponse, LinuxCoreError> {
        self.change_password(&ticket.endpoint, &ticket.token, &ticket.request)
            .await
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
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                req = req.bearer_auth(trimmed);
            }
        }
        if let Some(json_body) = body {
            req = req.json(&json_body);
        }
        let resp = req.send().await.map_err(|e| {
            LinuxCoreError::Auth(redact_opt_secret(&e.without_url().to_string(), token))
        })?;
        let status = resp.status();
        let retry_after_header = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok());
        let text = resp.text().await.map_err(|e| {
            LinuxCoreError::Auth(redact_opt_secret(&e.without_url().to_string(), token))
        })?;
        if !status.is_success() {
            let parsed = serde_json::from_str::<ErrorBody>(&text).ok();
            let retry_after = parsed
                .as_ref()
                .and_then(|b| b.retry_after_seconds)
                .or(retry_after_header);
            let base_msg = parsed
                .and_then(|b| {
                    b.message
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| b.error.filter(|s| !s.trim().is_empty()))
                })
                .unwrap_or_else(|| {
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        format!("HTTP {}", status.as_u16())
                    } else {
                        format!("HTTP {status}: {trimmed}")
                    }
                });
            let msg = match (status.as_u16(), retry_after) {
                (429, Some(secs)) => format!("{base_msg} (retry after {secs}s)"),
                _ => base_msg,
            };
            return Err(LinuxCoreError::Http {
                status: status.as_u16(),
                message: redact_opt_secret(&msg, token),
            });
        }
        serde_json::from_str(&text)
            .map_err(|e| LinuxCoreError::Auth(redact_opt_secret(&e.to_string(), token)))
    }
}
