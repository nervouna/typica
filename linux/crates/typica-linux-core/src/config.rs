use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::Value;
use typica_keymap::{KeymapMode, KeymapOverrides};
pub use typica_model::ConfigEntry;
use typica_storage::Storage;
pub use typica_sync::{AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, SyncError, SyncHttpClient};

use crate::error::LinuxCoreError;
use crate::search_graph_ai::sanitize_error;

pub const KEYMAP_MODE_CONFIG_KEY: &str = "keymap.mode";
pub const KEYMAP_OVERRIDES_CONFIG_KEY: &str = "keymap.overrides";
pub const LEGACY_KEYMAP_MODE_CONFIG_KEY: &str = "editor.keymap_mode";

pub fn parse_keymap_mode_value(value: &Value) -> Result<KeymapMode, LinuxCoreError> {
    let raw = value.as_str().ok_or_else(|| {
        LinuxCoreError::InvalidInput(
            "keymap.mode must be a JSON string (\"default\", \"vim\", or \"emacs\")".to_string(),
        )
    })?;
    match raw.trim() {
        "default" => Ok(KeymapMode::Default),
        "vim" => Ok(KeymapMode::Vim),
        "emacs" => Ok(KeymapMode::Emacs),
        other => Err(LinuxCoreError::InvalidInput(format!(
            "unsupported keymap.mode '{other}' (expected \"default\", \"vim\", or \"emacs\")"
        ))),
    }
}

pub fn validate_keymap_config_value(key: &str, value_json: &str) -> Result<(), LinuxCoreError> {
    if key == KEYMAP_MODE_CONFIG_KEY {
        let parsed = WorkspaceConfigState::parse_json_value(value_json)?;
        let _ = parse_keymap_mode_value(&parsed)?;
    } else if key == KEYMAP_OVERRIDES_CONFIG_KEY {
        let overrides = KeymapOverrides::from_json_str(value_json)?;
        overrides.validate()?;
    }
    Ok(())
}

