use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::auth::{
    ChangePasswordRequest, ChangePasswordResponse, EndpointValidator, PasskeyRecord,
    RevokePasskeyResponse, redact_secret,
};
use crate::error::LinuxCoreError;

const MAX_TOKEN_NAME_CHARS: usize = 128;
const MAX_TOKEN_EXPIRY_SECONDS: u64 = 315_360_000;

pub fn current_token_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn parse_folder_scope_csv(raw: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for part in raw.split([',', '\n']) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthTokenType {
    #[default]
    Pat,
    Mcp,
    Session,
}

impl AuthTokenType {
    pub fn creatable() -> &'static [Self] {
        &[Self::Pat, Self::Mcp]
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::Pat => "PAT",
            Self::Mcp => "MCP",
            Self::Session => "Session",
        }
    }

    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Pat => "pat",
            Self::Mcp => "mcp",
            Self::Session => "session",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AuthTokenScope {
    #[serde(rename = "items:read")]
    ItemsRead,
    #[serde(rename = "items:write")]
    ItemsWrite,
    #[serde(rename = "search")]
    Search,
    #[serde(rename = "ai:read")]
    AiRead,
    #[serde(rename = "owner")]
    Owner,
}

impl AuthTokenScope {
    pub fn all() -> &'static [Self] {
        &[
            Self::ItemsRead,
            Self::ItemsWrite,
            Self::Search,
            Self::AiRead,
            Self::Owner,
        ]
    }

    pub fn default_scoped() -> BTreeSet<Self> {
        BTreeSet::from([Self::ItemsRead, Self::ItemsWrite, Self::Search])
    }

    pub fn wire_value(self) -> &'static str {
        match self {
            Self::ItemsRead => "items:read",
            Self::ItemsWrite => "items:write",
            Self::Search => "search",
            Self::AiRead => "ai:read",
            Self::Owner => "owner",
        }
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::ItemsRead => "items:read — Read items & metadata",
            Self::ItemsWrite => "items:write — Create, edit & delete items",
            Self::Search => "search — Hybrid & full-text search",
            Self::AiRead => "ai:read — Read AI summaries & transcripts",
            Self::Owner => "owner — Full owner administration",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenExpiryPreset {
    #[default]
    Never,
    OneDay,
    SevenDays,
    ThirtyDays,
    NinetyDays,
    OneYear,
}

