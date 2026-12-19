use crate::error::StorageError;
use crate::fts::{augment_text_for_fts, build_fts_match_query, build_search_snippet};
use crate::models::{
    DateFilterField, GraphEdge, GraphNode, GraphSnapshot, ItemFilter, LocalSearchHit,
    LocalSearchQuery, LocalSearchResult,
};
use crate::outbox::{enqueue_outbox_tx_with_retry, has_pending_or_newer_item_outbox_tx};
use crate::schema::{apply_migrations, configure_connection, current_epoch_ms};
use crate::vault_index::VaultSearchIndex;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, params_from_iter};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use typica_crypto::{
    DecryptedItemData, EncryptionMeta, ItemDek, VaultMasterKey, decrypt_conflict_copy_inline_item,
    decrypt_inline_item, encrypt_inline_item, rekey_conflict_copy_inline_item, unwrap_dek,
    wrap_dek,
};
use typica_model::{
    AiIndexPolicy, AiIndexStatus, BlobMeta, ConfigEntry, EncryptionMode, Folder, FolderCreate,
    FolderPatch, Item, ItemCreate, ItemDetail, ItemKind, ItemLink, ItemLinkNeighbor, ItemPatch,
    ItemRevision, LinkType, LinkedItemSummary, PushMutation, SyncEntityType, SyncOp, Tag,
    TagSummary,
};

const CROCKFORD_BASE32: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SYNC_STATE_CONFIG_DELETE_EPOCHS: &str = "config_delete_epochs";
static ULID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) fn generate_ulid() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let seq = ULID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;

    let mut hasher = Sha256::new();
    hasher.update(ms.to_be_bytes());
    hasher.update(seq.to_be_bytes());
    hasher.update(pid.to_be_bytes());
    let digest = hasher.finalize();

    let mut bytes = [0u8; 16];
    bytes[0] = ((ms >> 40) & 0xff) as u8;
    bytes[1] = ((ms >> 32) & 0xff) as u8;
    bytes[2] = ((ms >> 24) & 0xff) as u8;
    bytes[3] = ((ms >> 16) & 0xff) as u8;
    bytes[4] = ((ms >> 8) & 0xff) as u8;
    bytes[5] = (ms & 0xff) as u8;
    bytes[6..16].copy_from_slice(&digest[..10]);

    let mut out = [0u8; 26];
    let mut bit_buf: u16 = 0;
    let mut bit_count: u8 = 0;
    let mut idx = 26usize;

    for &b in bytes.iter().rev() {
        bit_buf |= (b as u16) << bit_count;
        bit_count += 8;
        while bit_count >= 5 && idx > 0 {
            idx -= 1;
            out[idx] = CROCKFORD_BASE32[(bit_buf & 0x1f) as usize];
            bit_buf >>= 5;
            bit_count -= 5;
        }
    }
    while idx > 0 {
        idx -= 1;
        out[idx] = CROCKFORD_BASE32[(bit_buf & 0x1f) as usize];
        bit_buf >>= 5;
    }

    String::from_utf8_lossy(&out).into_owned()
}

pub struct Storage {
    conn: Mutex<Connection>,
}

impl Storage {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        configure_connection(&conn, true)?;
        apply_migrations(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let mut conn = Connection::open_in_memory()?;
        configure_connection(&conn, false)?;
        apply_migrations(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(crate) fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.conn.lock().map_err(|_| StorageError::PoisonedLock)
    }

    pub fn journal_mode(&self) -> Result<String, StorageError> {
        let conn = self.lock_conn()?;
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        Ok(mode)
    }

    pub fn schema_version(&self) -> Result<i64, StorageError> {
        let conn = self.lock_conn()?;
        let version: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;
        Ok(version)
    }

    pub fn table_names(&self) -> Result<Vec<String>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }

    pub fn get_sync_state(&self, key: &str) -> Result<Option<String>, StorageError> {
        let conn = self.lock_conn()?;
        let value = conn
            .query_row(
                "SELECT value FROM sync_state WHERE key = ?1",
                [key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(value)
    }

    pub fn set_sync_state(&self, key: &str, value: &str, now_ms: i64) -> Result<(), StorageError> {
        if key.trim().is_empty() {
            return Err(StorageError::Validation(
                "sync_state key must not be empty".to_owned(),
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, value, now_ms],
        )?;
        Ok(())
    }

    pub fn delete_sync_state(&self, key: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let count = conn.execute("DELETE FROM sync_state WHERE key = ?1", [key])?;
        Ok(count > 0)
    }

    pub fn last_synced_seq(&self) -> Result<u64, StorageError> {
        match self.get_sync_state("last_seq")? {
            Some(raw) => raw
                .parse::<u64>()
                .map_err(|_| StorageError::Validation(format!("invalid last_seq value: {raw}"))),
            None => Ok(0),
        }
    }

    pub fn set_last_synced_seq(&self, seq: u64, now_ms: i64) -> Result<(), StorageError> {
        self.set_sync_state("last_seq", &seq.to_string(), now_ms)
    }

    pub fn create_folder(&self, input: FolderCreate, now_ms: i64) -> Result<Folder, StorageError> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(StorageError::Validation(
                "folder name must not be empty".to_owned(),
            ));
        }
        let id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(generate_ulid);
        let parent_id = input.parent_id.flatten().and_then(|p| {
            let trimmed = p.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        });
        if parent_id.as_deref() == Some(id.as_str()) {
            return Err(StorageError::Validation(
                "folder cannot be its own parent".to_owned(),
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        if let Some(pid) = &parent_id {
            let parent_deleted: Option<Option<i64>> = tx
                .query_row(
                    "SELECT deleted_at FROM folders WHERE id = ?1",
                    [pid],
                    |row| row.get(0),
                )
                .optional()?;
            match parent_deleted {
                None | Some(Some(_)) => {
                    return Err(StorageError::NotFound {
                        entity: "folder",
                        id: pid.clone(),
                    });
                }
                Some(None) => {}
            }
        }

        let exists: Option<String> = tx
            .query_row("SELECT id FROM folders WHERE id = ?1", [&id], |row| {
                row.get(0)
            })
            .optional()?;
        if exists.is_some() {
            return Err(StorageError::Conflict(format!(
                "folder already exists: {id}"
            )));
        }

        let folder = Folder {
            id,
            parent_id,
            name: name.to_owned(),
            icon: input.icon.flatten(),
            sort_order: input.sort_order.unwrap_or(0),
            is_vault: input.is_vault.unwrap_or(false),
            ai_index_policy: input.ai_index_policy.unwrap_or_default(),
            created_at: now_ms,
            updated_at: now_ms,
            deleted_at: None,
        };

        upsert_folder_tx(&tx, &folder)?;
        tx.commit()?;
        Ok(folder)
    }

    pub fn upsert_folder(&self, folder: &Folder) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        upsert_folder_tx(&tx, folder)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_folder(&self, id: &str) -> Result<Option<Folder>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at
             FROM folders WHERE id = ?1",
            [id],
            row_to_folder,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn list_folders(
        &self,
        parent_id: Option<&str>,
        include_deleted: bool,
    ) -> Result<Vec<Folder>, StorageError> {
        let conn = self.lock_conn()?;
        let mut conditions = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();
        if !include_deleted {
            conditions.push("deleted_at IS NULL".to_owned());
        }
        if let Some(pid) = parent_id {
            values.push(SqlValue::Text(pid.to_owned()));
            conditions.push(format!("parent_id = ?{}", values.len()));
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at
             FROM folders {where_clause} ORDER BY sort_order ASC, created_at ASC, id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), row_to_folder)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn patch_folder(
        &self,
        id: &str,
        patch: FolderPatch,
        now_ms: i64,
    ) -> Result<Folder, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut folder = tx
            .query_row(
                "SELECT id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at
                 FROM folders WHERE id = ?1",
                [id],
                row_to_folder,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                entity: "folder",
                id: id.to_owned(),
            })?;

        if folder.deleted_at.is_some() {
            return Err(StorageError::NotFound {
                entity: "folder",
                id: id.to_owned(),
            });
        }

        if let Some(new_parent) = patch.parent_id {
            let normalized = new_parent.and_then(|p| {
                let t = p.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_owned())
                }
            });
            if let Some(ref pid) = normalized {
                if pid == id {
                    return Err(StorageError::Validation(
                        "folder cannot be its own parent".to_owned(),
                    ));
                }
                if would_create_folder_cycle(&tx, id, pid)? {
                    return Err(StorageError::Validation(
                        "folder parent_id would create a cycle".to_owned(),
                    ));
                }
                let parent_deleted: Option<Option<i64>> = tx
                    .query_row(
                        "SELECT deleted_at FROM folders WHERE id = ?1",
                        [pid],
                        |row| row.get(0),
                    )
                    .optional()?;
                match parent_deleted {
                    None | Some(Some(_)) => {
                        return Err(StorageError::NotFound {
                            entity: "folder",
                            id: pid.clone(),
                        });
                    }
                    Some(None) => {}
                }
            }
            folder.parent_id = normalized;
        }

        if let Some(name) = patch.name {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(StorageError::Validation(
                    "folder name must not be empty".to_owned(),
                ));
            }
            folder.name = trimmed.to_owned();
        }
        if let Some(icon) = patch.icon {
            folder.icon = icon;
        }
        if let Some(sort_order) = patch.sort_order {
            folder.sort_order = sort_order;
        }
        if let Some(is_vault) = patch.is_vault {
            folder.is_vault = is_vault;
        }
        if let Some(policy) = patch.ai_index_policy {
            folder.ai_index_policy = policy;
        }
        folder.updated_at = now_ms;

