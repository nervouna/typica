use crate::error::StorageError;
use crate::models::{BlobCacheEntry, BlobCacheStats, EvictionReport};
use crate::storage::{Storage, generate_ulid};
use rusqlite::{OptionalExtension, Row, params};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use typica_model::{BlobMeta, ModelError};

pub struct BlobCache {
    root_dir: PathBuf,
    max_bytes: u64,
}

impl BlobCache {
    pub fn new(root_dir: impl AsRef<Path>, max_bytes: u64) -> Result<Self, StorageError> {
        let root_dir = root_dir.as_ref().to_path_buf();
        fs::create_dir_all(&root_dir)?;
        Ok(Self {
            root_dir,
            max_bytes,
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    pub fn blob_path(&self, sha256: &str) -> Result<PathBuf, StorageError> {
        let rel = BlobMeta::r2_key_for_sha256(sha256)?;
        Ok(self.root_dir.join(rel))
    }

    pub fn put(
        &self,
        storage: &Storage,
        expected_sha256: Option<&str>,
        bytes: &[u8],
        pinned: bool,
        now_ms: i64,
    ) -> Result<BlobCacheEntry, StorageError> {
        let byte_size = bytes.len() as u64;
        if byte_size > self.max_bytes {
            return Err(StorageError::CacheBudgetExceeded {
                byte_size,
                max_bytes: self.max_bytes,
            });
        }

        let actual_sha256 = sha256_hex(bytes);
        if let Some(expected) = expected_sha256 {
            if !BlobMeta::is_valid_sha256(expected) {
                return Err(StorageError::Model(ModelError::InvalidSha256(
                    expected.to_owned(),
                )));
            }
            if expected != actual_sha256 {
                return Err(StorageError::Sha256Mismatch {
                    expected: expected.to_owned(),
                    actual: actual_sha256,
                });
            }
        }

        let rel_path = BlobMeta::r2_key_for_sha256(&actual_sha256)?;
        let abs_path = self.root_dir.join(&rel_path);
        if let Some(parent) = abs_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if !abs_path.exists() {
            let tmp_path = self.root_dir.join(format!(".tmp-{}", generate_ulid()));
            {
                let mut file = fs::File::create(&tmp_path)?;
                file.write_all(bytes)?;
                file.sync_all()?;
            }
            fs::rename(&tmp_path, &abs_path)?;
        }

        {
            let conn = storage.lock_conn()?;
            conn.execute(
                "INSERT INTO blob_cache_entries (sha256, byte_size, relative_path, pinned, last_accessed_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(sha256) DO UPDATE SET
                   byte_size = excluded.byte_size,
                   relative_path = excluded.relative_path,
                   pinned = MAX(blob_cache_entries.pinned, excluded.pinned),
                   last_accessed_at = excluded.last_accessed_at",
                params![
                    actual_sha256,
                    byte_size as i64,
                    rel_path,
                    i64::from(pinned),
                    now_ms,
                    now_ms,
                ],
            )?;
        }

        self.evict_to_budget_excluding(storage, Some(&actual_sha256))?;

        let conn = storage.lock_conn()?;
        let entry = conn.query_row(
            "SELECT sha256, byte_size, relative_path, pinned, last_accessed_at, created_at
             FROM blob_cache_entries WHERE sha256 = ?1",
            [&actual_sha256],
            row_to_cache_entry,
        )?;
        Ok(entry)
    }

    pub fn get(
        &self,
        storage: &Storage,
        sha256: &str,
        now_ms: i64,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        let Some(path) = self.get_path(storage, sha256, now_ms)? else {
            return Ok(None);
        };
        let bytes = fs::read(path)?;
        Ok(Some(bytes))
    }

    pub fn get_path(
        &self,
        storage: &Storage,
        sha256: &str,
        now_ms: i64,
    ) -> Result<Option<PathBuf>, StorageError> {
        if !BlobMeta::is_valid_sha256(sha256) {
            return Err(StorageError::Model(ModelError::InvalidSha256(
                sha256.to_owned(),
            )));
        }

        let conn = storage.lock_conn()?;
        let entry = conn
            .query_row(
                "SELECT sha256, byte_size, relative_path, pinned, last_accessed_at, created_at
                 FROM blob_cache_entries WHERE sha256 = ?1",
                [sha256],
                row_to_cache_entry,
            )
            .optional()?;

        let Some(entry) = entry else {
            return Ok(None);
        };

        let abs_path = self.root_dir.join(&entry.relative_path);
        if !abs_path.exists() {
            conn.execute("DELETE FROM blob_cache_entries WHERE sha256 = ?1", [sha256])?;
            return Ok(None);
        }

        conn.execute(
            "UPDATE blob_cache_entries SET last_accessed_at = ?2 WHERE sha256 = ?1",
            params![sha256, now_ms],
        )?;
        Ok(Some(abs_path))
    }

    pub fn pin(&self, storage: &Storage, sha256: &str, pinned: bool) -> Result<bool, StorageError> {
        if !BlobMeta::is_valid_sha256(sha256) {
            return Err(StorageError::Model(ModelError::InvalidSha256(
                sha256.to_owned(),
            )));
        }
        let changed = {
            let conn = storage.lock_conn()?;
            conn.execute(
                "UPDATE blob_cache_entries SET pinned = ?2 WHERE sha256 = ?1",
                params![sha256, i64::from(pinned)],
            )?
        };
        if changed > 0 && !pinned {
            self.evict_to_budget(storage)?;
        }
        Ok(changed > 0)
    }

    pub fn remove(&self, storage: &Storage, sha256: &str) -> Result<bool, StorageError> {
        if !BlobMeta::is_valid_sha256(sha256) {
            return Err(StorageError::Model(ModelError::InvalidSha256(
                sha256.to_owned(),
            )));
        }
        let rel = {
            let conn = storage.lock_conn()?;
            let rel: Option<String> = conn
                .query_row(
                    "SELECT relative_path FROM blob_cache_entries WHERE sha256 = ?1",
                    [sha256],
                    |row| row.get(0),
                )
                .optional()?;
            conn.execute("DELETE FROM blob_cache_entries WHERE sha256 = ?1", [sha256])?;
            rel
        };
        if let Some(rel_path) = rel {
            let abs = self.root_dir.join(rel_path);
            if abs.exists() {
                fs::remove_file(abs)?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub fn evict_to_budget(&self, storage: &Storage) -> Result<EvictionReport, StorageError> {
        self.evict_to_budget_with_hook(storage, None, false, |_| {})
    }

    pub fn evict_to_budget_for_sync(
        &self,
        storage: &Storage,
    ) -> Result<EvictionReport, StorageError> {
        self.evict_to_budget_with_hook(storage, None, true, |_| {})
    }

    fn evict_to_budget_excluding(
        &self,
        storage: &Storage,
        protected_sha256: Option<&str>,
    ) -> Result<EvictionReport, StorageError> {
        self.evict_to_budget_with_hook(storage, protected_sha256, true, |_| {})
    }

    fn evict_to_budget_with_hook<F>(
        &self,
        storage: &Storage,
        protected_sha256: Option<&str>,
        protect_pending_uploads: bool,
        mut before_delete: F,
    ) -> Result<EvictionReport, StorageError>
    where
        F: FnMut(&str),
    {
        let pending_guard = if protect_pending_uploads {
            " AND NOT EXISTS (
                SELECT 1
                FROM mutation_outbox m
                LEFT JOIN items i ON m.entity_type = 'item' AND m.entity_id = i.id
                WHERE m.status IN ('pending', 'in_flight')
                  AND (
                    i.blob_sha256 = blob_cache_entries.sha256
                    OR (m.data_json IS NOT NULL AND instr(m.data_json, blob_cache_entries.sha256) > 0)
                    OR (m.payload_json IS NOT NULL AND instr(m.payload_json, blob_cache_entries.sha256) > 0)
                    OR EXISTS (
                      SELECT 1 FROM item_revisions r
                      WHERE m.entity_type = 'item'
                        AND m.entity_id = r.item_id
                        AND r.blob_sha256 = blob_cache_entries.sha256
                    )
                  )
            )"
        } else {
            ""
        };
        let select_sql = format!(
            "SELECT sha256, byte_size, relative_path, pinned, last_accessed_at, created_at
             FROM blob_cache_entries
             WHERE pinned = 0{pending_guard}
             ORDER BY last_accessed_at ASC, created_at ASC, sha256 ASC"
        );
        let delete_sql = format!(
            "DELETE FROM blob_cache_entries WHERE sha256 = ?1 AND pinned = 0{pending_guard}"
        );

        let (mut total_bytes, candidates) = {
            let conn = storage.lock_conn()?;
            let total_i64: i64 = conn.query_row(
                "SELECT COALESCE(SUM(byte_size), 0) FROM blob_cache_entries",
                [],
                |row| row.get(0),
            )?;
            let mut stmt = conn.prepare(&select_sql)?;
            let rows = stmt.query_map([], row_to_cache_entry)?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row?);
            }
            (total_i64.max(0) as u64, list)
        };

        let mut evicted_sha256s = Vec::new();
        let mut evicted_bytes = 0u64;

        for candidate in candidates {
            if total_bytes <= self.max_bytes {
                break;
            }
            if protected_sha256 == Some(candidate.sha256.as_str()) {
                continue;
            }
            before_delete(&candidate.sha256);
            let deleted = {
                let conn = storage.lock_conn()?;
                conn.execute(&delete_sql, [&candidate.sha256])?
            };
            if deleted == 0 {
                continue;
            }
            let abs_path = self.root_dir.join(&candidate.relative_path);
            if abs_path.exists() {
                let _ = fs::remove_file(abs_path);
            }
            total_bytes = total_bytes.saturating_sub(candidate.byte_size);
            evicted_bytes = evicted_bytes.saturating_add(candidate.byte_size);
            evicted_sha256s.push(candidate.sha256);
        }

        Ok(EvictionReport {
            evicted_sha256s,
            evicted_bytes,
            remaining_bytes: total_bytes,
        })
    }

    pub fn stats(&self, storage: &Storage) -> Result<BlobCacheStats, StorageError> {
        let conn = storage.lock_conn()?;
        let (entry_count, pinned_count, total_bytes, pinned_bytes): (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT
                   COUNT(*),
                   COALESCE(SUM(CASE WHEN pinned = 1 THEN 1 ELSE 0 END), 0),
                   COALESCE(SUM(byte_size), 0),
                   COALESCE(SUM(CASE WHEN pinned = 1 THEN byte_size ELSE 0 END), 0)
                 FROM blob_cache_entries",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let total = total_bytes.max(0) as u64;
        let pinned = pinned_bytes.max(0) as u64;
        Ok(BlobCacheStats {
            entry_count: entry_count.max(0) as usize,
            pinned_count: pinned_count.max(0) as usize,
            total_bytes: total,
            pinned_bytes: pinned,
            unpinned_bytes: total.saturating_sub(pinned),
            max_bytes: self.max_bytes,
        })
    }

    pub fn list_entries(&self, storage: &Storage) -> Result<Vec<BlobCacheEntry>, StorageError> {
        let conn = storage.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT sha256, byte_size, relative_path, pinned, last_accessed_at, created_at
             FROM blob_cache_entries
             ORDER BY last_accessed_at DESC, sha256 ASC",
        )?;
        let rows = stmt.query_map([], row_to_cache_entry)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn row_to_cache_entry(row: &Row<'_>) -> rusqlite::Result<BlobCacheEntry> {
    Ok(BlobCacheEntry {
        sha256: row.get(0)?,
        byte_size: row.get::<_, i64>(1)?.max(0) as u64,
        relative_path: row.get(2)?,
        pinned: row.get::<_, i64>(3)? != 0,
        last_accessed_at: row.get(4)?,
        created_at: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn evict_to_budget_preserves_blob_when_pinned_concurrently() {
        let dir = tempdir().unwrap();
        let storage = Storage::open(dir.path().join("meta.db")).unwrap();
        let blobs_dir = dir.path().join("blobs");
        let wide_cache = BlobCache::new(&blobs_dir, 100).unwrap();

        let b1 = vec![1u8; 40];
        let b2 = vec![2u8; 40];
        let e1 = wide_cache.put(&storage, None, &b1, false, 100).unwrap();
        let e2 = wide_cache.put(&storage, None, &b2, false, 200).unwrap();

        let tight_cache = BlobCache::new(&blobs_dir, 50).unwrap();
        let report = tight_cache
            .evict_to_budget_with_hook(&storage, None, false, |sha| {
                if sha == e1.sha256 {
                    tight_cache.pin(&storage, sha, true).unwrap();
                }
            })
            .unwrap();

        assert_eq!(report.evicted_sha256s, vec![e2.sha256.clone()]);
        assert_eq!(report.evicted_bytes, 40);
        assert_eq!(report.remaining_bytes, 40);
        assert!(tight_cache.blob_path(&e1.sha256).unwrap().exists());
        assert_eq!(
            tight_cache.get(&storage, &e1.sha256, 300).unwrap().unwrap(),
            b1
        );
        assert!(
            tight_cache
                .get(&storage, &e2.sha256, 300)
                .unwrap()
                .is_none()
        );
        let stats = tight_cache.stats(&storage).unwrap();
        assert_eq!(stats.entry_count, 1);
        assert_eq!(stats.pinned_count, 1);
        assert_eq!(stats.total_bytes, 40);
    }

    #[test]
    fn evict_to_budget_for_sync_preserves_pending_outbox_blobs_until_acked() {
        use typica_model::{
            EncryptionMode, ItemCreate, ItemKind, PushMutation, SyncEntityType, SyncOp,
        };

        let dir = tempdir().unwrap();
        let storage = Storage::open(dir.path().join("meta.db")).unwrap();
        let blobs_dir = dir.path().join("blobs");
        let wide_cache = BlobCache::new(&blobs_dir, 1024).unwrap();

        let pending_bytes = vec![7u8; 64];
        let synced_bytes = vec![8u8; 64];
        let pending_entry = wide_cache
            .put(&storage, None, &pending_bytes, false, 100)
            .unwrap();
        let synced_entry = wide_cache
            .put(&storage, None, &synced_bytes, false, 200)
            .unwrap();

        storage
            .upsert_blob_meta(&BlobMeta {
                sha256: pending_entry.sha256.clone(),
                r2_key: BlobMeta::r2_key_for_sha256(&pending_entry.sha256).unwrap(),
                mime_type: "application/octet-stream".to_owned(),
                byte_size: 64,
                is_encrypted: false,
                thumb_r2_key: None,
                created_at: 100,
            })
            .unwrap();

        storage
            .create_item(
                ItemCreate {
                    id: Some("local-blob-item".to_owned()),
                    folder_id: None,
                    kind: ItemKind::File,
                    mime_type: Some("application/octet-stream".to_owned()),
                    title: Some("Local Blob".to_owned()),
                    content_inline: None,
                    blob_sha256: Some(pending_entry.sha256.clone()),
                    metadata: None,
                    extracted_text: None,
                    encryption_mode: EncryptionMode::None,
                    encryption_meta: None,
                    ai_index_status: None,
                    pinned: Some(false),
                    tags: None,
                    tag_ids: None,
                },
                "cli",
                100,
            )
            .unwrap();

        storage
            .enqueue_outbox(
                &PushMutation {
                    client_mutation_id: "mut-local-blob-1".to_owned(),
                    entity_type: SyncEntityType::Item,
                    entity_id: Some("local-blob-item".to_owned()),
                    op: SyncOp::Upsert,
                    base_revision: None,
                    permanent: None,
                    data: Some(serde_json::json!({
                        "id": "local-blob-item",
                        "blob_sha256": pending_entry.sha256
                    })),
                    payload: None,
                },
                100,
            )
            .unwrap();

        let zero_cache = BlobCache::new(&blobs_dir, 0).unwrap();
        let rep1 = zero_cache.evict_to_budget_for_sync(&storage).unwrap();
        assert_eq!(rep1.evicted_sha256s, vec![synced_entry.sha256.clone()]);
        assert!(
            zero_cache
                .blob_path(&pending_entry.sha256)
                .unwrap()
                .exists()
        );
        assert!(!zero_cache.blob_path(&synced_entry.sha256).unwrap().exists());

        storage.mark_outbox_acked("mut-local-blob-1", 300).unwrap();
        let rep2 = zero_cache.evict_to_budget_for_sync(&storage).unwrap();
        assert_eq!(rep2.evicted_sha256s, vec![pending_entry.sha256.clone()]);
        assert!(
            !zero_cache
                .blob_path(&pending_entry.sha256)
                .unwrap()
                .exists()
        );
    }
}
