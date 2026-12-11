//! Task storage. RRULE evaluation and reminder scheduling live in the M2 host
//! worker; this module only persists task rows and the occurrence ledger used to
//! claim a reminder exactly once across restarts and multiple instances.

use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::memo::{conflict, new_id, new_revision, now_ms};
use crate::store::{AppStore, StoreError};

fn parse_tags(raw: String) -> Vec<String> {
    serde_json::from_str(&raw).unwrap_or_default()
}

fn encode_tags(tags: &[String]) -> String {
    serde_json::to_string(tags).unwrap_or_else(|_| "[]".into())
}

const TASK_COLUMNS: &str = "id, title, notes, status, priority, tags, due_at, dtstart, \
     remind_at, remind_offset_ms, rrule, rrule_tz, snooze_until, completed_at, \
     source_clip_id, dedupe_key, created_at, updated_at, deleted_at, revision, extra_json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Open,
    Done,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "done" => Self::Done,
            "cancelled" => Self::Cancelled,
            _ => Self::Open,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    pub title: String,
    pub notes: String,
    pub status: TaskStatus,
    pub priority: i32,
    pub tags: Vec<String>,
    pub due_at: Option<i64>,
    /// RRULE DTSTART (defaults to the first `due_at`).
    pub dtstart: Option<i64>,
    pub remind_at: Option<i64>,
    /// `remind_at - due_at`, reused when a repeat rolls to the next occurrence.
    pub remind_offset_ms: Option<i64>,
    /// RFC 5545 RRULE; `None` means a one-off task.
    pub rrule: Option<String>,
    /// IANA time zone captured at creation time.
    pub rrule_tz: Option<String>,
    pub snooze_until: Option<i64>,
    pub completed_at: Option<i64>,
    pub source_clip_id: Option<String>,
    pub dedupe_key: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub revision: String,
    pub extra_json: Option<String>,
}

/// Input for [`AppStore::create_task`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskDraft {
    pub title: String,
    pub notes: String,
    pub priority: i32,
    pub tags: Vec<String>,
    pub due_at: Option<i64>,
    pub dtstart: Option<i64>,
    pub remind_at: Option<i64>,
    pub remind_offset_ms: Option<i64>,
    pub rrule: Option<String>,
    pub rrule_tz: Option<String>,
    pub source_clip_id: Option<String>,
    /// When set, creation is deduplicated against open, live tasks.
    pub dedupe_key: Option<String>,
    pub extra_json: Option<String>,
}