        upsert_folder_tx(&tx, &folder)?;
        tx.commit()?;
        Ok(folder)
    }

    pub fn delete_folder(
        &self,
        id: &str,
        permanent: bool,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if permanent {
            let changed = tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
            if changed == 0 {
                return Err(StorageError::NotFound {
                    entity: "folder",
                    id: id.to_owned(),
                });
            }
        } else {
            let changed = tx.execute(
                "UPDATE folders SET deleted_at = ?2, updated_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
                params![id, now_ms],
            )?;
            if changed == 0 {
                return Err(StorageError::NotFound {
                    entity: "folder",
                    id: id.to_owned(),
                });
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_blob_meta(&self, blob: &BlobMeta) -> Result<(), StorageError> {
        if !BlobMeta::is_valid_sha256(&blob.sha256) {
            return Err(StorageError::Model(
                typica_model::ModelError::InvalidSha256(blob.sha256.clone()),
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO blobs (sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(sha256) DO UPDATE SET
               r2_key = excluded.r2_key,
               mime_type = excluded.mime_type,
               byte_size = excluded.byte_size,
               is_encrypted = excluded.is_encrypted,
               thumb_r2_key = excluded.thumb_r2_key",
            params![
                blob.sha256,
                blob.r2_key,
                blob.mime_type,
                blob.byte_size as i64,
                i64::from(blob.is_encrypted),
                blob.thumb_r2_key,
                blob.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_blob_meta(&self, sha256: &str) -> Result<Option<BlobMeta>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT sha256, r2_key, mime_type, byte_size, is_encrypted, thumb_r2_key, created_at
             FROM blobs WHERE sha256 = ?1",
            [sha256],
            row_to_blob_meta,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn delete_blob_meta(&self, sha256: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let changed = conn.execute("DELETE FROM blobs WHERE sha256 = ?1", [sha256])?;
        Ok(changed > 0)
    }

    pub fn is_blob_encrypted(&self, sha256: &str) -> Result<bool, StorageError> {
        if !BlobMeta::is_valid_sha256(sha256) {
            return Err(StorageError::Model(
                typica_model::ModelError::InvalidSha256(sha256.to_owned()),
            ));
        }
        let conn = self.lock_conn()?;
        let meta_encrypted: bool = conn
            .query_row(
                "SELECT is_encrypted FROM blobs WHERE sha256 = ?1",
                [sha256],
                |row| Ok(row.get::<_, i64>(0)? != 0),
            )
            .optional()?
            .unwrap_or(false);
        if meta_encrypted {
            return Ok(true);
        }
        let item_encrypted: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM items WHERE blob_sha256 = ?1 AND encryption_mode = 'e2ee_v1')",
            [sha256],
            |row| Ok(row.get::<_, i64>(0)? != 0),
        )?;
        Ok(item_encrypted)
    }

    pub fn create_tag(
        &self,
        id: Option<&str>,
        name: &str,
        color: Option<&str>,
        now_ms: i64,
    ) -> Result<Tag, StorageError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(StorageError::Validation(
                "tag name must not be empty".to_owned(),
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        if let Some(existing) = tx
            .query_row(
                "SELECT id, name, color, created_at, deleted_at FROM tags WHERE name = ?1",
                [trimmed],
                row_to_tag,
            )
            .optional()?
        {
            if existing.deleted_at.is_none() {
                return Err(StorageError::Conflict(format!(
                    "tag already exists: {trimmed}"
                )));
            }
            let next_color = color.map(ToOwned::to_owned).or(existing.color);
            tx.execute(
                "UPDATE tags SET deleted_at = NULL, color = ?2 WHERE id = ?1",
                params![existing.id, next_color],
            )?;
            sync_tag_items_fts_tx(&tx, &existing.id)?;
            let revived = Tag {
                id: existing.id,
                name: existing.name,
                color: next_color,
                created_at: existing.created_at,
                deleted_at: None,
            };
            tx.commit()?;
            return Ok(revived);
        }

        let tag_id = id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(generate_ulid);
        let id_exists: Option<String> = tx
            .query_row("SELECT id FROM tags WHERE id = ?1", [&tag_id], |row| {
                row.get(0)
            })
            .optional()?;
        if id_exists.is_some() {
            return Err(StorageError::Conflict(format!(
                "tag id already exists: {tag_id}"
            )));
        }

        let tag = Tag {
            id: tag_id,
            name: trimmed.to_owned(),
            color: color.map(ToOwned::to_owned),
            created_at: now_ms,
            deleted_at: None,
        };
        tx.execute(
            "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?1, ?2, ?3, ?4, NULL)",
            params![tag.id, tag.name, tag.color, tag.created_at],
        )?;
        tx.commit()?;
        Ok(tag)
    }

    pub fn upsert_tag(&self, tag: &Tag) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               color = excluded.color,
               deleted_at = excluded.deleted_at",
            params![tag.id, tag.name, tag.color, tag.created_at, tag.deleted_at],
        )?;
        sync_tag_items_fts_tx(&tx, &tag.id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_tag(&self, id: &str) -> Result<Option<Tag>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, color, created_at, deleted_at FROM tags WHERE id = ?1",
            [id],
            row_to_tag,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn get_tag_by_name(&self, name: &str) -> Result<Option<Tag>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, name, color, created_at, deleted_at FROM tags WHERE name = ?1",
            [name],
            row_to_tag,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn list_tags(
        &self,
        query: Option<&str>,
        include_deleted: bool,
    ) -> Result<Vec<Tag>, StorageError> {
        let conn = self.lock_conn()?;
        let mut conditions = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();
        if !include_deleted {
            conditions.push("deleted_at IS NULL".to_owned());
        }
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            values.push(SqlValue::Text(format!("%{q}%")));
            conditions.push(format!("name LIKE ?{}", values.len()));
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT id, name, color, created_at, deleted_at FROM tags {where_clause} ORDER BY name ASC, id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), row_to_tag)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn delete_tag(&self, id: &str, permanent: bool, now_ms: i64) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let affected = list_item_ids_for_tag_tx(&tx, id)?;
        if permanent {
            let changed = tx.execute("DELETE FROM tags WHERE id = ?1", [id])?;
            if changed == 0 {
                return Err(StorageError::NotFound {
                    entity: "tag",
                    id: id.to_owned(),
                });
            }
        } else {
            let changed = tx.execute(
                "UPDATE tags SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
                params![id, now_ms],
            )?;
            if changed == 0 {
                return Err(StorageError::NotFound {
                    entity: "tag",
                    id: id.to_owned(),
                });
            }
        }
        sync_items_fts_tx(&tx, &affected)?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_item_tags(&self, item_id: &str, tag_ids: &[String]) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let exists: Option<String> = tx
            .query_row("SELECT id FROM items WHERE id = ?1", [item_id], |row| {
                row.get(0)
            })
            .optional()?;
        if exists.is_none() {
            return Err(StorageError::NotFound {
                entity: "item",
                id: item_id.to_owned(),
            });
        }
        tx.execute("DELETE FROM item_tags WHERE item_id = ?1", [item_id])?;
        let mut seen = HashSet::new();
        for tag_id in tag_ids {
            if seen.insert(tag_id.as_str()) {
                tx.execute(
                    "INSERT INTO item_tags (item_id, tag_id) VALUES (?1, ?2)",
                    params![item_id, tag_id],
                )?;
            }
        }
        sync_item_fts_tx(&tx, item_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn create_item(
        &self,
        input: ItemCreate,
        actor: &str,
        now_ms: i64,
    ) -> Result<ItemDetail, StorageError> {
        let id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(generate_ulid);
        let mime_type = input
            .mime_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| input.kind.default_mime_type().to_owned());
        let title = input.title.unwrap_or_default();
        let metadata = input
            .metadata
            .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));
        if !metadata.is_object() {
            return Err(StorageError::Validation(
                "item metadata must be a JSON object".to_owned(),
            ));
        }

        if let Some(ref sha) = input.blob_sha256
            && !BlobMeta::is_valid_sha256(sha)
        {
            return Err(StorageError::Model(
                typica_model::ModelError::InvalidSha256(sha.clone()),
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        if let Some(ref folder_id) = input.folder_id {
            ensure_folder_active_tx(&tx, folder_id)?;
        }

        let existing: Option<String> = tx
            .query_row("SELECT id FROM items WHERE id = ?1", [&id], |row| {
                row.get(0)
            })
            .optional()?;
        if existing.is_some() {
            return Err(StorageError::Conflict(format!("item already exists: {id}")));
        }

        let byte_size = compute_item_byte_size_tx(
            &tx,
            input.blob_sha256.as_deref(),
            input.content_inline.as_deref(),
        )?;

        let item = Item {
            id: id.clone(),
            folder_id: input.folder_id,
            kind: input.kind,
            mime_type,
            title,
            content_inline: input.content_inline,
            blob_sha256: input.blob_sha256.clone(),
            blob_url: input
                .blob_sha256
                .as_deref()
                .map(|s| format!("/v1/blobs/{s}")),
            byte_size,
            metadata,
            extracted_text: input.extracted_text,
            encryption_mode: input.encryption_mode,
            encryption_meta: input.encryption_meta,
            ai_index_status: input.ai_index_status.unwrap_or(
                if input.encryption_mode.is_encrypted() {
                    AiIndexStatus::Disabled
                } else {
                    AiIndexStatus::Pending
                },
            ),
            revision: 1,
            pinned: input.pinned.unwrap_or(false),
            created_at: now_ms,
            updated_at: now_ms,
            deleted_at: None,
        };
        item.validate_inline_size()?;

        insert_or_update_item_tx(&tx, &item)?;
        record_revision_tx(&tx, &item, actor, now_ms)?;

        if input.tags.is_some() || input.tag_ids.is_some() {
            let resolved_ids = resolve_tag_ids_tx(
                &tx,
                input.tags.as_deref().unwrap_or(&[]),
                input.tag_ids.as_deref().unwrap_or(&[]),
                now_ms,
            )?;
            replace_item_tags_tx(&tx, &item.id, &resolved_ids)?;
        }

        sync_item_fts_tx(&tx, &item.id)?;
        let detail =
            fetch_item_detail_tx(&tx, &item.id)?.ok_or_else(|| StorageError::NotFound {
                entity: "item",
                id: item.id.clone(),
            })?;
        tx.commit()?;
        Ok(detail)
    }

    pub fn upsert_item(
        &self,
        item: &Item,
        tag_ids: &[String],
        links: &[ItemLink],
    ) -> Result<(), StorageError> {
        item.validate_inline_size()?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        upsert_item_tx(&tx, item, tag_ids, links)?;
        tx.commit()?;
        Ok(())
    }

    pub fn can_apply_sync_item_upsert(
        &self,
        item: &Item,
        excluding_outbox_id: Option<i64>,
    ) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        can_apply_sync_item_upsert_tx(&tx, item, excluding_outbox_id)
    }

    pub fn upsert_item_from_sync_safely(
        &self,
        item: &Item,
        tag_ids: &[String],
        links: &[ItemLink],
        excluding_outbox_id: Option<i64>,
    ) -> Result<bool, StorageError> {
        item.validate_inline_size()?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if !can_apply_sync_item_upsert_tx(&tx, item, excluding_outbox_id)? {
            return Ok(false);
        }
        upsert_item_tx(&tx, item, tag_ids, links)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn get_item(&self, id: &str) -> Result<Option<Item>, StorageError> {
        let conn = self.lock_conn()?;
        fetch_item_conn(&conn, id)
    }

    pub fn get_item_detail(&self, id: &str) -> Result<Option<ItemDetail>, StorageError> {
        let conn = self.lock_conn()?;
        fetch_item_detail_conn(&conn, id)
    }

    pub fn list_items(&self, filter: &ItemFilter) -> Result<Vec<Item>, StorageError> {
        let conn = self.lock_conn()?;
        let mut conditions = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();

        if !filter.include_deleted {
            conditions.push("i.deleted_at IS NULL".to_owned());
        }
        if let Some(ref folder_id) = filter.folder_id {
            values.push(SqlValue::Text(folder_id.clone()));
            conditions.push(format!("i.folder_id = ?{}", values.len()));
        }
        if let Some(kind) = filter.kind {
            values.push(SqlValue::Text(kind.as_str().to_owned()));
            conditions.push(format!("i.kind = ?{}", values.len()));
        }
        if let Some(pinned) = filter.pinned {
            values.push(SqlValue::Integer(i64::from(pinned)));
            conditions.push(format!("i.pinned = ?{}", values.len()));
        }
        if let Some(mode) = filter.encryption_mode {
            values.push(SqlValue::Text(mode.as_str().to_owned()));
            conditions.push(format!("i.encryption_mode = ?{}", values.len()));
        }
        if let Some(ref tag) = filter.tag {
            let idx1 = values.len() + 1;
            let idx2 = values.len() + 2;
            values.push(SqlValue::Text(tag.clone()));
            values.push(SqlValue::Text(tag.clone()));
            conditions.push(format!(
                "EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id = it.tag_id
                 WHERE it.item_id = i.id AND (t.id = ?{idx1} OR t.name = ?{idx2}) AND t.deleted_at IS NULL)"
            ));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let limit_idx = values.len() + 1;
        let offset_idx = values.len() + 2;
        values.push(SqlValue::Integer(filter.limit as i64));
        values.push(SqlValue::Integer(filter.offset as i64));

        let sql = format!(
            "SELECT i.id, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.blob_sha256,
                    i.byte_size, i.metadata_json, i.extracted_text, i.encryption_mode, i.encryption_meta_json,
                    i.ai_index_status, i.revision, i.pinned, i.created_at, i.updated_at, i.deleted_at
             FROM items i
             {where_clause}
             ORDER BY i.pinned DESC, i.updated_at DESC, i.id ASC
             LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), row_to_item)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn patch_item(
        &self,
        id: &str,
        patch: ItemPatch,
        actor: &str,
        now_ms: i64,
    ) -> Result<ItemDetail, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let mut item = fetch_item_conn(&tx, id)?.ok_or_else(|| StorageError::NotFound {
            entity: "item",
            id: id.to_owned(),
        })?;

        if item.deleted_at.is_some() {
            return Err(StorageError::NotFound {
                entity: "item",
                id: id.to_owned(),
            });
        }

        if item.revision != patch.base_revision {
            return Err(StorageError::RevisionConflict {
                expected: patch.base_revision,
                actual: item.revision,
            });
        }

        let was_plaintext = item.encryption_mode == EncryptionMode::None;
        let patch_tags = patch.tags;
        let patch_tag_ids = patch.tag_ids;
        apply_item_patch_fields_tx(
            &tx,
            &mut item,
            ItemPatch {
                tags: None,
                tag_ids: None,
                ..patch
            },
        )?;
        let transitioned_to_e2ee = was_plaintext && item.encryption_mode == EncryptionMode::E2eeV1;
        if transitioned_to_e2ee {
            item.extracted_text = None;
            item.ai_index_status = AiIndexStatus::Disabled;
            scrub_plaintext_revisions_tx(&tx, &item.id)?;
            delete_item_links_for_item_tx(&tx, &item.id)?;
        }

        item.validate_inline_size()?;
        item.byte_size = compute_item_byte_size_tx(
            &tx,
            item.blob_sha256.as_deref(),
            item.content_inline.as_deref(),
        )?;
        item.revision += 1;
        item.updated_at = now_ms;

        insert_or_update_item_tx(&tx, &item)?;
        record_revision_tx(&tx, &item, actor, now_ms)?;

        if patch_tags.is_some() || patch_tag_ids.is_some() {
            let resolved_ids = resolve_tag_ids_tx(
                &tx,
                patch_tags.as_deref().unwrap_or(&[]),
                patch_tag_ids.as_deref().unwrap_or(&[]),
                now_ms,
            )?;
            replace_item_tags_tx(&tx, &item.id, &resolved_ids)?;
        }

        sync_item_fts_tx(&tx, &item.id)?;
        let detail =
            fetch_item_detail_tx(&tx, &item.id)?.ok_or_else(|| StorageError::NotFound {
                entity: "item",
                id: item.id.clone(),
            })?;
        tx.commit()?;
        Ok(detail)
    }

    pub fn patch_item_for_vault_transition(
        &self,
        id: &str,
        patch: ItemPatch,
        actor: &str,
        now_ms: i64,
        options: VaultTransitionOptions<'_>,
    ) -> Result<ItemDetail, StorageError> {
        let client_mutation_id = options.client_mutation_id.trim();
        if client_mutation_id.is_empty() {
            return Err(StorageError::Validation(
                "client_mutation_id must not be empty".to_owned(),
            ));
        }
        let key_id = options.key_id.trim();
        if key_id.is_empty() {
            return Err(StorageError::Validation(
                "key_id must not be empty".to_owned(),
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let mut item = fetch_item_conn(&tx, id)?.ok_or_else(|| StorageError::NotFound {
            entity: "item",
            id: id.to_owned(),
        })?;

        if item.deleted_at.is_some() {
            return Err(StorageError::NotFound {
                entity: "item",
                id: id.to_owned(),
            });
        }

        if item.revision != patch.base_revision {
            return Err(StorageError::RevisionConflict {
                expected: patch.base_revision,
                actual: item.revision,
            });
        }

        if item.encryption_mode != EncryptionMode::None {
            return Err(StorageError::Validation(
                "item is already encrypted".to_owned(),
            ));
        }
        if patch.encryption_mode != Some(EncryptionMode::E2eeV1) {
            return Err(StorageError::Validation(
                "vault transition requires encryption_mode e2ee_v1".to_owned(),
            ));
        }

        let existing_outbox = fetch_item_outbox_rows_tx(&tx, id)?;
        if existing_outbox.iter().any(|row| row.status == "in_flight") {
            return Err(StorageError::Conflict(
                "cannot move item into vault while a sync mutation is in flight".to_owned(),
            ));
        }
        if existing_outbox
            .iter()
            .any(|row| row.status == "pending" && (row.attempt_count > 0 || row.has_last_error))
        {
            return Err(StorageError::Conflict(
                "cannot move item into vault while a previously attempted sync mutation is pending; sync to reconcile first"
                    .to_owned(),
            ));
        }
        let first_pending = existing_outbox.iter().find(|row| row.status == "pending");
        let coalesced_base_revision = match first_pending {
            Some(row) => row.base_revision,
            None => options.fallback_base_revision.or(Some(item.revision)),
        };
        let next_revision = match coalesced_base_revision {
            Some(base) => base
                .checked_add(1)
                .ok_or_else(|| StorageError::Validation("item revision overflow".to_owned()))?,
            None => 1,
        };

        let patch_tags = patch.tags;
        let patch_tag_ids = patch.tag_ids;
        apply_item_patch_fields_tx(
            &tx,
            &mut item,
            ItemPatch {
                tags: None,
                tag_ids: None,
                ..patch
            },
        )?;
        if item.blob_sha256.is_some() {
            return Err(StorageError::Validation(
                "cannot move unencrypted blob-backed item into a vault folder".to_owned(),
            ));
        }
        item.extracted_text = None;
        item.encryption_mode = EncryptionMode::E2eeV1;
        item.ai_index_status = AiIndexStatus::Disabled;
        item.validate_inline_size()?;
        item.byte_size = compute_item_byte_size_tx(
            &tx,
            item.blob_sha256.as_deref(),
            item.content_inline.as_deref(),
        )?;
        item.revision = next_revision;
        item.updated_at = now_ms;

        tx.execute(
            "DELETE FROM item_revisions WHERE item_id = ?1 AND revision >= ?2",
            params![item.id, next_revision as i64],
        )?;
        reencrypt_plaintext_revisions_tx(&tx, &item.id, options.vmk, key_id)?;
        delete_item_links_for_item_tx(&tx, &item.id)?;

        insert_or_update_item_tx(&tx, &item)?;
        record_revision_tx(&tx, &item, actor, now_ms)?;

        if patch_tags.is_some() || patch_tag_ids.is_some() {
            let resolved_ids = resolve_tag_ids_tx(
                &tx,
                patch_tags.as_deref().unwrap_or(&[]),
                patch_tag_ids.as_deref().unwrap_or(&[]),
                now_ms,
            )?;
            replace_item_tags_tx(&tx, &item.id, &resolved_ids)?;
        }

        sync_item_fts_tx(&tx, &item.id)?;
        let detail =
            fetch_item_detail_tx(&tx, &item.id)?.ok_or_else(|| StorageError::NotFound {
                entity: "item",
                id: item.id.clone(),
            })?;

        tx.execute(
            "DELETE FROM mutation_outbox
             WHERE entity_type = 'item'
               AND entity_id = ?1
               AND status IN ('pending', 'failed', 'acked')",
            [&item.id],
        )?;
        let tag_names: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
        let mut data = serde_json::json!({
            "id": detail.item.id,
            "kind": detail.item.kind,
            "title": detail.item.title,
            "content_inline": detail.item.content_inline,
            "blob_sha256": detail.item.blob_sha256,
            "mime_type": detail.item.mime_type,
            "metadata": detail.item.metadata,
            "extracted_text": serde_json::Value::Null,
            "folder_id": detail.item.folder_id,
            "encryption_mode": detail.item.encryption_mode,
            "encryption_meta": detail.item.encryption_meta,
            "ai_index_status": detail.item.ai_index_status,
            "pinned": detail.item.pinned,
            "tags": tag_names,
        });
        if options.fallback_base_revision.is_some() {
            data["deleted_at"] = serde_json::Value::Null;
        }
        let mutation = PushMutation {
            client_mutation_id: client_mutation_id.to_owned(),
            entity_type: SyncEntityType::Item,
            entity_id: Some(detail.item.id.clone()),
            op: SyncOp::Upsert,
            base_revision: coalesced_base_revision,
            permanent: None,
            data: Some(data),
            payload: None,
        };
        enqueue_outbox_tx_with_retry(&tx, &mutation, now_ms, now_ms)?;
        tx.commit()?;
        Ok(detail)
    }

    pub fn delete_item(
        &self,
        id: &str,
        permanent: bool,
        actor: &str,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        if permanent {
            tx.execute("DELETE FROM items_fts WHERE item_id = ?1", [id])?;
            let changed = tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
            if changed == 0 {
                return Err(StorageError::NotFound {
                    entity: "item",
                    id: id.to_owned(),
                });
            }
        } else {
            let mut item = fetch_item_conn(&tx, id)?.ok_or_else(|| StorageError::NotFound {
                entity: "item",
                id: id.to_owned(),
            })?;
            if item.deleted_at.is_some() {
                return Err(StorageError::NotFound {
                    entity: "item",
                    id: id.to_owned(),
                });
            }
            item.deleted_at = Some(now_ms);
            item.updated_at = now_ms;
            item.revision += 1;
            insert_or_update_item_tx(&tx, &item)?;
            record_revision_tx(&tx, &item, actor, now_ms)?;
            sync_item_fts_tx(&tx, id)?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn list_item_revisions(&self, item_id: &str) -> Result<Vec<ItemRevision>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256,
                    metadata_json, encryption_mode, encryption_meta_json, actor, created_at
             FROM item_revisions
             WHERE item_id = ?1
             ORDER BY revision DESC",
        )?;
        let rows = stmt.query_map([item_id], row_to_item_revision)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_item_revision(
        &self,
        item_id: &str,
        revision: u64,
    ) -> Result<Option<ItemRevision>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256,
                    metadata_json, encryption_mode, encryption_meta_json, actor, created_at
             FROM item_revisions
             WHERE item_id = ?1 AND revision = ?2",
            params![item_id, revision as i64],
            row_to_item_revision,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn restore_item_revision(
        &self,
        item_id: &str,
        target_revision: u64,
        actor: &str,
        now_ms: i64,
    ) -> Result<ItemDetail, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let mut item = fetch_item_conn(&tx, item_id)?.ok_or_else(|| StorageError::NotFound {
            entity: "item",
            id: item_id.to_owned(),
        })?;
        let rev = tx
            .query_row(
                "SELECT id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256,
                        metadata_json, encryption_mode, encryption_meta_json, actor, created_at
                 FROM item_revisions
                 WHERE item_id = ?1 AND revision = ?2",
                params![item_id, target_revision as i64],
                row_to_item_revision,
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound {
                entity: "item_revision",
                id: format!("{item_id}@{target_revision}"),
            })?;

        if let Some(kind) = rev.kind {
            item.kind = kind;
        }
        if let Some(mime_type) = rev.mime_type {
            item.mime_type = mime_type;
        }
        item.title = rev.title;
        item.content_inline = rev.content_inline;
        item.blob_url = rev.blob_sha256.as_deref().map(|s| format!("/v1/blobs/{s}"));
        item.blob_sha256 = rev.blob_sha256;
        item.metadata = rev.metadata;
        item.encryption_mode = rev.encryption_mode;
        item.encryption_meta = rev.encryption_meta;
        item.deleted_at = None;
        item.validate_inline_size()?;
        item.byte_size = compute_item_byte_size_tx(
            &tx,
            item.blob_sha256.as_deref(),
            item.content_inline.as_deref(),
        )?;
        item.revision += 1;
        item.updated_at = now_ms;

        insert_or_update_item_tx(&tx, &item)?;
        record_revision_tx(&tx, &item, actor, now_ms)?;
        sync_item_fts_tx(&tx, &item.id)?;

        let detail =
            fetch_item_detail_tx(&tx, &item.id)?.ok_or_else(|| StorageError::NotFound {
                entity: "item",
                id: item.id.clone(),
            })?;
        tx.commit()?;
        Ok(detail)
    }

    pub fn upsert_item_link(&self, link: &ItemLink) -> Result<(), StorageError> {
        if link.source_item_id == link.target_item_id {
            return Err(StorageError::Validation(
                "item cannot link to itself".to_owned(),
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO item_links (source_item_id, target_item_id, link_type, context_snippet)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(source_item_id, target_item_id, link_type) DO UPDATE SET
               context_snippet = excluded.context_snippet",
            params![
                link.source_item_id,
                link.target_item_id,
                link.link_type.as_str(),
                link.context_snippet,
            ],
        )?;
        Ok(())
    }

    pub fn set_item_links(
        &self,
        source_item_id: &str,
        links: &[ItemLink],
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        replace_item_links_tx(&tx, source_item_id, links)?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_item_link(
        &self,
        source_item_id: &str,
        target_item_id: &str,
        link_type: LinkType,
    ) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let changed = conn.execute(
            "DELETE FROM item_links WHERE source_item_id = ?1 AND target_item_id = ?2 AND link_type = ?3",
            params![source_item_id, target_item_id, link_type.as_str()],
        )?;
        Ok(changed > 0)
    }

    pub fn get_backlinks(
        &self,
        target_item_id: &str,
    ) -> Result<Vec<ItemLinkNeighbor>, StorageError> {
        let conn = self.lock_conn()?;
        fetch_backlinks_conn(&conn, target_item_id)
    }

    pub fn get_outgoing_links(
        &self,
        source_item_id: &str,
    ) -> Result<Vec<ItemLinkNeighbor>, StorageError> {
        let conn = self.lock_conn()?;
        fetch_outgoing_links_conn(&conn, source_item_id)
    }

    pub fn has_any_vault_scope(&self) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let has_vault: i64 = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM folders WHERE is_vault != 0)
                 OR EXISTS(SELECT 1 FROM items WHERE encryption_mode != 'none')",
            [],
            |row| row.get(0),
        )?;
        Ok(has_vault != 0)
    }

    pub fn is_vault_folder(&self, folder_id: Option<&str>) -> Result<bool, StorageError> {
        let Some(fid) = folder_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        let conn = self.lock_conn()?;
        let vault_folders = collect_vault_folder_ids_conn(&conn)?;
        Ok(vault_folders.contains(fid))
    }

    pub fn is_item_vault_scoped(&self, item_id: &str) -> Result<bool, StorageError> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let Some(item) = self.get_item(trimmed)? else {
            return Ok(false);
        };
        if item.encryption_mode == EncryptionMode::E2eeV1 {
            return Ok(true);
        }
        self.is_vault_folder(item.folder_id.as_deref())
    }

    pub fn query_graph_decrypted(
        &self,
        folder_id: Option<&str>,
        vmk: Option<&VaultMasterKey>,
    ) -> Result<GraphSnapshot, StorageError> {
        let Some(master_key) = vmk else {
            return self.query_graph(folder_id, false);
        };
        let mut snapshot = self.query_graph(folder_id, true)?;
        let mut nodes = Vec::with_capacity(snapshot.nodes.len());
        let mut kept_ids = HashSet::with_capacity(snapshot.nodes.len());
        for mut node in snapshot.nodes {
            if node.from_vault
                && let Some(item) = self.get_item(&node.id)?
                && item.encryption_mode == EncryptionMode::E2eeV1
            {
                match self.decrypt_e2ee_inline_item(master_key, &item, None) {
                    Ok(dec) => node.title = dec.title,
                    Err(StorageError::Unauthorized(_)) => continue,
                    Err(err) => return Err(err),
                }
            }
            kept_ids.insert(node.id.clone());
            nodes.push(node);
        }
        snapshot.nodes = nodes;
        snapshot
            .edges
            .retain(|e| kept_ids.contains(&e.source) && kept_ids.contains(&e.target));
        Ok(snapshot)
    }

    pub fn query_graph(
        &self,
        folder_id: Option<&str>,
        include_vault: bool,
    ) -> Result<GraphSnapshot, StorageError> {
        let normalized_folder = folder_id.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.lock_conn()?;
        let vault_folders = collect_vault_folder_ids_conn(&conn)?;

        let (sql, values): (String, Vec<SqlValue>) = match normalized_folder {
            Some(fid) => (
                "SELECT id, title, kind, folder_id, pinned, updated_at, encryption_mode
                 FROM items
                 WHERE deleted_at IS NULL AND folder_id = ?1
                 ORDER BY updated_at DESC, id ASC"
                    .to_owned(),
                vec![SqlValue::Text(fid.to_owned())],
            ),
            None => (
                "SELECT id, title, kind, folder_id, pinned, updated_at, encryption_mode
                 FROM items
                 WHERE deleted_at IS NULL
                 ORDER BY updated_at DESC, id ASC"
                    .to_owned(),
                Vec::new(),
            ),
        };

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            let id: String = row.get(0)?;
            let title: String = row.get(1)?;
            let kind_str: String = row.get(2)?;
            let kind = ItemKind::from_str(&kind_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let folder_id: Option<String> = row.get(3)?;
            let pinned = row.get::<_, i64>(4)? != 0;
            let updated_at: i64 = row.get(5)?;
            let mode_str: String = row.get(6)?;
            let encryption_mode = EncryptionMode::from_str(&mode_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    6,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok((
                id,
                title,
                kind,
                folder_id,
                pinned,
                updated_at,
                encryption_mode,
            ))
        })?;

        let mut nodes = Vec::new();
        let mut node_ids = HashSet::new();
        for row in rows {
            let (id, title, kind, item_folder_id, pinned, updated_at, encryption_mode) = row?;
            let in_vault_folder = item_folder_id
                .as_deref()
                .is_some_and(|fid| vault_folders.contains(fid));
            let from_vault = encryption_mode == EncryptionMode::E2eeV1 || in_vault_folder;
            if !include_vault && from_vault {
                continue;
            }
            node_ids.insert(id.clone());
            nodes.push(GraphNode {
                id,
                title,
                kind,
                folder_id: item_folder_id,
                pinned,
                updated_at,
                from_vault,
            });
        }

        if node_ids.is_empty() {
            return Ok(GraphSnapshot {
                nodes,
                edges: Vec::new(),
            });
        }

        let mut edge_stmt = conn.prepare(
            "SELECT source_item_id, target_item_id, link_type, context_snippet
             FROM item_links
             ORDER BY source_item_id ASC, target_item_id ASC, link_type ASC",
        )?;
        let edge_rows = edge_stmt.query_map([], |row| {
            let source: String = row.get(0)?;
            let target: String = row.get(1)?;
            let link_type_str: String = row.get(2)?;
            let link_type = LinkType::from_str(&link_type_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            let context_snippet: Option<String> = row.get(3)?;
            Ok(GraphEdge {
                source,
                target,
                link_type,
                context_snippet,
            })
        })?;

        let mut edges = Vec::new();
        for edge_row in edge_rows {
            let edge = edge_row?;
            if node_ids.contains(&edge.source) && node_ids.contains(&edge.target) {
                edges.push(edge);
            }
        }

        Ok(GraphSnapshot { nodes, edges })
    }

    pub fn get_config(&self, key: &str) -> Result<Option<ConfigEntry>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?1",
            [key],
            row_to_config_entry,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn set_config(
        &self,
        key: &str,
        value: serde_json::Value,
        base_revision: Option<u64>,
        now_ms: i64,
    ) -> Result<ConfigEntry, StorageError> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return Err(StorageError::Validation(
                "config key must not be empty".to_owned(),
            ));
        }
        let value_json = serde_json::to_string(&value)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        let existing = tx
            .query_row(
                "SELECT key, value_json, revision, updated_at FROM config_entries WHERE key = ?1",
                [trimmed],
                row_to_config_entry,
            )
            .optional()?;

        let next_revision = match (existing, base_revision) {
            (None, Some(expected)) => {
                return Err(StorageError::RevisionConflict {
                    expected,
                    actual: 0,
                });
            }
            (None, None) => 1,
            (Some(curr), Some(expected)) if curr.revision != expected => {
                return Err(StorageError::RevisionConflict {
                    expected,
                    actual: curr.revision,
                });
            }
            (Some(curr), _) => curr.revision + 1,
        };

        tx.execute(
            "INSERT INTO config_entries (key, value_json, revision, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET
               value_json = excluded.value_json,
               revision = excluded.revision,
               updated_at = excluded.updated_at",
            params![trimmed, value_json, next_revision as i64, now_ms],
        )?;
        tx.commit()?;

        Ok(ConfigEntry {
            key: trimmed.to_owned(),
            value,
            revision: next_revision,
            updated_at: now_ms,
        })
    }

    pub fn upsert_config_from_sync(&self, entry: &ConfigEntry) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        upsert_config_from_sync_tx(&conn, entry)
    }

    pub fn get_config_delete_epochs(&self) -> Result<BTreeMap<String, u64>, StorageError> {
        let conn = self.lock_conn()?;
        get_config_delete_epochs_conn(&conn)
    }

    pub fn record_config_sync_deletions(
        &self,
        keys: &[&str],
        now_ms: i64,
    ) -> Result<(), StorageError> {
        if keys.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        record_config_sync_deletions_tx(&tx, keys, now_ms)?;
        tx.commit()?;
        Ok(())
    }

    pub fn apply_config_sync_delta(
        &self,
        upserts: &[ConfigEntry],
        delete_keys: &[&str],
        sync_deleted_keys: &[&str],
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        if upserts.is_empty() && delete_keys.is_empty() && sync_deleted_keys.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        if !sync_deleted_keys.is_empty() {
            record_config_sync_deletions_tx(&tx, sync_deleted_keys, now_ms)?;
        }
        for entry in upserts {
            upsert_config_from_sync_tx(&tx, entry)?;
        }
        let mut deleted = 0usize;
        for key in delete_keys {
            let changed = tx.execute("DELETE FROM config_entries WHERE key = ?1", [key])?;
            if changed > 0 {
                deleted += 1;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn list_configs(&self, prefix: Option<&str>) -> Result<Vec<ConfigEntry>, StorageError> {
        let conn = self.lock_conn()?;
        list_configs_conn(&conn, prefix)
    }

    pub fn list_configs_with_delete_epochs(
        &self,
        prefix: Option<&str>,
    ) -> Result<(Vec<ConfigEntry>, BTreeMap<String, u64>), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let entries = list_configs_conn(&tx, prefix)?;
        let delete_epochs = get_config_delete_epochs_conn(&tx)?;
        tx.commit()?;
        Ok((entries, delete_epochs))
    }

    pub fn delete_config(&self, key: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let changed = conn.execute("DELETE FROM config_entries WHERE key = ?1", [key])?;
        Ok(changed > 0)
    }

    pub fn raw_fts_count_for_item(&self, item_id: &str) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM items_fts WHERE item_id = ?1",
            [item_id],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub(crate) fn list_encrypted_items_with_tags_for_vault(
        &self,
    ) -> Result<Vec<(Item, Vec<TagSummary>)>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256,
                    byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json,
                    ai_index_status, revision, pinned, created_at, updated_at, deleted_at
             FROM items
             WHERE deleted_at IS NULL AND encryption_mode = 'e2ee_v1'
             ORDER BY updated_at DESC, id ASC",
        )?;
        let rows = stmt.query_map([], row_to_item)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        let tag_map = fetch_item_tags_map_conn(&conn, &ids)?;
        Ok(items
            .into_iter()
            .map(|item| {
                let tags = tag_map.get(&item.id).cloned().unwrap_or_default();
                (item, tags)
            })
            .collect())
    }

    pub fn list_encrypted_items_for_vault(&self) -> Result<Vec<(Item, Vec<String>)>, StorageError> {
        let items = self.list_encrypted_items_with_tags_for_vault()?;
        Ok(items
            .into_iter()
            .map(|(item, tags)| (item, tags.into_iter().map(|t| t.name).collect()))
            .collect())
    }

    pub fn search_fts(&self, query: &LocalSearchQuery) -> Result<LocalSearchResult, StorageError> {
        if let (Some(from), Some(to)) = (query.date_from, query.date_to)
            && from > to
        {
            return Err(StorageError::Validation(
                "date_from must be <= date_to".to_owned(),
            ));
        }

        let Some(match_expr) = build_fts_match_query(&query.query) else {
            return Ok(LocalSearchResult {
                query: query.query.clone(),
                total: 0,
                limit: query.limit,
                offset: query.offset,
                results: Vec::new(),
            });
        };

        let conn = self.lock_conn()?;
        let mut values = vec![SqlValue::Text(match_expr)];
        let mut conditions = vec![
            "items_fts MATCH ?1".to_owned(),
            "i.deleted_at IS NULL".to_owned(),
            "i.encryption_mode = 'none'".to_owned(),
        ];

        if let Some(ref folder_id) = query.folder_id {
            values.push(SqlValue::Text(folder_id.clone()));
            conditions.push(format!("i.folder_id = ?{}", values.len()));
        }

        if !query.kinds.is_empty() {
            let mut placeholders = Vec::with_capacity(query.kinds.len());
            for kind in &query.kinds {
                values.push(SqlValue::Text(kind.as_str().to_owned()));
                placeholders.push(format!("?{}", values.len()));
            }
            conditions.push(format!("i.kind IN ({})", placeholders.join(", ")));
        }

        for tag in &query.tags {
            let idx1 = values.len() + 1;
            let idx2 = values.len() + 2;
            values.push(SqlValue::Text(tag.clone()));
            values.push(SqlValue::Text(tag.clone()));
            conditions.push(format!(
                "EXISTS (SELECT 1 FROM item_tags it JOIN tags t ON t.id = it.tag_id
                 WHERE it.item_id = i.id AND (t.id = ?{idx1} OR t.name = ?{idx2}) AND t.deleted_at IS NULL)"
            ));
        }

        let date_col = match query.date_field {
            DateFilterField::CreatedAt => "i.created_at",
            DateFilterField::UpdatedAt => "i.updated_at",
        };
        if let Some(from) = query.date_from {
            values.push(SqlValue::Integer(from));
            conditions.push(format!("{date_col} >= ?{}", values.len()));
        }
        if let Some(to) = query.date_to {
            values.push(SqlValue::Integer(to));
            conditions.push(format!("{date_col} <= ?{}", values.len()));
        }

        let where_sql = conditions.join(" AND ");
        let count_sql = format!(
            "SELECT COUNT(*) FROM items_fts JOIN items i ON i.id = items_fts.item_id WHERE {where_sql}"
        );
        let total_i64: i64 =
            conn.query_row(&count_sql, params_from_iter(values.clone()), |row| {
                row.get(0)
            })?;
        let total = total_i64.max(0) as usize;

        if total == 0 || query.limit == 0 || query.offset >= total {
            return Ok(LocalSearchResult {
                query: query.query.clone(),
                total,
                limit: query.limit,
                offset: query.offset,
                results: Vec::new(),
            });
        }

        let limit_idx = values.len() + 1;
        let offset_idx = values.len() + 2;
        values.push(SqlValue::Integer(query.limit.min(i64::MAX as usize) as i64));
        values.push(SqlValue::Integer(query.offset.min(i64::MAX as usize) as i64));

        let data_sql = format!(
            "SELECT i.id, i.folder_id, i.kind, i.mime_type, i.title, i.content_inline, i.extracted_text,
                    i.encryption_mode, i.created_at, i.updated_at, bm25(items_fts) AS rank_score
             FROM items_fts
             JOIN items i ON i.id = items_fts.item_id
             WHERE {where_sql}
             ORDER BY bm25(items_fts) ASC, i.updated_at DESC, i.id ASC
             LIMIT ?{limit_idx} OFFSET ?{offset_idx}"
        );

        let mut stmt = conn.prepare(&data_sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            let item_id: String = row.get(0)?;
            let folder_id: Option<String> = row.get(1)?;
            let kind_str: String = row.get(2)?;
            let mime_type: String = row.get(3)?;
            let title: String = row.get(4)?;
            let content_inline: Option<String> = row.get(5)?;
            let extracted_text: Option<String> = row.get(6)?;
            let mode_str: String = row.get(7)?;
            let created_at: i64 = row.get(8)?;
            let updated_at: i64 = row.get(9)?;
            let rank_score: f64 = row.get(10)?;
            Ok((
                item_id,
                folder_id,
                kind_str,
                mime_type,
                title,
                content_inline,
                extracted_text,
                mode_str,
                created_at,
                updated_at,
                rank_score,
            ))
        })?;

        let mut raw_hits = Vec::new();
        for row in rows {
            raw_hits.push(row?);
        }
        let ids: Vec<String> = raw_hits.iter().map(|r| r.0.clone()).collect();
        let tag_map = fetch_item_tag_names_map_conn(&conn, &ids)?;

        let mut results = Vec::with_capacity(raw_hits.len());
        for (
            item_id,
            folder_id,
            kind_str,
            mime_type,
            title,
            content_inline,
            extracted_text,
            mode_str,
            created_at,
            updated_at,
            rank_score,
        ) in raw_hits
        {
            let kind = ItemKind::from_str(&kind_str)?;
            let encryption_mode = EncryptionMode::from_str(&mode_str)?;
            let score = normalize_bm25_score(rank_score);
            let snippet = build_search_snippet(
                &title,
                content_inline.as_deref(),
                extracted_text.as_deref(),
                &query.query,
            );
            let tags = tag_map.get(&item_id).cloned().unwrap_or_default();
            results.push(LocalSearchHit {
                item_id,
                title,
                kind,
                mime_type,
                folder_id,
                snippet,
                score,
                tags,
                encryption_mode,
                created_at,
                updated_at,
            });
        }

        Ok(LocalSearchResult {
            query: query.query.clone(),
            total,
            limit: query.limit,
            offset: query.offset,
            results,
        })
    }

    pub fn search_with_vault(
        &self,
        query: &LocalSearchQuery,
        vault: Option<&VaultSearchIndex>,
    ) -> Result<LocalSearchResult, StorageError> {
        let Some(vault_idx) = vault else {
            return self.search_fts(query);
        };

        let mut unpaged = query.clone();
        unpaged.offset = 0;
        unpaged.limit = if query.limit == 0 {
            0
        } else {
            query
                .offset
                .saturating_add(query.limit)
                .min(i64::MAX as usize)
        };

        let persistent = self.search_fts(&unpaged)?;
        let vault_res = vault_idx.search(&unpaged)?;
        let total = persistent.total.saturating_add(vault_res.total);

        if total == 0 || query.limit == 0 || query.offset >= total {
            return Ok(LocalSearchResult {
                query: query.query.clone(),
                total,
                limit: query.limit,
                offset: query.offset,
                results: Vec::new(),
            });
        }

        let mut merged = Vec::with_capacity(persistent.results.len() + vault_res.results.len());
        merged.extend(persistent.results);
        merged.extend(vault_res.results);
        merged.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.item_id.cmp(&b.item_id))
        });

        let page = if query.offset >= merged.len() {
            Vec::new()
        } else {
            let end = query.offset.saturating_add(query.limit).min(merged.len());
            merged[query.offset..end].to_vec()
        };

        Ok(LocalSearchResult {
            query: query.query.clone(),
            total,
            limit: query.limit,
            offset: query.offset,
            results: page,
        })
    }

    pub fn authorize_e2ee_source_item(
        &self,
        item: &Item,
        source_item_id: &str,
        allowed_folders: Option<&HashSet<String>>,
    ) -> Result<Item, StorageError> {
        let source_item = self.get_item(source_item_id)?;
        authorize_conflict_source_item(source_item, item, source_item_id, allowed_folders)
    }

    pub fn decrypt_e2ee_inline_item(
        &self,
        vmk: &VaultMasterKey,
        item: &Item,
        allowed_folders: Option<&HashSet<String>>,
    ) -> Result<DecryptedItemData, StorageError> {
        if item.encryption_mode != EncryptionMode::E2eeV1 {
            return Err(StorageError::Validation(
                "item is not encrypted with e2ee_v1".to_owned(),
            ));
        }
        if let Some(allowed) = allowed_folders
            && !item
                .folder_id
                .as_deref()
                .is_some_and(|fid| allowed.contains(fid))
        {
            return Err(StorageError::Unauthorized(
                "item is outside configured folder scope".to_owned(),
            ));
        }
        let meta_val = item
            .encryption_meta
            .as_ref()
            .ok_or_else(|| StorageError::Validation("missing encryption_meta".to_owned()))?;
        let meta: EncryptionMeta = serde_json::from_value(meta_val.clone())?;
        let encrypted_inline = item.content_inline.as_deref();
        match meta.source_item_id.as_deref() {
            Some(src) if src != item.id => {
                self.authorize_e2ee_source_item(item, src, allowed_folders)?;
                Ok(decrypt_conflict_copy_inline_item(
                    vmk,
                    &item.id,
                    src,
                    encrypted_inline,
                    &meta,
                )?)
            }
            _ => Ok(decrypt_inline_item(vmk, &item.id, encrypted_inline, &meta)?),
        }
    }

    pub fn rekey_verified_conflict_copy(
        &self,
        vmk: &VaultMasterKey,
        item_id: &str,
    ) -> Result<bool, StorageError> {
        self.rekey_verified_conflict_copy_inner(vmk, item_id, None)
    }

    pub fn rekey_verified_conflict_copy_at(
        &self,
        vmk: &VaultMasterKey,
        item_id: &str,
        now_ms: i64,
    ) -> Result<bool, StorageError> {
        self.rekey_verified_conflict_copy_inner(vmk, item_id, Some(now_ms))
    }

    fn rekey_verified_conflict_copy_inner(
        &self,
        vmk: &VaultMasterKey,
        item_id: &str,
        now_ms_override: Option<i64>,
    ) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let Some(mut item) = fetch_item_conn(&tx, item_id)? else {
            return Ok(false);
        };
        if item.encryption_mode != EncryptionMode::E2eeV1
            || item.deleted_at.is_some()
            || item.blob_sha256.is_some()
        {
            return Ok(false);
        }
        let Some(meta_val) = item.encryption_meta.as_ref() else {
            return Ok(false);
        };
        let Ok(meta) = serde_json::from_value::<EncryptionMeta>(meta_val.clone()) else {
            return Ok(false);
        };
        let Some(src) = meta.source_item_id.as_deref() else {
            return Ok(false);
        };
        if src == item.id {
            return Ok(false);
        }
        let source_item = fetch_item_conn(&tx, src)?;
        match authorize_conflict_source_item(source_item, &item, src, None) {
            Ok(_) => {}
            Err(StorageError::Unauthorized(_)) => return Ok(false),
            Err(err) => return Err(err),
        }
        let Ok((_, reencrypted)) = rekey_conflict_copy_inline_item(
            vmk,
            &item.id,
            src,
            item.content_inline.as_deref(),
            &meta,
        ) else {
            return Ok(false);
        };
        let effective_now_ms =
            now_ms_override.unwrap_or_else(|| current_epoch_ms().max(item.updated_at));
        let next_retry_at = now_ms_override.unwrap_or(0);
        let base_revision = item.revision;
        let next_meta_val = serde_json::to_value(&reencrypted.encryption_meta)?;
        let next_meta_json = serde_json::to_string(&next_meta_val)?;
        item.content_inline = reencrypted.content_inline;
        item.encryption_meta = Some(next_meta_val);
        item.validate_inline_size()?;
        item.byte_size = compute_item_byte_size_tx(
            &tx,
            item.blob_sha256.as_deref(),
            item.content_inline.as_deref(),
        )?;
        item.revision = base_revision
            .checked_add(1)
            .ok_or_else(|| StorageError::Validation("item revision overflow".to_owned()))?;
        item.updated_at = effective_now_ms;

        let updated = tx.execute(
            "UPDATE items
             SET content_inline = ?1,
                 byte_size = ?2,
                 encryption_meta_json = ?3,
                 revision = ?4,
                 updated_at = ?5
             WHERE id = ?6
               AND revision = ?7
               AND encryption_mode = 'e2ee_v1'
               AND deleted_at IS NULL
               AND blob_sha256 IS NULL",
            params![
                item.content_inline,
                item.byte_size as i64,
                next_meta_json,
                item.revision as i64,
                item.updated_at,
                item.id,
                base_revision as i64,
            ],
        )?;
        if updated != 1 {
            return Ok(false);
        }
        record_revision_tx(&tx, &item, "rekey", effective_now_ms)?;
        sync_item_fts_tx(&tx, &item.id)?;
        let mutation = PushMutation {
            client_mutation_id: format!("rekey-{}", generate_ulid()),
            entity_type: SyncEntityType::Item,
            entity_id: Some(item.id.clone()),
            op: SyncOp::Upsert,
            base_revision: Some(base_revision),
            permanent: None,
            data: Some(serde_json::json!({
                "id": item.id,
                "kind": item.kind,
                "title": item.title,
                "content_inline": item.content_inline,
                "blob_sha256": item.blob_sha256,
                "mime_type": item.mime_type,
                "metadata": item.metadata,
                "folder_id": item.folder_id,
                "encryption_mode": item.encryption_mode,
                "encryption_meta": item.encryption_meta,
                "ai_index_status": item.ai_index_status,
                "pinned": item.pinned,
            })),
            payload: None,
        };
        enqueue_outbox_tx_with_retry(&tx, &mutation, effective_now_ms, next_retry_at)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn rekey_all_verified_conflict_copies(
        &self,
        vmk: &VaultMasterKey,
    ) -> Result<usize, StorageError> {
        let items = self.list_encrypted_items_with_tags_for_vault()?;
        let mut rekeyed = 0usize;
        for (item, _) in items {
            if item_has_conflict_source_alias(&item)
                && self.rekey_verified_conflict_copy(vmk, &item.id)?
            {
                rekeyed += 1;
            }
        }
        Ok(rekeyed)
    }

    pub fn verify_vault_rekeyable(&self, old_vmk: &VaultMasterKey) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        for rev in fetch_encrypted_revisions_tx(&tx)? {
            let raw_meta = rev.encryption_meta_json.ok_or_else(|| {
                StorageError::Conflict(format!(
                    "encrypted item revision {} ({}) is missing encryption_meta",
                    rev.id, rev.item_id
                ))
            })?;
            let meta: EncryptionMeta = serde_json::from_str(&raw_meta)?;
            let parent_item = if meta
                .source_item_id
                .as_deref()
                .is_some_and(|src| src != rev.item_id)
            {
                Some(fetch_item_conn(&tx, &rev.item_id)?.ok_or_else(|| {
                    StorageError::Conflict(format!(
                        "encrypted conflict revision {} references missing item {}",
                        rev.id, rev.item_id
                    ))
                })?)
            } else {
                None
            };
            verify_rekey_record_tx(
                &tx,
                old_vmk,
                RekeyRecordInput {
                    item_id: &rev.item_id,
                    auth_item: parent_item.as_ref(),
                    blob_sha256: rev.blob_sha256.as_deref(),
                    content_inline: rev.content_inline.as_deref(),
                    meta,
                },
            )?;
        }

        for (item, raw_meta_opt) in fetch_encrypted_items_tx(&tx)? {
            let raw_meta = raw_meta_opt.ok_or_else(|| {
                StorageError::Conflict(format!(
                    "encrypted item {} is missing encryption_meta",
                    item.id
                ))
            })?;
            let meta: EncryptionMeta = serde_json::from_str(&raw_meta)?;
            verify_rekey_record_tx(
                &tx,
                old_vmk,
                RekeyRecordInput {
                    item_id: &item.id,
                    auth_item: Some(&item),
                    blob_sha256: item.blob_sha256.as_deref(),
                    content_inline: item.content_inline.as_deref(),
                    meta,
                },
            )?;
        }

        Ok(())
    }

    pub fn rotate_vault_key_and_credentials(
        &self,
        old_vmk: &VaultMasterKey,
        new_vmk: &VaultMasterKey,
        sync_state_entries: &[(&str, &str)],
        actor: &str,
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        for (key, _) in sync_state_entries {
            if key.trim().is_empty() {
                return Err(StorageError::Validation(
                    "sync_state key must not be empty".to_owned(),
                ));
            }
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;

        rekey_encrypted_revisions_tx(&tx, old_vmk, new_vmk)?;
        let rekeyed_items = rekey_encrypted_items_tx(&tx, old_vmk, new_vmk, actor, now_ms)?;

        for (key, value) in sync_state_entries {
            tx.execute(
                "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![key, value, now_ms],
            )?;
        }

        tx.commit()?;
        Ok(rekeyed_items)
    }
}