impl TokenExpiryPreset {
    pub fn all() -> &'static [Self] {
        &[
            Self::Never,
            Self::OneDay,
            Self::SevenDays,
            Self::ThirtyDays,
            Self::NinetyDays,
            Self::OneYear,
        ]
    }

    pub fn display_title(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::OneDay => "24 Hours",
            Self::SevenDays => "7 Days",
            Self::ThirtyDays => "30 Days",
            Self::NinetyDays => "90 Days",
            Self::OneYear => "1 Year",
        }
    }

    pub fn seconds(self) -> Option<u64> {
        match self {
            Self::Never => None,
            Self::OneDay => Some(86_400),
            Self::SevenDays => Some(604_800),
            Self::ThirtyDays => Some(2_592_000),
            Self::NinetyDays => Some(7_776_000),
            Self::OneYear => Some(31_536_000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenRecord {
    pub id: String,
    pub name: String,
    pub token_type: String,
    pub scopes: Vec<String>,
    pub folder_scope: Option<Vec<String>>,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub created_at: i64,
}

impl AuthTokenRecord {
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
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedAuthTokenResponse {
    pub id: String,
    pub name: String,
    pub token: String,
    pub token_type: String,
    pub scopes: Vec<String>,
    pub folder_scope: Option<Vec<String>>,
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

impl CreatedAuthTokenResponse {
    pub fn to_record(&self) -> AuthTokenRecord {
        AuthTokenRecord {
            id: self.id.clone(),
            name: self.name.clone(),
            token_type: self.token_type.clone(),
            scopes: self.scopes.clone(),
            folder_scope: self.folder_scope.clone(),
            expires_at: self.expires_at,
            last_used_at: None,
            revoked_at: None,
            created_at: self.created_at,
        }
    }
}

impl fmt::Debug for CreatedAuthTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedAuthTokenResponse")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("token", &"[REDACTED]")
            .field("token_type", &self.token_type)
            .field("scopes", &self.scopes)
            .field("folder_scope", &self.folder_scope)
            .field("expires_at", &self.expires_at)
            .field("created_at", &self.created_at)
            .finish()
    }
}

impl Drop for CreatedAuthTokenResponse {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthTokenListResponse {
    pub tokens: Vec<AuthTokenRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeAuthTokenResponse {
    pub ok: bool,
    pub id: String,
    pub revoked_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAuthTokenRequest {
    pub name: String,
    pub token_type: AuthTokenType,
    pub scopes: Vec<AuthTokenScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_scope: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl CreateAuthTokenRequest {
    pub fn new(
        name: impl Into<String>,
        token_type: AuthTokenType,
        scopes: Vec<AuthTokenScope>,
    ) -> Self {
        Self {
            name: name.into(),
            token_type,
            scopes,
            folder_scope: None,
            expires_in_seconds: None,
            expires_at: None,
        }
    }

    pub fn normalized(&self) -> Result<Self, LinuxCoreError> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "Token name is required.".to_string(),
            ));
        }
        if name.chars().count() > MAX_TOKEN_NAME_CHARS {
            return Err(LinuxCoreError::InvalidInput(format!(
                "Token name must be at most {MAX_TOKEN_NAME_CHARS} characters."
            )));
        }

        let mut unique_scopes = Vec::new();
        let mut seen_scopes = BTreeSet::new();
        for scope in &self.scopes {
            if seen_scopes.insert(*scope) {
                unique_scopes.push(*scope);
            }
        }
        if unique_scopes.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "Select at least one token scope.".to_string(),
            ));
        }

        let folder_scope = self.folder_scope.as_ref().and_then(|folders| {
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for folder in folders {
                let trimmed = folder.trim();
                if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                    out.push(trimmed.to_string());
                }
            }
            if out.is_empty() { None } else { Some(out) }
        });

        if unique_scopes.contains(&AuthTokenScope::Owner) && folder_scope.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "Owner scope cannot be combined with folder_scope.".to_string(),
            ));
        }
        if self.token_type == AuthTokenType::Mcp && unique_scopes.contains(&AuthTokenScope::Owner) {
            return Err(LinuxCoreError::InvalidInput(
                "MCP tokens cannot be granted the owner scope.".to_string(),
            ));
        }

        if self.expires_in_seconds.is_some() && self.expires_at.is_some() {
            return Err(LinuxCoreError::InvalidInput(
                "Provide either a relative expiry duration or an explicit expiry timestamp."
                    .to_string(),
            ));
        }
        if let Some(seconds) = self.expires_in_seconds
            && !(1..=MAX_TOKEN_EXPIRY_SECONDS).contains(&seconds)
        {
            return Err(LinuxCoreError::InvalidInput(
                "Expiry duration must be between 1 second and 10 years.".to_string(),
            ));
        }

        Ok(Self {
            name,
            token_type: self.token_type,
            scopes: unique_scopes,
            folder_scope,
            expires_in_seconds: self.expires_in_seconds,
            expires_at: self.expires_at,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct RevealedAuthToken {
    pub id: String,
    pub name: String,
    pub token_type: String,
    token: String,
}

impl RevealedAuthToken {
    pub fn from_created(created: &CreatedAuthTokenResponse) -> Self {
        Self {
            id: created.id.clone(),
            name: created.name.clone(),
            token_type: created.token_type.clone(),
            token: created.token.clone(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }
}

impl fmt::Debug for RevealedAuthToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevealedAuthToken")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("token_type", &self.token_type)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for RevealedAuthToken {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct TokenLoadTicket {
    pub epoch: u64,
    pub generation: u64,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for TokenLoadTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenLoadTicket")
            .field("epoch", &self.epoch)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for TokenLoadTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct TokenCreateTicket {
    pub epoch: u64,
    pub generation: u64,
    pub reveal_generation: u64,
    pub request: CreateAuthTokenRequest,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for TokenCreateTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenCreateTicket")
            .field("epoch", &self.epoch)
            .field("generation", &self.generation)
            .field("reveal_generation", &self.reveal_generation)
            .field("request", &self.request)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for TokenCreateTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct TokenRevokeTicket {
    pub epoch: u64,
    pub token_id: String,
    pub generation: u64,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for TokenRevokeTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenRevokeTicket")
            .field("epoch", &self.epoch)
            .field("token_id", &self.token_id)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for TokenRevokeTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct TokenManagementState {
    pub tokens: Vec<AuthTokenRecord>,
    pub active_tokens: Vec<AuthTokenRecord>,
    pub is_loading: bool,
    pub is_creating: bool,
    pub revoking_ids: BTreeSet<String>,
    pub draft_name: String,
    pub draft_token_type: AuthTokenType,
    pub draft_scopes: BTreeSet<AuthTokenScope>,
    pub draft_folder_scope_text: String,
    pub draft_expiry_preset: TokenExpiryPreset,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    last_created_token: Option<RevealedAuthToken>,
    active_endpoint: Option<String>,
    state_epoch: u64,
    load_generation: u64,
    create_generation: u64,
    reveal_generation: u64,
    revoke_generations_by_id: HashMap<String, u64>,
}

impl Default for TokenManagementState {
    fn default() -> Self {
        Self {
            tokens: Vec::new(),
            active_tokens: Vec::new(),
            is_loading: false,
            is_creating: false,
            revoking_ids: BTreeSet::new(),
            draft_name: String::new(),
            draft_token_type: AuthTokenType::Pat,
            draft_scopes: AuthTokenScope::default_scoped(),
            draft_folder_scope_text: String::new(),
            draft_expiry_preset: TokenExpiryPreset::Never,
            status_message: None,
            error_message: None,
            last_created_token: None,
            active_endpoint: None,
            state_epoch: 0,
            load_generation: 0,
            create_generation: 0,
            reveal_generation: 0,
            revoke_generations_by_id: HashMap::new(),
        }
    }
}

impl fmt::Debug for TokenManagementState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenManagementState")
            .field("tokens", &self.tokens)
            .field("active_tokens", &self.active_tokens)
            .field("is_loading", &self.is_loading)
            .field("is_creating", &self.is_creating)
            .field("revoking_ids", &self.revoking_ids)
            .field("draft_name", &self.draft_name)
            .field("draft_token_type", &self.draft_token_type)
            .field("draft_scopes", &self.draft_scopes)
            .field("draft_folder_scope_text", &self.draft_folder_scope_text)
            .field("draft_expiry_preset", &self.draft_expiry_preset)
            .field("status_message", &self.status_message)
            .field("error_message", &self.error_message)
            .field(
                "last_created_token",
                &self.last_created_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("active_endpoint", &self.active_endpoint)
            .finish()
    }
}

impl Drop for TokenManagementState {
    fn drop(&mut self) {
        self.clear_revealed_token();
    }
}

impl TokenManagementState {
    pub fn revealed_token(&self) -> Option<&RevealedAuthToken> {
        self.last_created_token.as_ref()
    }

    pub fn clear_revealed_token(&mut self) {
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        self.last_created_token = None;
    }

    pub fn take_revealed_token(&mut self) -> Option<RevealedAuthToken> {
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        self.last_created_token.take()
    }

    pub(crate) fn active_endpoint(&self) -> Option<&str> {
        self.active_endpoint.as_deref()
    }

    pub fn reset_for_endpoint_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.create_generation = self.create_generation.wrapping_add(1);
        self.revoke_generations_by_id.clear();
        self.tokens.clear();
        self.active_tokens.clear();
        self.active_endpoint = None;
        self.is_loading = false;
        self.is_creating = false;
        self.revoking_ids.clear();
        self.clear_revealed_token();
        self.status_message = None;
        self.error_message = None;
        self.draft_name.clear();
        self.draft_token_type = AuthTokenType::Pat;
        self.draft_scopes = AuthTokenScope::default_scoped();
        self.draft_folder_scope_text.clear();
        self.draft_expiry_preset = TokenExpiryPreset::Never;
    }

    pub(crate) fn reset_if_endpoint_changed(&mut self, endpoint: &str) {
        let changed = self
            .active_endpoint
            .as_deref()
            .and_then(|ep| EndpointValidator::normalize(ep).ok())
            .is_some_and(|ep| ep != endpoint);
        if changed {
            self.reset_for_endpoint_or_logout();
        }
    }

    pub fn invalidate_load(&mut self) {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = false;
    }

    pub(crate) fn invalidate_stale_load(&mut self, ticket: &TokenLoadTicket) {
        if self.state_epoch == ticket.epoch && self.load_generation == ticket.generation {
            self.invalidate_load();
        }
    }

    pub(crate) fn invalidate_stale_create(&mut self, ticket: &TokenCreateTicket) {
        if self.state_epoch == ticket.epoch && self.create_generation == ticket.generation {
            self.create_generation = self.create_generation.wrapping_add(1);
            self.is_creating = false;
        }
    }

    pub(crate) fn invalidate_stale_revoke(&mut self, ticket: &TokenRevokeTicket) {
        if self.state_epoch == ticket.epoch
            && self.revoke_generations_by_id.get(&ticket.token_id) == Some(&ticket.generation)
        {
            self.revoking_ids.remove(&ticket.token_id);
            self.revoke_generations_by_id
                .insert(ticket.token_id.clone(), ticket.generation.wrapping_add(1));
        }
    }

    pub fn build_request_from_inputs(&self) -> Result<CreateAuthTokenRequest, LinuxCoreError> {
        let scopes: Vec<AuthTokenScope> = AuthTokenScope::all()
            .iter()
            .copied()
            .filter(|s| self.draft_scopes.contains(s))
            .collect();
        let req = CreateAuthTokenRequest {
            name: self.draft_name.clone(),
            token_type: self.draft_token_type,
            scopes,
            folder_scope: parse_folder_scope_csv(&self.draft_folder_scope_text),
            expires_in_seconds: self.draft_expiry_preset.seconds(),
            expires_at: None,
        };
        req.normalized()
    }

    pub(crate) fn begin_load(&mut self, endpoint: String, token: String) -> TokenLoadTicket {
        self.reset_if_endpoint_changed(&endpoint);
        self.error_message = None;
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = true;
        TokenLoadTicket {
            epoch: self.state_epoch,
            generation: self.load_generation,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_load(
        &mut self,
        ticket: TokenLoadTicket,
        result: Result<Vec<AuthTokenRecord>, LinuxCoreError>,
    ) -> bool {
        if self.state_epoch != ticket.epoch || self.load_generation != ticket.generation {
            return false;
        }
        self.is_loading = false;
        match result {
            Ok(tokens) => {
                let now = current_token_epoch_ms();
                self.tokens = tokens.clone();
                self.active_tokens = tokens.into_iter().filter(|t| t.is_active_at(now)).collect();
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.error_message = None;
                true
            }
            Err(err) => {
                self.error_message = Some(redact_secret(&err.to_string(), &ticket.token));
                true
            }
        }
    }

    pub(crate) fn begin_create(
        &mut self,
        request: CreateAuthTokenRequest,
        endpoint: String,
        token: String,
    ) -> TokenCreateTicket {
        self.reset_if_endpoint_changed(&endpoint);
        self.clear_revealed_token();
        self.status_message = None;
        self.error_message = None;
        self.create_generation = self.create_generation.wrapping_add(1);
        self.is_creating = true;
        TokenCreateTicket {
            epoch: self.state_epoch,
            generation: self.create_generation,
            reveal_generation: self.reveal_generation,
            request,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_create(
        &mut self,
        ticket: TokenCreateTicket,
        result: Result<CreatedAuthTokenResponse, LinuxCoreError>,
    ) -> Option<CreatedAuthTokenResponse> {
        if self.state_epoch != ticket.epoch || self.create_generation != ticket.generation {
            return None;
        }
        self.is_creating = false;
        match result {
            Ok(created) => {
                self.invalidate_load();
                let record = created.to_record();
                self.tokens.retain(|t| t.id != record.id);
                self.tokens.insert(0, record.clone());
                self.active_tokens.retain(|t| t.id != record.id);
                self.active_tokens.insert(0, record);
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.draft_name.clear();
                self.draft_folder_scope_text.clear();
                self.error_message = None;
                if ticket.reveal_generation == self.reveal_generation {
                    self.last_created_token = Some(RevealedAuthToken::from_created(&created));
                    self.status_message = Some(format!(
                        "Created {} token '{}'. Copy the token now; it will not be shown again.",
                        created.token_type, created.name
                    ));
                    Some(created)
                } else {
                    self.last_created_token = None;
                    self.status_message = Some(format!(
                        "Created {} token '{}'; secret reveal was dismissed before completion.",
                        created.token_type, created.name
                    ));
                    drop(created);
                    None
                }
            }
            Err(err) => {
                self.error_message = Some(redact_secret(&err.to_string(), &ticket.token));
                None
            }
        }
    }

    pub(crate) fn begin_revoke(
        &mut self,
        token_id: &str,
        endpoint: String,
        token: String,
    ) -> TokenRevokeTicket {
        self.status_message = None;
        self.error_message = None;
        let next_gen = self
            .revoke_generations_by_id
            .get(token_id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.revoke_generations_by_id
            .insert(token_id.to_string(), next_gen);
        self.revoking_ids.insert(token_id.to_string());
        TokenRevokeTicket {
            epoch: self.state_epoch,
            token_id: token_id.to_string(),
            generation: next_gen,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_revoke(
        &mut self,
        ticket: TokenRevokeTicket,
        result: Result<RevokeAuthTokenResponse, LinuxCoreError>,
    ) -> bool {
        let is_latest = self.state_epoch == ticket.epoch
            && self.revoke_generations_by_id.get(&ticket.token_id) == Some(&ticket.generation);
        if is_latest {
            self.revoking_ids.remove(&ticket.token_id);
        } else {
            return false;
        }
        match result {
            Ok(revoked) => {
                self.invalidate_load();
                self.active_tokens.retain(|t| t.id != ticket.token_id);
                for entry in &mut self.tokens {
                    if entry.id == ticket.token_id {
                        entry.revoked_at = Some(revoked.revoked_at);
                    }
                }
                if self
                    .last_created_token
                    .as_ref()
                    .is_some_and(|r| r.id == ticket.token_id)
                {
                    self.clear_revealed_token();
                }
                self.status_message = Some(format!("Revoked token {}.", ticket.token_id));
                self.error_message = None;
                true
            }
            Err(err) => {
                self.error_message = Some(redact_secret(&err.to_string(), &ticket.token));
                false
            }
        }
    }

    pub(crate) fn record_copied(&mut self) {
        self.status_message =
            Some("Copied token to clipboard. Dismiss or close when you have saved it.".to_string());
        self.error_message = None;
    }
}

pub struct PasskeyLoadTicket {
    pub epoch: u64,
    pub generation: u64,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for PasskeyLoadTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasskeyLoadTicket")
            .field("epoch", &self.epoch)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for PasskeyLoadTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

pub struct PasskeyRevokeTicket {
    pub epoch: u64,
    pub credential_id: String,
    pub generation: u64,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for PasskeyRevokeTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasskeyRevokeTicket")
            .field("epoch", &self.epoch)
            .field("credential_id", &self.credential_id)
            .field("generation", &self.generation)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for PasskeyRevokeTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PasskeyManagementState {
    pub passkeys: Vec<PasskeyRecord>,
    pub is_loading: bool,
    pub revoking_ids: BTreeSet<String>,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    active_endpoint: Option<String>,
    state_epoch: u64,
    load_generation: u64,
    revoke_generations_by_id: HashMap<String, u64>,
}

impl PasskeyManagementState {
    pub(crate) fn active_endpoint(&self) -> Option<&str> {
        self.active_endpoint.as_deref()
    }

    pub fn reset_for_endpoint_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.revoke_generations_by_id.clear();
        self.passkeys.clear();
        self.revoking_ids.clear();
        self.active_endpoint = None;
        self.is_loading = false;
        self.status_message = None;
        self.error_message = None;
    }

    pub(crate) fn clear_messages(&mut self) {
        self.status_message = None;
        self.error_message = None;
    }

    pub(crate) fn reset_if_endpoint_changed(&mut self, endpoint: &str) {
        let changed = self
            .active_endpoint
            .as_deref()
            .and_then(|ep| EndpointValidator::normalize(ep).ok())
            .is_some_and(|ep| ep != endpoint);
        if changed {
            self.reset_for_endpoint_or_logout();
        }
    }

    pub fn invalidate_load(&mut self) {
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = false;
    }

    pub(crate) fn invalidate_stale_load(&mut self, ticket: &PasskeyLoadTicket) {
        if self.state_epoch == ticket.epoch && self.load_generation == ticket.generation {
            self.invalidate_load();
        }
    }

    pub(crate) fn invalidate_stale_revoke(&mut self, ticket: &PasskeyRevokeTicket) {
        if self.state_epoch == ticket.epoch
            && self.revoke_generations_by_id.get(&ticket.credential_id) == Some(&ticket.generation)
        {
            self.revoking_ids.remove(&ticket.credential_id);
            self.revoke_generations_by_id.insert(
                ticket.credential_id.clone(),
                ticket.generation.wrapping_add(1),
            );
        }
    }

    pub(crate) fn begin_load(&mut self, endpoint: String, token: String) -> PasskeyLoadTicket {
        self.reset_if_endpoint_changed(&endpoint);
        self.error_message = None;
        self.load_generation = self.load_generation.wrapping_add(1);
        self.is_loading = true;
        PasskeyLoadTicket {
            epoch: self.state_epoch,
            generation: self.load_generation,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_load(
        &mut self,
        ticket: PasskeyLoadTicket,
        result: Result<Vec<PasskeyRecord>, LinuxCoreError>,
    ) -> bool {
        if self.state_epoch != ticket.epoch || self.load_generation != ticket.generation {
            return false;
        }
        self.is_loading = false;
        match result {
            Ok(passkeys) => {
                self.passkeys = passkeys;
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.error_message = None;
                true
            }
            Err(err) => {
                self.error_message = Some(redact_secret(&err.to_string(), &ticket.token));
                true
            }
        }
    }

    pub(crate) fn begin_revoke(
        &mut self,
        credential_id: &str,
        endpoint: String,
        token: String,
    ) -> PasskeyRevokeTicket {
        self.status_message = None;
        self.error_message = None;
        let next_gen = self
            .revoke_generations_by_id
            .get(credential_id)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.revoke_generations_by_id
            .insert(credential_id.to_string(), next_gen);
        self.revoking_ids.insert(credential_id.to_string());
        PasskeyRevokeTicket {
            epoch: self.state_epoch,
            credential_id: credential_id.to_string(),
            generation: next_gen,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_revoke(
        &mut self,
        ticket: PasskeyRevokeTicket,
        result: Result<RevokePasskeyResponse, LinuxCoreError>,
    ) -> bool {
        let is_latest = self.state_epoch == ticket.epoch
            && self.revoke_generations_by_id.get(&ticket.credential_id) == Some(&ticket.generation);
        if is_latest {
            self.revoking_ids.remove(&ticket.credential_id);
        } else {
            return false;
        }
        match result {
            Ok(revoked) => {
                self.invalidate_load();
                self.passkeys
                    .retain(|p| p.credential_id != ticket.credential_id);
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.status_message = Some(format!("Revoked passkey {}.", revoked.credential_id));
                self.error_message = None;
                true
            }
            Err(err) => {
                self.error_message = Some(redact_secret(&err.to_string(), &ticket.token));
                false
            }
        }
    }
}

pub struct PasswordChangeTicket {
    pub epoch: u64,
    pub generation: u64,
    pub request: ChangePasswordRequest,
    pub(crate) endpoint: String,
    pub(crate) token: String,
}

impl fmt::Debug for PasswordChangeTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasswordChangeTicket")
            .field("epoch", &self.epoch)
            .field("generation", &self.generation)
            .field("request", &self.request)
            .field("endpoint", &self.endpoint)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl Drop for PasswordChangeTicket {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordRotationState {
    pub is_rotating: bool,
    pub revoke_other_sessions: bool,
    pub last_rotated_at: Option<i64>,
    pub last_revoked_sessions: Option<u64>,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    active_endpoint: Option<String>,
    state_epoch: u64,
    rotation_generation: u64,
}

impl Default for PasswordRotationState {
    fn default() -> Self {
        Self {
            is_rotating: false,
            revoke_other_sessions: true,
            last_rotated_at: None,
            last_revoked_sessions: None,
            status_message: None,
            error_message: None,
            active_endpoint: None,
            state_epoch: 0,
            rotation_generation: 0,
        }
    }
}

impl PasswordRotationState {
    pub(crate) fn active_endpoint(&self) -> Option<&str> {
        self.active_endpoint.as_deref()
    }

    pub fn reset_for_endpoint_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
        self.rotation_generation = self.rotation_generation.wrapping_add(1);
        self.is_rotating = false;
        self.revoke_other_sessions = true;
        self.last_rotated_at = None;
        self.last_revoked_sessions = None;
        self.status_message = None;
        self.error_message = None;
        self.active_endpoint = None;
    }

    pub(crate) fn clear_messages(&mut self) {
        self.status_message = None;
        self.error_message = None;
    }

    pub(crate) fn reset_if_endpoint_changed(&mut self, endpoint: &str) {
        let changed = self
            .active_endpoint
            .as_deref()
            .and_then(|ep| EndpointValidator::normalize(ep).ok())
            .is_some_and(|ep| ep != endpoint);
        if changed {
            self.reset_for_endpoint_or_logout();
        }
    }

    pub(crate) fn invalidate_stale_change(&mut self, ticket: &PasswordChangeTicket) {
        if self.state_epoch == ticket.epoch && self.rotation_generation == ticket.generation {
            self.rotation_generation = self.rotation_generation.wrapping_add(1);
            self.is_rotating = false;
        }
    }

    pub(crate) fn begin_change_password(
        &mut self,
        request: ChangePasswordRequest,
        endpoint: String,
        token: String,
    ) -> PasswordChangeTicket {
        self.reset_if_endpoint_changed(&endpoint);
        self.status_message = None;
        self.error_message = None;
        self.rotation_generation = self.rotation_generation.wrapping_add(1);
        self.is_rotating = true;
        self.revoke_other_sessions = request.revoke_other_sessions;
        PasswordChangeTicket {
            epoch: self.state_epoch,
            generation: self.rotation_generation,
            request,
            endpoint,
            token,
        }
    }

    pub(crate) fn finish_change_password(
        &mut self,
        ticket: PasswordChangeTicket,
        result: Result<ChangePasswordResponse, LinuxCoreError>,
    ) -> Option<ChangePasswordResponse> {
        if self.state_epoch != ticket.epoch || self.rotation_generation != ticket.generation {
            return None;
        }
        self.is_rotating = false;
        match result {
            Ok(resp) => {
                self.active_endpoint = Some(ticket.endpoint.clone());
                self.last_rotated_at = Some(resp.updated_at);
                self.last_revoked_sessions = Some(resp.revoked_sessions);
                self.error_message = None;
                self.status_message = Some(if ticket.request.revoke_other_sessions {
                    format!(
                        "Owner password updated; revoked {} other session(s).",
                        resp.revoked_sessions
                    )
                } else {
                    "Owner password updated (other sessions kept).".to_string()
                });
                Some(resp)
            }
            Err(err) => {
                let redacted = redact_secret(&err.to_string(), &ticket.token);
                let redacted = redact_secret(&redacted, &ticket.request.current_password);
                let redacted = redact_secret(&redacted, &ticket.request.new_password);
                self.error_message = Some(redacted);
                None
            }
        }
    }
}