/// Sparse update for [`AppStore::update_task`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskPatch {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub status: Option<TaskStatus>,
    pub priority: Option<i32>,
    pub tags: Option<Vec<String>>,
    pub due_at: Option<i64>,
    /// Explicitly clear the deadline when the user empties both date and time.
    pub clear_due_at: bool,
    pub dtstart: Option<i64>,
    pub remind_at: Option<i64>,
    pub remind_offset_ms: Option<i64>,
    pub rrule: Option<String>,
    pub rrule_tz: Option<String>,
    pub snooze_until: Option<i64>,
    pub extra_json: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TaskWrite {
    pub record: TaskRecord,
    pub created: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TaskListQuery {
    pub status: Option<TaskStatus>,
    pub due_before: Option<i64>,
    pub include_deleted: bool,
    pub tag: Option<String>,
    pub limit: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskOccurrence {
    pub task_id: String,
    pub fire_at: i64,
    pub fired_at: Option<i64>,
}

fn row_to_task(row: &Row<'_>) -> rusqlite::Result<TaskRecord> {
    let status: String = row.get(3)?;
    let tags: String = row.get(5)?;
    Ok(TaskRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        notes: row.get(2)?,
        status: TaskStatus::parse(&status),
        priority: row.get(4)?,
        tags: parse_tags(tags),
        due_at: row.get(6)?,
        dtstart: row.get(7)?,
        remind_at: row.get(8)?,
        remind_offset_ms: row.get(9)?,
        rrule: row.get(10)?,
        rrule_tz: row.get(11)?,
        snooze_until: row.get(12)?,
        completed_at: row.get(13)?,
        source_clip_id: row.get(14)?,
        dedupe_key: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
        deleted_at: row.get(18)?,
        revision: row.get(19)?,
        extra_json: row.get(20)?,
    })
}

fn effective_limit(limit: usize) -> usize {
    if limit == 0 {
        200
    } else {
        limit
    }
}

impl AppStore {
    pub fn create_task(&self, draft: &TaskDraft) -> Result<TaskWrite, StoreError> {
        if let Some(key) = draft.dedupe_key.as_deref() {
            if let Some(existing) = self.find_open_task_by_dedupe(key)? {
                return Ok(TaskWrite {
                    record: existing,
                    created: false,
                });
            }
        }
        let timestamp = now_ms();
        let record = TaskRecord {
            id: new_id(),
            title: draft.title.clone(),
            notes: draft.notes.clone(),
            status: TaskStatus::Open,
            priority: draft.priority,
            tags: draft.tags.clone(),
            due_at: draft.due_at,
            dtstart: draft.dtstart.or(draft.due_at),
            remind_at: draft.remind_at,
            remind_offset_ms: draft.remind_offset_ms.or_else(|| match (draft.remind_at, draft.due_at) {
                (Some(remind), Some(due)) => Some(remind - due),
                _ => None,
            }),
            rrule: draft.rrule.clone(),
            rrule_tz: draft.rrule_tz.clone(),
            snooze_until: None,
            completed_at: None,
            source_clip_id: draft.source_clip_id.clone(),
            dedupe_key: draft.dedupe_key.clone(),
            created_at: timestamp,
            updated_at: timestamp,
            deleted_at: None,
            revision: new_revision(),
            extra_json: draft.extra_json.clone(),
        };
        self.connection().execute(
            "INSERT INTO task_item (id, title, notes, status, priority, tags, due_at, dtstart, \
             remind_at, remind_offset_ms, rrule, rrule_tz, snooze_until, completed_at, \
             source_clip_id, dedupe_key, created_at, updated_at, deleted_at, revision, extra_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL, ?13, ?14, \
             ?15, ?16, NULL, ?17, ?18)",
            params![
                record.id,
                record.title,
                record.notes,
                record.status.as_str(),
                record.priority,
                encode_tags(&record.tags),
                record.due_at,
                record.dtstart,
                record.remind_at,
                record.remind_offset_ms,
                record.rrule,
                record.rrule_tz,
                record.source_clip_id,
                record.dedupe_key,
                record.created_at,
                record.updated_at,
                record.revision,
                record.extra_json,
            ],
        )?;
        Ok(TaskWrite {
            record,
            created: true,
        })
    }

    pub fn get_task(&self, id: &str) -> Result<Option<TaskRecord>, StoreError> {
        let sql = format!("SELECT {TASK_COLUMNS} FROM task_item WHERE id = ?1");
        Ok(self
            .connection()
            .query_row(&sql, params![id], row_to_task)
            .optional()?)
    }

    pub fn find_open_task_by_dedupe(&self, dedupe_key: &str) -> Result<Option<TaskRecord>, StoreError> {
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM task_item \
             WHERE dedupe_key = ?1 AND status = 'open' AND deleted_at IS NULL \
             ORDER BY updated_at DESC LIMIT 1"
        );
        Ok(self
            .connection()
            .query_row(&sql, params![dedupe_key], row_to_task)
            .optional()?)
    }

    pub fn list_tasks(&self, query: &TaskListQuery) -> Result<Vec<TaskRecord>, StoreError> {
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM task_item \
             WHERE (?1 = 1 OR deleted_at IS NULL) \
               AND (?2 IS NULL OR status = ?2) \
               AND (?3 IS NULL OR (due_at IS NOT NULL AND due_at <= ?3)) \
               AND (?4 IS NULL OR EXISTS (SELECT 1 FROM json_each(task_item.tags) WHERE value = ?4)) \
             ORDER BY (status = 'open') DESC, (due_at IS NULL) ASC, due_at ASC, \
                      priority DESC, updated_at DESC \
             LIMIT ?5 OFFSET ?6"
        );
        let mut statement = self.connection().prepare(&sql)?;
        let rows = statement.query_map(
            params![
                query.include_deleted as i64,
                query.status.map(|status| status.as_str()),
                query.due_before,
                query.tag,
                effective_limit(query.limit) as i64,
                query.offset as i64
            ],
            row_to_task,
        )?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    /// Open tasks whose reminder is due at `now`, honouring snooze.
    pub fn list_due_tasks(&self, now: i64, limit: usize) -> Result<Vec<TaskRecord>, StoreError> {
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM task_item \
             WHERE status = 'open' AND deleted_at IS NULL \
               AND remind_at IS NOT NULL AND remind_at <= ?1 \
               AND (snooze_until IS NULL OR snooze_until <= ?1) \
             ORDER BY remind_at ASC, priority DESC \
             LIMIT ?2"
        );
        let mut statement = self.connection().prepare(&sql)?;
        let rows = statement.query_map(params![now, effective_limit(limit) as i64], row_to_task)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn update_task(
        &self,
        id: &str,
        expected_revision: &str,
        patch: &TaskPatch,
    ) -> Result<TaskRecord, StoreError> {
        let mut record = self
            .get_task(id)?
            .filter(|record| record.deleted_at.is_none())
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        if record.revision != expected_revision {
            return Err(conflict());
        }
        if let Some(title) = &patch.title {
            record.title = title.clone();
        }
        if let Some(notes) = &patch.notes {
            record.notes = notes.clone();
        }
        if let Some(status) = patch.status {
            record.status = status;
        }
        if let Some(priority) = patch.priority {
            record.priority = priority;
        }
        if let Some(tags) = &patch.tags {
            record.tags = tags.clone();
        }
        if patch.clear_due_at {
            record.due_at = None;
        } else if let Some(due_at) = patch.due_at {
            record.due_at = Some(due_at);
        }
        if let Some(dtstart) = patch.dtstart {
            record.dtstart = Some(dtstart);
        }
        if let Some(remind_at) = patch.remind_at {
            record.remind_at = Some(remind_at);
        }
        if let Some(remind_offset_ms) = patch.remind_offset_ms {
            record.remind_offset_ms = Some(remind_offset_ms);
        }
        if let Some(rrule) = &patch.rrule {
            record.rrule = Some(rrule.clone());
        }
        if let Some(rrule_tz) = &patch.rrule_tz {
            record.rrule_tz = Some(rrule_tz.clone());
        }
        if let Some(snooze_until) = patch.snooze_until {
            record.snooze_until = Some(snooze_until);
        }
        if let Some(extra_json) = &patch.extra_json {
            record.extra_json = Some(extra_json.clone());
        }
        match record.status {
            TaskStatus::Open => record.completed_at = None,
            TaskStatus::Done | TaskStatus::Cancelled => {
                if record.completed_at.is_none() {
                    record.completed_at = Some(now_ms());
                }
            }
        }
        record.updated_at = now_ms();
        record.revision = new_revision();
        self.persist_task(&record)?;
        Ok(record)
    }

    fn persist_task(&self, record: &TaskRecord) -> Result<(), StoreError> {
        let changed = self.connection().execute(
            "UPDATE task_item SET title = ?2, notes = ?3, status = ?4, priority = ?5, tags = ?6, \
             due_at = ?7, dtstart = ?8, remind_at = ?9, remind_offset_ms = ?10, rrule = ?11, \
             rrule_tz = ?12, snooze_until = ?13, completed_at = ?14, extra_json = ?15, \
             updated_at = ?16, revision = ?17 WHERE id = ?1",
            params![
                record.id,
                record.title,
                record.notes,
                record.status.as_str(),
                record.priority,
                encode_tags(&record.tags),
                record.due_at,
                record.dtstart,
                record.remind_at,
                record.remind_offset_ms,
                record.rrule,
                record.rrule_tz,
                record.snooze_until,
                record.completed_at,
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

    pub fn complete_task(&self, id: &str) -> Result<TaskRecord, StoreError> {
        let mut record = self
            .get_task(id)?
            .filter(|record| record.deleted_at.is_none())
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        if record.status != TaskStatus::Done {
            record.status = TaskStatus::Done;
            record.completed_at = Some(now_ms());
            record.snooze_until = None;
            record.updated_at = now_ms();
            record.revision = new_revision();
            self.persist_task(&record)?;
        }
        Ok(record)
    }

    pub fn reopen_task(&self, id: &str) -> Result<TaskRecord, StoreError> {
        let mut record = self
            .get_task(id)?
            .filter(|record| record.deleted_at.is_none())
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        if record.status != TaskStatus::Open || record.completed_at.is_some() {
            record.status = TaskStatus::Open;
            record.completed_at = None;
            record.updated_at = now_ms();
            record.revision = new_revision();
            self.persist_task(&record)?;
        }
        Ok(record)
    }

    pub fn snooze_task(&self, id: &str, until: i64) -> Result<TaskRecord, StoreError> {
        let mut record = self
            .get_task(id)?
            .filter(|record| record.deleted_at.is_none())
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        record.snooze_until = Some(until);
        record.updated_at = now_ms();
        record.revision = new_revision();
        self.persist_task(&record)?;
        Ok(record)
    }

    pub fn soft_delete_task(&self, id: &str) -> Result<bool, StoreError> {
        let timestamp = now_ms();
        let changed = self.connection().execute(
            "UPDATE task_item SET deleted_at = ?2, updated_at = ?2, revision = ?3 \
             WHERE id = ?1 AND deleted_at IS NULL",
            params![id, timestamp, new_revision()],
        )?;
        Ok(changed == 1)
    }

    pub fn restore_task(&self, id: &str) -> Result<TaskRecord, StoreError> {
        let record = self
            .get_task(id)?
            .ok_or_else(|| StoreError::NotFound(id.into()))?;
        if record.deleted_at.is_none() {
            return Ok(record);
        }
        self.connection().execute(
            "UPDATE task_item SET deleted_at = NULL, updated_at = ?2, revision = ?3 WHERE id = ?1",
            params![id, now_ms(), new_revision()],
        )?;
        self.get_task(id)?
            .ok_or_else(|| StoreError::NotFound(id.into()))
    }

    /// Hard delete; triggers clean the index rows and this task's occurrences.
    pub fn purge_task(&self, id: &str) -> Result<bool, StoreError> {
        let changed = self
            .connection()
            .execute("DELETE FROM task_item WHERE id = ?1", params![id])?;
        Ok(changed == 1)
    }

    /// Claim a reminder occurrence exactly once. Returns `true` only for the
    /// caller that actually inserted the row (`INSERT OR IGNORE`).
    pub fn claim_task_occurrence(&self, task_id: &str, fire_at: i64) -> Result<bool, StoreError> {
        let changed = self.connection().execute(
            "INSERT OR IGNORE INTO task_occurrence(task_id, fire_at) VALUES (?1, ?2)",
            params![task_id, fire_at],
        )?;
        Ok(changed == 1)
    }

    pub fn mark_task_occurrence_fired(
        &self,
        task_id: &str,
        fire_at: i64,
        fired_at: i64,
    ) -> Result<bool, StoreError> {
        let changed = self.connection().execute(
            "UPDATE task_occurrence SET fired_at = ?3 WHERE task_id = ?1 AND fire_at = ?2",
            params![task_id, fire_at, fired_at],
        )?;
        Ok(changed == 1)
    }

    pub fn list_task_occurrences(&self, task_id: &str) -> Result<Vec<TaskOccurrence>, StoreError> {
        let mut statement = self.connection().prepare(
            "SELECT task_id, fire_at, fired_at FROM task_occurrence \
             WHERE task_id = ?1 ORDER BY fire_at",
        )?;
        let rows = statement.query_map(params![task_id], |row| {
            Ok(TaskOccurrence {
                task_id: row.get(0)?,
                fire_at: row.get(1)?,
                fired_at: row.get(2)?,
            })
        })?;
        let mut occurrences = Vec::new();
        for row in rows {
            occurrences.push(row?);
        }
        Ok(occurrences)
    }
}