pub fn validate_config_key(key: &str) -> Result<String, LinuxCoreError> {
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(LinuxCoreError::InvalidInput(
            "config key must be between 1 and 128 characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_config_base_revision_input(raw: &str) -> Result<Option<u64>, LinuxCoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LinuxCoreError::InvalidInput(
            "Base revision must be a positive integer.".to_string(),
        ));
    }
    let rev = trimmed.parse::<u64>().map_err(|_| {
        LinuxCoreError::InvalidInput("Base revision must be a positive integer.".to_string())
    })?;
    if rev == 0 {
        return Err(LinuxCoreError::InvalidInput(
            "Base revision must be a positive integer.".to_string(),
        ));
    }
    Ok(Some(rev))
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigConflictNotice {
    pub key: String,
    pub base_revision: Option<u64>,
    pub current_revision: Option<u64>,
    pub current_entry: Option<ConfigEntry>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigLoadOutcome {
    pub key: String,
    pub entry: Option<ConfigEntry>,
    pub is_cached_fallback: bool,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigSaveOutcome {
    pub entry: ConfigEntry,
    pub is_local_fallback: bool,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiGlobalPolicyOutcome {
    pub policy: AiGlobalPolicy,
    pub is_cached_fallback: bool,
    pub notice: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ConfigFetchExecution {
    Remote(Option<ConfigEntry>),
    OfflineFallback(String),
}

#[derive(Debug, Clone)]
pub enum ConfigSaveExecution {
    SavedRemote(ConfigEntry),
    OfflineFallback,
    Conflict {
        base_revision: Option<u64>,
        current_revision: Option<u64>,
        latest_entry: Option<ConfigEntry>,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigLoadTicket {
    pub epoch: u64,
    pub generation: u64,
    pub mutation_epoch: u64,
    pub key_incarnation: u64,
    pub sync_config_generation: u64,
    pub endpoint: Option<String>,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSaveTicket {
    pub epoch: u64,
    pub generation: u64,
    pub key_incarnation: u64,
    pub ai_global_write_generation: Option<u64>,
    pub sync_config_generation: u64,
    pub endpoint: Option<String>,
    pub key: String,
    pub value_json: String,
    pub base_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiGlobalPolicyLoadTicket {
    pub epoch: u64,
    pub generation: u64,
    pub mutation_epoch: u64,
    pub key_incarnation: u64,
    pub sync_config_generation: u64,
    pub endpoint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiGlobalPolicyUpdateTicket {
    pub epoch: u64,
    pub generation: u64,
    pub key_incarnation: u64,
    pub ai_global_write_generation: u64,
    pub sync_config_generation: u64,
    pub endpoint: Option<String>,
    pub enabled: bool,
    pub base_revision: Option<u64>,
}

pub struct ConfigLoadRunner {
    pub(crate) ticket: ConfigLoadTicket,
    pub(crate) client: Option<SyncHttpClient>,
}

impl ConfigLoadRunner {
    pub fn ticket(&self) -> &ConfigLoadTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<ConfigFetchExecution, LinuxCoreError> {
        let Some(client) = self.client else {
            return Ok(ConfigFetchExecution::OfflineFallback(
                "Sync is not configured — using cached config.".to_string(),
            ));
        };
        match client.get_remote_config(&self.ticket.key).await {
            Ok(entry) => Ok(ConfigFetchExecution::Remote(entry)),
            Err(err) if err.is_transient() => Ok(ConfigFetchExecution::OfflineFallback(
                "Server unreachable — using cached config.".to_string(),
            )),
            Err(err) => Err(err.into()),
        }
    }
}

pub struct ConfigSaveRunner {
    pub(crate) ticket: ConfigSaveTicket,
    pub(crate) client: Option<SyncHttpClient>,
}

impl ConfigSaveRunner {
    pub fn ticket(&self) -> &ConfigSaveTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<ConfigSaveExecution, LinuxCoreError> {
        let Some(client) = self.client else {
            return Ok(ConfigSaveExecution::OfflineFallback);
        };
        match client
            .put_remote_config(
                &self.ticket.key,
                &self.ticket.value_json,
                self.ticket.base_revision,
            )
            .await
        {
            Ok(entry) => Ok(ConfigSaveExecution::SavedRemote(entry)),
            Err(SyncError::ConfigConflict {
                base_revision,
                current_revision,
                message,
                ..
            }) => {
                let latest_entry = client
                    .get_remote_config(&self.ticket.key)
                    .await
                    .ok()
                    .flatten();
                Ok(ConfigSaveExecution::Conflict {
                    base_revision,
                    current_revision,
                    latest_entry,
                    message,
                })
            }
            Err(err) if err.is_transient() => Ok(ConfigSaveExecution::OfflineFallback),
            Err(err) => Err(err.into()),
        }
    }
}

pub struct AiGlobalPolicyLoadRunner {
    pub(crate) ticket: AiGlobalPolicyLoadTicket,
    pub(crate) client: Option<SyncHttpClient>,
}

impl AiGlobalPolicyLoadRunner {
    pub fn ticket(&self) -> &AiGlobalPolicyLoadTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<ConfigFetchExecution, LinuxCoreError> {
        let Some(client) = self.client else {
            return Ok(ConfigFetchExecution::OfflineFallback(
                "Sync is not configured — using cached AI policy.".to_string(),
            ));
        };
        match client.get_remote_config(AI_GLOBAL_ENABLED_KEY).await {
            Ok(entry) => Ok(ConfigFetchExecution::Remote(entry)),
            Err(err) if err.is_transient() => Ok(ConfigFetchExecution::OfflineFallback(
                "Server unreachable — using cached AI policy.".to_string(),
            )),
            Err(err) => Err(err.into()),
        }
    }
}

pub struct AiGlobalPolicyUpdateRunner {
    pub(crate) ticket: AiGlobalPolicyUpdateTicket,
    pub(crate) client: Option<SyncHttpClient>,
}

impl AiGlobalPolicyUpdateRunner {
    pub fn ticket(&self) -> &AiGlobalPolicyUpdateTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<ConfigSaveExecution, LinuxCoreError> {
        let Some(client) = self.client else {
            return Ok(ConfigSaveExecution::OfflineFallback);
        };
        let value_json = if self.ticket.enabled { "true" } else { "false" };
        match client
            .put_remote_config(AI_GLOBAL_ENABLED_KEY, value_json, self.ticket.base_revision)
            .await
        {
            Ok(entry) => Ok(ConfigSaveExecution::SavedRemote(entry)),
            Err(SyncError::ConfigConflict {
                base_revision,
                current_revision,
                message,
                ..
            }) => {
                let latest_entry = client
                    .get_remote_config(AI_GLOBAL_ENABLED_KEY)
                    .await
                    .ok()
                    .flatten();
                Ok(ConfigSaveExecution::Conflict {
                    base_revision,
                    current_revision,
                    latest_entry,
                    message,
                })
            }
            Err(err) if err.is_transient() => Ok(ConfigSaveExecution::OfflineFallback),
            Err(err) => Err(err.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceConfigState {
    pub ai_global_policy: AiGlobalPolicy,
    pub is_loading_ai_policy: bool,
    pub is_updating_ai_policy: bool,
    pub ai_policy_is_cached_fallback: bool,
    pub ai_policy_message: Option<String>,
    pub ai_policy_error: Option<String>,
    pub ai_policy_conflict: Option<ConfigConflictNotice>,
    pub inspected_config: Option<ConfigEntry>,
    pub cached_configs: Vec<ConfigEntry>,
    pub is_loading_config: bool,
    pub is_saving_config: bool,
    pub saving_config_key: Option<String>,
    pub config_is_cached_fallback: bool,
    pub config_message: Option<String>,
    pub config_error: Option<String>,
    pub config_conflict: Option<ConfigConflictNotice>,
    state_epoch: u64,
    policy_read_generation: u64,
    policy_write_generation: u64,
    policy_mutation_epoch: u64,
    config_read_generation: u64,
    config_write_generation: u64,
    config_mutation_epoch: u64,
    ai_global_write_generation: u64,
    applied_revisions: BTreeMap<String, u64>,
    key_incarnations: BTreeMap<String, u64>,
    observed_delete_epochs: BTreeMap<String, u64>,
    active_endpoint: Option<String>,
    active_sync_config_generation: u64,
}

impl Default for WorkspaceConfigState {
    fn default() -> Self {
        Self {
            ai_global_policy: AiGlobalPolicy::from_config_entry(None),
            is_loading_ai_policy: false,
            is_updating_ai_policy: false,
            ai_policy_is_cached_fallback: false,
            ai_policy_message: None,
            ai_policy_error: None,
            ai_policy_conflict: None,
            inspected_config: None,
            cached_configs: Vec::new(),
            is_loading_config: false,
            is_saving_config: false,
            saving_config_key: None,
            config_is_cached_fallback: false,
            config_message: None,
            config_error: None,
            config_conflict: None,
            state_epoch: 0,
            policy_read_generation: 0,
            policy_write_generation: 0,
            policy_mutation_epoch: 0,
            config_read_generation: 0,
            config_write_generation: 0,
            config_mutation_epoch: 0,
            ai_global_write_generation: 0,
            applied_revisions: BTreeMap::new(),
            key_incarnations: BTreeMap::new(),
            observed_delete_epochs: BTreeMap::new(),
            active_endpoint: None,
            active_sync_config_generation: 0,
        }
    }
}

pub(crate) struct ConfigConflictInput {
    pub key: String,
    pub base_revision: Option<u64>,
    pub current_revision: Option<u64>,
    pub latest_entry: Option<ConfigEntry>,
    pub message: String,
}

impl WorkspaceConfigState {
    pub(crate) fn sync_endpoint(&mut self, endpoint: Option<String>, sync_config_generation: u64) {
        if self.active_endpoint != endpoint
            || self.active_sync_config_generation != sync_config_generation
        {
            self.reset_for_lock_or_logout();
            self.active_endpoint = endpoint;
            self.active_sync_config_generation = sync_config_generation;
        }
    }

    pub(crate) fn reset_for_lock_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.saturating_add(1);
        self.policy_read_generation = self.policy_read_generation.saturating_add(1);
        self.policy_write_generation = self.policy_write_generation.saturating_add(1);
        self.policy_mutation_epoch = self.policy_mutation_epoch.saturating_add(1);
        self.config_read_generation = self.config_read_generation.saturating_add(1);
        self.config_write_generation = self.config_write_generation.saturating_add(1);
        self.config_mutation_epoch = self.config_mutation_epoch.saturating_add(1);
        self.ai_global_write_generation = self.ai_global_write_generation.saturating_add(1);
        self.applied_revisions.clear();
        self.key_incarnations.clear();
        self.observed_delete_epochs.clear();
        self.active_endpoint = None;
        self.active_sync_config_generation = 0;
        self.ai_global_policy = AiGlobalPolicy::from_config_entry(None);
        self.is_loading_ai_policy = false;
        self.is_updating_ai_policy = false;
        self.ai_policy_is_cached_fallback = false;
        self.ai_policy_message = None;
        self.ai_policy_error = None;
        self.ai_policy_conflict = None;
        self.inspected_config = None;
        self.cached_configs.clear();
        self.is_loading_config = false;
        self.is_saving_config = false;
        self.saving_config_key = None;
        self.config_is_cached_fallback = false;
        self.config_message = None;
        self.config_error = None;
        self.config_conflict = None;
    }

    pub(crate) fn is_saving_ai_policy_config(&self) -> bool {
        self.is_saving_config && self.saving_config_key.as_deref() == Some(AI_GLOBAL_ENABLED_KEY)
    }

    pub(crate) fn is_ai_global_write_current(&self, ticket_gen: Option<u64>) -> bool {
        match ticket_gen {
            Some(generation) => generation == self.ai_global_write_generation,
            None => true,
        }
    }

    pub(crate) fn record_applied_revision(&mut self, key: &str, revision: u64) {
        let entry = self.applied_revisions.entry(key.to_string()).or_insert(0);
        if revision > *entry {
            *entry = revision;
        }
    }

    pub(crate) fn is_stale_revision(&self, key: &str, revision: u64) -> bool {
        self.applied_revisions
            .get(key)
            .copied()
            .is_some_and(|applied| revision < applied)
    }

    pub(crate) fn key_incarnation(&self, key: &str) -> u64 {
        self.key_incarnations.get(key).copied().unwrap_or(0)
    }

    pub(crate) fn is_key_incarnation_current(&self, key: &str, incarnation: u64) -> bool {
        self.key_incarnation(key) == incarnation
    }

    pub(crate) fn reset_key_incarnation_on_delete(&mut self, key: &str) {
        self.applied_revisions.remove(key);
        let next = self.key_incarnation(key).saturating_add(1);
        self.key_incarnations.insert(key.to_string(), next);
        if self
            .inspected_config
            .as_ref()
            .is_some_and(|entry| entry.key == key)
        {
            self.inspected_config = None;
        }
    }

    pub(crate) fn bump_config_mutation_epoch(&mut self, key: &str) {
        self.config_mutation_epoch = self.config_mutation_epoch.saturating_add(1);
        if key == AI_GLOBAL_ENABLED_KEY {
            self.policy_mutation_epoch = self.policy_mutation_epoch.saturating_add(1);
        }
    }

    pub(crate) fn bump_all_mutation_epochs(&mut self) {
        self.config_mutation_epoch = self.config_mutation_epoch.saturating_add(1);
        self.policy_mutation_epoch = self.policy_mutation_epoch.saturating_add(1);
    }

    pub(crate) fn has_unobserved_delete_epochs(&self, epochs: &BTreeMap<String, u64>) -> bool {
        epochs
            .iter()
            .any(|(key, &epoch)| epoch > self.observed_delete_epochs.get(key).copied().unwrap_or(0))
    }

    pub(crate) fn reload_cached_from_storage(
        &mut self,
        storage: &Storage,
        sync_configured: bool,
    ) -> Result<(), LinuxCoreError> {
        let (mut listed, storage_delete_epochs) = storage.list_configs_with_delete_epochs(None)?;
        if sync_configured {
            let mut previous_entries: BTreeMap<String, ConfigEntry> = BTreeMap::new();
            for entry in &self.cached_configs {
                previous_entries.insert(entry.key.clone(), entry.clone());
            }
            if let Some(inspected) = &self.inspected_config {
                let replace = previous_entries
                    .get(&inspected.key)
                    .is_none_or(|prev| inspected.revision > prev.revision);
                if replace {
                    previous_entries.insert(inspected.key.clone(), inspected.clone());
                }
            }
            let present_keys: BTreeSet<String> = listed.iter().map(|e| e.key.clone()).collect();
            let mut keys_to_reset: BTreeSet<String> = storage_delete_epochs
                .iter()
                .filter_map(|(key, &epoch)| {
                    let seen = self.observed_delete_epochs.get(key).copied().unwrap_or(0);
                    (epoch > seen).then(|| key.clone())
                })
                .collect();
            for key in self.applied_revisions.keys() {
                if !present_keys.contains(key.as_str()) {
                    keys_to_reset.insert(key.clone());
                }
            }
            for key in keys_to_reset {
                self.reset_key_incarnation_on_delete(&key);
            }
            for (key, epoch) in storage_delete_epochs {
                self.observed_delete_epochs.insert(key, epoch);
            }
            let mut synced_revs: Vec<(String, u64)> = Vec::new();
            for entry in &mut listed {
                if !storage
                    .has_pending_config_outbox(&entry.key)
                    .unwrap_or(false)
                {
                    if let Some(&prev) = self.applied_revisions.get(&entry.key)
                        && entry.revision < prev
                    {
                        if let Some(prev_entry) = previous_entries.get(&entry.key)
                            && prev_entry.revision >= prev
                            && storage.upsert_config_from_sync(prev_entry).is_ok()
                        {
                            *entry = prev_entry.clone();
                        }
                        continue;
                    }
                    synced_revs.push((entry.key.clone(), entry.revision));
                }
            }
            for (key, revision) in synced_revs {
                self.record_applied_revision(&key, revision);
            }
        }
        self.cached_configs = listed;
        if !self.is_updating_ai_policy && !self.is_saving_ai_policy_config() {
            let entry = self
                .cached_configs
                .iter()
                .find(|e| e.key == AI_GLOBAL_ENABLED_KEY);
            let policy = AiGlobalPolicy::from_config_entry(entry);
            let has_pending = storage.has_pending_config_outbox(AI_GLOBAL_ENABLED_KEY)?;
            self.ai_global_policy = policy;
            self.ai_policy_is_cached_fallback =
                has_pending || (!sync_configured && entry.is_some());
        }
        Ok(())
    }

    pub(crate) fn begin_config_read(
        &mut self,
        key: &str,
        endpoint: Option<String>,
        sync_config_generation: u64,
    ) -> ConfigLoadTicket {
        self.sync_endpoint(endpoint.clone(), sync_config_generation);
        self.config_read_generation = self.config_read_generation.saturating_add(1);
        self.is_loading_config = true;
        if !self.is_saving_config && !(key == AI_GLOBAL_ENABLED_KEY && self.is_updating_ai_policy) {
            self.config_error = None;
            self.config_conflict = None;
            self.config_message = None;
        }
        ConfigLoadTicket {
            epoch: self.state_epoch,
            generation: self.config_read_generation,
            mutation_epoch: self.config_mutation_epoch,
            key_incarnation: self.key_incarnation(key),
            sync_config_generation,
            endpoint,
            key: key.to_string(),
        }
    }

    pub(crate) fn begin_config_write(
        &mut self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
        endpoint: Option<String>,
        sync_config_generation: u64,
    ) -> ConfigSaveTicket {
        self.sync_endpoint(endpoint.clone(), sync_config_generation);
        self.config_write_generation = self.config_write_generation.saturating_add(1);
        let ai_global_write_generation = if key == AI_GLOBAL_ENABLED_KEY {
            self.ai_global_write_generation = self.ai_global_write_generation.saturating_add(1);
            Some(self.ai_global_write_generation)
        } else {
            None
        };
        self.bump_config_mutation_epoch(key);
        self.is_saving_config = true;
        self.saving_config_key = Some(key.to_string());
        self.config_error = None;
        self.config_conflict = None;
        self.config_message = None;
        if key == AI_GLOBAL_ENABLED_KEY {
            self.ai_policy_error = None;
            self.ai_policy_conflict = None;
            self.ai_policy_message = None;
        }
        ConfigSaveTicket {
            epoch: self.state_epoch,
            generation: self.config_write_generation,
            key_incarnation: self.key_incarnation(key),
            ai_global_write_generation,
            sync_config_generation,
            endpoint,
            key: key.to_string(),
            value_json: value_json.to_string(),
            base_revision,
        }
    }

    pub(crate) fn begin_policy_read(
        &mut self,
        endpoint: Option<String>,
        sync_config_generation: u64,
    ) -> AiGlobalPolicyLoadTicket {
        self.sync_endpoint(endpoint.clone(), sync_config_generation);
        self.policy_read_generation = self.policy_read_generation.saturating_add(1);
        self.is_loading_ai_policy = true;
        if !self.is_updating_ai_policy && !self.is_saving_ai_policy_config() {
            self.ai_policy_error = None;
            self.ai_policy_conflict = None;
            self.ai_policy_message = None;
        }
        AiGlobalPolicyLoadTicket {
            epoch: self.state_epoch,
            generation: self.policy_read_generation,
            mutation_epoch: self.policy_mutation_epoch,
            key_incarnation: self.key_incarnation(AI_GLOBAL_ENABLED_KEY),
            sync_config_generation,
            endpoint,
        }
    }

    pub(crate) fn begin_policy_write(
        &mut self,
        enabled: bool,
        base_revision: Option<u64>,
        endpoint: Option<String>,
        sync_config_generation: u64,
    ) -> AiGlobalPolicyUpdateTicket {
        self.sync_endpoint(endpoint.clone(), sync_config_generation);
        self.policy_write_generation = self.policy_write_generation.saturating_add(1);
        self.ai_global_write_generation = self.ai_global_write_generation.saturating_add(1);
        self.policy_mutation_epoch = self.policy_mutation_epoch.saturating_add(1);
        self.config_mutation_epoch = self.config_mutation_epoch.saturating_add(1);
        self.is_updating_ai_policy = true;
        self.ai_policy_error = None;
        self.ai_policy_conflict = None;
        self.ai_policy_message = None;
        AiGlobalPolicyUpdateTicket {
            epoch: self.state_epoch,
            generation: self.policy_write_generation,
            key_incarnation: self.key_incarnation(AI_GLOBAL_ENABLED_KEY),
            ai_global_write_generation: self.ai_global_write_generation,
            sync_config_generation,
            endpoint,
            enabled,
            base_revision,
        }
    }

    pub(crate) fn is_config_read_ticket_current(
        &mut self,
        ticket: &ConfigLoadTicket,
        current_endpoint: Option<String>,
        current_sync_gen: u64,
    ) -> bool {
        if ticket.endpoint != current_endpoint || ticket.sync_config_generation != current_sync_gen
        {
            self.sync_endpoint(current_endpoint, current_sync_gen);
            return false;
        }
        ticket.epoch == self.state_epoch && ticket.generation == self.config_read_generation
    }

    pub(crate) fn is_config_write_ticket_current(
        &mut self,
        ticket: &ConfigSaveTicket,
        current_endpoint: Option<String>,
        current_sync_gen: u64,
    ) -> bool {
        if ticket.endpoint != current_endpoint || ticket.sync_config_generation != current_sync_gen
        {
            self.sync_endpoint(current_endpoint, current_sync_gen);
            return false;
        }
        ticket.epoch == self.state_epoch && ticket.generation == self.config_write_generation
    }

    pub(crate) fn is_policy_read_ticket_current(
        &mut self,
        ticket: &AiGlobalPolicyLoadTicket,
        current_endpoint: Option<String>,
        current_sync_gen: u64,
    ) -> bool {
        if ticket.endpoint != current_endpoint || ticket.sync_config_generation != current_sync_gen
        {
            self.sync_endpoint(current_endpoint, current_sync_gen);
            return false;
        }
        ticket.epoch == self.state_epoch && ticket.generation == self.policy_read_generation
    }

    pub(crate) fn is_policy_write_ticket_current(
        &mut self,
        ticket: &AiGlobalPolicyUpdateTicket,
        current_endpoint: Option<String>,
        current_sync_gen: u64,
    ) -> bool {
        if ticket.endpoint != current_endpoint || ticket.sync_config_generation != current_sync_gen
        {
            self.sync_endpoint(current_endpoint, current_sync_gen);
            return false;
        }
        ticket.epoch == self.state_epoch && ticket.generation == self.policy_write_generation
    }

    pub(crate) fn finish_config_read_impl(
        &mut self,
        ticket: &ConfigLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
        storage: &Arc<Storage>,
        current_endpoint: Option<String>,
        current_sync_gen: u64,
        bearer_token: Option<&str>,
    ) -> bool {
        if !self.is_config_read_ticket_current(ticket, current_endpoint, current_sync_gen) {
            return false;
        }
        self.is_loading_config = false;
        if ticket.mutation_epoch != self.config_mutation_epoch
            || !self.is_key_incarnation_current(&ticket.key, ticket.key_incarnation)
            || self.is_saving_config
            || (ticket.key == AI_GLOBAL_ENABLED_KEY && self.is_updating_ai_policy)
        {
            return false;
        }
        match result {
            Ok(ConfigFetchExecution::Remote(entry_opt)) => {
                let pending = storage
                    .has_pending_config_outbox(&ticket.key)
                    .unwrap_or(false);
                if !pending {
                    if let Some(entry) = &entry_opt
                        && self.is_stale_revision(&entry.key, entry.revision)
                    {
                        return false;
                    }
                    let persist_res = match &entry_opt {
                        Some(entry) => storage.upsert_config_from_sync(entry),
                        None => storage.delete_config(&ticket.key).map(|_| ()),
                    };
                    if let Err(err) = persist_res {
                        self.config_error = Some(sanitize_error(&err.to_string(), bearer_token));
                        return true;
                    }
                    match &entry_opt {
                        Some(entry) => {
                            self.record_applied_revision(&entry.key, entry.revision);
                        }
                        None => {
                            self.reset_key_incarnation_on_delete(&ticket.key);
                        }
                    }
                }
                let final_entry = if pending {
                    storage.get_config(&ticket.key).ok().flatten().or(entry_opt)
                } else {
                    entry_opt
                };
                self.inspected_config = final_entry.clone();
                self.config_is_cached_fallback = pending;
                self.config_error = None;
                self.config_conflict = None;
                self.config_message = Some(match &final_entry {
                    Some(entry) if pending => format!(
                        "Loaded local pending '{}' (rev {}); remote refresh deferred.",
                        entry.key, entry.revision
                    ),
                    Some(entry) => format!("Loaded '{}' (rev {}).", entry.key, entry.revision),
                    None => format!("Config key '{}' is not set on server.", ticket.key),
                });
                if let Ok(list) = storage.list_configs(None) {
                    self.cached_configs = list;
                }
                if ticket.key == AI_GLOBAL_ENABLED_KEY && !self.is_updating_ai_policy {
                    let cached_entry = storage.get_config(AI_GLOBAL_ENABLED_KEY).ok().flatten();
                    self.ai_global_policy =
                        AiGlobalPolicy::from_config_entry(cached_entry.as_ref());
                    self.ai_policy_is_cached_fallback = pending;
                }
                true
            }
            Ok(ConfigFetchExecution::OfflineFallback(notice)) => {
                let cached = storage.get_config(&ticket.key).ok().flatten();
                self.inspected_config = cached;
                self.config_is_cached_fallback = true;
                self.config_error = None;
                self.config_conflict = None;
                self.config_message = Some(notice);
                if let Ok(list) = storage.list_configs(None) {
                    self.cached_configs = list;
                }
                true
            }
            Err(err) => {
                self.config_error = Some(sanitize_error(&err.to_string(), bearer_token));
                true
            }
        }
    }

    pub(crate) fn finish_policy_read_impl(
        &mut self,
        ticket: &AiGlobalPolicyLoadTicket,
        result: Result<ConfigFetchExecution, LinuxCoreError>,
        storage: &Arc<Storage>,
        current_endpoint: Option<String>,
        current_sync_gen: u64,
        bearer_token: Option<&str>,
    ) -> bool {
        if !self.is_policy_read_ticket_current(ticket, current_endpoint, current_sync_gen) {
            return false;
        }
        self.is_loading_ai_policy = false;
        if ticket.mutation_epoch != self.policy_mutation_epoch
            || !self.is_key_incarnation_current(AI_GLOBAL_ENABLED_KEY, ticket.key_incarnation)
            || self.is_updating_ai_policy
            || self.is_saving_ai_policy_config()
        {
            return false;
        }
        match result {
            Ok(ConfigFetchExecution::Remote(entry_opt)) => {
                let pending = storage
                    .has_pending_config_outbox(AI_GLOBAL_ENABLED_KEY)
                    .unwrap_or(false);
                if !pending {
                    if let Some(entry) = &entry_opt
                        && self.is_stale_revision(&entry.key, entry.revision)
                    {
                        return false;
                    }
                    let persist_res = match &entry_opt {
                        Some(entry) => storage.upsert_config_from_sync(entry),
                        None => storage.delete_config(AI_GLOBAL_ENABLED_KEY).map(|_| ()),
                    };
                    if let Err(err) = persist_res {
                        self.ai_policy_error = Some(sanitize_error(&err.to_string(), bearer_token));
                        return true;
                    }
                    match &entry_opt {
                        Some(entry) => {
                            self.record_applied_revision(&entry.key, entry.revision);
                        }
                        None => {
                            self.reset_key_incarnation_on_delete(AI_GLOBAL_ENABLED_KEY);
                        }
                    }
                }
                let effective_entry = if pending {
                    storage
                        .get_config(AI_GLOBAL_ENABLED_KEY)
                        .ok()
                        .flatten()
                        .or(entry_opt)
                } else {
                    entry_opt
                };
                self.ai_global_policy = AiGlobalPolicy::from_config_entry(effective_entry.as_ref());
                self.ai_policy_is_cached_fallback = pending;
                self.ai_policy_error = None;
                self.ai_policy_conflict = None;
                self.ai_policy_message = if pending {
                    Some("Local policy change pending sync.".to_string())
                } else if !self.ai_global_policy.configured {
                    Some("Default global AI policy (enabled).".to_string())
                } else {
                    None
                };
                if let Ok(list) = storage.list_configs(None) {
                    self.cached_configs = list;
                }
                true
            }
            Ok(ConfigFetchExecution::OfflineFallback(notice)) => {
                let cached = storage.get_config(AI_GLOBAL_ENABLED_KEY).ok().flatten();
                self.ai_global_policy = AiGlobalPolicy::from_config_entry(cached.as_ref());
                self.ai_policy_is_cached_fallback = true;
                self.ai_policy_error = None;
                self.ai_policy_conflict = None;
                self.ai_policy_message = Some(notice);
                if let Ok(list) = storage.list_configs(None) {
                    self.cached_configs = list;
                }
                true
            }
            Err(err) => {
                self.ai_policy_error = Some(sanitize_error(&err.to_string(), bearer_token));
                true
            }
        }
    }

    pub(crate) fn apply_saved_remote_config(
        &mut self,
        entry: &ConfigEntry,
        storage: &Arc<Storage>,
        bearer_token: Option<&str>,
    ) -> Result<bool, LinuxCoreError> {
        if self.is_stale_revision(&entry.key, entry.revision) {
            let sync_configured = self.active_endpoint.is_some();
            let _ = self.reload_cached_from_storage(storage, sync_configured);
            return Ok(false);
        }
        if let Err(err) = storage.upsert_config_from_sync(entry) {
            let msg = sanitize_error(&err.to_string(), bearer_token);
            self.config_error = Some(msg.clone());
            if entry.key == AI_GLOBAL_ENABLED_KEY {
                self.ai_policy_error = Some(msg);
            }
            return Err(err.into());
        }
        self.record_applied_revision(&entry.key, entry.revision);
        self.inspected_config = Some(entry.clone());
        self.config_is_cached_fallback = false;
        self.config_conflict = None;
        self.config_error = None;
        self.config_message = Some(format!("Saved '{}' (rev {}).", entry.key, entry.revision));
        if let Ok(list) = storage.list_configs(None) {
            self.cached_configs = list;
        }
        if entry.key == AI_GLOBAL_ENABLED_KEY {
            self.ai_global_policy = AiGlobalPolicy::from_config_entry(Some(entry));
            self.ai_policy_is_cached_fallback = false;
            self.ai_policy_conflict = None;
            self.ai_policy_error = None;
            self.ai_policy_message = Some(if self.ai_global_policy.enabled {
                "Global AI indexing enabled.".to_string()
            } else {
                "Global AI indexing disabled by workspace policy.".to_string()
            });
        }
        Ok(true)
    }

    pub(crate) fn apply_config_conflict(
        &mut self,
        input: ConfigConflictInput,
        storage: &Arc<Storage>,
        bearer_token: Option<&str>,
    ) {
        let key = input.key.as_str();
        let pending = storage.has_pending_config_outbox(key).unwrap_or(false);
        let latest_non_stale = input
            .latest_entry
            .filter(|latest| !self.is_stale_revision(&latest.key, latest.revision));
        if !pending
            && let Some(ref latest) = latest_non_stale
            && storage.upsert_config_from_sync(latest).is_ok()
        {
            self.record_applied_revision(&latest.key, latest.revision);
        }
        if let Ok(list) = storage.list_configs(None) {
            self.cached_configs = list;
        }
        let refreshed_entry = latest_non_stale.or_else(|| storage.get_config(key).ok().flatten());
        let resolved_rev = input
            .current_revision
            .or_else(|| refreshed_entry.as_ref().map(|e| e.revision));
        let sanitized_msg = sanitize_error(&input.message, bearer_token);
        let notice = ConfigConflictNotice {
            key: key.to_string(),
            base_revision: input.base_revision,
            current_revision: resolved_rev,
            current_entry: refreshed_entry.clone(),
            message: sanitized_msg.clone(),
        };
        if let Some(entry) = refreshed_entry {
            self.inspected_config = Some(entry);
            self.config_is_cached_fallback = pending;
        }
        self.config_conflict = Some(notice.clone());
        self.config_error = Some(sanitized_msg.clone());
        self.config_message = None;
        if key == AI_GLOBAL_ENABLED_KEY {
            let cached_entry = storage.get_config(AI_GLOBAL_ENABLED_KEY).ok().flatten();
            self.ai_global_policy = AiGlobalPolicy::from_config_entry(cached_entry.as_ref());
            self.ai_policy_is_cached_fallback = pending;
            self.ai_policy_conflict = Some(notice);
            self.ai_policy_error = Some(sanitized_msg);
            self.ai_policy_message = None;
        }
    }

    pub(crate) fn parse_json_value(value_json: &str) -> Result<Value, LinuxCoreError> {
        let trimmed = value_json.trim();
        if trimmed.is_empty() {
            return Err(LinuxCoreError::InvalidInput(
                "config value JSON must not be empty".to_string(),
            ));
        }
        serde_json::from_str::<Value>(trimmed).map_err(|err| {
            LinuxCoreError::InvalidInput(format!("invalid config JSON value: {err}"))
        })
    }
}