pub struct VaultTransitionOptions<'a> {
    pub vmk: &'a VaultMasterKey,
    pub key_id: &'a str,
    pub client_mutation_id: &'a str,
    pub fallback_base_revision: Option<u64>,
}

struct ItemOutboxRow {
    status: String,
    base_revision: Option<u64>,
    attempt_count: u32,
    has_last_error: bool,
}

struct PlaintextRevisionRow {
    id: String,
    item_id: String,
    title: String,
    content_inline: Option<String>,
    blob_sha256: Option<String>,
}

fn apply_item_patch_fields_tx(
    tx: &Transaction<'_>,
    item: &mut Item,
    patch: ItemPatch,
) -> Result<(), StorageError> {
    if let Some(new_folder) = patch.folder_id {
        if let Some(ref fid) = new_folder {
            ensure_folder_active_tx(tx, fid)?;
        }
        item.folder_id = new_folder;
    }
    if let Some(kind) = patch.kind {
        item.kind = kind;
    }
    if let Some(mime_type) = patch.mime_type {
        item.mime_type = mime_type;
    }
    if let Some(title) = patch.title {
        item.title = title;
    }
    if let Some(content_inline) = patch.content_inline {
        item.content_inline = content_inline;
    }
    if let Some(blob_sha256) = patch.blob_sha256 {
        if let Some(ref sha) = blob_sha256
            && !BlobMeta::is_valid_sha256(sha)
        {
            return Err(StorageError::Model(
                typica_model::ModelError::InvalidSha256(sha.clone()),
            ));
        }
        item.blob_url = blob_sha256.as_deref().map(|s| format!("/v1/blobs/{s}"));
        item.blob_sha256 = blob_sha256;
    }
    if let Some(metadata) = patch.metadata {
        if !metadata.is_object() {
            return Err(StorageError::Validation(
                "item metadata must be a JSON object".to_owned(),
            ));
        }
        item.metadata = metadata;
    }
    if let Some(extracted_text) = patch.extracted_text {
        item.extracted_text = extracted_text;
    }
    if let Some(encryption_mode) = patch.encryption_mode {
        item.encryption_mode = encryption_mode;
    }
    if let Some(encryption_meta) = patch.encryption_meta {
        item.encryption_meta = encryption_meta;
    }
    if let Some(ai_index_status) = patch.ai_index_status {
        item.ai_index_status = ai_index_status;
    }
    if let Some(pinned) = patch.pinned {
        item.pinned = pinned;
    }
    Ok(())
}

