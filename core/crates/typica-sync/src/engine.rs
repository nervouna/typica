use crate::client::SyncHttpClient;
use crate::config::SyncEngineConfig;
use crate::delta::{current_epoch_ms, pull_delta_all};
use crate::error::SyncError;
use crate::outbox::push_outbox_all;
use crate::types::{
    DeltaPullReport, OutboxPushReport, SyncCycleReport, SyncNotification, SyncWsMessage,
    UploadBlobResult,
};
use crate::ws::connect_sync_ws;
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, Notify, broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use typica_storage::{BlobCache, Storage, exponential_backoff_ms};

pub struct SyncEngine {
    client: SyncHttpClient,
    storage: Arc<Storage>,
    config: SyncEngineConfig,
    pull_lock: Mutex<()>,
    push_lock: Mutex<()>,
    notifier: broadcast::Sender<SyncNotification>,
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
        storage.requeue_in_flight(current_epoch_ms())?;
        let (notifier, _) = broadcast::channel(256);
        Ok(Self {
            client,
            storage,
            config,
            pull_lock: Mutex::new(()),
            push_lock: Mutex::new(()),
            notifier,
        })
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
        let report = pull_delta_all(&self.client, &self.storage, &self.config.delta).await?;
        let _ = self
            .notifier
            .send(SyncNotification::DeltaSynced(report.clone()));
        Ok(report)
    }

    pub async fn push_now(&self) -> Result<OutboxPushReport, SyncError> {
        let _guard = self.push_lock.lock().await;
        let report = push_outbox_all(&self.client, &self.storage, &self.config.outbox).await?;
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

    pub fn start_background(self: &Arc<Self>) -> SyncWorkerHandle {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let outbox_notify = Arc::new(Notify::new());
        let pull_notify = Arc::new(Notify::new());

        let engine = Arc::clone(self);
        let outbox_rx = Arc::clone(&outbox_notify);
        let pull_rx = Arc::clone(&pull_notify);

        let task = tokio::spawn(async move {
            run_background_worker(engine, shutdown_rx, outbox_rx, pull_rx).await;
        });

        SyncWorkerHandle {
            shutdown_tx,
            outbox_notify,
            pull_notify,
            task: Some(task),
        }
    }

    fn emit(&self, notification: SyncNotification) {
        let _ = self.notifier.send(notification);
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

async fn run_background_worker(
    engine: Arc<SyncEngine>,
    mut shutdown_rx: watch::Receiver<bool>,
    outbox_notify: Arc<Notify>,
    pull_notify: Arc<Notify>,
) {
    let mut ever_connected = false;
    let mut reconnect_attempt: u32 = 0;

    loop {
        if *shutdown_rx.borrow() {
            return;
        }

        let connect_res = tokio::select! {
            _ = wait_for_shutdown(&mut shutdown_rx) => return,
            res = connect_sync_ws(&engine.client) => res,
        };

        let ws_stream = match connect_res {
            Ok(stream) => stream,
            Err(err) => {
                engine.emit(SyncNotification::Disconnected {
                    reason: err.to_string(),
                });
                let delay_ms = exponential_backoff_ms(
                    reconnect_attempt,
                    engine.config.ws.reconnect_base_delay_ms,
                    engine.config.ws.reconnect_max_delay_ms,
                );
                reconnect_attempt = reconnect_attempt.saturating_add(1);
                engine.emit(SyncNotification::Reconnecting {
                    attempt: reconnect_attempt,
                    delay_ms,
                });
                if sleep_or_shutdown(
                    Duration::from_millis(delay_ms.max(1) as u64),
                    &mut shutdown_rx,
                )
                .await
                {
                    return;
                }
                continue;
            }
        };

        let reported_reconnect_attempt = if ever_connected {
            reconnect_attempt.max(1)
        } else {
            0
        };
        ever_connected = true;
        reconnect_attempt = 0;
        engine.emit(SyncNotification::Connected {
            reconnect_attempt: reported_reconnect_attempt,
        });

        if engine.config.ws.sync_on_connect
            && let Err(err) = engine.sync_now().await
        {
            engine.emit(SyncNotification::Error {
                message: err.to_string(),
            });
        }

        let disconnect_reason = run_ws_session(
            &engine,
            ws_stream,
            &mut shutdown_rx,
            &outbox_notify,
            &pull_notify,
        )
        .await;

        if *shutdown_rx.borrow() {
            return;
        }

        engine.emit(SyncNotification::Disconnected {
            reason: disconnect_reason,
        });
        let delay_ms = exponential_backoff_ms(
            reconnect_attempt,
            engine.config.ws.reconnect_base_delay_ms,
            engine.config.ws.reconnect_max_delay_ms,
        );
        reconnect_attempt = reconnect_attempt.saturating_add(1);
        engine.emit(SyncNotification::Reconnecting {
            attempt: reconnect_attempt,
            delay_ms,
        });
        if sleep_or_shutdown(
            Duration::from_millis(delay_ms.max(1) as u64),
            &mut shutdown_rx,
        )
        .await
        {
            return;
        }
    }
}

async fn run_ws_session(
    engine: &SyncEngine,
    ws_stream: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    shutdown_rx: &mut watch::Receiver<bool>,
    outbox_notify: &Notify,
    pull_notify: &Notify,
) -> String {
    let (mut write, mut read) = ws_stream.split();
    let ping_interval_dur = engine.config.ws.ping_interval;
    let pong_timeout_dur = engine.config.ws.pong_timeout;
    let poll_interval_dur = engine.config.poll_interval;

    let mut ping_timer = ping_interval_dur.map(tokio::time::interval);
    if let Some(ref mut interval) = ping_timer {
        interval.tick().await;
    }
    let mut poll_timer = poll_interval_dur.map(tokio::time::interval);
    if let Some(ref mut interval) = poll_timer {
        interval.tick().await;
    }
    let mut awaiting_pong_since: Option<Instant> = None;

    loop {
        tokio::select! {
            _ = wait_for_shutdown(shutdown_rx) => {
                let _ = write.send(Message::Close(None)).await;
                return "shutdown".to_owned();
            }
            _ = outbox_notify.notified() => {
                if let Err(err) = engine.push_now().await {
                    engine.emit(SyncNotification::Error {
                        message: err.to_string(),
                    });
                } else if let Err(err) = engine.pull_now().await {
                    engine.emit(SyncNotification::Error {
                        message: err.to_string(),
                    });
                }
            }
            _ = pull_notify.notified() => {
                if let Err(err) = engine.pull_now().await {
                    engine.emit(SyncNotification::Error {
                        message: err.to_string(),
                    });
                }
            }
            _ = tick_opt(&mut ping_timer) => {
                if let (Some(sent_at), Some(timeout)) = (awaiting_pong_since, pong_timeout_dur)
                    && sent_at.elapsed() >= timeout
                {
                    let _ = write.send(Message::Close(None)).await;
                    return "pong timeout".to_owned();
                }
                if write
                    .send(Message::Text("{\"type\":\"ping\"}".into()))
                    .await
                    .is_err()
                {
                    return "ping send failed".to_owned();
                }
                if awaiting_pong_since.is_none() {
                    awaiting_pong_since = Some(Instant::now());
                }
            }
            _ = tick_opt(&mut poll_timer) => {
                if let Err(err) = engine.sync_now().await {
                    engine.emit(SyncNotification::Error {
                        message: err.to_string(),
                    });
                }
            }
            incoming = read.next() => {
                match incoming {
                    Some(Ok(Message::Text(txt))) => {
                        match SyncWsMessage::parse_text(txt.as_str()) {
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
                                awaiting_pong_since = None;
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
                    Some(Ok(Message::Ping(payload))) => {
                        if write.send(Message::Pong(payload)).await.is_err() {
                            return "pong reply failed".to_owned();
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        awaiting_pong_since = None;
                    }
                    Some(Ok(Message::Close(frame))) => {
                        return frame
                            .map(|f| f.reason.to_string())
                            .filter(|r| !r.is_empty())
                            .unwrap_or_else(|| "server closed websocket".to_owned());
                    }
                    Some(Ok(Message::Binary(_))) | Some(Ok(Message::Frame(_))) => {}
                    Some(Err(err)) => return err.to_string(),
                    None => return "websocket stream ended".to_owned(),
                }
            }
        }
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

async fn sleep_or_shutdown(duration: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = wait_for_shutdown(shutdown_rx) => true,
        _ = tokio::time::sleep(duration) => false,
    }
}
