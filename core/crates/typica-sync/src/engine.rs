use crate::client::{SyncHttpClient, validate_config_key};
use crate::config::SyncEngineConfig;
use crate::delta::{current_epoch_ms, pull_delta_all_with_vmk};
use crate::error::SyncError;
use crate::outbox::push_outbox_all_with_vmk_and_blobs;
use crate::types::{
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiIndexStatusResponse, AiReindexResponse,
    DeltaPullReport, OutboxPushReport, PushOutcomeKind, RemoteSearchRequest, RemoteSearchResponse,
    SyncCycleReport, SyncNotification, SyncWsMessage, UploadBlobResult, WatchOptions, WatchReport,
    WatchStopReason,
};
use crate::ws::connect_sync_ws;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify, broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use typica_crypto::VaultMasterKey;
use typica_model::ConfigEntry;
use typica_storage::{BlobCache, GraphSnapshot, Storage, exponential_backoff_ms};

const MAX_RETRY_SLEEP_MS: u64 = 3_600_000;
const IN_FLIGHT_POLL_MS: u64 = 200;
const IDLE_OUTBOX_POLL_MS: u64 = 250;

pub struct SyncEngine {
    client: SyncHttpClient,
    storage: Arc<Storage>,
    config: SyncEngineConfig,
    vault_vmk: std::sync::Mutex<Option<VaultMasterKey>>,
    pull_lock: Mutex<()>,
    push_lock: Mutex<()>,
    notifier: broadcast::Sender<SyncNotification>,
    push_gen_tx: watch::Sender<u64>,
}

pub struct SyncWorkerHandle {
    shutdown_tx: watch::Sender<bool>,
    outbox_notify: Arc<Notify>,
    pull_notify: Arc<Notify>,
    task: Option<JoinHandle<()>>,
}

impl SyncEngine {
    pub fn new(
        client: SyncHttpClient,
        storage: Arc<Storage>,
        config: SyncEngineConfig,
    ) -> Result<Self, SyncError> {
        storage.requeue_in_flight_with_error(
            None,
            "interrupted while in flight",
            current_epoch_ms(),
        )?;
        let (notifier, _) = broadcast::channel(256);
        let (push_gen_tx, _) = watch::channel(0u64);
        Ok(Self {
            client,
            storage,
            config,
            vault_vmk: std::sync::Mutex::new(None),
            pull_lock: Mutex::new(()),
            push_lock: Mutex::new(()),
            notifier,
            push_gen_tx,
        })
    }

    pub fn set_vault_master_key(&self, vmk: Option<VaultMasterKey>) {
        *self.vault_vmk.lock().unwrap_or_else(|e| e.into_inner()) = vmk;
    }

