use crate::error::StorageError;
use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

pub const CURRENT_SCHEMA_VERSION: i64 = 2;

const MIGRATION_0001: &str = r#"
CREATE TABLE IF NOT EXISTS folders (
  id TEXT PRIMARY KEY,
  parent_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
  name TEXT NOT NULL,
  icon TEXT,
  sort_order INTEGER NOT NULL DEFAULT 0,
  is_vault INTEGER NOT NULL DEFAULT 0,
  ai_index_policy TEXT NOT NULL DEFAULT 'inherit',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_folders_parent ON folders(parent_id) WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS blobs (
  sha256 TEXT PRIMARY KEY,
  r2_key TEXT NOT NULL UNIQUE,
  mime_type TEXT NOT NULL,
  byte_size INTEGER NOT NULL,
  is_encrypted INTEGER NOT NULL DEFAULT 0,
  thumb_r2_key TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS items (
  id TEXT PRIMARY KEY,
  folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
  kind TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  title TEXT NOT NULL DEFAULT '',
  content_inline TEXT,
  blob_sha256 TEXT REFERENCES blobs(sha256),
  byte_size INTEGER NOT NULL DEFAULT 0,
  metadata_json TEXT NOT NULL DEFAULT '{}',
  extracted_text TEXT,
  encryption_mode TEXT NOT NULL DEFAULT 'none',
  encryption_meta_json TEXT,
  ai_index_status TEXT NOT NULL DEFAULT 'pending',
  revision INTEGER NOT NULL DEFAULT 1,
  pinned INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_items_folder ON items(folder_id) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_items_kind ON items(kind) WHERE deleted_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_items_updated ON items(updated_at DESC);

CREATE TABLE IF NOT EXISTS item_revisions (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL,
  kind TEXT,
  mime_type TEXT,
  title TEXT NOT NULL,
  content_inline TEXT,
  blob_sha256 TEXT,
  metadata_json TEXT NOT NULL,
  encryption_mode TEXT NOT NULL DEFAULT 'none',
  encryption_meta_json TEXT,
  actor TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  UNIQUE(item_id, revision)
);

CREATE TABLE IF NOT EXISTS tags (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  color TEXT,
  created_at INTEGER NOT NULL,
  deleted_at INTEGER
);

CREATE TABLE IF NOT EXISTS item_tags (
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  PRIMARY KEY (item_id, tag_id)
);

CREATE TABLE IF NOT EXISTS item_links (
  source_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  target_item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
  link_type TEXT NOT NULL DEFAULT 'reference',
  context_snippet TEXT,
  PRIMARY KEY (source_item_id, target_item_id, link_type)
);
CREATE INDEX IF NOT EXISTS idx_item_links_target ON item_links(target_item_id);

CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
  item_id UNINDEXED,
  title,
  content,
  extracted_text,
  tags,
  tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TABLE IF NOT EXISTS config_entries (
  key TEXT PRIMARY KEY,
  value_json TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_state (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mutation_outbox (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  client_mutation_id TEXT NOT NULL UNIQUE,
  entity_type TEXT NOT NULL,
  entity_id TEXT,
  op TEXT NOT NULL,
  base_revision INTEGER,
  permanent INTEGER NOT NULL DEFAULT 0,
  data_json TEXT,
  payload_json TEXT,
  status TEXT NOT NULL DEFAULT 'pending',
  attempt_count INTEGER NOT NULL DEFAULT 0,
  next_retry_at INTEGER NOT NULL DEFAULT 0,
  last_error TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_outbox_status_retry ON mutation_outbox(status, next_retry_at, id);

CREATE TABLE IF NOT EXISTS blob_cache_entries (
  sha256 TEXT PRIMARY KEY,
  byte_size INTEGER NOT NULL,
  relative_path TEXT NOT NULL,
  pinned INTEGER NOT NULL DEFAULT 0,
  last_accessed_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_blob_cache_lru ON blob_cache_entries(pinned, last_accessed_at ASC, created_at ASC);
"#;

pub fn configure_connection(conn: &Connection, file_backed: bool) -> Result<(), StorageError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = 67108864;",
    )?;
    if file_backed {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
    }
    Ok(())
}

pub(crate) fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn apply_migrations(conn: &mut Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
           version INTEGER PRIMARY KEY,
           name TEXT NOT NULL,
           applied_at INTEGER NOT NULL
         );",
    )?;

    let current_version: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?;

    if current_version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_0001)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![1i64, "0001_initial", current_epoch_ms()],
        )?;
        tx.commit()?;
    }

    if current_version < 2 {
        let tx = conn.transaction()?;
        crate::storage::rebuild_persistent_fts_tx(&tx)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, applied_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![2i64, "0002_fts_trailing_cjk_backfill", current_epoch_ms()],
        )?;
        tx.commit()?;
    }

    Ok(())
}
