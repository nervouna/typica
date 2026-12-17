use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncClientConfig {
    pub base_url: String,
    pub bearer_token: Option<String>,
    pub request_timeout: Duration,
    pub connect_timeout: Duration,
}

impl SyncClientConfig {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            bearer_token: None,
            request_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
        }
    }

    pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(token.into());
        self
    }

    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    pub fn with_connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeltaPullConfig {
    pub page_limit: usize,
    pub folder_id: Option<String>,
}

impl Default for DeltaPullConfig {
    fn default() -> Self {
        Self {
            page_limit: 200,
            folder_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxPushConfig {
    pub batch_size: usize,
    pub base_backoff_ms: i64,
    pub max_backoff_ms: i64,
    pub max_attempts: Option<u32>,
    pub prune_acked: bool,
}

impl Default for OutboxPushConfig {
    fn default() -> Self {
        Self {
            batch_size: 50,
            base_backoff_ms: 500,
            max_backoff_ms: 60_000,
            max_attempts: None,
            prune_acked: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsListenerConfig {
    pub ping_interval: Option<Duration>,
    pub pong_timeout: Option<Duration>,
    pub reconnect_base_delay_ms: i64,
    pub reconnect_max_delay_ms: i64,
    pub sync_on_connect: bool,
}

impl Default for WsListenerConfig {
    fn default() -> Self {
        Self {
            ping_interval: Some(Duration::from_secs(30)),
            pong_timeout: Some(Duration::from_secs(10)),
            reconnect_base_delay_ms: 500,
            reconnect_max_delay_ms: 30_000,
            sync_on_connect: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncEngineConfig {
    pub delta: DeltaPullConfig,
    pub outbox: OutboxPushConfig,
    pub ws: WsListenerConfig,
    pub poll_interval: Option<Duration>,
    pub blobs_dir: Option<PathBuf>,
    pub blob_max_bytes: u64,
}
