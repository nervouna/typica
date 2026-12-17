pub mod client;
pub mod config;
pub mod delta;
pub mod engine;
pub mod error;
pub mod outbox;
mod reconcile;
pub mod types;
pub mod ws;

pub use client::{
    DEFAULT_MULTIPART_PART_SIZE_BYTES, DEFAULT_MULTIPART_THRESHOLD_BYTES, SyncHttpClient,
    sha256_hex,
};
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
    AI_GLOBAL_ENABLED_KEY, AiGlobalPolicy, AiIndexStatusResponse, AiReindexResponse,
    BlobRangeChunk, ByteRange, CommitBlobRequest, CommitBlobResponse, ContentRange, DeltaPageStats,
    DeltaPullReport, DownloadedBlob, MultipartAbortResponse, MultipartCompletePart,
    MultipartCompleteRequest, MultipartCompleteResponse, MultipartCreateRequest,
    MultipartCreateResponse, MultipartPartResponse, MultipartPresignInfo, OutboxPushReport,
    PresignBlobRequest, PresignBlobResponse, PushConflictDetail, PushMutationOutcome,
    PushMutationResult, PushMutationStatus, PushOutcomeKind, RemoteSearchHit, RemoteSearchMode,
    RemoteSearchRequest, RemoteSearchResponse, SyncCycleReport, SyncNotification, SyncWsEvent,
    SyncWsMessage, SyncWsPong, UploadBlobResponse, UploadBlobResult, UploadThumbnailResponse,
    WatchOptions, WatchReport, WatchStopReason,
};
pub use typica_storage::{GraphEdge, GraphNode, GraphSnapshot};
pub use ws::connect_sync_ws;

pub const CRATE_NAME: &str = "typica-sync";
