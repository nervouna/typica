use crate::auth::redact_secret;
use crate::error::LinuxCoreError;
use crate::workspace::{delta_pull_mutated_items_or_tags, install_vault_index_parts};
use std::collections::HashSet;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use typica_crypto::VaultMasterKey;
use typica_model::{AiIndexStatus, EncryptionMode, ItemKind};
use typica_storage::{
    DateFilterField, LocalSearchHit, LocalSearchQuery, Storage, VaultSearchIndex,
};
pub use typica_storage::{GraphEdge, GraphNode, GraphSnapshot};
pub use typica_sync::{AiIndexStatusResponse, AiReindexResponse};
use typica_sync::{
    RemoteSearchHit, RemoteSearchMode, RemoteSearchRequest, RemoteSearchResponse, SyncEngine,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    #[default]
    Local,
    Hybrid,
    Semantic,
}

impl SearchMode {
    pub fn all() -> &'static [Self] {
        &[Self::Local, Self::Hybrid, Self::Semantic]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Hybrid => "Hybrid",
            Self::Semantic => "Semantic",
        }
    }

    pub fn as_index(self) -> u32 {
        match self {
            Self::Local => 0,
            Self::Hybrid => 1,
            Self::Semantic => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Hybrid,
            2 => Self::Semantic,
            _ => Self::Local,
        }
    }

    pub fn as_remote_mode(self) -> Option<RemoteSearchMode> {
        match self {
            Self::Local => None,
            Self::Hybrid => Some(RemoteSearchMode::Hybrid),
            Self::Semantic => Some(RemoteSearchMode::Semantic),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceSearchHit {
    pub item_id: String,
    pub title: String,
    pub kind: ItemKind,
    pub mime_type: String,
    pub folder_id: Option<String>,
    pub snippet: String,
    pub score: f64,
    pub fts_rank: Option<u32>,
    pub vector_rank: Option<u32>,
    pub vector_score: Option<f64>,
    pub tags: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub is_vault: bool,
    pub is_remote: bool,
}

impl WorkspaceSearchHit {
    pub fn from_local(hit: LocalSearchHit, is_vault: bool) -> Self {
        Self {
            item_id: hit.item_id,
            title: hit.title,
            kind: hit.kind,
            mime_type: hit.mime_type,
            folder_id: hit.folder_id,
            snippet: hit.snippet,
            score: hit.score,
            fts_rank: None,
            vector_rank: None,
            vector_score: None,
            tags: hit.tags,
            created_at: hit.created_at,
            updated_at: hit.updated_at,
            is_vault,
            is_remote: false,
        }
    }

    pub fn from_remote(hit: RemoteSearchHit, is_remote: bool) -> Self {
        Self {
            item_id: hit.item_id,
            title: hit.title,
            kind: hit.kind,
            mime_type: hit.mime_type,
            folder_id: hit.folder_id,
            snippet: hit.snippet,
            score: hit.score,
            fts_rank: hit.fts_rank,
            vector_rank: hit.vector_rank,
            vector_score: hit.vector_score,
            tags: hit.tags,
            created_at: hit.created_at,
            updated_at: hit.updated_at,
            is_vault: false,
            is_remote,
        }
    }

    pub fn rank_badge(&self) -> Option<String> {
        match (self.fts_rank, self.vector_rank) {
            (Some(f), Some(v)) => Some(format!("F#{f} · V#{v}")),
            (Some(f), None) => Some(format!("F#{f}")),
            (None, Some(v)) => Some(format!("V#{v}")),
            (None, None) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub query: String,
    pub mode_requested: SearchMode,
    pub mode_used_label: String,
    pub degraded_fallback: bool,
    pub notice: Option<String>,
    pub hits: Vec<WorkspaceSearchHit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTicket {
    pub epoch: u64,
    pub generation: u64,
    pub endpoint: Option<String>,
    pub query: String,
    pub mode: SearchMode,
    pub kind: Option<ItemKind>,
    pub folder_id: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

pub struct SearchRunner {
    pub(crate) ticket: SearchTicket,
    pub(crate) engine: Option<SyncEngine>,
    pub(crate) storage: Arc<Storage>,
    pub(crate) vault_index: Arc<Mutex<Option<VaultSearchIndex>>>,
    pub(crate) force_local_reason: Option<String>,
}

impl SearchRunner {
    pub fn ticket(&self) -> &SearchTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<SearchOutcome, LinuxCoreError> {
        let trimmed = self.ticket.query.trim();
        if trimmed.is_empty() {
            return Ok(SearchOutcome {
                query: String::new(),
                mode_requested: self.ticket.mode,
                mode_used_label: self.ticket.mode.label().to_lowercase(),
                degraded_fallback: false,
                notice: None,
                hits: Vec::new(),
            });
        }

        if self.ticket.mode == SearchMode::Local {
            let hits = run_local_search(
                &self.storage,
                &self.vault_index,
                trimmed,
                self.ticket.kind,
                self.ticket.folder_id.as_deref(),
                self.ticket.limit,
                self.ticket.offset,
            )?;
            return Ok(SearchOutcome {
                query: trimmed.to_string(),
                mode_requested: SearchMode::Local,
                mode_used_label: "local".to_string(),
                degraded_fallback: false,
                notice: None,
                hits,
            });
        }

        if let Some(reason) = self.force_local_reason {
            let hits = run_local_search(
                &self.storage,
                &self.vault_index,
                trimmed,
                self.ticket.kind,
                self.ticket.folder_id.as_deref(),
                self.ticket.limit,
                self.ticket.offset,
            )?;
            return Ok(SearchOutcome {
                query: trimmed.to_string(),
                mode_requested: self.ticket.mode,
                mode_used_label: "fts5".to_string(),
                degraded_fallback: true,
                notice: Some(reason),
                hits,
            });
        }

        let Some(engine) = self.engine else {
            let hits = run_local_search(
                &self.storage,
                &self.vault_index,
                trimmed,
                self.ticket.kind,
                self.ticket.folder_id.as_deref(),
                self.ticket.limit,
                self.ticket.offset,
            )?;
            return Ok(SearchOutcome {
                query: trimmed.to_string(),
                mode_requested: self.ticket.mode,
                mode_used_label: "fts5".to_string(),
                degraded_fallback: true,
                notice: Some(format!(
                    "Sync is not configured — showing Local FTS5 results instead of {}.",
                    self.ticket.mode.label()
                )),
                hits,
            });
        };

        let request = RemoteSearchRequest {
            query: trimmed.to_string(),
            mode: self
                .ticket
                .mode
                .as_remote_mode()
                .unwrap_or(RemoteSearchMode::Hybrid),
            folder_id: self.ticket.folder_id.clone(),
            kind: self.ticket.kind,
            tags: Vec::new(),
            limit: self.ticket.limit.clamp(1, 100),
            offset: self.ticket.offset,
        };

        match engine.remote_search(&request).await {
            Ok(resp) => {
                let mut hits = Vec::with_capacity(resp.results.len());
                for hit in resp.results {
                    if is_remote_hit_vault_scoped(&self.storage, &hit)? {
                        continue;
                    }
                    let is_remote = self.storage.get_item(&hit.item_id)?.is_none();
                    hits.push(WorkspaceSearchHit::from_remote(hit, is_remote));
                }
                let notice = if resp.degraded {
                    Some(format!(
                        "{} search degraded on server — showing {} results.",
                        self.ticket.mode.label(),
                        resp.mode_used
                    ))
                } else {
                    None
                };
                Ok(SearchOutcome {
                    query: trimmed.to_string(),
                    mode_requested: self.ticket.mode,
                    mode_used_label: resp.mode_used,
                    degraded_fallback: resp.degraded,
                    notice,
                    hits,
                })
            }
            Err(_) => {
                let hits = run_local_search(
                    &self.storage,
                    &self.vault_index,
                    trimmed,
                    self.ticket.kind,
                    self.ticket.folder_id.as_deref(),
                    self.ticket.limit,
                    self.ticket.offset,
                )?;
                Ok(SearchOutcome {
                    query: trimmed.to_string(),
                    mode_requested: self.ticket.mode,
                    mode_used_label: "fts5".to_string(),
                    degraded_fallback: true,
                    notice: Some(format!(
                        "{} search unavailable — showing Local FTS5 results.",
                        self.ticket.mode.label()
                    )),
                    hits,
                })
            }
        }
    }
}

pub struct RemoteSearchRunner {
    pub(crate) engine: SyncEngine,
    pub(crate) storage: Arc<Storage>,
    pub(crate) request: RemoteSearchRequest,
}

impl RemoteSearchRunner {
    pub async fn run(self) -> Result<RemoteSearchResponse, LinuxCoreError> {
        let mut resp = self.engine.remote_search(&self.request).await?;
        let mut filtered = Vec::with_capacity(resp.results.len());
        for hit in resp.results {
            if !is_remote_hit_vault_scoped(&self.storage, &hit)? {
                filtered.push(hit);
            }
        }
        resp.results = filtered;
        Ok(resp)
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchState {
    pub is_searching: bool,
    pub query: String,
    pub mode: SearchMode,
    pub kind: Option<ItemKind>,
    pub folder_id: Option<String>,
    pub hits: Vec<WorkspaceSearchHit>,
    pub degraded_fallback: bool,
    pub mode_used_label: Option<String>,
    pub notice: Option<String>,
    pub error_message: Option<String>,
    state_epoch: u64,
    search_generation: u64,
    active_endpoint: Option<String>,
}

pub(crate) fn normalize_folder_id(folder_id: Option<&str>) -> Option<String> {
    folder_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) struct SearchBeginParams<'a> {
    pub query: &'a str,
    pub mode: SearchMode,
    pub kind: Option<ItemKind>,
    pub folder_id: Option<&'a str>,
    pub limit: usize,
    pub offset: usize,
    pub endpoint: Option<String>,
}

impl SearchState {
    pub fn matches_active_results(
        &self,
        query: &str,
        kind: Option<ItemKind>,
        folder_id: Option<&str>,
    ) -> bool {
        !self.is_searching
            && self.query.trim() == query.trim()
            && self.kind == kind
            && self.folder_id == normalize_folder_id(folder_id)
    }

    pub(crate) fn sync_endpoint(&mut self, endpoint: Option<String>) {
        if self.active_endpoint != endpoint {
            self.state_epoch = self.state_epoch.saturating_add(1);
            self.search_generation = self.search_generation.saturating_add(1);
            self.active_endpoint = endpoint;
            self.is_searching = false;
            self.query.clear();
            self.kind = None;
            self.folder_id = None;
            self.hits.clear();
            self.degraded_fallback = false;
            self.mode_used_label = None;
            self.notice = None;
            self.error_message = None;
        }
    }

    pub(crate) fn begin(&mut self, params: SearchBeginParams<'_>) -> SearchTicket {
        self.sync_endpoint(params.endpoint.clone());
        self.search_generation = self.search_generation.saturating_add(1);
        let folder_id = normalize_folder_id(params.folder_id);
        self.query = params.query.to_string();
        self.mode = params.mode;
        self.kind = params.kind;
        self.folder_id = folder_id.clone();
        self.is_searching = true;
        self.error_message = None;
        SearchTicket {
            epoch: self.state_epoch,
            generation: self.search_generation,
            endpoint: params.endpoint,
            query: params.query.to_string(),
            mode: params.mode,
            kind: params.kind,
            folder_id,
            limit: params.limit.max(1),
            offset: params.offset,
        }
    }

    pub fn invalidate_results(&mut self) {
        self.search_generation = self.search_generation.saturating_add(1);
        self.is_searching = false;
        self.query.clear();
        self.kind = None;
        self.folder_id = None;
        self.hits.clear();
        self.degraded_fallback = false;
        self.mode_used_label = None;
        self.notice = None;
        self.error_message = None;
    }

    pub(crate) fn invalidate_scope(&mut self) {
        self.invalidate_results();
    }

    pub(crate) fn finish(
        &mut self,
        ticket: &SearchTicket,
        result: Result<SearchOutcome, LinuxCoreError>,
        current_endpoint: Option<&str>,
        vault_unlocked: bool,
        bearer_token: Option<&str>,
    ) -> bool {
        if ticket.epoch != self.state_epoch
            || ticket.generation != self.search_generation
            || ticket.endpoint.as_deref() != current_endpoint
        {
            return false;
        }
        self.is_searching = false;
        match result {
            Ok(mut outcome) => {
                if !vault_unlocked {
                    outcome.hits.retain(|h| !h.is_vault);
                }
                self.hits = outcome.hits;
                self.degraded_fallback = outcome.degraded_fallback;
                self.mode_used_label = Some(outcome.mode_used_label);
                self.notice = outcome.notice;
                self.error_message = None;
            }
            Err(err) => {
                self.error_message = Some(sanitize_error(&err.to_string(), bearer_token));
            }
        }
        true
    }

    pub(crate) fn strip_vault_hits_on_lock(&mut self) {
        self.search_generation = self.search_generation.saturating_add(1);
        self.is_searching = false;
        self.hits.retain(|h| !h.is_vault);
    }

    pub(crate) fn reset_for_lock_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.saturating_add(1);
        self.search_generation = self.search_generation.saturating_add(1);
        self.active_endpoint = None;
        self.is_searching = false;
        self.query.clear();
        self.kind = None;
        self.folder_id = None;
        self.hits.clear();
        self.degraded_fallback = false;
        self.mode_used_label = None;
        self.notice = None;
        self.error_message = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphSource {
    #[default]
    Local,
    Remote,
}

impl GraphSource {
    pub fn as_index(self) -> u32 {
        match self {
            Self::Local => 0,
            Self::Remote => 1,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Remote,
            _ => Self::Local,
        }
    }

    pub fn is_remote(self) -> bool {
        matches!(self, Self::Remote)
    }
}

#[derive(Debug, Clone)]
pub struct GraphOutcome {
    pub snapshot: GraphSnapshot,
    pub is_remote: bool,
    pub includes_vault: bool,
    pub degraded_fallback: bool,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphLoadTicket {
    pub epoch: u64,
    pub generation: u64,
    pub endpoint: Option<String>,
    pub folder_id: Option<String>,
    pub include_vault: bool,
    pub prefer_remote: bool,
}

pub struct GraphLoadRunner {
    pub(crate) ticket: GraphLoadTicket,
    pub(crate) engine: Option<SyncEngine>,
    pub(crate) storage: Arc<Storage>,
    pub(crate) vault_vmk: Arc<Mutex<Option<VaultMasterKey>>>,
    pub(crate) is_vault_folder: bool,
    pub(crate) vault_unlocked_at_start: bool,
}

impl GraphLoadRunner {
    pub fn ticket(&self) -> &GraphLoadTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<GraphOutcome, LinuxCoreError> {
        let folder = self.ticket.folder_id.as_deref();
        if self.ticket.prefer_remote {
            if self.is_vault_folder {
                if self.vault_unlocked_at_start && self.ticket.include_vault {
                    let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
                    let snapshot = self.storage.query_graph_decrypted(folder, vmk.as_ref())?;
                    return Ok(GraphOutcome {
                        snapshot,
                        is_remote: false,
                        includes_vault: vmk.is_some(),
                        degraded_fallback: true,
                        notice: Some(
                            "Privacy Vault folders stay local — showing local SQLite graph."
                                .to_string(),
                        ),
                    });
                }
                return Ok(GraphOutcome {
                    snapshot: GraphSnapshot::default(),
                    is_remote: false,
                    includes_vault: false,
                    degraded_fallback: true,
                    notice: Some(
                        "Privacy Vault folder excluded from remote graph; unlock Vault locally to view."
                            .to_string(),
                    ),
                });
            }

            let Some(engine) = self.engine else {
                let snapshot = self.storage.query_graph_decrypted(folder, None)?;
                return Ok(GraphOutcome {
                    snapshot,
                    is_remote: false,
                    includes_vault: false,
                    degraded_fallback: true,
                    notice: Some(
                        "Sync is not configured — showing local SQLite graph.".to_string(),
                    ),
                });
            };

            return match engine.fetch_remote_graph(folder).await {
                Ok(mut snapshot) => {
                    strip_vault_nodes_from_snapshot(&self.storage, &mut snapshot)?;
                    Ok(GraphOutcome {
                        snapshot,
                        is_remote: true,
                        includes_vault: false,
                        degraded_fallback: false,
                        notice: None,
                    })
                }
                Err(_) => {
                    let snapshot = self.storage.query_graph_decrypted(folder, None)?;
                    Ok(GraphOutcome {
                        snapshot,
                        is_remote: false,
                        includes_vault: false,
                        degraded_fallback: true,
                        notice: Some(
                            "Remote graph unavailable — showing local SQLite graph.".to_string(),
                        ),
                    })
                }
            };
        }

        if self.is_vault_folder && !self.vault_unlocked_at_start {
            return Ok(GraphOutcome {
                snapshot: GraphSnapshot::default(),
                is_remote: false,
                includes_vault: false,
                degraded_fallback: false,
                notice: Some("Unlock the Privacy Vault to inspect this vault folder.".to_string()),
            });
        }

        let vmk = if self.ticket.include_vault && self.vault_unlocked_at_start {
            self.vault_vmk.lock().expect("vmk lock").clone()
        } else {
            None
        };
        let includes_vault = vmk.is_some();
        let snapshot = self.storage.query_graph_decrypted(folder, vmk.as_ref())?;
        Ok(GraphOutcome {
            snapshot,
            is_remote: false,
            includes_vault,
            degraded_fallback: false,
            notice: None,
        })
    }
}

pub struct RemoteGraphRunner {
    pub(crate) engine: SyncEngine,
    pub(crate) storage: Arc<Storage>,
    pub(crate) folder_id: Option<String>,
}

impl RemoteGraphRunner {
    pub async fn run(self) -> Result<GraphSnapshot, LinuxCoreError> {
        let mut snapshot = self
            .engine
            .fetch_remote_graph(self.folder_id.as_deref())
            .await?;
        strip_vault_nodes_from_snapshot(&self.storage, &mut snapshot)?;
        Ok(snapshot)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphResolveTicket {
    pub epoch: u64,
    pub generation: u64,
    pub endpoint: Option<String>,
    pub item_id: String,
    pub needs_pull: bool,
}

pub struct GraphResolveRunner {
    pub(crate) ticket: GraphResolveTicket,
    pub(crate) engine: Option<SyncEngine>,
    pub(crate) sync_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) storage: Arc<Storage>,
    pub(crate) vault_vmk: Arc<Mutex<Option<VaultMasterKey>>>,
    pub(crate) vault_index: Arc<Mutex<Option<VaultSearchIndex>>>,
    pub(crate) vault_index_generation: Arc<AtomicU64>,
}

impl GraphResolveRunner {
    pub fn ticket(&self) -> &GraphResolveTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<(), LinuxCoreError> {
        if !self.ticket.needs_pull {
            return Ok(());
        }
        let Some(engine) = self.engine else {
            return Err(LinuxCoreError::Auth("sync is not configured".to_string()));
        };
        let _sync_guard = self.sync_lock.lock().await;
        let vmk = self.vault_vmk.lock().expect("vmk lock").clone();
        engine.set_vault_master_key(vmk);
        match engine.pull_now().await {
            Ok(rep) => {
                if delta_pull_mutated_items_or_tags(&rep) {
                    install_vault_index_parts(
                        &self.storage,
                        &self.vault_vmk,
                        &self.vault_index,
                        &self.vault_index_generation,
                        None,
                    )?;
                }
                Ok(())
            }
            Err(err) => {
                let _ = install_vault_index_parts(
                    &self.storage,
                    &self.vault_vmk,
                    &self.vault_index,
                    &self.vault_index_generation,
                    None,
                );
                Err(err.into())
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct GraphState {
    pub is_loading: bool,
    pub resolving_item_id: Option<String>,
    pub snapshot: GraphSnapshot,
    pub is_remote: bool,
    pub includes_vault: bool,
    pub degraded_fallback: bool,
    pub notice: Option<String>,
    pub error_message: Option<String>,
    state_epoch: u64,
    graph_generation: u64,
    resolve_generation: u64,
    active_endpoint: Option<String>,
}

impl GraphState {
    pub(crate) fn sync_endpoint(&mut self, endpoint: Option<String>) {
        if self.active_endpoint != endpoint {
            self.state_epoch = self.state_epoch.saturating_add(1);
            self.graph_generation = self.graph_generation.saturating_add(1);
            self.resolve_generation = self.resolve_generation.saturating_add(1);
            self.active_endpoint = endpoint;
            self.is_loading = false;
            self.resolving_item_id = None;
            self.snapshot = GraphSnapshot::default();
            self.is_remote = false;
            self.includes_vault = false;
            self.degraded_fallback = false;
            self.notice = None;
            self.error_message = None;
        }
    }

    pub(crate) fn begin_load(
        &mut self,
        folder_id: Option<&str>,
        include_vault: bool,
        prefer_remote: bool,
        endpoint: Option<String>,
    ) -> GraphLoadTicket {
        self.sync_endpoint(endpoint.clone());
        self.graph_generation = self.graph_generation.saturating_add(1);
        self.is_loading = true;
        self.error_message = None;
        GraphLoadTicket {
            epoch: self.state_epoch,
            generation: self.graph_generation,
            endpoint,
            folder_id: folder_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            include_vault,
            prefer_remote,
        }
    }

    pub(crate) fn finish_load(
        &mut self,
        ticket: &GraphLoadTicket,
        result: Result<GraphOutcome, LinuxCoreError>,
        current_endpoint: Option<&str>,
        vault_unlocked: bool,
        storage: &Storage,
        bearer_token: Option<&str>,
    ) -> bool {
        if ticket.epoch != self.state_epoch
            || ticket.generation != self.graph_generation
            || ticket.endpoint.as_deref() != current_endpoint
        {
            return false;
        }
        self.is_loading = false;
        match result {
            Ok(mut outcome) => {
                if !vault_unlocked {
                    let _ = strip_vault_nodes_from_snapshot(storage, &mut outcome.snapshot);
                    outcome.includes_vault = false;
                }
                self.snapshot = outcome.snapshot;
                self.is_remote = outcome.is_remote;
                self.includes_vault = outcome.includes_vault;
                self.degraded_fallback = outcome.degraded_fallback;
                self.notice = outcome.notice;
                self.error_message = None;
            }
            Err(err) => {
                self.error_message = Some(sanitize_error(&err.to_string(), bearer_token));
            }
        }
        true
    }

    pub(crate) fn begin_resolve(
        &mut self,
        item_id: &str,
        needs_pull: bool,
        endpoint: Option<String>,
    ) -> GraphResolveTicket {
        self.sync_endpoint(endpoint.clone());
        self.resolve_generation = self.resolve_generation.saturating_add(1);
        self.resolving_item_id = Some(item_id.to_string());
        self.error_message = None;
        GraphResolveTicket {
            epoch: self.state_epoch,
            generation: self.resolve_generation,
            endpoint,
            item_id: item_id.to_string(),
            needs_pull,
        }
    }

    pub(crate) fn is_resolve_ticket_current(
        &self,
        ticket: &GraphResolveTicket,
        current_endpoint: Option<&str>,
    ) -> bool {
        ticket.epoch == self.state_epoch
            && ticket.generation == self.resolve_generation
            && ticket.endpoint.as_deref() == current_endpoint
            && self.resolving_item_id.as_deref() == Some(ticket.item_id.as_str())
    }

    pub(crate) fn cancel_load(&mut self) {
        self.graph_generation = self.graph_generation.saturating_add(1);
        self.is_loading = false;
    }

    pub(crate) fn cancel_resolve(&mut self) {
        self.resolve_generation = self.resolve_generation.saturating_add(1);
        self.resolving_item_id = None;
    }

    pub(crate) fn strip_vault_on_lock(&mut self, storage: &Storage) {
        self.graph_generation = self.graph_generation.saturating_add(1);
        self.resolve_generation = self.resolve_generation.saturating_add(1);
        self.is_loading = false;
        self.resolving_item_id = None;
        self.includes_vault = false;
        let _ = strip_vault_nodes_from_snapshot(storage, &mut self.snapshot);
    }

    pub(crate) fn reset_for_lock_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.saturating_add(1);
        self.graph_generation = self.graph_generation.saturating_add(1);
        self.resolve_generation = self.resolve_generation.saturating_add(1);
        self.active_endpoint = None;
        self.is_loading = false;
        self.resolving_item_id = None;
        self.snapshot = GraphSnapshot::default();
        self.is_remote = false;
        self.includes_vault = false;
        self.degraded_fallback = false;
        self.notice = None;
        self.error_message = None;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiStatusTicket {
    pub epoch: u64,
    pub generation: u64,
    pub endpoint: Option<String>,
    pub item_id: String,
}

pub struct AiStatusRunner {
    pub(crate) ticket: AiStatusTicket,
    pub(crate) engine: Option<SyncEngine>,
}

impl AiStatusRunner {
    pub fn ticket(&self) -> &AiStatusTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<AiIndexStatusResponse, LinuxCoreError> {
        let Some(engine) = self.engine else {
            return Err(LinuxCoreError::Auth("sync is not configured".to_string()));
        };
        Ok(engine.get_ai_index_status(&self.ticket.item_id).await?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReindexTicket {
    pub epoch: u64,
    pub generation: u64,
    pub endpoint: Option<String>,
    pub item_id: String,
}

pub struct AiReindexRunner {
    pub(crate) ticket: AiReindexTicket,
    pub(crate) engine: Option<SyncEngine>,
}

impl AiReindexRunner {
    pub fn ticket(&self) -> &AiReindexTicket {
        &self.ticket
    }

    pub async fn run(self) -> Result<AiReindexResponse, LinuxCoreError> {
        let Some(engine) = self.engine else {
            return Err(LinuxCoreError::Auth("sync is not configured".to_string()));
        };
        Ok(engine.trigger_ai_reindex(&self.ticket.item_id).await?)
    }
}

pub struct DirectAiStatusRunner {
    pub(crate) engine: SyncEngine,
    pub(crate) item_id: String,
}

impl DirectAiStatusRunner {
    pub async fn run(self) -> Result<AiIndexStatusResponse, LinuxCoreError> {
        Ok(self.engine.get_ai_index_status(&self.item_id).await?)
    }
}

pub struct DirectAiReindexRunner {
    pub(crate) engine: SyncEngine,
    pub(crate) item_id: String,
}

impl DirectAiReindexRunner {
    pub async fn run(self) -> Result<AiReindexResponse, LinuxCoreError> {
        Ok(self.engine.trigger_ai_reindex(&self.item_id).await?)
    }
}

#[derive(Debug, Clone, Default)]
pub struct AiIndexState {
    pub active_item_id: Option<String>,
    pub status: Option<AiIndexStatusResponse>,
    pub is_loading_status: bool,
    pub is_reindexing: bool,
    pub is_vault_blocked: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    state_epoch: u64,
    status_generation: u64,
    reindex_generation: u64,
    active_endpoint: Option<String>,
}

impl AiIndexState {
    pub(crate) fn sync_endpoint(&mut self, endpoint: Option<String>) {
        if self.active_endpoint != endpoint {
            self.state_epoch = self.state_epoch.saturating_add(1);
            self.status_generation = self.status_generation.saturating_add(1);
            self.reindex_generation = self.reindex_generation.saturating_add(1);
            self.active_endpoint = endpoint;
            self.status = None;
            self.is_loading_status = false;
            self.is_reindexing = false;
            self.status_message = None;
            self.error_message = None;
        }
    }

    pub(crate) fn prepare_active_item_context(
        &mut self,
        item_id: Option<&str>,
        is_vault_blocked: bool,
    ) {
        let normalized = item_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if self.active_item_id == normalized {
            if is_vault_blocked && !self.is_vault_blocked {
                self.state_epoch = self.state_epoch.saturating_add(1);
                self.status_generation = self.status_generation.saturating_add(1);
                self.reindex_generation = self.reindex_generation.saturating_add(1);
                self.status = None;
                self.is_loading_status = false;
                self.is_reindexing = false;
                self.status_message = None;
                self.error_message = None;
            }
            self.is_vault_blocked = is_vault_blocked;
            return;
        }
        self.state_epoch = self.state_epoch.saturating_add(1);
        self.status_generation = self.status_generation.saturating_add(1);
        self.reindex_generation = self.reindex_generation.saturating_add(1);
        self.active_item_id = normalized;
        self.status = None;
        self.is_loading_status = false;
        self.is_reindexing = false;
        self.is_vault_blocked = is_vault_blocked;
        self.status_message = None;
        self.error_message = None;
    }

    pub(crate) fn begin_status(
        &mut self,
        item_id: &str,
        endpoint: Option<String>,
        is_vault_blocked: bool,
    ) -> AiStatusTicket {
        self.sync_endpoint(endpoint.clone());
        self.prepare_active_item_context(Some(item_id), is_vault_blocked);
        self.status_generation = self.status_generation.saturating_add(1);
        self.is_loading_status = true;
        self.error_message = None;
        AiStatusTicket {
            epoch: self.state_epoch,
            generation: self.status_generation,
            endpoint,
            item_id: item_id.to_string(),
        }
    }

    pub(crate) fn finish_status(
        &mut self,
        ticket: &AiStatusTicket,
        result: Result<AiIndexStatusResponse, LinuxCoreError>,
        current_endpoint: Option<&str>,
        is_vault_blocked: bool,
        bearer_token: Option<&str>,
    ) -> bool {
        if ticket.epoch != self.state_epoch
            || ticket.generation != self.status_generation
            || self.active_item_id.as_deref() != Some(ticket.item_id.as_str())
            || ticket.endpoint.as_deref() != current_endpoint
            || is_vault_blocked
        {
            return false;
        }
        self.is_loading_status = false;
        match result {
            Ok(resp) => {
                self.status = Some(resp);
                self.error_message = None;
            }
            Err(err) => {
                self.error_message = Some(sanitize_error(&err.to_string(), bearer_token));
            }
        }
        true
    }

    pub(crate) fn begin_reindex(
        &mut self,
        item_id: &str,
        endpoint: Option<String>,
        is_vault_blocked: bool,
    ) -> AiReindexTicket {
        self.sync_endpoint(endpoint.clone());
        self.prepare_active_item_context(Some(item_id), is_vault_blocked);
        self.status_generation = self.status_generation.saturating_add(1);
        self.is_loading_status = false;
        self.reindex_generation = self.reindex_generation.saturating_add(1);
        self.is_reindexing = true;
        self.status_message = None;
        self.error_message = None;
        AiReindexTicket {
            epoch: self.state_epoch,
            generation: self.reindex_generation,
            endpoint,
            item_id: item_id.to_string(),
        }
    }

    pub(crate) fn finish_reindex(
        &mut self,
        ticket: &AiReindexTicket,
        result: Result<AiReindexResponse, LinuxCoreError>,
        current_endpoint: Option<&str>,
        is_vault_blocked: bool,
        bearer_token: Option<&str>,
    ) -> bool {
        if ticket.epoch != self.state_epoch
            || ticket.generation != self.reindex_generation
            || self.active_item_id.as_deref() != Some(ticket.item_id.as_str())
            || ticket.endpoint.as_deref() != current_endpoint
            || is_vault_blocked
        {
            return false;
        }
        self.is_reindexing = false;
        match result {
            Ok(res) => {
                self.status_generation = self.status_generation.saturating_add(1);
                self.is_loading_status = false;
                let prev_revision = self.status.as_ref().map(|s| s.revision).unwrap_or(0);
                let prev_policy = self.status.as_ref().and_then(|s| s.policy_reason.clone());
                self.status = Some(AiIndexStatusResponse {
                    item_id: res.item_id.clone(),
                    ai_index_status: res.ai_index_status,
                    ai_enabled: res.ai_index_status != AiIndexStatus::Disabled,
                    policy_reason: res.reason.clone().or(prev_policy),
                    revision: prev_revision,
                    updated_at: current_epoch_ms(),
                });
                self.status_message = Some(if res.queued {
                    "Reindex queued.".to_string()
                } else {
                    res.reason
                        .clone()
                        .unwrap_or_else(|| "Reindex skipped.".to_string())
                });
                self.error_message = None;
            }
            Err(err) => {
                self.error_message = Some(sanitize_error(&err.to_string(), bearer_token));
            }
        }
        true
    }

    pub(crate) fn reset_for_lock_or_logout(&mut self) {
        self.state_epoch = self.state_epoch.saturating_add(1);
        self.status_generation = self.status_generation.saturating_add(1);
        self.reindex_generation = self.reindex_generation.saturating_add(1);
        self.active_endpoint = None;
        self.active_item_id = None;
        self.status = None;
        self.is_loading_status = false;
        self.is_reindexing = false;
        self.is_vault_blocked = false;
        self.status_message = None;
        self.error_message = None;
    }
}

pub(crate) fn run_local_search(
    storage: &Storage,
    vault_index: &Arc<Mutex<Option<VaultSearchIndex>>>,
    query: &str,
    kind: Option<ItemKind>,
    folder_id: Option<&str>,
    limit: usize,
    offset: usize,
) -> Result<Vec<WorkspaceSearchHit>, LinuxCoreError> {
    let local_hits = {
        let idx_guard = vault_index.lock().expect("vault idx lock");
        let res = storage.search_with_vault(
            &LocalSearchQuery {
                query: query.to_string(),
                kinds: kind.into_iter().collect(),
                folder_id: folder_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                tags: Vec::new(),
                date_field: DateFilterField::default(),
                date_from: None,
                date_to: None,
                limit: limit.clamp(1, 100),
                offset,
            },
            idx_guard.as_ref(),
        )?;
        res.results
    };
    let mut out = Vec::with_capacity(local_hits.len());
    for hit in local_hits {
        let is_vault = hit.encryption_mode == EncryptionMode::E2eeV1
            || storage.is_item_vault_scoped(&hit.item_id)?
            || storage.is_vault_folder(hit.folder_id.as_deref())?;
        out.push(WorkspaceSearchHit::from_local(hit, is_vault));
    }
    Ok(out)
}

pub(crate) fn is_remote_hit_vault_scoped(
    storage: &Storage,
    hit: &RemoteSearchHit,
) -> Result<bool, LinuxCoreError> {
    Ok(storage.is_item_vault_scoped(&hit.item_id)?
        || storage.is_vault_folder(hit.folder_id.as_deref())?)
}

pub(crate) fn strip_vault_nodes_from_snapshot(
    storage: &Storage,
    snapshot: &mut GraphSnapshot,
) -> Result<(), LinuxCoreError> {
    let mut kept_ids = HashSet::with_capacity(snapshot.nodes.len());
    let mut kept_nodes = Vec::with_capacity(snapshot.nodes.len());
    for node in std::mem::take(&mut snapshot.nodes) {
        let vault_scoped = node.from_vault
            || storage.is_item_vault_scoped(&node.id)?
            || storage.is_vault_folder(node.folder_id.as_deref())?;
        if vault_scoped {
            continue;
        }
        kept_ids.insert(node.id.clone());
        kept_nodes.push(node);
    }
    snapshot.nodes = kept_nodes;
    snapshot
        .edges
        .retain(|e| kept_ids.contains(&e.source) && kept_ids.contains(&e.target));
    Ok(())
}

pub(crate) fn sanitize_error(raw: &str, secret: Option<&str>) -> String {
    match secret {
        Some(tok) => redact_secret(raw, tok),
        None => raw.to_string(),
    }
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