fn fetch_item_outbox_rows_tx(
    tx: &Transaction<'_>,
    item_id: &str,
) -> Result<Vec<ItemOutboxRow>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT status, base_revision, attempt_count, last_error IS NOT NULL
         FROM mutation_outbox
         WHERE entity_type = 'item' AND entity_id = ?1
         ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([item_id], |row| {
        let base_rev: Option<i64> = row.get(1)?;
        let attempt_count: i64 = row.get(2)?;
        let has_last_error: bool = row.get(3)?;
        Ok(ItemOutboxRow {
            status: row.get(0)?,
            base_revision: base_rev.map(|v| v.max(0) as u64),
            attempt_count: attempt_count.max(0) as u32,
            has_last_error,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn scrub_plaintext_revisions_tx(tx: &Transaction<'_>, item_id: &str) -> Result<(), StorageError> {
    tx.execute(
        "UPDATE item_revisions
         SET title = ?2,
             content_inline = NULL,
             blob_sha256 = NULL,
             metadata_json = '{}'
         WHERE item_id = ?1 AND encryption_mode = 'none'",
        params![item_id, typica_model::ENCRYPTED_TITLE_PLACEHOLDER],
    )?;
    Ok(())
}

fn reencrypt_plaintext_revisions_tx(
    tx: &Transaction<'_>,
    item_id: &str,
    vmk: &VaultMasterKey,
    key_id: &str,
) -> Result<(), StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id, item_id, title, content_inline, blob_sha256
         FROM item_revisions
         WHERE item_id = ?1 AND encryption_mode = 'none'
         ORDER BY revision ASC",
    )?;
    let rows = stmt.query_map([item_id], |row| {
        Ok(PlaintextRevisionRow {
            id: row.get(0)?,
            item_id: row.get(1)?,
            title: row.get(2)?,
            content_inline: row.get(3)?,
            blob_sha256: row.get(4)?,
        })
    })?;
    let mut plain_revs = Vec::new();
    for row in rows {
        plain_revs.push(row?);
    }
    drop(stmt);

    for rev in plain_revs {
        let inline_to_encrypt = if rev.blob_sha256.is_some() {
            None
        } else {
            rev.content_inline.as_deref()
        };
        let mut encrypted =
            encrypt_inline_item(vmk, key_id, &rev.item_id, &rev.title, inline_to_encrypt)?;
        if encrypted
            .content_inline
            .as_deref()
            .is_some_and(|text| text.len() > typica_model::MAX_INLINE_CONTENT_BYTES)
        {
            encrypted = encrypt_inline_item(vmk, key_id, &rev.item_id, &rev.title, None)?;
        }
        let meta_json = serde_json::to_string(&encrypted.encryption_meta)?;
        tx.execute(
            "UPDATE item_revisions
             SET title = ?1,
                 content_inline = ?2,
                 blob_sha256 = NULL,
                 metadata_json = '{}',
                 encryption_mode = 'e2ee_v1',
                 encryption_meta_json = ?3
             WHERE id = ?4",
            params![
                typica_model::ENCRYPTED_TITLE_PLACEHOLDER,
                encrypted.content_inline,
                meta_json,
                rev.id,
            ],
        )?;
    }
    Ok(())
}

fn delete_item_links_for_item_tx(tx: &Transaction<'_>, item_id: &str) -> Result<(), StorageError> {
    tx.execute(
        "DELETE FROM item_links WHERE source_item_id = ?1 OR target_item_id = ?1",
        [item_id],
    )?;
    Ok(())
}

struct RekeyRecordInput<'a> {
    item_id: &'a str,
    auth_item: Option<&'a Item>,
    blob_sha256: Option<&'a str>,
    content_inline: Option<&'a str>,
    meta: EncryptionMeta,
}

enum VerifiedRekeySource {
    Direct {
        dek: ItemDek,
        meta: EncryptionMeta,
    },
    ConflictInline {
        decrypted: DecryptedItemData,
        key_id: String,
    },
}

struct RekeyedInlinePayload {
    next_content: Option<Option<String>>,
    next_meta: serde_json::Value,
}

struct EncryptedRevisionRow {
    id: String,
    item_id: String,
    content_inline: Option<String>,
    blob_sha256: Option<String>,
    encryption_meta_json: Option<String>,
}

fn fetch_encrypted_revisions_tx(
    tx: &Transaction<'_>,
) -> Result<Vec<EncryptedRevisionRow>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id, item_id, content_inline, blob_sha256, encryption_meta_json
         FROM item_revisions
         WHERE encryption_mode = 'e2ee_v1'
         ORDER BY item_id ASC, revision ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(EncryptedRevisionRow {
            id: row.get(0)?,
            item_id: row.get(1)?,
            content_inline: row.get(2)?,
            blob_sha256: row.get(3)?,
            encryption_meta_json: row.get(4)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn fetch_encrypted_items_tx(
    tx: &Transaction<'_>,
) -> Result<Vec<(Item, Option<String>)>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256,
                byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json,
                ai_index_status, revision, pinned, created_at, updated_at, deleted_at
         FROM items
         WHERE encryption_mode = 'e2ee_v1'
         ORDER BY updated_at DESC, id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        let raw_meta: Option<String> = row.get(11)?;
        let item = row_to_item(row)?;
        Ok((item, raw_meta))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn rekey_encrypted_revisions_tx(
    tx: &Transaction<'_>,
    old_vmk: &VaultMasterKey,
    new_vmk: &VaultMasterKey,
) -> Result<(), StorageError> {
    let revisions = fetch_encrypted_revisions_tx(tx)?;

    for rev in revisions {
        let raw_meta = rev.encryption_meta_json.ok_or_else(|| {
            StorageError::Conflict(format!(
                "encrypted item revision {} ({}) is missing encryption_meta",
                rev.id, rev.item_id
            ))
        })?;
        let meta: EncryptionMeta = serde_json::from_str(&raw_meta)?;
        let parent_item = if meta
            .source_item_id
            .as_deref()
            .is_some_and(|src| src != rev.item_id)
        {
            Some(fetch_item_conn(tx, &rev.item_id)?.ok_or_else(|| {
                StorageError::Conflict(format!(
                    "encrypted conflict revision {} references missing item {}",
                    rev.id, rev.item_id
                ))
            })?)
        } else {
            None
        };
        let RekeyedInlinePayload {
            next_content,
            next_meta,
        } = rekey_encrypted_meta_tx(
            tx,
            old_vmk,
            new_vmk,
            RekeyRecordInput {
                item_id: &rev.item_id,
                auth_item: parent_item.as_ref(),
                blob_sha256: rev.blob_sha256.as_deref(),
                content_inline: rev.content_inline.as_deref(),
                meta,
            },
        )?;
        let next_meta_json = serde_json::to_string(&next_meta)?;
        match next_content {
            Some(content) => {
                if let Some(ref text) = content
                    && text.len() > typica_model::MAX_INLINE_CONTENT_BYTES
                {
                    return Err(StorageError::Model(
                        typica_model::ModelError::InlineContentTooLarge {
                            max_bytes: typica_model::MAX_INLINE_CONTENT_BYTES,
                            actual_bytes: text.len(),
                        },
                    ));
                }
                tx.execute(
                    "UPDATE item_revisions
                     SET content_inline = ?1, encryption_meta_json = ?2
                     WHERE id = ?3",
                    params![content, next_meta_json, rev.id],
                )?;
            }
            None => {
                tx.execute(
                    "UPDATE item_revisions
                     SET encryption_meta_json = ?1
                     WHERE id = ?2",
                    params![next_meta_json, rev.id],
                )?;
            }
        }
    }
    Ok(())
}

fn rekey_encrypted_items_tx(
    tx: &Transaction<'_>,
    old_vmk: &VaultMasterKey,
    new_vmk: &VaultMasterKey,
    actor: &str,
    now_ms: i64,
) -> Result<usize, StorageError> {
    let encrypted_items = fetch_encrypted_items_tx(tx)?;

    let mut rekeyed_items = 0usize;
    for (mut item, raw_meta_opt) in encrypted_items {
        let raw_meta = raw_meta_opt.ok_or_else(|| {
            StorageError::Conflict(format!(
                "encrypted item {} is missing encryption_meta",
                item.id
            ))
        })?;
        let meta: EncryptionMeta = serde_json::from_str(&raw_meta)?;
        let auth_item = item.clone();
        let RekeyedInlinePayload {
            next_content,
            next_meta,
        } = rekey_encrypted_meta_tx(
            tx,
            old_vmk,
            new_vmk,
            RekeyRecordInput {
                item_id: &item.id,
                auth_item: Some(&auth_item),
                blob_sha256: item.blob_sha256.as_deref(),
                content_inline: item.content_inline.as_deref(),
                meta,
            },
        )?;

        if let Some(content) = next_content {
            item.content_inline = content;
        }
        item.encryption_meta = Some(next_meta);
        item.validate_inline_size()?;
        item.byte_size = compute_item_byte_size_tx(
            tx,
            item.blob_sha256.as_deref(),
            item.content_inline.as_deref(),
        )?;
        item.updated_at = now_ms;

        if item.deleted_at.is_none() {
            let base_revision = item.revision;
            item.revision = base_revision
                .checked_add(1)
                .ok_or_else(|| StorageError::Validation("item revision overflow".to_owned()))?;
            insert_or_update_item_tx(tx, &item)?;
            record_revision_tx(tx, &item, actor, now_ms)?;
            sync_item_fts_tx(tx, &item.id)?;
            let tag_names = fetch_item_tag_names_conn(tx, &item.id)?;
            let mutation = PushMutation {
                client_mutation_id: format!("vault-rekey-{}", generate_ulid()),
                entity_type: SyncEntityType::Item,
                entity_id: Some(item.id.clone()),
                op: SyncOp::Upsert,
                base_revision: Some(base_revision),
                permanent: None,
                data: Some(serde_json::json!({
                    "id": item.id,
                    "kind": item.kind,
                    "title": item.title,
                    "content_inline": item.content_inline,
                    "blob_sha256": item.blob_sha256,
                    "mime_type": item.mime_type,
                    "metadata": item.metadata,
                    "folder_id": item.folder_id,
                    "encryption_mode": item.encryption_mode,
                    "encryption_meta": item.encryption_meta,
                    "ai_index_status": item.ai_index_status,
                    "pinned": item.pinned,
                    "tags": tag_names,
                })),
                payload: None,
            };
            enqueue_outbox_tx_with_retry(tx, &mutation, now_ms, now_ms)?;
        } else {
            insert_or_update_item_tx(tx, &item)?;
            sync_item_fts_tx(tx, &item.id)?;
        }
        rekeyed_items += 1;
    }

    Ok(rekeyed_items)
}

fn verify_rekey_record_tx(
    tx: &Transaction<'_>,
    old_vmk: &VaultMasterKey,
    input: RekeyRecordInput<'_>,
) -> Result<VerifiedRekeySource, StorageError> {
    let meta = input.meta;
    match meta.source_item_id.as_deref() {
        Some(src) if src != input.item_id => {
            let item_for_auth = input.auth_item.ok_or_else(|| {
                StorageError::Conflict(format!(
                    "encrypted conflict item {} has no parent item",
                    input.item_id
                ))
            })?;
            if input.blob_sha256.is_some() {
                return Err(StorageError::Conflict(format!(
                    "blob-backed conflict item {} cannot be rekeyed",
                    input.item_id
                )));
            }
            let source_item = fetch_item_conn(tx, src)?;
            match authorize_conflict_source_item(source_item, item_for_auth, src, None) {
                Ok(_) => {}
                Err(StorageError::Unauthorized(msg)) => {
                    return Err(StorageError::Conflict(format!(
                        "encrypted conflict item {} failed authorization: {msg}",
                        input.item_id
                    )));
                }
                Err(err) => return Err(err),
            }
            let decrypted = decrypt_conflict_copy_inline_item(
                old_vmk,
                input.item_id,
                src,
                input.content_inline,
                &meta,
            )
            .map_err(|_| {
                StorageError::Conflict(format!(
                    "encrypted conflict item {} cannot be decrypted with current vault key",
                    input.item_id
                ))
            })?;
            Ok(VerifiedRekeySource::ConflictInline {
                decrypted,
                key_id: meta.key_id,
            })
        }
        _ => {
            let dek = unwrap_dek(old_vmk, &meta.wrapped_dek, input.item_id).map_err(|_| {
                StorageError::Conflict(format!(
                    "encrypted item {} cannot be unwrapped with current vault key",
                    input.item_id
                ))
            })?;
            Ok(VerifiedRekeySource::Direct { dek, meta })
        }
    }
}

fn rekey_encrypted_meta_tx(
    tx: &Transaction<'_>,
    old_vmk: &VaultMasterKey,
    new_vmk: &VaultMasterKey,
    input: RekeyRecordInput<'_>,
) -> Result<RekeyedInlinePayload, StorageError> {
    let item_id = input.item_id;
    match verify_rekey_record_tx(tx, old_vmk, input)? {
        VerifiedRekeySource::ConflictInline { decrypted, key_id } => {
            let reencrypted = encrypt_inline_item(
                new_vmk,
                &key_id,
                item_id,
                &decrypted.title,
                decrypted.content_inline.as_deref(),
            )?;
            Ok(RekeyedInlinePayload {
                next_content: Some(reencrypted.content_inline),
                next_meta: serde_json::to_value(&reencrypted.encryption_meta)?,
            })
        }
        VerifiedRekeySource::Direct { dek, mut meta } => {
            meta.wrapped_dek = wrap_dek(new_vmk, &dek, item_id)?;
            meta.source_item_id = None;
            Ok(RekeyedInlinePayload {
                next_content: None,
                next_meta: serde_json::to_value(&meta)?,
            })
        }
    }
}

fn upsert_item_tx(
    tx: &Transaction<'_>,
    item: &Item,
    tag_ids: &[String],
    links: &[ItemLink],
) -> Result<(), StorageError> {
    insert_or_update_item_tx(tx, item)?;
    replace_item_tags_tx(tx, &item.id, tag_ids)?;
    replace_item_links_tx(tx, &item.id, links)?;
    sync_item_fts_tx(tx, &item.id)?;
    Ok(())
}

fn item_has_conflict_source_alias(item: &Item) -> bool {
    item.encryption_meta
        .as_ref()
        .and_then(|v| v.get("source_item_id"))
        .and_then(|v| v.as_str())
        .is_some_and(|src| src != item.id)
}

fn can_apply_sync_item_upsert_tx(
    tx: &Transaction<'_>,
    item: &Item,
    excluding_outbox_id: Option<i64>,
) -> Result<bool, StorageError> {
    if has_pending_or_newer_item_outbox_tx(tx, &item.id, excluding_outbox_id)? {
        return Ok(false);
    }
    let Some(existing) = fetch_item_conn(tx, &item.id)? else {
        return Ok(true);
    };
    if existing.revision > item.revision {
        return Ok(false);
    }
    if existing.revision == item.revision
        && existing.encryption_mode == EncryptionMode::E2eeV1
        && !item_has_conflict_source_alias(&existing)
        && item_has_conflict_source_alias(item)
    {
        return Ok(false);
    }
    Ok(true)
}

fn authorize_conflict_source_item(
    source_item: Option<Item>,
    item: &Item,
    source_item_id: &str,
    allowed_folders: Option<&HashSet<String>>,
) -> Result<Item, StorageError> {
    if let Some(allowed) = allowed_folders
        && !item
            .folder_id
            .as_deref()
            .is_some_and(|fid| allowed.contains(fid))
    {
        return Err(StorageError::Unauthorized(
            "item is outside configured folder scope".to_owned(),
        ));
    }
    let Some(source) = source_item else {
        return Err(StorageError::Unauthorized(format!(
            "unauthenticated conflict source_item_id: {source_item_id}"
        )));
    };
    if source.encryption_mode != EncryptionMode::E2eeV1 {
        return Err(StorageError::Unauthorized(
            "conflict source item is not E2EE".to_owned(),
        ));
    }
    if source.folder_id != item.folder_id {
        return Err(StorageError::Unauthorized(
            "cross-folder conflict source_item_id alias rejected".to_owned(),
        ));
    }
    if let Some(allowed) = allowed_folders
        && !source
            .folder_id
            .as_deref()
            .is_some_and(|fid| allowed.contains(fid))
    {
        return Err(StorageError::Unauthorized(
            "conflict source item is outside configured folder scope".to_owned(),
        ));
    }
    Ok(source)
}

pub(crate) fn normalize_bm25_score(bm25_raw: f64) -> f64 {
    if bm25_raw <= 0.0 {
        -bm25_raw + 1.0
    } else {
        1.0 / (1.0 + bm25_raw)
    }
}

fn upsert_folder_tx(tx: &Transaction<'_>, folder: &Folder) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO folders (id, parent_id, name, icon, sort_order, is_vault, ai_index_policy, created_at, updated_at, deleted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
           parent_id = excluded.parent_id,
           name = excluded.name,
           icon = excluded.icon,
           sort_order = excluded.sort_order,
           is_vault = excluded.is_vault,
           ai_index_policy = excluded.ai_index_policy,
           updated_at = excluded.updated_at,
           deleted_at = excluded.deleted_at",
        params![
            folder.id,
            folder.parent_id,
            folder.name,
            folder.icon,
            folder.sort_order,
            i64::from(folder.is_vault),
            folder.ai_index_policy.as_str(),
            folder.created_at,
            folder.updated_at,
            folder.deleted_at,
        ],
    )?;
    Ok(())
}

fn ensure_folder_active_tx(tx: &Transaction<'_>, folder_id: &str) -> Result<(), StorageError> {
    let deleted_at: Option<Option<i64>> = tx
        .query_row(
            "SELECT deleted_at FROM folders WHERE id = ?1",
            [folder_id],
            |row| row.get(0),
        )
        .optional()?;
    match deleted_at {
        None | Some(Some(_)) => Err(StorageError::NotFound {
            entity: "folder",
            id: folder_id.to_owned(),
        }),
        Some(None) => Ok(()),
    }
}

fn would_create_folder_cycle(
    tx: &Transaction<'_>,
    folder_id: &str,
    new_parent_id: &str,
) -> Result<bool, StorageError> {
    let mut current = Some(new_parent_id.to_owned());
    let mut visited = HashSet::new();
    while let Some(id) = current {
        if id == folder_id {
            return Ok(true);
        }
        if !visited.insert(id.clone()) {
            return Ok(true);
        }
        current = tx
            .query_row(
                "SELECT parent_id FROM folders WHERE id = ?1",
                [&id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
    }
    Ok(false)
}

fn compute_item_byte_size_tx(
    tx: &Transaction<'_>,
    blob_sha256: Option<&str>,
    content_inline: Option<&str>,
) -> Result<u64, StorageError> {
    if let Some(sha) = blob_sha256 {
        let blob_size: Option<i64> = tx
            .query_row(
                "SELECT byte_size FROM blobs WHERE sha256 = ?1",
                [sha],
                |row| row.get(0),
            )
            .optional()?;
        return blob_size
            .map(|v| v.max(0) as u64)
            .ok_or_else(|| StorageError::NotFound {
                entity: "blob",
                id: sha.to_owned(),
            });
    }
    Ok(content_inline.map_or(0, |s| s.len() as u64))
}

fn insert_or_update_item_tx(tx: &Transaction<'_>, item: &Item) -> Result<(), StorageError> {
    let metadata_json = serde_json::to_string(&item.metadata)?;
    let encryption_meta_json = item
        .encryption_meta
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;

    tx.execute(
        "INSERT INTO items (
           id, folder_id, kind, mime_type, title, content_inline, blob_sha256,
           byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json,
           ai_index_status, revision, pinned, created_at, updated_at, deleted_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(id) DO UPDATE SET
           folder_id = excluded.folder_id,
           kind = excluded.kind,
           mime_type = excluded.mime_type,
           title = excluded.title,
           content_inline = excluded.content_inline,
           blob_sha256 = excluded.blob_sha256,
           byte_size = excluded.byte_size,
           metadata_json = excluded.metadata_json,
           extracted_text = excluded.extracted_text,
           encryption_mode = excluded.encryption_mode,
           encryption_meta_json = excluded.encryption_meta_json,
           ai_index_status = excluded.ai_index_status,
           revision = excluded.revision,
           pinned = excluded.pinned,
           updated_at = excluded.updated_at,
           deleted_at = excluded.deleted_at",
        params![
            item.id,
            item.folder_id,
            item.kind.as_str(),
            item.mime_type,
            item.title,
            item.content_inline,
            item.blob_sha256,
            item.byte_size as i64,
            metadata_json,
            item.extracted_text,
            item.encryption_mode.as_str(),
            encryption_meta_json,
            item.ai_index_status.as_str(),
            item.revision as i64,
            i64::from(item.pinned),
            item.created_at,
            item.updated_at,
            item.deleted_at,
        ],
    )?;
    Ok(())
}

fn record_revision_tx(
    tx: &Transaction<'_>,
    item: &Item,
    actor: &str,
    created_at: i64,
) -> Result<(), StorageError> {
    let rev_id = generate_ulid();
    let metadata_json = serde_json::to_string(&item.metadata)?;
    let encryption_meta_json = item
        .encryption_meta
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;

    tx.execute(
        "INSERT INTO item_revisions (
           id, item_id, revision, kind, mime_type, title, content_inline, blob_sha256,
           metadata_json, encryption_mode, encryption_meta_json, actor, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            rev_id,
            item.id,
            item.revision as i64,
            item.kind.as_str(),
            item.mime_type,
            item.title,
            item.content_inline,
            item.blob_sha256,
            metadata_json,
            item.encryption_mode.as_str(),
            encryption_meta_json,
            actor,
            created_at,
        ],
    )?;
    Ok(())
}

fn resolve_tag_ids_tx(
    tx: &Transaction<'_>,
    tag_names: &[String],
    tag_ids: &[String],
    now_ms: i64,
) -> Result<Vec<String>, StorageError> {
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();

    for tid in tag_ids {
        let trimmed = tid.trim();
        if trimmed.is_empty() {
            continue;
        }
        let exists: Option<Option<i64>> = tx
            .query_row(
                "SELECT deleted_at FROM tags WHERE id = ?1",
                [trimmed],
                |row| row.get(0),
            )
            .optional()?;
        match exists {
            None | Some(Some(_)) => {
                return Err(StorageError::NotFound {
                    entity: "tag",
                    id: trimmed.to_owned(),
                });
            }
            Some(None) => {
                if seen.insert(trimmed.to_owned()) {
                    resolved.push(trimmed.to_owned());
                }
            }
        }
    }

    for name in tag_names {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        let existing = tx
            .query_row(
                "SELECT id, deleted_at FROM tags WHERE name = ?1",
                [trimmed],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?;

        let id = match existing {
            Some((eid, None)) => eid,
            Some((eid, Some(_))) => {
                tx.execute("UPDATE tags SET deleted_at = NULL WHERE id = ?1", [&eid])?;
                sync_tag_items_fts_tx(tx, &eid)?;
                eid
            }
            None => {
                let new_id = generate_ulid();
                tx.execute(
                    "INSERT INTO tags (id, name, color, created_at, deleted_at) VALUES (?1, ?2, NULL, ?3, NULL)",
                    params![new_id, trimmed, now_ms],
                )?;
                new_id
            }
        };

        if seen.insert(id.clone()) {
            resolved.push(id);
        }
    }

    Ok(resolved)
}

fn replace_item_tags_tx(
    tx: &Transaction<'_>,
    item_id: &str,
    tag_ids: &[String],
) -> Result<(), StorageError> {
    tx.execute("DELETE FROM item_tags WHERE item_id = ?1", [item_id])?;
    let mut seen = HashSet::new();
    for tid in tag_ids {
        if seen.insert(tid.as_str()) {
            tx.execute(
                "INSERT INTO item_tags (item_id, tag_id) VALUES (?1, ?2)",
                params![item_id, tid],
            )?;
        }
    }
    Ok(())
}

fn replace_item_links_tx(
    tx: &Transaction<'_>,
    source_item_id: &str,
    links: &[ItemLink],
) -> Result<(), StorageError> {
    tx.execute(
        "DELETE FROM item_links WHERE source_item_id = ?1",
        [source_item_id],
    )?;
    for link in links {
        if link.source_item_id != source_item_id {
            return Err(StorageError::Validation(
                "link source_item_id mismatch".to_owned(),
            ));
        }
        if link.source_item_id == link.target_item_id {
            continue;
        }
        tx.execute(
            "INSERT INTO item_links (source_item_id, target_item_id, link_type, context_snippet)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(source_item_id, target_item_id, link_type) DO UPDATE SET
               context_snippet = excluded.context_snippet",
            params![
                link.source_item_id,
                link.target_item_id,
                link.link_type.as_str(),
                link.context_snippet,
            ],
        )?;
    }
    Ok(())
}

fn insert_item_fts_row_tx(
    tx: &Transaction<'_>,
    item_id: &str,
    title: &str,
    content_inline: Option<&str>,
    extracted_text: Option<&str>,
    tag_names: &[String],
) -> Result<(), StorageError> {
    let aug_title = augment_text_for_fts(title);
    let aug_content = augment_text_for_fts(content_inline.unwrap_or(""));
    let aug_extracted = augment_text_for_fts(extracted_text.unwrap_or(""));
    let aug_tags = augment_text_for_fts(&tag_names.join(" "));

    let mut stmt = tx.prepare_cached(
        "INSERT INTO items_fts (item_id, title, content, extracted_text, tags)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    stmt.execute(params![
        item_id,
        aug_title,
        aug_content,
        aug_extracted,
        aug_tags
    ])?;
    Ok(())
}

pub(crate) fn rebuild_persistent_fts_tx(tx: &Transaction<'_>) -> Result<(), StorageError> {
    tx.execute("DELETE FROM items_fts", [])?;
    let mut rows_to_index = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, title, content_inline, extracted_text
             FROM items
             WHERE encryption_mode = 'none' AND deleted_at IS NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        for row in rows {
            rows_to_index.push(row?);
        }
    }
    if rows_to_index.is_empty() {
        return Ok(());
    }
    let item_ids: Vec<String> = rows_to_index
        .iter()
        .map(|(id, _, _, _)| id.clone())
        .collect();
    let tag_names_map = fetch_item_tag_names_map_conn(tx, &item_ids)?;
    for (item_id, title, content_inline, extracted_text) in rows_to_index {
        let tag_names = tag_names_map
            .get(&item_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        insert_item_fts_row_tx(
            tx,
            &item_id,
            &title,
            content_inline.as_deref(),
            extracted_text.as_deref(),
            tag_names,
        )?;
    }
    Ok(())
}

fn sync_item_fts_tx(tx: &Transaction<'_>, item_id: &str) -> Result<(), StorageError> {
    tx.execute("DELETE FROM items_fts WHERE item_id = ?1", [item_id])?;
    let Some(item) = fetch_item_conn(tx, item_id)? else {
        return Ok(());
    };
    if item.encryption_mode != EncryptionMode::None || item.deleted_at.is_some() {
        return Ok(());
    }

    let tag_names = fetch_item_tag_names_conn(tx, item_id)?;
    insert_item_fts_row_tx(
        tx,
        &item.id,
        &item.title,
        item.content_inline.as_deref(),
        item.extracted_text.as_deref(),
        &tag_names,
    )
}

fn sync_items_fts_tx(tx: &Transaction<'_>, item_ids: &[String]) -> Result<(), StorageError> {
    for item_id in item_ids {
        sync_item_fts_tx(tx, item_id)?;
    }
    Ok(())
}

fn sync_tag_items_fts_tx(tx: &Transaction<'_>, tag_id: &str) -> Result<(), StorageError> {
    let affected = list_item_ids_for_tag_tx(tx, tag_id)?;
    sync_items_fts_tx(tx, &affected)
}

fn list_item_ids_for_tag_tx(
    tx: &Transaction<'_>,
    tag_id: &str,
) -> Result<Vec<String>, StorageError> {
    let mut stmt = tx.prepare("SELECT item_id FROM item_tags WHERE tag_id = ?1")?;
    let rows = stmt.query_map([tag_id], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn fetch_item_conn(conn: &Connection, id: &str) -> Result<Option<Item>, StorageError> {
    conn.query_row(
        "SELECT id, folder_id, kind, mime_type, title, content_inline, blob_sha256,
                byte_size, metadata_json, extracted_text, encryption_mode, encryption_meta_json,
                ai_index_status, revision, pinned, created_at, updated_at, deleted_at
         FROM items WHERE id = ?1",
        [id],
        row_to_item,
    )
    .optional()
    .map_err(StorageError::from)
}

fn fetch_item_detail_tx(
    tx: &Transaction<'_>,
    id: &str,
) -> Result<Option<ItemDetail>, StorageError> {
    fetch_item_detail_conn(tx, id)
}

fn fetch_item_detail_conn(conn: &Connection, id: &str) -> Result<Option<ItemDetail>, StorageError> {
    let Some(item) = fetch_item_conn(conn, id)? else {
        return Ok(None);
    };
    let tags = fetch_item_tags_conn(conn, id)?;
    let backlinks = fetch_backlinks_conn(conn, id)?;
    let outgoing_links = fetch_outgoing_links_conn(conn, id)?;
    Ok(Some(ItemDetail {
        item,
        tags,
        backlinks,
        outgoing_links,
    }))
}

fn fetch_item_tags_conn(conn: &Connection, item_id: &str) -> Result<Vec<TagSummary>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT t.id, t.name, t.color
         FROM item_tags it
         JOIN tags t ON t.id = it.tag_id
         WHERE it.item_id = ?1 AND t.deleted_at IS NULL
         ORDER BY t.name ASC, t.id ASC",
    )?;
    let rows = stmt.query_map([item_id], |row| {
        Ok(TagSummary {
            id: row.get(0)?,
            name: row.get(1)?,
            color: row.get(2)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn fetch_item_tag_names_conn(
    conn: &Connection,
    item_id: &str,
) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT t.name
         FROM item_tags it
         JOIN tags t ON t.id = it.tag_id
         WHERE it.item_id = ?1 AND t.deleted_at IS NULL
         ORDER BY t.name ASC",
    )?;
    let rows = stmt.query_map([item_id], |row| row.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn fetch_item_tags_map_conn(
    conn: &Connection,
    item_ids: &[String],
) -> Result<HashMap<String, Vec<TagSummary>>, StorageError> {
    let mut map: HashMap<String, Vec<TagSummary>> = HashMap::new();
    if item_ids.is_empty() {
        return Ok(map);
    }
    for chunk in item_ids.chunks(80) {
        let mut placeholders = Vec::with_capacity(chunk.len());
        let mut values = Vec::with_capacity(chunk.len());
        for (idx, id) in chunk.iter().enumerate() {
            placeholders.push(format!("?{}", idx + 1));
            values.push(SqlValue::Text(id.clone()));
        }
        let sql = format!(
            "SELECT it.item_id, t.id, t.name, t.color
             FROM item_tags it
             JOIN tags t ON t.id = it.tag_id
             WHERE it.item_id IN ({}) AND t.deleted_at IS NULL
             ORDER BY t.name ASC, t.id ASC",
            placeholders.join(", ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            Ok((
                row.get::<_, String>(0)?,
                TagSummary {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    color: row.get(3)?,
                },
            ))
        })?;
        for row in rows {
            let (item_id, tag) = row?;
            map.entry(item_id).or_default().push(tag);
        }
    }
    Ok(map)
}

fn fetch_item_tag_names_map_conn(
    conn: &Connection,
    item_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, StorageError> {
    let tag_map = fetch_item_tags_map_conn(conn, item_ids)?;
    Ok(tag_map
        .into_iter()
        .map(|(item_id, tags)| (item_id, tags.into_iter().map(|t| t.name).collect()))
        .collect())
}

fn collect_vault_folder_ids_conn(conn: &Connection) -> Result<HashSet<String>, StorageError> {
    let mut stmt = conn.prepare("SELECT id, parent_id, is_vault FROM folders")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, i64>(2)? != 0,
        ))
    })?;
    let mut parent_map: HashMap<String, Option<String>> = HashMap::new();
    let mut vault_ids: HashSet<String> = HashSet::new();
    for row in rows {
        let (id, parent_id, is_vault) = row?;
        if is_vault {
            vault_ids.insert(id.clone());
        }
        parent_map.insert(id, parent_id);
    }
    for id in parent_map.keys() {
        if vault_ids.contains(id) {
            continue;
        }
        let mut cur = parent_map.get(id).and_then(|p| p.as_deref());
        let mut seen = HashSet::new();
        seen.insert(id.as_str());
        while let Some(pid) = cur {
            if vault_ids.contains(pid) {
                vault_ids.insert(id.clone());
                break;
            }
            if !seen.insert(pid) {
                break;
            }
            cur = parent_map.get(pid).and_then(|p| p.as_deref());
        }
    }
    Ok(vault_ids)
}

fn fetch_backlinks_conn(
    conn: &Connection,
    target_item_id: &str,
) -> Result<Vec<ItemLinkNeighbor>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT l.source_item_id, l.target_item_id, l.link_type, l.context_snippet,
                i.id, i.title, i.kind, i.folder_id, i.updated_at
         FROM item_links l
         JOIN items i ON i.id = l.source_item_id
         WHERE l.target_item_id = ?1 AND i.deleted_at IS NULL
         ORDER BY i.updated_at DESC, i.id ASC",
    )?;
    let rows = stmt.query_map([target_item_id], row_to_link_neighbor)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn fetch_outgoing_links_conn(
    conn: &Connection,
    source_item_id: &str,
) -> Result<Vec<ItemLinkNeighbor>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT l.source_item_id, l.target_item_id, l.link_type, l.context_snippet,
                i.id, i.title, i.kind, i.folder_id, i.updated_at
         FROM item_links l
         JOIN items i ON i.id = l.target_item_id
         WHERE l.source_item_id = ?1 AND i.deleted_at IS NULL
         ORDER BY i.updated_at DESC, i.id ASC",
    )?;
    let rows = stmt.query_map([source_item_id], row_to_link_neighbor)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn parse_json_object_or_empty(raw: &str) -> serde_json::Value {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(v) if v.is_object() => v,
        _ => serde_json::Value::Object(serde_json::Map::new()),
    }
}

