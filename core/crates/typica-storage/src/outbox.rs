use crate::error::StorageError;
use crate::models::{OutboxEntry, OutboxStatus};
use crate::storage::Storage;
use rusqlite::types::Value as SqlValue;
use rusqlite::{
    OptionalExtension, Row, Transaction, TransactionBehavior, params, params_from_iter,
};
use std::str::FromStr;
use typica_model::{PushMutation, SyncEntityType, SyncOp};

pub fn exponential_backoff_ms(attempt: u32, base_ms: i64, max_ms: i64) -> i64 {
    let clamped_base = base_ms.max(1);
    let clamped_max = max_ms.max(clamped_base);
    let shift = attempt.min(30);
    let factor = 1i64.checked_shl(shift).unwrap_or(i64::MAX);
    clamped_base.saturating_mul(factor).min(clamped_max)
}

pub(crate) fn enqueue_outbox_tx_with_retry(
    tx: &Transaction<'_>,
    mutation: &PushMutation,
    now_ms: i64,
    next_retry_at: i64,
) -> Result<OutboxEntry, StorageError> {
    let client_mutation_id = mutation.client_mutation_id.trim();
    if client_mutation_id.is_empty() {
        return Err(StorageError::Validation(
            "client_mutation_id must not be empty".to_owned(),
        ));
    }

    let data_json = mutation
        .data
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let payload_json = mutation
        .payload
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let permanent = i64::from(mutation.permanent.unwrap_or(false));
    let base_revision = mutation.base_revision.map(|v| v as i64);

    let existing: Option<i64> = tx
        .query_row(
            "SELECT id FROM mutation_outbox WHERE client_mutation_id = ?1",
            [client_mutation_id],
            |row| row.get(0),
        )
        .optional()?;
    if existing.is_some() {
        return Err(StorageError::DuplicateMutationId(
            client_mutation_id.to_owned(),
        ));
    }

    tx.execute(
        "INSERT INTO mutation_outbox (
           client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
           data_json, payload_json, status, attempt_count, next_retry_at, last_error,
           created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, NULL, ?11, ?11)",
        params![
            client_mutation_id,
            mutation.entity_type.as_str(),
            mutation.entity_id,
            mutation.op.as_str(),
            base_revision,
            permanent,
            data_json,
            payload_json,
            OutboxStatus::Pending.as_str(),
            next_retry_at,
            now_ms,
        ],
    )?;
    let id = tx.last_insert_rowid();
    let entry = tx.query_row(
        "SELECT id, client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
                data_json, payload_json, status, attempt_count, next_retry_at, last_error,
                created_at, updated_at
         FROM mutation_outbox WHERE id = ?1",
        [id],
        row_to_outbox_entry,
    )?;
    Ok(entry)
}

