use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::Method;
use serde::{Deserialize, Serialize};
use typica_crypto::VaultMasterKey;
use typica_model::SyncEntityType;
use typica_storage::Storage;
use typica_sync::{
    PushOutcomeKind, SyncClientConfig, SyncEngine, SyncEngineConfig, SyncError, SyncHttpClient,
};
use url::Url;
use zeroize::Zeroize;

use crate::auth::EndpointValidator;
use crate::error::LinuxCoreError;

const MAX_SHARE_EXPIRY_SECONDS: u64 = 315_360_000;

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn redact_token(raw: &str, token: &str) -> String {
    let trimmed = token.trim();
    let mut out = if !token.is_empty() {
        raw.replace(token, "[REDACTED]")
    } else {
        raw.to_string()
    };
    if !trimmed.is_empty() && trimmed != token {
        out = out.replace(trimmed, "[REDACTED]");
    }
    out
}

pub fn is_valid_share_slug(slug: &str) -> bool {
    let len = slug.len();
    (4..=64).contains(&len)
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn resolve_share_url(
    endpoint: &str,
    share_url: &str,
    slug: &str,
) -> Result<String, LinuxCoreError> {
    let normalized_endpoint = EndpointValidator::normalize(endpoint)?;
    let trimmed_share_url = share_url.trim();
    if trimmed_share_url.len() >= 7
        && (trimmed_share_url[..7].eq_ignore_ascii_case("http://")
            || (trimmed_share_url.len() >= 8
                && trimmed_share_url[..8].eq_ignore_ascii_case("https://")))
    {
        return EndpointValidator::normalize(trimmed_share_url);
    }

    let mut base = Url::parse(&normalized_endpoint)
        .map_err(|e| LinuxCoreError::InvalidInput(e.to_string()))?;

    if !trimmed_share_url.is_empty() {
        let rel = if trimmed_share_url.starts_with('/') {
            trimmed_share_url.to_string()
        } else {
            format!("/{trimmed_share_url}")
        };
        let joined = base
            .join(&rel)
            .map_err(|e| LinuxCoreError::InvalidInput(e.to_string()))?;
        return Ok(joined.to_string().trim_end_matches('/').to_string());
    }

    let trimmed_slug = slug.trim();
    if trimmed_slug.is_empty() {
        return Err(LinuxCoreError::InvalidInput(
            "share slug must not be empty".to_string(),
        ));
    }
    base.set_path("");
    base.set_query(None);
    base.set_fragment(None);
    {
        let mut segments = base
            .path_segments_mut()
            .map_err(|_| LinuxCoreError::InvalidInput("invalid share endpoint URL".to_string()))?;
        segments.clear();
        segments.push("s");
        segments.push(trimmed_slug);
    }
    Ok(base.to_string())
}

pub fn current_share_epoch_ms() -> i64 {
    current_epoch_ms()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareExpiryPreset {
    #[default]
    Never,
    OneHour,
    TwentyFourHours,
    SevenDays,
    ThirtyDays,
}

impl ShareExpiryPreset {
    pub fn all() -> &'static [Self] {
        &[
            Self::Never,
            Self::OneHour,
            Self::TwentyFourHours,
            Self::SevenDays,
            Self::ThirtyDays,
        ]
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::OneHour => "1 Hour",
            Self::TwentyFourHours => "24 Hours",
            Self::SevenDays => "7 Days",
            Self::ThirtyDays => "30 Days",
        }
    }

    pub fn seconds(self) -> Option<u64> {
        match self {
            Self::Never => None,
            Self::OneHour => Some(3_600),
            Self::TwentyFourHours => Some(86_400),
            Self::SevenDays => Some(604_800),
            Self::ThirtyDays => Some(2_592_000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicShareRecord {
    pub slug: String,
    pub item_id: String,
    pub has_password: bool,
    pub expires_at: Option<i64>,
    pub allow_download: bool,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
    pub share_url: String,
}

impl PublicShareRecord {
    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }

    pub fn is_expired_at(&self, now_ms: i64) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now_ms)
    }

    pub fn is_active_at(&self, now_ms: i64) -> bool {
        !self.is_revoked() && !self.is_expired_at(now_ms)
    }

    pub fn status_label(&self, now_ms: i64) -> &'static str {
        if self.is_revoked() {
            "Revoked"
        } else if self.is_expired_at(now_ms) {
            "Expired"
        } else {
            "Active"
        }
    }

    pub fn resolved_url(&self, endpoint: &str) -> Result<String, LinuxCoreError> {
        resolve_share_url(endpoint, &self.share_url, &self.slug)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePublicShareRequest {
    pub item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    pub allow_download: bool,
}

impl CreatePublicShareRequest {
    pub fn new(item_id: impl Into<String>) -> Self {
        Self {
            item_id: item_id.into(),
            slug: None,
            password: None,
            expires_in_seconds: None,
            expires_at: None,
            allow_download: true,
        }
    }

    pub fn normalized(&self) -> Result<Self, LinuxCoreError> {
        let item_id = self.item_id.trim().to_string();
        if item_id.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "Select an item before creating a share link.".to_string(),
            ));
        }

        let slug = self
            .slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(ref s) = slug
            && !is_valid_share_slug(s)
        {
            return Err(LinuxCoreError::InvalidInput(
                "Custom slug must be 4-64 characters using letters, numbers, '-' or '_'."
                    .to_string(),
            ));
        }

        if self.expires_in_seconds.is_some() && self.expires_at.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "Provide either a relative expiry duration or an explicit expiry timestamp."
                    .to_string(),
            ));
        }
        if let Some(seconds) = self.expires_in_seconds
            && !(1..=MAX_SHARE_EXPIRY_SECONDS).contains(&seconds)
        {
            return Err(LinuxCoreError::InvalidInput(
                "Expiry duration must be between 1 second and 10 years.".to_string(),
            ));
        }

        let password = self.password.as_ref().filter(|p| !p.is_empty()).cloned();

        Ok(Self {
            item_id,
            slug,
            password,
            expires_in_seconds: self.expires_in_seconds,
            expires_at: self.expires_at,
            allow_download: self.allow_download,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicShareListResponse {
    pub shares: Vec<PublicShareRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokePublicShareResponse {
    pub ok: bool,
    pub slug: String,
    pub revoked_at: i64,
}

#[derive(Debug, Deserialize)]
struct ShareErrorBody {
    error: Option<String>,
    message: Option<String>,
}

pub struct ShareLoadTicket {
    pub item_id: String,
    pub epoch: u64,
    pub generation: u64,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for ShareLoadTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareLoadTicket")
            .field("item_id", &self.item_id)
            .field("epoch", &self.epoch)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for ShareLoadTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub(crate) struct ShareSyncContext {
    pub(crate) storage: Arc<Storage>,
    pub(crate) blobs_dir: Option<PathBuf>,
    pub(crate) blob_max_bytes: u64,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) vault_vmk: Arc<Mutex<Option<VaultMasterKey>>>,
}

pub struct ShareCreateTicket {
    pub item_id: String,
    pub epoch: u64,
    pub generation: u64,
    pub request: CreatePublicShareRequest,
    pub(crate) endpoint: String,
    pub(crate) token: String,
    pub(crate) sync_context: Option<ShareSyncContext>,
}

impl fmt::Debug for ShareCreateTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareCreateTicket")
            .field("item_id", &self.item_id)
            .field("epoch", &self.epoch)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for ShareCreateTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct ShareRevokeTicket {
    pub item_id: Option<String>,
    pub epoch: u64,
    pub slug: String,
    pub generation: u64,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for ShareRevokeTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShareRevokeTicket")
            .field("item_id", &self.item_id)
            .field("epoch", &self.epoch)
            .field("slug", &self.slug)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for ShareRevokeTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct ShareHttpClient {
    http: reqwest::Client,
}

impl Default for ShareHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ShareHttpClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    pub async fn list_shares(
        &self,
        endpoint: &str,
        token: &str,
        item_id: Option<&str>,
    ) -> Result<Vec<PublicShareRecord>, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let mut url = Url::parse(&format!("{base}/v1/shares"))
            .map_err(|e| LinuxCoreError::InvalidInput(e.to_string()))?;
        if let Some(id) = item_id.map(str::trim).filter(|s| !s.is_empty()) {
            url.query_pairs_mut().append_pair("item_id", id);
        }
        let resp: PublicShareListResponse = self
            .send_json::<(), PublicShareListResponse>(Method::GET, url.as_str(), token, None)
            .await?;
        Ok(resp.shares)
    }

    pub async fn create_share(
        &self,
        endpoint: &str,
        token: &str,
        request: &CreatePublicShareRequest,
    ) -> Result<PublicShareRecord, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let payload = request.normalized()?;
        let url = format!("{base}/v1/shares");
        self.send_json(Method::POST, &url, token, Some(&payload))
            .await
    }

    pub async fn revoke_share(
        &self,
        endpoint: &str,
        token: &str,
        slug: &str,
    ) -> Result<RevokePublicShareResponse, LinuxCoreError> {
        let base = EndpointValidator::normalize(endpoint)?;
        let trimmed = slug.trim();
        if trimmed.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "Share slug must not be empty.".to_string(),
            ));
        }
        let mut url = Url::parse(&format!("{base}/v1/shares"))
            .map_err(|e| LinuxCoreError::InvalidInput(e.to_string()))?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| LinuxCoreError::InvalidInput("invalid endpoint URL".to_string()))?;
            segments.push(trimmed);
        }
        self.send_json::<(), RevokePublicShareResponse>(Method::DELETE, url.as_str(), token, None)
            .await
    }

    pub async fn execute_load(
        &self,
        ticket: &ShareLoadTicket,
    ) -> Result<Vec<PublicShareRecord>, LinuxCoreError> {
        self.list_shares(&ticket.endpoint, &ticket.token, Some(&ticket.item_id))
            .await
    }

    pub async fn execute_create(
        &self,
        ticket: &ShareCreateTicket,
    ) -> Result<PublicShareRecord, LinuxCoreError> {
        self.sync_pending_item_mutations(ticket).await?;
        self.create_share(&ticket.endpoint, &ticket.token, &ticket.request)
            .await
    }

    async fn sync_pending_item_mutations(
        &self,
        ticket: &ShareCreateTicket,
    ) -> Result<(), LinuxCoreError> {
        let Some(ref ctx) = ticket.sync_context else {
            return Ok(());
        };
        let _sync_guard = ctx.sync_lock.lock().await;
        let storage = &ctx.storage;
        let pending = storage.peek_outbox(10_000, i64::MAX)?;
        let has_relevant_pending = pending.iter().any(|entry| {
            entry.entity_type == SyncEntityType::Item
                && entry.entity_id.as_deref() == Some(ticket.item_id.as_str())
        });
        if !has_relevant_pending {
            return Ok(());
        }

        let sync_cfg =
            SyncClientConfig::new(ticket.endpoint.clone()).with_bearer_token(ticket.token.clone());
        let sync_client = SyncHttpClient::new(sync_cfg)?;
        let engine_cfg = SyncEngineConfig {
            blobs_dir: ctx.blobs_dir.clone(),
            blob_max_bytes: ctx.blob_max_bytes,
            ..SyncEngineConfig::default()
        };
        let engine = SyncEngine::new(sync_client, storage.clone(), engine_cfg)?;
        let vmk = ctx.vault_vmk.lock().expect("vmk lock").clone();
        engine.set_vault_master_key(vmk);
        let report = engine.push_now().await.map_err(|err| match err {
            SyncError::Unauthorized { status, message }
            | SyncError::HttpStatus {
                status, message, ..
            } => LinuxCoreError::Http {
                status,
                message: redact_token(&message, &ticket.token),
            },
            other => LinuxCoreError::Network(redact_token(&other.to_string(), &ticket.token)),
        })?;

        for outcome in &report.outcomes {
            if outcome.entity_type == SyncEntityType::Item
                && outcome.entity_id.as_deref() == Some(ticket.item_id.as_str())
            {
                match &outcome.kind {
                    PushOutcomeKind::Applied { .. } => {}
                    PushOutcomeKind::Conflict { reason, .. } => {
                        return Err(LinuxCoreError::Conflict(redact_token(
                            reason,
                            &ticket.token,
                        )));
                    }
                    PushOutcomeKind::Retried { error, .. } | PushOutcomeKind::Failed { error } => {
                        return Err(LinuxCoreError::Network(redact_token(
                            &format!(
                                "failed to synchronize item {} before sharing: {error}",
                                ticket.item_id
                            ),
                            &ticket.token,
                        )));
                    }
                }
            }
        }

        let remaining = storage.peek_outbox(10_000, i64::MAX)?;
        if let Some(leftover) = remaining.into_iter().find(|entry| {
            entry.entity_type == SyncEntityType::Item
                && entry.entity_id.as_deref() == Some(ticket.item_id.as_str())
        }) {
            let detail = leftover
                .last_error
                .unwrap_or_else(|| "pending mutation could not be pushed yet".to_string());
            return Err(LinuxCoreError::Network(redact_token(
                &format!(
                    "failed to synchronize item {} before sharing: {detail}",
                    ticket.item_id
                ),
                &ticket.token,
            )));
        }

        Ok(())
    }

    pub async fn execute_revoke(
        &self,
        ticket: &ShareRevokeTicket,
    ) -> Result<RevokePublicShareResponse, LinuxCoreError> {
        self.revoke_share(&ticket.endpoint, &ticket.token, &ticket.slug)
            .await
    }

    async fn send_json<B: Serialize + ?Sized, T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        url: &str,
        token: &str,
        body: Option<&B>,
    ) -> Result<T, LinuxCoreError> {
        let mut req = self
            .http
            .request(method, url)
            .header("Accept", "application/json");
        let trimmed_token = token.trim();
        if !trimmed_token.is_empty() {
            req = req.bearer_auth(trimmed_token);
        }
        if let Some(payload) = body {
            req = req.json(payload);
        }
        let resp = req.send().await.map_err(|e| {
            LinuxCoreError::Network(redact_token(&e.without_url().to_string(), token))
        })?;
        let status = resp.status();
        let text = resp.text().await.map_err(|e| {
            LinuxCoreError::Network(redact_token(&e.without_url().to_string(), token))
        })?;
        if !status.is_success() {
            let parsed_msg = serde_json::from_str::<ShareErrorBody>(&text)
                .ok()
                .and_then(|b| {
                    b.message
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| b.error.filter(|s| !s.trim().is_empty()))
                });
            let fallback = {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    format!("HTTP {}", status.as_u16())
                } else {
                    trimmed.to_string()
                }
            };
            let message = redact_token(&parsed_msg.unwrap_or(fallback), token);
            return Err(LinuxCoreError::Http {
                status: status.as_u16(),
                message,
            });
        }
        serde_json::from_str(&text)
            .map_err(|e| LinuxCoreError::Network(redact_token(&e.to_string(), token)))
    }
}