fn parse_nullable_json_object(raw: Option<String>) -> Option<serde_json::Value> {
    let text = raw?;
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) if v.is_object() => Some(v),
        _ => None,
    }
}

fn row_to_folder(row: &Row<'_>) -> rusqlite::Result<Folder> {
    let policy_str: String = row.get(6)?;
    let ai_index_policy = AiIndexPolicy::from_str(&policy_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Folder {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        name: row.get(2)?,
        icon: row.get(3)?,
        sort_order: row.get(4)?,
        is_vault: row.get::<_, i64>(5)? != 0,
        ai_index_policy,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        deleted_at: row.get(9)?,
    })
}

fn row_to_blob_meta(row: &Row<'_>) -> rusqlite::Result<BlobMeta> {
    Ok(BlobMeta {
        sha256: row.get(0)?,
        r2_key: row.get(1)?,
        mime_type: row.get(2)?,
        byte_size: row.get::<_, i64>(3)?.max(0) as u64,
        is_encrypted: row.get::<_, i64>(4)? != 0,
        thumb_r2_key: row.get(5)?,
        created_at: row.get(6)?,
    })
}

fn row_to_tag(row: &Row<'_>) -> rusqlite::Result<Tag> {
    Ok(Tag {
        id: row.get(0)?,
        name: row.get(1)?,
        color: row.get(2)?,
        created_at: row.get(3)?,
        deleted_at: row.get(4)?,
    })
}