    pub fn vault_master_key(&self) -> Option<VaultMasterKey> {
        self.vault_vmk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn client(&self) -> &SyncHttpClient {
        &self.client
    }

    pub fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    pub fn config(&self) -> &SyncEngineConfig {
        &self.config
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SyncNotification> {
        self.notifier.subscribe()
    }

    pub async fn pull_now(&self) -> Result<DeltaPullReport, SyncError> {
        let _guard = self.pull_lock.lock().await;
        let vmk = self
            .vault_vmk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let report = pull_delta_all_with_vmk(
            &self.client,
            &self.storage,
            &self.config.delta,
            vmk.as_ref(),
        )
        .await?;
        let _ = self
            .notifier
            .send(SyncNotification::DeltaSynced(report.clone()));
        Ok(report)
    }

    pub async fn push_now(&self) -> Result<OutboxPushReport, SyncError> {
        let _guard = self.push_lock.lock().await;
        let vmk = self
            .vault_vmk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let blob_cache = self
            .config
            .blobs_dir
            .as_deref()
            .map(|dir| BlobCache::new(dir, self.config.blob_max_bytes))
            .transpose()?;
        let res = push_outbox_all_with_vmk_and_blobs(
            &self.client,
            &self.storage,
            &self.config.outbox,
            vmk.as_ref(),
            blob_cache.as_ref(),
        )
        .await;
        self.push_gen_tx
            .send_modify(|counter| *counter = counter.wrapping_add(1));
        let report = res?;
        if report.mutations_processed > 0 {
            let _ = self
                .notifier
                .send(SyncNotification::OutboxPushed(report.clone()));
        }
        Ok(report)
    }

    pub async fn sync_now(&self) -> Result<SyncCycleReport, SyncError> {
        let initial_pull = self.pull_now().await?;
        let push = self.push_now().await?;
        let local_seq = self.storage.last_synced_seq()?;
        let follow_up_pull = if push.latest_seq > local_seq {
            Some(self.pull_now().await?)
        } else {
            None
        };
        let final_seq = self.storage.last_synced_seq()?;
        Ok(SyncCycleReport {
            initial_pull,
            push,
            follow_up_pull,
            final_seq,
        })
    }

    pub async fn upload_blob(
        &self,
        bytes: &[u8],
        mime_type: &str,
        is_encrypted: bool,
        thumb_r2_key: Option<&str>,
    ) -> Result<UploadBlobResult, SyncError> {
        let result = self
            .client
            .upload_blob(bytes, mime_type, is_encrypted, thumb_r2_key)
            .await?;
        self.storage.upsert_blob_meta(&result.blob)?;
        Ok(result)
    }

    pub async fn download_blob_cached(
        &self,
        cache: &BlobCache,
        sha256: &str,
        pinned: bool,
    ) -> Result<Vec<u8>, SyncError> {
        self.client
            .download_blob_cached(&self.storage, cache, sha256, pinned, current_epoch_ms())
            .await
    }

    pub async fn fetch_remote_graph(
        &self,
        folder_id: Option<&str>,
    ) -> Result<GraphSnapshot, SyncError> {
        let raw = self.client.fetch_remote_graph(folder_id).await?;
        let mut nodes = Vec::with_capacity(raw.nodes.len());
        let mut allowed_ids = HashSet::new();
        for node in raw.nodes {
            if node.from_vault || self.is_vault_scoped_local(&node.id, node.folder_id.as_deref())? {
                continue;
            }
            allowed_ids.insert(node.id.clone());
            nodes.push(node);
        }
        let edges = raw
            .edges
            .into_iter()
            .filter(|e| allowed_ids.contains(&e.source) && allowed_ids.contains(&e.target))
            .collect();
        Ok(GraphSnapshot { nodes, edges })
    }

    pub async fn remote_search(
        &self,
        request: &RemoteSearchRequest,
    ) -> Result<RemoteSearchResponse, SyncError> {
        if !self.storage.has_any_vault_scope()? {
            return self.client.remote_search(request).await;
        }

        const PAGE_SIZE: usize = 100;
        const MAX_PAGES: usize = 100;
        let requested_limit = request.limit.clamp(1, PAGE_SIZE);
        let mut offset = 0usize;
        let mut fetched = 0usize;
        let mut eligible = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut template: Option<RemoteSearchResponse> = None;

        for _ in 0..MAX_PAGES {
            let page_req = RemoteSearchRequest {
                query: request.query.clone(),
                mode: request.mode,
                folder_id: request.folder_id.clone(),
                kind: request.kind,
                tags: request.tags.clone(),
                limit: PAGE_SIZE,
                offset,
            };
            let page = self.client.remote_search(&page_req).await?;
            let page_len = page.results.len();
            let server_total = page.total;
            if template.is_none() {
                template = Some(RemoteSearchResponse {
                    query: page.query,
                    mode_requested: page.mode_requested,
                    mode_used: page.mode_used,
                    degraded: page.degraded,
                    total: 0,
                    limit: requested_limit,
                    offset: request.offset,
                    results: Vec::new(),
                });
            }
            let mut any_new = false;
            for hit in page.results {
                if !seen_ids.insert(hit.item_id.clone()) {
                    continue;
                }
                any_new = true;
                if !self.is_vault_scoped_local(&hit.item_id, hit.folder_id.as_deref())? {
                    eligible.push(hit);
                }
            }
            fetched = fetched.saturating_add(page_len);
            if page_len == 0 || !any_new || fetched >= server_total {
                break;
            }
            offset = offset.saturating_add(page_len);
        }

        let mut resp = template.ok_or_else(|| {
            SyncError::InvalidResponse("remote search returned no pages".to_owned())
        })?;
        resp.total = eligible.len();
        resp.limit = requested_limit;
        resp.offset = request.offset;
        resp.results = eligible
            .into_iter()
            .skip(request.offset)
            .take(requested_limit)
            .collect();
        Ok(resp)
    }

    pub async fn get_ai_index_status(
        &self,
        item_id: &str,
    ) -> Result<AiIndexStatusResponse, SyncError> {
        self.ensure_item_not_vault_local(item_id)?;
        self.client.get_ai_index_status(item_id).await
    }

    pub async fn trigger_ai_reindex(&self, item_id: &str) -> Result<AiReindexResponse, SyncError> {
        self.ensure_item_not_vault_local(item_id)?;
        self.client.trigger_ai_reindex(item_id).await
    }

    pub async fn get_remote_config(&self, key: &str) -> Result<Option<ConfigEntry>, SyncError> {
        let trimmed = validate_config_key(key)?;
        let res = self.client.get_remote_config(trimmed).await?;
        if !self.storage.has_pending_config_outbox(trimmed)? {
            match &res {
                Some(entry) => self.storage.upsert_config_from_sync(entry)?,
                None => {
                    let _ = self.storage.delete_config(trimmed)?;
                }
            }
        }
        Ok(res)
    }

    pub async fn put_remote_config(
        &self,
        key: &str,
        value_json: &str,
        base_revision: Option<u64>,
    ) -> Result<ConfigEntry, SyncError> {
        let entry = self
            .client
            .put_remote_config(key, value_json, base_revision)
            .await?;
        self.storage.upsert_config_from_sync(&entry)?;
        Ok(entry)
    }

    pub async fn get_ai_global_enabled(&self) -> Result<AiGlobalPolicy, SyncError> {
        let entry = self.get_remote_config(AI_GLOBAL_ENABLED_KEY).await?;
        Ok(AiGlobalPolicy::from_config_entry(entry.as_ref()))
    }

    pub async fn set_ai_global_enabled(
        &self,
        enabled: bool,
        base_revision: Option<u64>,
    ) -> Result<AiGlobalPolicy, SyncError> {
        let entry = self
            .put_remote_config(
                AI_GLOBAL_ENABLED_KEY,
                if enabled { "true" } else { "false" },
                base_revision,
            )
            .await?;
        Ok(AiGlobalPolicy::from_config_entry(Some(&entry)))
    }

    pub fn get_cached_config(&self, key: &str) -> Result<Option<ConfigEntry>, SyncError> {
        let trimmed = validate_config_key(key)?;
        Ok(self.storage.get_config(trimmed)?)
    }

    pub fn list_cached_configs(&self, prefix: Option<&str>) -> Result<Vec<ConfigEntry>, SyncError> {
        Ok(self.storage.list_configs(prefix)?)
    }

    pub fn get_cached_ai_global_enabled(&self) -> Result<AiGlobalPolicy, SyncError> {
        let entry = self.storage.get_config(AI_GLOBAL_ENABLED_KEY)?;
        Ok(AiGlobalPolicy::from_config_entry(entry.as_ref()))
    }

    fn is_vault_scoped_local(
        &self,
        item_id: &str,
        folder_id: Option<&str>,
    ) -> Result<bool, SyncError> {
        Ok(self.storage.is_vault_folder(folder_id)?
            || self.storage.is_item_vault_scoped(item_id)?)
    }

    fn ensure_item_not_vault_local(&self, item_id: &str) -> Result<(), SyncError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Err(SyncError::InvalidRequest(
                "item_id must not be empty".to_owned(),
            ));
        }
        if self.storage.is_item_vault_scoped(trimmed)? {
            return Err(SyncError::VaultForbidden(format!(
                "encrypted or vault-scoped item {trimmed} is excluded from remote AI indexing"
            )));
        }
        Ok(())
    }