pub async fn list_shares(
    endpoint: &str,
    token: &str,
    item_id: Option<&str>,
) -> Result<Vec<PublicShareRecord>, LinuxCoreError> {
    ShareHttpClient::new()
        .list_shares(endpoint, token, item_id)
        .await
}

pub async fn create_share(
    endpoint: &str,
    token: &str,
    request: &CreatePublicShareRequest,
) -> Result<PublicShareRecord, LinuxCoreError> {
    ShareHttpClient::new()
        .create_share(endpoint, token, request)
        .await
}

pub async fn revoke_share(
    endpoint: &str,
    token: &str,
    slug: &str,
) -> Result<RevokePublicShareResponse, LinuxCoreError> {
    ShareHttpClient::new()
        .revoke_share(endpoint, token, slug)
        .await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicShareState {
    pub active_item_id: Option<String>,
    pub is_vault_blocked: bool,
    pub active_shares: Vec<PublicShareRecord>,
    pub all_shares: Vec<PublicShareRecord>,
    pub is_loading: bool,
    pub is_submitting: bool,
    pub revoking_slugs: BTreeSet<String>,
    pub custom_slug: String,
    pub password: String,
    pub expiry_preset: ShareExpiryPreset,
    pub allow_download: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    pub last_copied_share_url: Option<String>,
    active_endpoint: Option<String>,
    item_epoch: u64,
    load_generation: u64,
    submit_generation: u64,
    revoke_generations_by_slug: HashMap<String, u64>,
}

impl Default for PublicShareState {
    fn default() -> Self {
        Self {
            active_item_id: None,
            is_vault_blocked: false,
            active_shares: Vec::new(),
            all_shares: Vec::new(),
            is_loading: false,
            is_submitting: false,
            revoking_slugs: BTreeSet::new(),
            custom_slug: String::new(),
            password: String::new(),
            expiry_preset: ShareExpiryPreset::Never,
            allow_download: true,
            status_message: None,
            error_message: None,
            last_copied_share_url: None,
            active_endpoint: None,
            item_epoch: 0,
            load_generation: 0,
            submit_generation: 0,
            revoke_generations_by_slug: HashMap::new(),
        }
    }
}

impl PublicShareState {
    pub fn is_revoking_slug(&self) -> Option<&str> {
        self.revoking_slugs.iter().next().map(String::as_str)
    }

    pub(crate) fn active_endpoint(&self) -> Option<&str> {
        self.active_endpoint.as_deref()
    }

    pub fn reset_for_item_change(&mut self) {
        self.item_epoch = self.item_epoch.wrapping_add(1);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.submit_generation = self.submit_generation.wrapping_add(1);
        self.revoke_generations_by_slug.clear();
        self.active_item_id = None;
        self.active_endpoint = None;
        self.is_vault_blocked = false;
        self.active_shares.clear();
        self.all_shares.clear();
        self.is_loading = false;
        self.is_submitting = false;
        self.revoking_slugs.clear();
        self.status_message = None;
        self.error_message = None;
        self.last_copied_share_url = None;
        self.custom_slug.clear();
        self.password.clear();
        self.expiry_preset = ShareExpiryPreset::Never;
        self.allow_download = true;
    }

    pub fn prepare_active_item_context(&mut self, item_id: &str, preserve_draft_inputs: bool) {
        if self.active_item_id.as_deref() != Some(item_id) {
            if self.active_item_id.is_some() {
                self.item_epoch = self.item_epoch.wrapping_add(1);
                self.load_generation = self.load_generation.wrapping_add(1);
                self.submit_generation = self.submit_generation.wrapping_add(1);
                self.revoke_generations_by_slug.clear();
                self.active_endpoint = None;
                self.is_vault_blocked = false;
                self.active_shares.clear();
                self.all_shares.clear();
                self.is_loading = false;
                self.is_submitting = false;
                self.revoking_slugs.clear();
                self.status_message = None;
                self.error_message = None;
                self.last_copied_share_url = None;
                if !preserve_draft_inputs {
                    self.custom_slug.clear();
                    self.password.clear();
                    self.expiry_preset = ShareExpiryPreset::Never;
                    self.allow_download = true;
                }
            }
            self.active_item_id = Some(item_id.to_string());
        }
    }

    pub fn invalidate_load(&mut self) {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = false;
    }

    fn reset_if_endpoint_changed(&mut self, endpoint: &str, preserve_draft_inputs: bool) {
        let changed = self
            .active_endpoint
            .as_deref()
            .and_then(|ep| EndpointValidator::normalize(ep).ok())
            .is_some_and(|ep| ep != endpoint);
        if changed {
            let saved_slug = self.custom_slug.clone();
            let saved_pw = self.password.clone();
            let saved_expiry = self.expiry_preset;
            let saved_allow_download = self.allow_download;
            self.reset_for_item_change();
            if preserve_draft_inputs {
                self.custom_slug = saved_slug;
                self.password = saved_pw;
                self.expiry_preset = saved_expiry;
                self.allow_download = saved_allow_download;
            }
        }
    }

    pub(crate) fn invalidate_stale_load(&mut self, ticket: &ShareLoadTicket) {
        if self.active_item_id.as_deref() == Some(ticket.item_id.as_str())
            && self.item_epoch == ticket.epoch
            && self.load_generation == ticket.generation
        {
            self.invalidate_load();
        }
    }

    pub(crate) fn invalidate_stale_create(&mut self, ticket: &ShareCreateTicket) {
        if self.active_item_id.as_deref() == Some(ticket.item_id.as_str())
            && self.item_epoch == ticket.epoch
            && self.submit_generation == ticket.generation
        {
            self.submit_generation = self.submit_generation.wrapping_add(1);
            self.is_submitting = false;
        }
    }

    pub(crate) fn invalidate_stale_revoke(&mut self, ticket: &ShareRevokeTicket) {
        if self.item_epoch == ticket.epoch
            && self.revoke_generations_by_slug.get(&ticket.slug) == Some(&ticket.generation)
        {
            self.revoking_slugs.remove(&ticket.slug);
            self.revoke_generations_by_slug
                .insert(ticket.slug.clone(), ticket.generation.wrapping_add(1));
        }
    }

    pub fn build_request_from_inputs(&self, item_id: &str) -> CreatePublicShareRequest {
        let trimmed_slug = self.custom_slug.trim();
        CreatePublicShareRequest {
            item_id: item_id.trim().to_string(),
            slug: (!trimmed_slug.is_empty()).then(|| trimmed_slug.to_string()),
            password: (!self.password.is_empty()).then(|| self.password.clone()),
            expires_in_seconds: self.expiry_preset.seconds(),
            expires_at: None,
            allow_download: self.allow_download,
        }
    }

    pub(crate) fn block_vault_item(&mut self, item_id: &str) {
        self.prepare_active_item_context(item_id, false);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_vault_blocked = true;
        self.active_shares.clear();
        self.all_shares.clear();
        self.is_loading = false;
        self.is_submitting = false;
        self.error_message = Some(LinuxCoreError::VaultItemNotShareable.to_string());
    }

    pub(crate) fn begin_load(
        &mut self,
        item_id: &str,
        endpoint: String,
        token: String,
    ) -> ShareLoadTicket {
        self.reset_if_endpoint_changed(&endpoint, false);
        self.prepare_active_item_context(item_id, false);
        self.is_vault_blocked = false;
        self.error_message = None;
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = true;
        ShareLoadTicket {
            item_id: item_id.to_string(),
            epoch: self.item_epoch,
            generation: self.load_generation,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_load(
        &mut self,
        ticket: ShareLoadTicket,
        result: Result<Vec<PublicShareRecord>, LinuxCoreError>,
    ) -> bool {
        if self.active_item_id.as_deref() != Some(ticket.item_id.as_str())
            || self.item_epoch != ticket.epoch
            || self.load_generation != ticket.generation
        {
            return false;
        }
        self.is_loading = false;
        match result {
            Ok(shares) => {
                let now = current_epoch_ms();
                self.all_shares = shares.clone();
                self.active_shares = shares.into_iter().filter(|s| s.is_active_at(now)).collect();
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.error_message = None;
                true
            }
            Err(err) => {
                self.error_message = Some(err.to_string());
                true
            }
        }
    }

    pub(crate) fn begin_create(
        &mut self,
        item_id: &str,
        request: CreatePublicShareRequest,
        endpoint: String,
        token: String,
        sync_context: Option<ShareSyncContext>,
    ) -> ShareCreateTicket {
        self.reset_if_endpoint_changed(&endpoint, true);
        self.prepare_active_item_context(item_id, true);
        self.is_vault_blocked = false;
        self.status_message = None;
        self.error_message = None;
        self.submit_generation = self.submit_generation.wrapping_add(1);
        self.is_submitting = true;
        ShareCreateTicket {
            item_id: item_id.to_string(),
            epoch: self.item_epoch,
            generation: self.submit_generation,
            request,
            endpoint,
            token,
            sync_context,
        }
    }

    pub(crate) fn finish_create(
        &mut self,
        ticket: ShareCreateTicket,
        result: Result<PublicShareRecord, LinuxCoreError>,
    ) -> Option<PublicShareRecord> {
        if self.active_item_id.as_deref() != Some(ticket.item_id.as_str())
            || self.item_epoch != ticket.epoch
            || self.submit_generation != ticket.generation
        {
            return None;
        }
        self.is_submitting = false;
        match result {
            Ok(created) => {
                self.invalidate_load();
                self.active_shares.retain(|s| s.slug != created.slug);
                self.active_shares.insert(0, created.clone());
                self.all_shares.retain(|s| s.slug != created.slug);
                self.all_shares.insert(0, created.clone());
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.custom_slug.clear();
                self.password.clear();
                let resolved = created
                    .resolved_url(&ticket.endpoint)
                    .unwrap_or_else(|_| created.share_url.clone());
                self.status_message = Some(format!("Share link created: {resolved}"));
                self.error_message = None;
                Some(created)
            }
            Err(err) => {
                self.error_message = Some(err.to_string());
                None
            }
        }
    }

    pub(crate) fn begin_revoke(
        &mut self,
        slug: &str,
        endpoint: String,
        token: String,
    ) -> ShareRevokeTicket {
        self.status_message = None;
        self.error_message = None;
        let next_gen = self
            .revoke_generations_by_slug
            .get(slug)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.revoke_generations_by_slug
            .insert(slug.to_string(), next_gen);
        self.revoking_slugs.insert(slug.to_string());
        ShareRevokeTicket {
            item_id: self.active_item_id.clone(),
            epoch: self.item_epoch,
            slug: slug.to_string(),
            generation: next_gen,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_revoke(
        &mut self,
        ticket: ShareRevokeTicket,
        result: Result<RevokePublicShareResponse, LinuxCoreError>,
    ) -> bool {
        let is_latest_for_slug = self.item_epoch == ticket.epoch
            && self.revoke_generations_by_slug.get(&ticket.slug) == Some(&ticket.generation);
        if is_latest_for_slug {
            self.revoking_slugs.remove(&ticket.slug);
        }
        if self.active_item_id != ticket.item_id || !is_latest_for_slug {
            return false;
        }
        match result {
            Ok(revoked) => {
                self.invalidate_load();
                self.active_shares.retain(|s| s.slug != ticket.slug);
                for share in &mut self.all_shares {
                    if share.slug == ticket.slug {
                        share.revoked_at = Some(revoked.revoked_at);
                    }
                }
                self.status_message = Some(format!("Revoked share link {}.", ticket.slug));
                self.error_message = None;
                true
            }
            Err(err) => {
                self.error_message = Some(err.to_string());
                false
            }
        }
    }

    pub(crate) fn record_copied(&mut self, url: &str) {
        self.last_copied_share_url = Some(url.to_string());
        self.status_message = Some(format!("Copied share link: {url}"));
        self.error_message = None;
    }
}
