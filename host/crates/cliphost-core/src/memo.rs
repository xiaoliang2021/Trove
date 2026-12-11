//! Memo storage. Rows live in `memo_item`; the FTS mirror is maintained by the
//! triggers installed from [`crate::content_index`].

use chrono::Utc;
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::store::{AppStore, StoreError};

pub(crate) fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(crate) fn new_revision() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub(crate) fn conflict() -> StoreError {
    StoreError::Core("WRITE_CONFLICT: revision mismatch".into())
}

fn parse_tags(raw: String) -> Vec<String> {
    serde_json::from_str(&raw).unwrap_or_default()
}

fn encode_tags(tags: &[String]) -> String {
    serde_json::to_string(tags).unwrap_or_else(|_| "[]".into())
}

const MEMO_COLUMNS: &str = "id, title, body, body_format, tags, is_pinned, is_archived, \
     source_clip_id, dedupe_key, created_at, updated_at, deleted_at, revision, extra_json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoRecord {
    pub id: String,
    pub title: String,
    pub body: String,
    pub body_format: String,
    pub tags: Vec<String>,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub source_clip_id: Option<String>,
    pub dedupe_key: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub revision: String,
    pub extra_json: Option<String>,
}

/// Input for [`AppStore::create_memo`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoDraft {
    pub title: String,
    pub body: String,
    /// `markdown` (default) or `plain`.
    pub body_format: Option<String>,
    pub tags: Vec<String>,
    pub is_pinned: bool,
    pub is_archived: bool,
    pub source_clip_id: Option<String>,
    /// When set, creation is deduplicated against live memos sharing this key.
    pub dedupe_key: Option<String>,
    pub extra_json: Option<String>,
}

/// Sparse update for [`AppStore::update_memo`]. Omitted fields stay unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub body_format: Option<String>,
    pub tags: Option<Vec<String>>,
    pub is_pinned: Option<bool>,
    pub is_archived: Option<bool>,
    pub extra_json: Option<String>,
}

/// Result of a create call: `created == false` means a duplicate was returned.
#[derive(Debug, Clone)]
pub struct MemoWrite {
    pub record: MemoRecord,
    pub created: bool,
}

/// Filters for [`AppStore::list_memos`].
#[derive(Debug, Clone)]
pub struct MemoListQuery {
    pub include_archived: bool,
    pub include_deleted: bool,
    pub tag: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

impl Default for MemoListQuery {
    fn default() -> Self {
        Self {
            include_archived: false,
            include_deleted: false,
            tag: None,
            limit: 200,
            offset: 0,
        }
    }
}

fn row_to_memo(row: &Row<'_>) -> rusqlite::Result<MemoRecord> {
    let tags: String = row.get(4)?;
    Ok(MemoRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        body: row.get(2)?,
        body_format: row.get(3)?,
        tags: parse_tags(tags),
        is_pinned: row.get::<_, i64>(5)? != 0,
        is_archived: row.get::<_, i64>(6)? != 0,
        source_clip_id: row.get(7)?,
        dedupe_key: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
        deleted_at: row.get(11)?,
        revision: row.get(12)?,
        extra_json: row.get(13)?,
    })
}

impl AppStore {
    pub fn create_memo(&self, draft: &MemoDraft) -> Result<MemoWrite, StoreError> {
        let conn = self.connection();
        if let Some(key) = draft.dedupe_key.as_deref() {
            if let Some(existing) = self.find_memo_by_dedupe(key)? {
                return Ok(MemoWrite {
                    record: existing,
                    created: false,
                });
            }
        }
        let timestamp = now_ms();
        let record = MemoRecord {
            id: new_id(),
            title: draft.title.clone(),
            body: draft.body.clone(),
            body_format: draft
                .body_format
                .clone()
                .unwrap_or_else(|| "markdown".into()),
            tags: draft.tags.clone(),
            is_pinned: draft.is_pinned,
            is_archived: draft.is_archived,
            source_clip_id: draft.source_clip_id.clone(),
            dedupe_key: draft.dedupe_key.clone(),
            created_at: timestamp,
            updated_at: timestamp,
            deleted_at: None,
            revision: new_revision(),
            extra_json: draft.extra_json.clone(),
        };
        conn.execute(
            "INSERT INTO memo_item (id, title, body, body_format, tags, is_pinned, is_archived, \
             source_clip_id, dedupe_key, created_at, updated_at, deleted_at, revision, extra_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13)",
            params![
                record.id,
                record.title,
                record.body,
                record.body_format,
                encode_tags(&record.tags),
                record.is_pinned as i64,
                record.is_archived as i64,
                record.source_clip_id,
                record.dedupe_key,
                record.created_at,
                record.updated_at,
                record.revision,
                record.extra_json,
            ],
        )?;
        Ok(MemoWrite {
            record,
            created: true,
        })
    }

    pub fn get_memo(&self, id: &str) -> Result<Option<MemoRecord>, StoreError> {
        let sql = format!("SELECT {MEMO_COLUMNS} FROM memo_item WHERE id = ?1");
        Ok(self
            .connection()
            .query_row(&sql, params![id], row_to_memo)
            .optional()?)
    }

