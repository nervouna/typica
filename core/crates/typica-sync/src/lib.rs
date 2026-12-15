pub mod client;
pub mod config;
pub mod delta;
pub mod engine;
pub mod error;
pub mod outbox;
mod reconcile;
pub mod types;
pub mod ws;

pub use client::{SyncHttpClient, sha256_hex};
pub use config::{
    DeltaPullConfig, OutboxPushConfig, SyncClientConfig, SyncEngineConfig, WsListenerConfig,
};
pub use delta::{
    apply_delta_page, apply_delta_page_with_vmk, pull_delta_all, pull_delta_all_with_vmk,
    pull_delta_once, pull_delta_once_with_vmk,
};
pub use engine::{SyncEngine, SyncWorkerHandle};
pub use error::SyncError;
pub use outbox::{
    push_outbox_all, push_outbox_all_with_vmk, push_outbox_once, push_outbox_once_with_vmk,
};
pub use types::{
    BlobRangeChunk, ByteRange, CommitBlobRequest, CommitBlobResponse, ContentRange, DeltaPageStats,
    DeltaPullReport, DownloadedBlob, OutboxPushReport, PresignBlobRequest, PresignBlobResponse,
    PushConflictDetail, PushMutationOutcome, PushMutationResult, PushMutationStatus,
    PushOutcomeKind, SyncCycleReport, SyncNotification, SyncWsEvent, SyncWsMessage, SyncWsPong,
    UploadBlobResponse, UploadBlobResult,
};
pub use ws::connect_sync_ws;

pub const CRATE_NAME: &str = "typica-sync";