pub(crate) fn has_pending_or_newer_item_outbox_tx(
    tx: &Transaction<'_>,
    item_id: &str,
    excluding_outbox_id: Option<i64>,
) -> Result<bool, StorageError> {
    let hit: Option<i64> = match excluding_outbox_id {
        Some(outbox_id) => tx
            .query_row(
                "SELECT 1 FROM mutation_outbox
                 WHERE entity_type = 'item'
                   AND entity_id = ?1
                   AND (status = 'pending' OR (status = 'in_flight' AND id > ?2))
                 LIMIT 1",
                params![item_id, outbox_id],
                |row| row.get(0),
            )
            .optional()?,
        None => tx
            .query_row(
                "SELECT 1 FROM mutation_outbox
                 WHERE entity_type = 'item'
                   AND entity_id = ?1
                   AND status IN ('pending', 'in_flight')
                 LIMIT 1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?,
    };
    Ok(hit.is_some())
}

impl Storage {
    pub fn enqueue_outbox(
        &self,
        mutation: &PushMutation,
        now_ms: i64,
    ) -> Result<OutboxEntry, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let entry = enqueue_outbox_tx_with_retry(&tx, mutation, now_ms, now_ms)?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn peek_outbox(&self, limit: usize, now_ms: i64) -> Result<Vec<OutboxEntry>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
                    data_json, payload_json, status, attempt_count, next_retry_at, last_error,
                    created_at, updated_at
             FROM mutation_outbox
             WHERE status = 'pending' AND next_retry_at <= ?1
             ORDER BY id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![now_ms, limit as i64], row_to_outbox_entry)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn has_pending_config_outbox(&self, key: &str) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let hit: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM mutation_outbox
                 WHERE entity_type = 'config'
                   AND entity_id = ?1
                   AND status IN ('pending', 'in_flight')
                 LIMIT 1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(hit.is_some())
    }

    pub fn mark_outbox_in_flight(&self, ids: &[i64], now_ms: i64) -> Result<usize, StorageError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let conn = self.lock_conn()?;
        let mut placeholders = Vec::with_capacity(ids.len());
        let mut values = Vec::with_capacity(ids.len() + 1);
        values.push(SqlValue::Integer(now_ms));
        for (idx, id) in ids.iter().enumerate() {
            placeholders.push(format!("?{}", idx + 2));
            values.push(SqlValue::Integer(*id));
        }
        let sql = format!(
            "UPDATE mutation_outbox
             SET status = 'in_flight', updated_at = ?1
             WHERE status = 'pending' AND id IN ({})",
            placeholders.join(", ")
        );
        let changed = conn.execute(&sql, params_from_iter(values))?;
        Ok(changed)
    }

    pub fn claim_due_outbox(
        &self,
        limit: usize,
        now_ms: i64,
    ) -> Result<Vec<OutboxEntry>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut stmt = tx.prepare(
            "SELECT id, client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
                    data_json, payload_json, status, attempt_count, next_retry_at, last_error,
                    created_at, updated_at
             FROM mutation_outbox
             WHERE status = 'pending'
             ORDER BY id ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], row_to_outbox_entry)?;
        let mut claimed = Vec::new();
        for row in rows {
            let entry = row?;
            if entry.next_retry_at > now_ms {
                break;
            }
            claimed.push(entry);
        }
        drop(stmt);
        if claimed.is_empty() {
            return Ok(Vec::new());
        }
        let mut placeholders = Vec::with_capacity(claimed.len());
        let mut values = Vec::with_capacity(claimed.len() + 1);
        values.push(SqlValue::Integer(now_ms));
        for (idx, entry) in claimed.iter().enumerate() {
            placeholders.push(format!("?{}", idx + 2));
            values.push(SqlValue::Integer(entry.id));
        }
        let sql = format!(
            "UPDATE mutation_outbox
             SET status = 'in_flight', updated_at = ?1
             WHERE status = 'pending' AND id IN ({})",
            placeholders.join(", ")
        );
        let changed = tx.execute(&sql, params_from_iter(values))?;
        if changed != claimed.len() {
            return Err(StorageError::Conflict(
                "outbox entries changed while claiming batch".to_owned(),
            ));
        }
        tx.commit()?;
        for entry in &mut claimed {
            entry.status = OutboxStatus::InFlight;
            entry.updated_at = now_ms;
        }
        Ok(claimed)
    }

    pub fn mark_outbox_acked(
        &self,
        client_mutation_id: &str,
        now_ms: i64,
    ) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let changed = conn.execute(
            "UPDATE mutation_outbox
             SET status = 'acked', last_error = NULL, updated_at = ?2
             WHERE client_mutation_id = ?1 AND status IN ('pending', 'in_flight')",
            params![client_mutation_id, now_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn mark_outbox_retry(
        &self,
        client_mutation_id: &str,
        error: &str,
        now_ms: i64,
        retry_delay_ms: i64,
    ) -> Result<OutboxEntry, StorageError> {
        let next_retry_at = now_ms.saturating_add(retry_delay_ms.max(0));
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE mutation_outbox
             SET status = 'pending',
                 attempt_count = attempt_count + 1,
                 next_retry_at = ?2,
                 last_error = ?3,
                 updated_at = ?4
             WHERE client_mutation_id = ?1 AND status IN ('pending', 'in_flight')",
            params![client_mutation_id, next_retry_at, error, now_ms],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                entity: "mutation_outbox",
                id: client_mutation_id.to_owned(),
            });
        }
        let entry = tx.query_row(
            "SELECT id, client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
                    data_json, payload_json, status, attempt_count, next_retry_at, last_error,
                    created_at, updated_at
             FROM mutation_outbox WHERE client_mutation_id = ?1",
            [client_mutation_id],
            row_to_outbox_entry,
        )?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn mark_outbox_failed(
        &self,
        client_mutation_id: &str,
        error: &str,
        now_ms: i64,
    ) -> Result<OutboxEntry, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE mutation_outbox
             SET status = 'failed',
                 attempt_count = attempt_count + 1,
                 last_error = ?2,
                 updated_at = ?3
             WHERE client_mutation_id = ?1",
            params![client_mutation_id, error, now_ms],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                entity: "mutation_outbox",
                id: client_mutation_id.to_owned(),
            });
        }
        let entry = tx.query_row(
            "SELECT id, client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
                    data_json, payload_json, status, attempt_count, next_retry_at, last_error,
                    created_at, updated_at
             FROM mutation_outbox WHERE client_mutation_id = ?1",
            [client_mutation_id],
            row_to_outbox_entry,
        )?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn requeue_in_flight(&self, now_ms: i64) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        let changed = conn.execute(
            "UPDATE mutation_outbox
             SET status = 'pending', updated_at = ?1
             WHERE status = 'in_flight'",
            [now_ms],
        )?;
        Ok(changed)
    }

    pub fn requeue_in_flight_ids(&self, ids: &[i64], now_ms: i64) -> Result<usize, StorageError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let conn = self.lock_conn()?;
        let mut placeholders = Vec::with_capacity(ids.len());
        let mut values = Vec::with_capacity(ids.len() + 1);
        values.push(SqlValue::Integer(now_ms));
        for (idx, id) in ids.iter().enumerate() {
            placeholders.push(format!("?{}", idx + 2));
            values.push(SqlValue::Integer(*id));
        }
        let sql = format!(
            "UPDATE mutation_outbox
             SET status = 'pending', updated_at = ?1
             WHERE status = 'in_flight' AND id IN ({})",
            placeholders.join(", ")
        );
        let changed = conn.execute(&sql, params_from_iter(values))?;
        Ok(changed)
    }

    pub fn requeue_in_flight_with_error(
        &self,
        ids: Option<&[i64]>,
        error: &str,
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        let changed = match ids {
            None => conn.execute(
                "UPDATE mutation_outbox
                 SET status = 'pending',
                     last_error = COALESCE(last_error, ?1),
                     updated_at = ?2
                 WHERE status = 'in_flight'",
                params![error, now_ms],
            )?,
            Some([]) => 0,
            Some(slice) => {
                let mut placeholders = Vec::with_capacity(slice.len());
                let mut values = Vec::with_capacity(slice.len() + 2);
                values.push(SqlValue::Text(error.to_owned()));
                values.push(SqlValue::Integer(now_ms));
                for (idx, id) in slice.iter().enumerate() {
                    placeholders.push(format!("?{}", idx + 3));
                    values.push(SqlValue::Integer(*id));
                }
                let sql = format!(
                    "UPDATE mutation_outbox
                     SET status = 'pending',
                         last_error = COALESCE(last_error, ?1),
                         updated_at = ?2
                     WHERE status = 'in_flight' AND id IN ({})",
                    placeholders.join(", ")
                );
                conn.execute(&sql, params_from_iter(values))?
            }
        };
        Ok(changed)
    }

    pub fn get_outbox_entry(
        &self,
        client_mutation_id: &str,
    ) -> Result<Option<OutboxEntry>, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, client_mutation_id, entity_type, entity_id, op, base_revision, permanent,
                    data_json, payload_json, status, attempt_count, next_retry_at, last_error,
                    created_at, updated_at
             FROM mutation_outbox WHERE client_mutation_id = ?1",
            [client_mutation_id],
            row_to_outbox_entry,
        )
        .optional()
        .map_err(StorageError::from)
    }

    pub fn count_outbox_pending(&self) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM mutation_outbox WHERE status IN ('pending', 'in_flight')",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn prune_acked_outbox(&self, older_than_ms: Option<i64>) -> Result<usize, StorageError> {
        let conn = self.lock_conn()?;
        let changed = match older_than_ms {
            Some(cutoff) => conn.execute(
                "DELETE FROM mutation_outbox WHERE status = 'acked' AND updated_at <= ?1",
                [cutoff],
            )?,
            None => conn.execute("DELETE FROM mutation_outbox WHERE status = 'acked'", [])?,
        };
        Ok(changed)
    }
}

