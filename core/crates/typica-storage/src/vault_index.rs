use crate::error::StorageError;
use crate::fts::{augment_text_for_fts, build_fts_match_query, build_search_snippet};
use crate::models::{DateFilterField, LocalSearchHit, LocalSearchQuery, LocalSearchResult};
use crate::storage::{Storage, normalize_bm25_score};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use std::collections::HashSet;
use std::str::FromStr;
use typica_crypto::{DecryptedItemData, VaultMasterKey};
use typica_model::{EncryptionMode, Item, ItemKind};

pub struct VaultSearchIndex {
    conn: Connection,
}

impl VaultSearchIndex {
    pub fn new() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE vault_items (
               item_id TEXT PRIMARY KEY,
               folder_id TEXT,
               kind TEXT NOT NULL,
               mime_type TEXT NOT NULL,
               title TEXT NOT NULL,
               content_inline TEXT,
               extracted_text TEXT,
               tags_json TEXT NOT NULL,
               tag_ids_json TEXT NOT NULL DEFAULT '[]',
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             );
             CREATE VIRTUAL TABLE vault_fts USING fts5(
               item_id UNINDEXED,
               title,
               content,
               extracted_text,
               tags,
               tokenize = 'unicode61 remove_diacritics 2'
             );",
        )?;
        Ok(Self { conn })
    }

    pub fn unlock_from_storage(
        storage: &Storage,
        vmk: &VaultMasterKey,
    ) -> Result<Self, StorageError> {
        Self::unlock_from_storage_in_scope(storage, vmk, None)
    }

    pub fn unlock_from_storage_in_scope(
        storage: &Storage,
        vmk: &VaultMasterKey,
        allowed_folders: Option<&HashSet<String>>,
    ) -> Result<Self, StorageError> {
        let mut index = Self::new()?;
        let items = storage.list_encrypted_items_with_tags_for_vault()?;
        for (item, tags) in items {
            if let Some(allowed) = allowed_folders
                && !item
                    .folder_id
                    .as_deref()
                    .is_some_and(|fid| allowed.contains(fid))
            {
                continue;
            }
            if item.encryption_meta.is_none() {
                continue;
            }
            let decrypted = match storage.decrypt_e2ee_inline_item(vmk, &item, allowed_folders) {
                Ok(data) => data,
                Err(StorageError::Unauthorized(_)) => continue,
                Err(err) => return Err(err),
            };
            let tag_names: Vec<String> = tags.iter().map(|t| t.name.clone()).collect();
            let tag_ids: Vec<String> = tags.iter().map(|t| t.id.clone()).collect();
            index.upsert_decrypted_item_with_tag_ids(&item, &decrypted, &tag_names, &tag_ids)?;
        }
        Ok(index)
    }

    pub fn upsert_decrypted_item(
        &mut self,
        item: &Item,
        decrypted: &DecryptedItemData,
        tags: &[String],
    ) -> Result<(), StorageError> {
        self.upsert_decrypted_item_with_tag_ids(item, decrypted, tags, &[])
    }

    pub fn upsert_decrypted_item_with_tag_ids(
        &mut self,
        item: &Item,
        decrypted: &DecryptedItemData,
        tags: &[String],
        tag_ids: &[String],
    ) -> Result<(), StorageError> {
        if item.encryption_mode != EncryptionMode::E2eeV1 {
            return Err(StorageError::Validation(
                "VaultSearchIndex only accepts e2ee_v1 items".to_owned(),
            ));
        }
        if item.deleted_at.is_some() {
            return self.remove_item(&item.id);
        }

        let tags_json = serde_json::to_string(tags)?;
        let tag_ids_json = serde_json::to_string(tag_ids)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO vault_items (
               item_id, folder_id, kind, mime_type, title, content_inline, extracted_text,
               tags_json, tag_ids_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(item_id) DO UPDATE SET
               folder_id = excluded.folder_id,
               kind = excluded.kind,
               mime_type = excluded.mime_type,
               title = excluded.title,
               content_inline = excluded.content_inline,
               extracted_text = excluded.extracted_text,
               tags_json = excluded.tags_json,
               tag_ids_json = excluded.tag_ids_json,
               updated_at = excluded.updated_at",
            params![
                item.id,
                item.folder_id,
                item.kind.as_str(),
                item.mime_type,
                decrypted.title,
                decrypted.content_inline,
                item.extracted_text,
                tags_json,
                tag_ids_json,
                item.created_at,
                item.updated_at,
            ],
        )?;
        tx.execute("DELETE FROM vault_fts WHERE item_id = ?1", [&item.id])?;

        let aug_title = augment_text_for_fts(&decrypted.title);
        let aug_content = augment_text_for_fts(decrypted.content_inline.as_deref().unwrap_or(""));
        let aug_extracted = augment_text_for_fts(item.extracted_text.as_deref().unwrap_or(""));
        let aug_tags = augment_text_for_fts(&tags.join(" "));

        tx.execute(
            "INSERT INTO vault_fts (item_id, title, content, extracted_text, tags)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![item.id, aug_title, aug_content, aug_extracted, aug_tags],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_item(&mut self, item_id: &str) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM vault_fts WHERE item_id = ?1", [item_id])?;
        tx.execute("DELETE FROM vault_items WHERE item_id = ?1", [item_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn len(&self) -> Result<usize, StorageError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM vault_items", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub fn is_empty(&self) -> Result<bool, StorageError> {
        Ok(self.len()? == 0)
    }

    pub fn search(&self, query: &LocalSearchQuery) -> Result<LocalSearchResult, StorageError> {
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

        let mut values = vec![SqlValue::Text(match_expr)];
        let mut conditions = vec!["vault_fts MATCH ?1".to_owned()];

        if let Some(ref folder_id) = query.folder_id {
            values.push(SqlValue::Text(folder_id.clone()));
            conditions.push(format!("v.folder_id = ?{}", values.len()));
        }

        if !query.kinds.is_empty() {
            let mut placeholders = Vec::with_capacity(query.kinds.len());
            for kind in &query.kinds {
                values.push(SqlValue::Text(kind.as_str().to_owned()));
                placeholders.push(format!("?{}", values.len()));
            }
            conditions.push(format!("v.kind IN ({})", placeholders.join(", ")));
        }

        let date_col = match query.date_field {
            DateFilterField::CreatedAt => "v.created_at",
            DateFilterField::UpdatedAt => "v.updated_at",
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
        let sql = format!(
            "SELECT v.item_id, v.folder_id, v.kind, v.mime_type, v.title, v.content_inline,
                    v.extracted_text, v.tags_json, v.tag_ids_json, v.created_at, v.updated_at, bm25(vault_fts) AS rank_score
             FROM vault_fts
             JOIN vault_items v ON v.item_id = vault_fts.item_id
             WHERE {where_sql}
             ORDER BY bm25(vault_fts) ASC, v.updated_at DESC, v.item_id ASC"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, i64>(9)?,
                row.get::<_, i64>(10)?,
                row.get::<_, f64>(11)?,
            ))
        })?;

        let mut matched = Vec::new();
        for row in rows {
            let (
                item_id,
                folder_id,
                kind_str,
                mime_type,
                title,
                content_inline,
                extracted_text,
                tags_json,
                tag_ids_json,
                created_at,
                updated_at,
                rank_score,
            ) = row?;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            let tag_ids: Vec<String> = serde_json::from_str(&tag_ids_json).unwrap_or_default();
            if !query.tags.is_empty()
                && !query
                    .tags
                    .iter()
                    .all(|req| tags.contains(req) || tag_ids.contains(req))
            {
                continue;
            }
            let kind = ItemKind::from_str(&kind_str)?;
            let snippet = build_search_snippet(
                &title,
                content_inline.as_deref(),
                extracted_text.as_deref(),
                &query.query,
            );
            matched.push(LocalSearchHit {
                item_id,
                title,
                kind,
                mime_type,
                folder_id,
                snippet,
                score: normalize_bm25_score(rank_score),
                tags,
                encryption_mode: EncryptionMode::E2eeV1,
                created_at,
                updated_at,
            });
        }

        let total = matched.len();
        let results = if query.offset >= total || query.limit == 0 {
            Vec::new()
        } else {
            let end = (query.offset + query.limit).min(total);
            matched[query.offset..end].to_vec()
        };

        Ok(LocalSearchResult {
            query: query.query.clone(),
            total,
            limit: query.limit,
            offset: query.offset,
            results,
        })
    }

    pub fn lock(self) {
        drop(self);
    }
}

impl Drop for VaultSearchIndex {
    fn drop(&mut self) {
        let _ = self
            .conn
            .execute_batch("DELETE FROM vault_fts; DELETE FROM vault_items;");
    }
}