fn row_to_item(row: &Row<'_>) -> rusqlite::Result<Item> {
    let kind_str: String = row.get(2)?;
    let kind = ItemKind::from_str(&kind_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let blob_sha256: Option<String> = row.get(6)?;
    let blob_url = blob_sha256.as_deref().map(|s| format!("/v1/blobs/{s}"));
    let metadata_raw: String = row.get(8)?;
    let mode_str: String = row.get(10)?;
    let encryption_mode = EncryptionMode::from_str(&mode_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let encryption_meta_raw: Option<String> = row.get(11)?;
    let ai_status_str: String = row.get(12)?;
    let ai_index_status = AiIndexStatus::from_str(&ai_status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(Item {
        id: row.get(0)?,
        folder_id: row.get(1)?,
        kind,
        mime_type: row.get(3)?,
        title: row.get(4)?,
        content_inline: row.get(5)?,
        blob_sha256,
        blob_url,
        byte_size: row.get::<_, i64>(7)?.max(0) as u64,
        metadata: parse_json_object_or_empty(&metadata_raw),
        extracted_text: row.get(9)?,
        encryption_mode,
        encryption_meta: parse_nullable_json_object(encryption_meta_raw),
        ai_index_status,
        revision: row.get::<_, i64>(13)?.max(0) as u64,
        pinned: row.get::<_, i64>(14)? != 0,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        deleted_at: row.get(17)?,
    })
}

fn row_to_item_revision(row: &Row<'_>) -> rusqlite::Result<ItemRevision> {
    let kind_opt: Option<String> = row.get(3)?;
    let kind = kind_opt
        .as_deref()
        .map(ItemKind::from_str)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
        })?;
    let metadata_raw: String = row.get(8)?;
    let mode_str: String = row.get(9)?;
    let encryption_mode = EncryptionMode::from_str(&mode_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let encryption_meta_raw: Option<String> = row.get(10)?;

    Ok(ItemRevision {
        id: row.get(0)?,
        item_id: row.get(1)?,
        revision: row.get::<_, i64>(2)?.max(0) as u64,
        kind,
        mime_type: row.get(4)?,
        title: row.get(5)?,
        content_inline: row.get(6)?,
        blob_sha256: row.get(7)?,
        metadata: parse_json_object_or_empty(&metadata_raw),
        encryption_mode,
        encryption_meta: parse_nullable_json_object(encryption_meta_raw),
        actor: row.get(11)?,
        created_at: row.get(12)?,
    })
}

fn row_to_link_neighbor(row: &Row<'_>) -> rusqlite::Result<ItemLinkNeighbor> {
    let link_type_str: String = row.get(2)?;
    let link_type = LinkType::from_str(&link_type_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let neighbor_kind_str: String = row.get(6)?;
    let neighbor_kind = ItemKind::from_str(&neighbor_kind_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(ItemLinkNeighbor {
        source_item_id: row.get(0)?,
        target_item_id: row.get(1)?,
        link_type,
        context_snippet: row.get(3)?,
        item: LinkedItemSummary {
            id: row.get(4)?,
            title: row.get(5)?,
            kind: neighbor_kind,
            folder_id: row.get(7)?,
            updated_at: row.get(8)?,
        },
    })
}

fn upsert_config_from_sync_tx(conn: &Connection, entry: &ConfigEntry) -> Result<(), StorageError> {
    let value_json = serde_json::to_string(&entry.value)?;
    conn.execute(
        "INSERT INTO config_entries (key, value_json, revision, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(key) DO UPDATE SET
           value_json = excluded.value_json,
           revision = excluded.revision,
           updated_at = excluded.updated_at",
        params![
            entry.key,
            value_json,
            entry.revision as i64,
            entry.updated_at
        ],
    )?;
    Ok(())
}

fn list_configs_conn(
    conn: &Connection,
    prefix: Option<&str>,
) -> Result<Vec<ConfigEntry>, StorageError> {
    let mut values: Vec<SqlValue> = Vec::new();
    let where_clause = if let Some(p) = prefix {
        values.push(SqlValue::Text(format!("{p}%")));
        "WHERE key LIKE ?1".to_owned()
    } else {
        String::new()
    };
    let sql = format!(
        "SELECT key, value_json, revision, updated_at FROM config_entries {where_clause} ORDER BY key ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(values), row_to_config_entry)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn get_config_delete_epochs_conn(conn: &Connection) -> Result<BTreeMap<String, u64>, StorageError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_state WHERE key = ?1",
            [SYNC_STATE_CONFIG_DELETE_EPOCHS],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        Some(text) => Ok(serde_json::from_str(&text)?),
        None => Ok(BTreeMap::new()),
    }
}

fn record_config_sync_deletions_tx(
    tx: &Transaction<'_>,
    keys: &[&str],
    now_ms: i64,
) -> Result<(), StorageError> {
    let unique: BTreeSet<&str> = keys
        .iter()
        .copied()
        .filter(|k| !k.trim().is_empty())
        .collect();
    if unique.is_empty() {
        return Ok(());
    }
    let mut epochs = get_config_delete_epochs_conn(tx)?;
    for key in unique {
        let next = epochs.get(key).copied().unwrap_or(0).saturating_add(1);
        epochs.insert(key.to_owned(), next);
    }
    let encoded = serde_json::to_string(&epochs)?;
    tx.execute(
        "INSERT INTO sync_state (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![SYNC_STATE_CONFIG_DELETE_EPOCHS, encoded, now_ms],
    )?;
    Ok(())
}

fn row_to_config_entry(row: &Row<'_>) -> rusqlite::Result<ConfigEntry> {
    let value_raw: String = row.get(1)?;
    let value = serde_json::from_str(&value_raw).unwrap_or(serde_json::Value::String(value_raw));
    Ok(ConfigEntry {
        key: row.get(0)?,
        value,
        revision: row.get::<_, i64>(2)?.max(0) as u64,
        updated_at: row.get(3)?,
    })
}
