pub mod client;
pub mod config;
pub mod delta;
pub mod engine;
pub mod error;
pub mod outbox;
mod reconcile;
pub mod types;
pub mod vault;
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
    DeltaPullReport, DownloadedBlob, IncompleteVaultRotation, MultipartAbortResponse,
    MultipartCompletePart, MultipartCompleteRequest, MultipartCompleteResponse,
    MultipartCreateRequest, MultipartCreateResponse, MultipartPartResponse, MultipartPresignInfo,
    OutboxPushReport, PresignBlobRequest, PresignBlobResponse, PushConflictDetail,
    PushMutationOutcome, PushMutationResult, PushMutationStatus, PushOutcomeKind,
    RekeyedRemoteRevision, RemoteSearchHit, RemoteSearchMode, RemoteSearchRequest,
    RemoteSearchResponse, RemoteVaultParams, RemoteVaultSetupRequest, RemoteVaultSetupResponse,
    SyncCycleReport, SyncNotification, SyncWsEvent, SyncWsMessage, SyncWsPong, UploadBlobResponse,
    UploadBlobResult, UploadThumbnailResponse, VaultRotationReport, WatchOptions, WatchReport,
    WatchStopReason,
};
pub use typica_storage::{GraphEdge, GraphNode, GraphSnapshot};
pub use vault::{
    SYNC_STATE_VAULT_CHECK, SYNC_STATE_VAULT_SALT, SYNC_STATE_VAULT_WRAPPED_RECOVERY,
    collect_rekeyed_remote_revisions, rotate_vault_local, rotate_vault_with_remote_sync,
    verify_remote_vault_params_match_local,
};
pub use ws::connect_sync_ws;

pub const CRATE_NAME: &str = "typica-sync";