    pub fn start_background(self: &Arc<Self>) -> SyncWorkerHandle {
        self.start_background_with_mode(false)
    }

    fn start_background_with_mode(self: &Arc<Self>, pull_only: bool) -> SyncWorkerHandle {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let outbox_notify = Arc::new(Notify::new());
        let pull_notify = Arc::new(Notify::new());

        let engine = Arc::clone(self);
        let outbox_rx = Arc::clone(&outbox_notify);
        let pull_rx = Arc::clone(&pull_notify);

        let task = tokio::spawn(async move {
            run_background_worker(engine, shutdown_rx, outbox_rx, pull_rx, pull_only).await;
        });

        SyncWorkerHandle {
            shutdown_tx,
            outbox_notify,
            pull_notify,
            task: Some(task),
        }
    }

    pub async fn watch(
        self: &Arc<Self>,
        options: WatchOptions,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<WatchReport, SyncError> {
        self.watch_with_callback(options, shutdown_rx, |_| {}).await
    }

    pub async fn watch_with_callback<F>(
        self: &Arc<Self>,
        options: WatchOptions,
        mut shutdown_rx: watch::Receiver<bool>,
        mut on_notification: F,
    ) -> Result<WatchReport, SyncError>
    where
        F: FnMut(&SyncNotification),
    {
        if options.max_events == Some(0) {
            return Ok(WatchReport {
                final_seq: self.storage.last_synced_seq()?,
                stop_reason: WatchStopReason::MaxEvents,
                ..Default::default()
            });
        }
        if *shutdown_rx.borrow() {
            return Ok(WatchReport {
                final_seq: self.storage.last_synced_seq()?,
                stop_reason: WatchStopReason::Shutdown,
                ..Default::default()
            });
        }

        let mut rx = self.subscribe();
        let handle = self.start_background_with_mode(options.pull_only);
        let mut report = WatchReport::default();
        let mut target_ws_seq: u64 = 0;

        let timeout_sleep: Pin<Box<dyn Future<Output = ()> + Send>> = match options.timeout {
            Some(dur) => Box::pin(tokio::time::sleep(dur)),
            None => Box::pin(std::future::pending()),
        };
        tokio::pin!(timeout_sleep);

        loop {
            let step_stop = tokio::select! {
                _ = wait_for_shutdown(&mut shutdown_rx) => Some(WatchStopReason::Shutdown),
                _ = &mut timeout_sleep => Some(WatchStopReason::Timeout),
                recv = rx.recv() => match recv {
                    Ok(note) => {
                        on_notification(&note);
                        match &note {
                            SyncNotification::WsEvent(ev) => {
                                report.events_received += 1;
                                target_ws_seq = target_ws_seq.max(ev.seq);
                            }
                            SyncNotification::DeltaSynced(delta) => {
                                report.deltas_pulled += 1;
                                report.entries_applied += delta.entries_applied;
                            }
                            SyncNotification::OutboxPushed(push) => {
                                record_outbox_push(&mut report, push);
                            }
                            SyncNotification::Reconnecting { .. } => {
                                report.reconnect_count = report.reconnect_count.saturating_add(1);
                            }
                            _ => {}
                        }
                        if let Some(max) = options.max_events
                            && report.events_received >= max
                            && self.storage.last_synced_seq()? >= target_ws_seq
                        {
                            Some(WatchStopReason::MaxEvents)
                        } else {
                            None
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(max) = options.max_events
                            && report.events_received >= max
                            && self.storage.last_synced_seq()? >= target_ws_seq
                        {
                            Some(WatchStopReason::MaxEvents)
                        } else {
                            None
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => Some(WatchStopReason::Completed),
                }
            };

            if let Some(reason) = step_stop {
                report.stop_reason = reason;
                break;
            }
        }

        handle.shutdown().await;
        while let Ok(note) = rx.try_recv() {
            match &note {
                SyncNotification::DeltaSynced(delta) => {
                    on_notification(&note);
                    report.deltas_pulled += 1;
                    report.entries_applied += delta.entries_applied;
                }
                SyncNotification::OutboxPushed(push) => {
                    on_notification(&note);
                    record_outbox_push(&mut report, push);
                }
                SyncNotification::Reconnecting { .. } => {
                    on_notification(&note);
                    report.reconnect_count = report.reconnect_count.saturating_add(1);
                }
                SyncNotification::Error { .. } => {
                    on_notification(&note);
                }
                _ => {}
            }
        }
        report.final_seq = self.storage.last_synced_seq()?;
        Ok(report)
    }

    fn emit(&self, notification: SyncNotification) {
        let _ = self.notifier.send(notification);
    }
}

fn record_outbox_push(report: &mut WatchReport, push: &OutboxPushReport) {
    report.pushed_acked += push.applied_count;
    report.pushed_rejected += push.mutations_processed.saturating_sub(push.applied_count);
    report.pushed_conflicts += push.conflict_count;
    for outcome in &push.outcomes {
        if let PushOutcomeKind::Conflict {
            conflict_item_id: Some(cid),
            ..
        } = &outcome.kind
        {
            report.conflict_item_ids.push(cid.clone());
        }
    }
}

impl SyncWorkerHandle {
    pub fn notify_outbox(&self) {
        self.outbox_notify.notify_one();
    }

    pub fn notify_pull(&self) {
        self.pull_notify.notify_one();
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        self.outbox_notify.notify_one();
        self.pull_notify.notify_one();
        if let Some(handle) = self.task.take() {
            let _ = handle.await;
        }
    }
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;
type WsSource = futures_util::stream::SplitStream<WsStream>;
type ConnectFut = Pin<Box<dyn Future<Output = Result<WsStream, SyncError>> + Send>>;

enum WsPhase {
    Connecting(ConnectFut),
    WaitingReconnect(Pin<Box<tokio::time::Sleep>>),
    Connected {
        write: WsSink,
        read: WsSource,
        ping_timer: Option<tokio::time::Interval>,
        awaiting_pong_since: Option<Instant>,
    },
}

enum WsStep {
    ConnectFinished(Box<Result<WsStream, SyncError>>),
    ReconnectReady,
    PingTick,
    Incoming(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
}

enum WorkerEvent {
    Shutdown,
    OutboxNotified,
    RetryDue,
    ExternalPush,
    PullNotified,
    PollTick,
    Ws(WsStep),
}

impl WsPhase {
    fn new_connecting(client: &SyncHttpClient) -> Self {
        let client = client.clone();
        Self::Connecting(Box::pin(async move { connect_sync_ws(&client).await }))
    }

    async fn next_step(&mut self) -> WsStep {
        match self {
            Self::Connecting(fut) => WsStep::ConnectFinished(Box::new(fut.as_mut().await)),
            Self::WaitingReconnect(sleep) => {
                sleep.as_mut().await;
                WsStep::ReconnectReady
            }
            Self::Connected {
                read, ping_timer, ..
            } => {
                tokio::select! {
                    _ = tick_opt(ping_timer) => WsStep::PingTick,
                    incoming = read.next() => WsStep::Incoming(incoming),
                }
            }
        }
    }

    async fn close_if_connected(&mut self) {
        if let Self::Connected { write, .. } = self {
            let _ = write.send(Message::Close(None)).await;
        }
    }
}

async fn run_background_worker(
    engine: Arc<SyncEngine>,
    mut shutdown_rx: watch::Receiver<bool>,
    outbox_notify: Arc<Notify>,
    pull_notify: Arc<Notify>,
    pull_only: bool,
) {
    if *shutdown_rx.borrow() {
        return;
    }

    let mut poll_timer = engine.config.poll_interval.map(|dur| {
        let mut interval = tokio::time::interval(dur.max(Duration::from_millis(1)));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval
    });
    if let Some(ref mut interval) = poll_timer {
        interval.tick().await;
    }

    let mut ever_connected = false;
    let mut reconnect_attempt: u32 = 0;
    let mut retry_state = OutboxRetryState::new(&engine);
    let mut ws_phase = WsPhase::new_connecting(&engine.client);

    loop {
        if *shutdown_rx.borrow() {
            ws_phase.close_if_connected().await;
            return;
        }

        let retry_deadline = if pull_only {
            None
        } else {
            retry_state.next_deadline(&engine)
        };
        let retry_sleep = sleep_until_opt(retry_deadline);
        tokio::pin!(retry_sleep);

        let event = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => WorkerEvent::Shutdown,
            ws_step = ws_phase.next_step() => WorkerEvent::Ws(ws_step),
            _ = notify_if_enabled(&outbox_notify, !pull_only) => WorkerEvent::OutboxNotified,
            _ = &mut retry_sleep => WorkerEvent::RetryDue,
            _ = wait_external_push_if_enabled(&mut retry_state, !pull_only) => WorkerEvent::ExternalPush,
            _ = pull_notify.notified() => WorkerEvent::PullNotified,
            _ = tick_opt(&mut poll_timer) => WorkerEvent::PollTick,
        };

        match event {
            WorkerEvent::Shutdown => {
                ws_phase.close_if_connected().await;
                return;
            }
            WorkerEvent::OutboxNotified => {
                if !pull_only {
                    execute_session_push(&engine, true, &mut retry_state).await;
                }
            }
            WorkerEvent::RetryDue => {
                if !pull_only {
                    retry_state.idle_poll_at = None;
                    if !matches!(engine.storage.count_outbox_pending(), Ok(0)) {
                        execute_session_push(&engine, false, &mut retry_state).await;
                    }
                }
            }
            WorkerEvent::ExternalPush => {}
            WorkerEvent::PullNotified => {
                execute_pull_only(&engine).await;
            }
            WorkerEvent::PollTick => {
                if pull_only {
                    execute_pull_only(&engine).await;
                } else {
                    execute_sync_now(&engine, &mut retry_state, true).await;
                }
            }
            WorkerEvent::Ws(ws_step) => {
                let should_exit = handle_ws_step(
                    &engine,
                    &mut ws_phase,
                    ws_step,
                    &mut ever_connected,
                    &mut reconnect_attempt,
                    &mut retry_state,
                    &shutdown_rx,
                    pull_only,
                )
                .await;
                if should_exit {
                    return;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_ws_step(
    engine: &SyncEngine,
    ws_phase: &mut WsPhase,
    ws_step: WsStep,
    ever_connected: &mut bool,
    reconnect_attempt: &mut u32,
    retry_state: &mut OutboxRetryState,
    shutdown_rx: &watch::Receiver<bool>,
    pull_only: bool,
) -> bool {
    match ws_step {
        WsStep::ConnectFinished(res) => match *res {
            Ok(mut ws_stream) => {
                let reported_reconnect_attempt = if *ever_connected {
                    (*reconnect_attempt).max(1)
                } else {
                    0
                };
                *ever_connected = true;
                *reconnect_attempt = 0;
                engine.emit(SyncNotification::Connected {
                    reconnect_attempt: reported_reconnect_attempt,
                });

                if engine.config.ws.sync_on_connect {
                    if pull_only {
                        execute_pull_only(engine).await;
                    } else {
                        execute_sync_now(engine, retry_state, false).await;
                    }
                }
                if *shutdown_rx.borrow() {
                    let _ = ws_stream.close(None).await;
                    return true;
                }

                let (write, read) = ws_stream.split();
                let mut ping_timer = engine.config.ws.ping_interval.map(|dur| {
                    let mut interval = tokio::time::interval(dur.max(Duration::from_millis(1)));
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    interval
                });
                if let Some(ref mut interval) = ping_timer {
                    interval.tick().await;
                }
                *ws_phase = WsPhase::Connected {
                    write,
                    read,
                    ping_timer,
                    awaiting_pong_since: None,
                };
            }
            Err(err) => {
                enter_reconnect_wait(engine, ws_phase, reconnect_attempt, err.to_string());
            }
        },
        WsStep::ReconnectReady => {
            *ws_phase = WsPhase::new_connecting(&engine.client);
        }
        WsStep::PingTick => {
            let disconnect_reason = match ws_phase {
                WsPhase::Connected {
                    write,
                    awaiting_pong_since,
                    ..
                } => handle_ws_ping(engine, write, awaiting_pong_since).await,
                _ => None,
            };
            if let Some(reason) = disconnect_reason {
                enter_reconnect_wait(engine, ws_phase, reconnect_attempt, reason);
            }
        }
        WsStep::Incoming(incoming) => {
            let disconnect_reason = match ws_phase {
                WsPhase::Connected {
                    write,
                    awaiting_pong_since,
                    ..
                } => handle_ws_incoming(engine, write, awaiting_pong_since, incoming).await,
                _ => None,
            };
            if let Some(reason) = disconnect_reason {
                enter_reconnect_wait(engine, ws_phase, reconnect_attempt, reason);
            }
        }
    }
    false
}

fn enter_reconnect_wait(
    engine: &SyncEngine,
    ws_phase: &mut WsPhase,
    reconnect_attempt: &mut u32,
    reason: String,
) {
    engine.emit(SyncNotification::Disconnected { reason });
    let delay_ms = exponential_backoff_ms(
        *reconnect_attempt,
        engine.config.ws.reconnect_base_delay_ms,
        engine.config.ws.reconnect_max_delay_ms,
    );
    *reconnect_attempt = reconnect_attempt.saturating_add(1);
    engine.emit(SyncNotification::Reconnecting {
        attempt: *reconnect_attempt,
        delay_ms,
    });
    *ws_phase = WsPhase::WaitingReconnect(Box::pin(tokio::time::sleep(Duration::from_millis(
        delay_ms.max(1) as u64,
    ))));
}

async fn handle_ws_ping(
    engine: &SyncEngine,
    write: &mut WsSink,
    awaiting_pong_since: &mut Option<Instant>,
) -> Option<String> {
    if let (Some(sent_at), Some(timeout)) = (*awaiting_pong_since, engine.config.ws.pong_timeout)
        && sent_at.elapsed() >= timeout
    {
        let _ = write.send(Message::Close(None)).await;
        return Some("pong timeout".to_owned());
    }
    if write
        .send(Message::Text("{\"type\":\"ping\"}".into()))
        .await
        .is_err()
    {
        return Some("ping send failed".to_owned());
    }
    if awaiting_pong_since.is_none() {
        *awaiting_pong_since = Some(Instant::now());
    }
    None
}

async fn handle_ws_incoming(
    engine: &SyncEngine,
    write: &mut WsSink,
    awaiting_pong_since: &mut Option<Instant>,
    incoming: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
) -> Option<String> {
    match incoming {
        Some(Ok(Message::Text(txt))) => {
            handle_ws_text(engine, awaiting_pong_since, txt.as_str()).await;
            None
        }
        Some(Ok(Message::Ping(payload))) => {
            if write.send(Message::Pong(payload)).await.is_err() {
                Some("pong reply failed".to_owned())
            } else {
                None
            }
        }
        Some(Ok(Message::Pong(_))) => {
            *awaiting_pong_since = None;
            None
        }
        Some(Ok(Message::Close(frame))) => Some(
            frame
                .map(|f| f.reason.to_string())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "server closed websocket".to_owned()),
        ),
        Some(Ok(Message::Binary(_))) | Some(Ok(Message::Frame(_))) => None,
        Some(Err(err)) => Some(err.to_string()),
        None => Some("websocket stream ended".to_owned()),
    }
}

async fn handle_ws_text(engine: &SyncEngine, awaiting_pong_since: &mut Option<Instant>, txt: &str) {
    match SyncWsMessage::parse_text(txt) {
        Ok(SyncWsMessage::Event(ev)) => {
            engine.emit(SyncNotification::WsEvent(ev.clone()));
            match engine.storage.last_synced_seq() {
                Ok(local_seq) => {
                    if ev.seq > local_seq {
                        if ev.seq > local_seq.saturating_add(1) {
                            engine.emit(SyncNotification::GapDetected {
                                expected_min_seq: local_seq.saturating_add(1),
                                received_seq: ev.seq,
                            });
                        }
                        if let Err(err) = engine.pull_now().await {
                            engine.emit(SyncNotification::Error {
                                message: err.to_string(),
                            });
                        }
                    }
                }
                Err(err) => {
                    engine.emit(SyncNotification::Error {
                        message: err.to_string(),
                    });
                }
            }
        }
        Ok(SyncWsMessage::Pong(pong)) => {
            *awaiting_pong_since = None;
            match engine.storage.last_synced_seq() {
                Ok(local_seq) if pong.last_seq > local_seq => {
                    engine.emit(SyncNotification::PongSeqBehind {
                        local_seq,
                        remote_seq: pong.last_seq,
                    });
                    if let Err(err) = engine.pull_now().await {
                        engine.emit(SyncNotification::Error {
                            message: err.to_string(),
                        });
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    engine.emit(SyncNotification::Error {
                        message: err.to_string(),
                    });
                }
            }
        }
        Err(err) => {
            engine.emit(SyncNotification::Error {
                message: err.to_string(),
            });
        }
    }
}

struct OutboxRetryState {
    consecutive_errors: u32,
    min_not_before: Option<Instant>,
    idle_poll_at: Option<Instant>,
    push_gen_rx: watch::Receiver<u64>,
    seen_push_gen: u64,
}

impl OutboxRetryState {
    fn new(engine: &SyncEngine) -> Self {
        let mut push_gen_rx = engine.push_gen_tx.subscribe();
        let seen_push_gen = *push_gen_rx.borrow_and_update();
        Self {
            consecutive_errors: 0,
            min_not_before: None,
            idle_poll_at: None,
            push_gen_rx,
            seen_push_gen,
        }
    }

    fn mark_push_gen_seen(&mut self) {
        self.seen_push_gen = *self.push_gen_rx.borrow_and_update();
    }

    async fn wait_external_push(&mut self) {
        while *self.push_gen_rx.borrow_and_update() == self.seen_push_gen {
            if self.push_gen_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        self.seen_push_gen = *self.push_gen_rx.borrow_and_update();
    }

    fn record_error(&mut self, engine: &SyncEngine) {
        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        let backoff_ms = exponential_backoff_ms(
            self.consecutive_errors.saturating_sub(1),
            engine.config.outbox.base_backoff_ms,
            engine.config.outbox.max_backoff_ms,
        );
        self.min_not_before =
            Some(Instant::now() + Duration::from_millis(backoff_ms.max(10) as u64));
    }

    fn update_floor_after_push(&mut self, engine: &SyncEngine, report: &OutboxPushReport) {
        let no_forward_progress =
            report.applied_count == 0 && report.conflict_count == 0 && report.failed_count == 0;
        if no_forward_progress {
            let still_due_now = match head_pending_retry_at(&engine.storage) {
                Ok(Some(ts)) => ts <= current_epoch_ms(),
                Ok(None) => engine.storage.count_outbox_pending().unwrap_or(0) > 0,
                Err(_) => true,
            };
            if still_due_now {
                let floor_ms = engine.config.outbox.base_backoff_ms.clamp(10, 100) as u64;
                self.min_not_before = Some(Instant::now() + Duration::from_millis(floor_ms));
                return;
            }
        }
        self.min_not_before = None;
    }

    fn next_deadline(&mut self, engine: &SyncEngine) -> Option<Instant> {
        let pending_count = match engine.storage.count_outbox_pending() {
            Ok(count) => count,
            Err(err) => {
                engine.emit(SyncNotification::Error {
                    message: err.to_string(),
                });
                self.record_error(engine);
                return self.min_not_before;
            }
        };
        if pending_count == 0 {
            self.consecutive_errors = 0;
            self.min_not_before = None;
            let now_instant = Instant::now();
            if let Some(at) = self.idle_poll_at
                && at > now_instant
            {
                return Some(at);
            }
            let next = now_instant + Duration::from_millis(IDLE_OUTBOX_POLL_MS);
            self.idle_poll_at = Some(next);
            return Some(next);
        }
        self.idle_poll_at = None;

        let head = match engine.storage.peek_outbox(1, i64::MAX) {
            Ok(entries) => entries.into_iter().next(),
            Err(err) => {
                engine.emit(SyncNotification::Error {
                    message: err.to_string(),
                });
                self.record_error(engine);
                return self.min_not_before;
            }
        };

        let now_instant = Instant::now();
        let db_deadline = match head {
            Some(entry) => {
                let remaining_ms = entry.next_retry_at.saturating_sub(current_epoch_ms());
                if remaining_ms > 0 {
                    now_instant
                        + Duration::from_millis((remaining_ms as u64).min(MAX_RETRY_SLEEP_MS))
                } else {
                    now_instant
                }
            }
            None => now_instant + Duration::from_millis(IN_FLIGHT_POLL_MS),
        };

        match self.min_not_before {
            Some(floor) if floor > db_deadline => Some(floor),
            _ => Some(db_deadline),
        }
    }
}

fn head_pending_retry_at(storage: &Storage) -> Result<Option<i64>, SyncError> {
    if storage.count_outbox_pending()? == 0 {
        return Ok(None);
    }
    let entries = storage.peek_outbox(1, i64::MAX)?;
    Ok(entries.into_iter().next().map(|e| e.next_retry_at))
}

async fn execute_sync_now(
    engine: &SyncEngine,
    retry_state: &mut OutboxRetryState,
    record_any_pending_error: bool,
) {
    let sync_res = engine.sync_now().await;
    retry_state.mark_push_gen_seen();
    match sync_res {
        Ok(report) => {
            retry_state.consecutive_errors = 0;
            retry_state.update_floor_after_push(engine, &report.push);
        }
        Err(err) => {
            engine.emit(SyncNotification::Error {
                message: err.to_string(),
            });
            if err.is_unauthorized()
                || (record_any_pending_error
                    && matches!(engine.storage.count_outbox_pending(), Ok(c) if c > 0))
            {
                retry_state.record_error(engine);
            }
        }
    }
}

async fn execute_session_push(
    engine: &SyncEngine,
    pull_when_empty: bool,
    retry_state: &mut OutboxRetryState,
) {
    let res = engine.push_now().await;
    retry_state.mark_push_gen_seen();
    match res {
        Ok(report) => {
            retry_state.consecutive_errors = 0;
            retry_state.update_floor_after_push(engine, &report);
            let should_pull = report.applied_count > 0
                || report.conflict_count > 0
                || (pull_when_empty && report.mutations_processed == 0);
            if should_pull && let Err(err) = engine.pull_now().await {
                engine.emit(SyncNotification::Error {
                    message: err.to_string(),
                });
            }
        }
        Err(err) => {
            engine.emit(SyncNotification::Error {
                message: err.to_string(),
            });
            retry_state.record_error(engine);
        }
    }
}

async fn execute_pull_only(engine: &SyncEngine) {
    if let Err(err) = engine.pull_now().await {
        engine.emit(SyncNotification::Error {
            message: err.to_string(),
        });
    }
}

async fn notify_if_enabled(notify: &Notify, enabled: bool) {
    if enabled {
        notify.notified().await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn wait_external_push_if_enabled(retry_state: &mut OutboxRetryState, enabled: bool) {
    if enabled {
        retry_state.wait_external_push().await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

async fn tick_opt(timer: &mut Option<tokio::time::Interval>) {
    match timer {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    while !*shutdown_rx.borrow() {
        if shutdown_rx.changed().await.is_err() {
            return;
        }
    }
}
