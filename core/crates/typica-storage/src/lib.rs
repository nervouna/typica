pub mod blob_cache;
pub mod error;
pub mod fts;
pub mod models;
pub mod outbox;
pub mod schema;
pub mod storage;
pub mod vault_index;

pub use blob_cache::BlobCache;
pub use error::StorageError;
pub use fts::{
    augment_text_for_fts, augment_text_with_cjk_bigrams, build_fts_match_query,
    build_search_snippet, extract_cjk_bigrams, extract_cjk_fts_tokens, is_cjk_char,
};
pub use models::{
    BlobCacheEntry, BlobCacheStats, DateFilterField, EvictionReport, GraphEdge, GraphNode,
    GraphSnapshot, ItemFilter, LocalSearchHit, LocalSearchQuery, LocalSearchResult, OutboxEntry,
    OutboxStatus,
};
pub use outbox::exponential_backoff_ms;
pub use schema::CURRENT_SCHEMA_VERSION;
pub use storage::{Storage, VaultTransitionOptions};
pub use vault_index::VaultSearchIndex;

pub const CRATE_NAME: &str = "typica-storage";