fn parse_optional_json(raw: Option<String>) -> rusqlite::Result<Option<serde_json::Value>> {
    match raw {
        None => Ok(None),
        Some(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
        }),
    }
}

fn row_to_outbox_entry(row: &Row<'_>) -> rusqlite::Result<OutboxEntry> {
    let entity_type_str: String = row.get(2)?;
    let entity_type = SyncEntityType::from_str(&entity_type_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let op_str: String = row.get(4)?;
    let op = SyncOp::from_str(&op_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status_str: String = row.get(9)?;
    let status = OutboxStatus::from_str(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let base_revision: Option<i64> = row.get(5)?;
    let data_raw: Option<String> = row.get(7)?;
    let payload_raw: Option<String> = row.get(8)?;

    Ok(OutboxEntry {
        id: row.get(0)?,
        client_mutation_id: row.get(1)?,
        entity_type,
        entity_id: row.get(3)?,
        op,
        base_revision: base_revision.map(|v| v.max(0) as u64),
        permanent: row.get::<_, i64>(6)? != 0,
        data: parse_optional_json(data_raw)?,
        payload: parse_optional_json(payload_raw)?,
        status,
        attempt_count: row.get::<_, i64>(10)?.max(0) as u32,
        next_retry_at: row.get(11)?,
        last_error: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}