    pub fn find_memo_by_dedupe(&self, dedupe_key: &str) -> Result<Option<MemoRecord>, StoreError> {
        let sql = format!(
            "SELECT {MEMO_COLUMNS} FROM memo_item \
             WHERE dedupe_key = ?1 AND deleted_at IS NULL \
             ORDER BY updated_at DESC LIMIT 1"
        );
        Ok(self
            .connection()
            .query_row(&sql, params![dedupe_key], row_to_memo)
            .optional()?)
    }

    pub fn list_memos(&self, query: &MemoListQuery) -> Result<Vec<MemoRecord>, StoreError> {
        let sql = format!(
            "SELECT {MEMO_COLUMNS} FROM memo_item \
             WHERE (?1 = 1 OR deleted_at IS NULL) \
               AND (?2 = 1 OR is_archived = 0) \
               AND (?3 IS NULL OR EXISTS (SELECT 1 FROM json_each(memo_item.tags) WHERE value = ?3)) \
             ORDER BY is_pinned DESC, updated_at DESC \
             LIMIT ?4 OFFSET ?5"
        );
        let mut statement = self.connection().prepare(&sql)?;
        let rows = statement.query_map(
            params![
                query.include_deleted as i64,
                query.include_archived as i64,
                query.tag,
                query.limit as i64,
                query.offset as i64
            ],
            row_to_memo,
        )?;
        let mut memos = Vec::new();
        for row in rows {
            memos.push(row?);
        }
        Ok(memos)
    }

    pub fn update_memo(
        &self,
        id: &str,
        expected_revision: &str,
        patch: &MemoPatch,
    ) -> Result<MemoRecord, StoreError> {
        let mut record = self
            .get_memo(id)?
            .filter(|record| record.deleted_at.is_none())
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        if record.revision != expected_revision {
            return Err(conflict());
        }
        if let Some(title) = &patch.title {
            record.title = title.clone();
        }
        if let Some(body) = &patch.body {
            record.body = body.clone();
        }
        if let Some(body_format) = &patch.body_format {
            record.body_format = body_format.clone();
        }
        if let Some(tags) = &patch.tags {
            record.tags = tags.clone();
        }
        if let Some(is_pinned) = patch.is_pinned {
            record.is_pinned = is_pinned;
        }
        if let Some(is_archived) = patch.is_archived {
            record.is_archived = is_archived;
        }
        if let Some(extra_json) = &patch.extra_json {
            record.extra_json = Some(extra_json.clone());
        }
        record.updated_at = now_ms();
        record.revision = new_revision();
        self.persist_memo(&record)?;
        Ok(record)
    }

    fn persist_memo(&self, record: &MemoRecord) -> Result<(), StoreError> {
        let changed = self.connection().execute(
            "UPDATE memo_item SET title = ?2, body = ?3, body_format = ?4, tags = ?5, \
             is_pinned = ?6, is_archived = ?7, extra_json = ?8, updated_at = ?9, revision = ?10 \
             WHERE id = ?1",
            params![
                record.id,
                record.title,
                record.body,
                record.body_format,
                encode_tags(&record.tags),
                record.is_pinned as i64,
                record.is_archived as i64,
                record.extra_json,
                record.updated_at,
                record.revision,
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(record.id.clone()));
        }
        Ok(())
    }

    /// Soft delete. Returns `true` when this call performed the deletion; the
    /// memo id doubles as the undo token for [`Self::restore_memo`].
    pub fn soft_delete_memo(&self, id: &str) -> Result<bool, StoreError> {
        let timestamp = now_ms();
        let changed = self.connection().execute(
            "UPDATE memo_item SET deleted_at = ?2, updated_at = ?2, revision = ?3 \
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, timestamp, new_revision()],
        )?;
        Ok(changed == 1)
    }

    pub fn restore_memo(&self, id: &str) -> Result<MemoRecord, StoreError> {
        let record = self
            .get_memo(id)?
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        if record.deleted_at.is_none() {
            return Ok(record);
        }
        let timestamp = now_ms();
        self.connection().execute(
            "UPDATE memo_item SET deleted_at = NULL, updated_at = ?2, revision = ?3 WHERE id = ?1",
            params![id, timestamp, new_revision()],
        )?;
        self.get_memo(id)?
            .ok_or_else(|| StoreError::NotFound(id.into()))
    }

    /// Hard delete; the AFTER DELETE trigger removes the index rows.
    pub fn purge_memo(&self, id: &str) -> Result<bool, StoreError> {
        let changed = self
            .connection()
            .execute("DELETE FROM memo_item WHERE id = ?1", params![id])?;
        Ok(changed == 1)
    }

    pub fn set_memo_pinned(&self, id: &str, pinned: bool) -> Result<bool, StoreError> {
        let changed = self.connection().execute(
            "UPDATE memo_item SET is_pinned = ?2, updated_at = ?3, revision = ?4 WHERE id = ?1",
            params![id, pinned as i64, now_ms(), new_revision()],
        )?;
        Ok(changed == 1)
    }

    pub fn set_memo_archived(&self, id: &str, archived: bool) -> Result<bool, StoreError> {
        let changed = self.connection().execute(
            "UPDATE memo_item SET is_archived = ?2, updated_at = ?3, revision = ?4 WHERE id = ?1",
            params![id, archived as i64, now_ms(), new_revision()],
        )?;
        Ok(changed == 1)
    }
}
