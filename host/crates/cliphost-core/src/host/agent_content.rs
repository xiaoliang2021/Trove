//! Host-side memo/task verbs and the reminder kernel (M2).
//!
//! Everything here is new code: [`HostState`] only gains `mod` declarations and
//! match arms in `host.rs`, so upstream merges stay cheap. The kernel is
//! UI-free: reminders are claimed through `task_occurrence`, turned into
//! `reminderDue` push events, and a future worker only has to call
//! [`HostState::pump_agent_reminders`] after a bounded sleep.

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone};
use rusqlite::params;
use serde_json::{json, Value};
use uuid::Uuid;

use super::*;
use crate::memo::{MemoDraft, MemoListQuery, MemoPatch, MemoRecord};
use crate::task::{TaskDraft, TaskListQuery, TaskPatch, TaskRecord, TaskStatus};
use crate::verb::verb_ok;

/// Undo window shared by the soft-delete verbs and the maintenance purge.
pub(crate) const UNDO_WINDOW_MS: i64 = 30_000;
/// Upper bound for one reminder pump; the worker may call again immediately.
const REMINDER_BATCH: usize = 50;
/// Reminder sleeps are capped so wall-clock changes are noticed quickly.
const REMINDER_MAX_SLEEP_MS: i64 = 30_000;

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

impl HostState {
    fn emit_memo_changed(&self, upsert: Vec<&MemoRecord>, remove: Vec<String>) {
        self.push_event(
            "memoChanged",
            json!({
                "upsert": upsert.into_iter().map(to_value).collect::<Vec<_>>(),
                "remove": remove,
            }),
        );
    }

    fn emit_task_changed(&self, upsert: Vec<&TaskRecord>, remove: Vec<String>) {
        self.push_event(
            "taskChanged",
            json!({
                "upsert": upsert.into_iter().map(to_value).collect::<Vec<_>>(),
                "remove": remove,
            }),
        );
    }

    // ---- memos -----------------------------------------------------------

    /// Create (or dedupe-hit) a memo. The store resolves duplicates inside the
    /// write transaction; this wrapper only turns it into a verb payload.
    pub fn memo_create(&self, draft: MemoDraft) -> Result<Value, String> {
        let write = self
            .store()
            .lock()
            .create_memo(&draft)
            .map_err(|e| e.to_string())?;
        self.emit_memo_changed(vec![&write.record], Vec::new());
        Ok(verb_ok(json!({ "created": write.created, "memo": write.record })))
    }

    pub fn memo_get(&self, id: &str) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .get_memo(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?;
        Ok(verb_ok(json!({ "memo": record })))
    }

    pub fn memo_list(&self, query: MemoListQuery) -> Result<Value, String> {
        let items = self
            .store()
            .lock()
            .list_memos(&query)
            .map_err(|e| e.to_string())?;
        Ok(verb_ok(json!({ "items": items })))
    }

    /// Update with an optional expected revision. Host verbs are the user's own
    /// action, so an omitted revision resolves to the current row revision.
    pub fn memo_update(
        &self,
        id: &str,
        expected_revision: Option<&str>,
        patch: &MemoPatch,
    ) -> Result<Value, String> {
        let store = self.store();
        let db = store.lock();
        let revision = match expected_revision {
            Some(revision) if !revision.is_empty() => revision.to_string(),
            _ => db
                .get_memo(id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?
                .revision,
        };
        let record = db
            .update_memo(id, &revision, patch)
            .map_err(|e| e.to_string())?;
        drop(db);
        self.emit_memo_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "memo": record })))
    }

    /// Soft delete; the returned token is the only accepted `content undo` key.
    pub fn memo_delete(&self, id: &str) -> Result<Value, String> {
        let store = self.store();
        let db = store.lock();
        let changed = db.soft_delete_memo(id).map_err(|e| e.to_string())?;
        // The token must carry the timestamp the row actually received.
        let deleted_at = db
            .get_memo(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?
            .deleted_at
            .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?;
        drop(db);
        self.emit_memo_changed(Vec::new(), vec![id.to_string()]);
        Ok(verb_ok(json!({
            "deleted": changed,
            "id": id,
            "undoToken": format!("memo:{id}:{deleted_at}"),
        })))
    }

    pub fn memo_restore(&self, id: &str) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .restore_memo(id)
            .map_err(|e| e.to_string())?;
        self.emit_memo_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "memo": record })))
    }

    pub fn memo_set_pinned(&self, id: &str, pinned: bool) -> Result<Value, String> {
        let store = self.store();
        let db = store.lock();
        db.set_memo_pinned(id, pinned).map_err(|e| e.to_string())?;
        let record = db
            .get_memo(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?;
        drop(db);
        self.emit_memo_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "memo": record })))
    }

    pub fn memo_set_archived(&self, id: &str, archived: bool) -> Result<Value, String> {
        let store = self.store();
        let db = store.lock();
        db.set_memo_archived(id, archived)
            .map_err(|e| e.to_string())?;
        let record = db
            .get_memo(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?;
        drop(db);
        self.emit_memo_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "memo": record })))
    }

    /// Turn a clipboard row into a memo. `dedupe_key` makes a repeated click
    /// return the same memo instead of piling up copies.
    pub fn clip_to_memo(&self, clip_id: &str) -> Result<Value, String> {
        let draft = self.memo_draft_from_clip(clip_id)?;
        self.memo_create(draft)
    }

    fn memo_draft_from_clip(&self, clip_id: &str) -> Result<MemoDraft, String> {
        let clip = self
            .store()
            .lock()
            .get_clip(clip_id)
            .map_err(|e| e.to_string())?;
        let body = clip_text(&clip);
        Ok(MemoDraft {
            title: derived_title(&body),
            body,
            source_clip_id: Some(clip_id.to_string()),
            dedupe_key: Some(format!("clip:{clip_id}")),
            ..MemoDraft::default()
        })
    }

    // ---- tasks -----------------------------------------------------------

    pub fn task_create(&self, draft: TaskDraft) -> Result<Value, String> {
        let write = self
            .store()
            .lock()
            .create_task(&draft)
            .map_err(|e| e.to_string())?;
        self.emit_task_changed(vec![&write.record], Vec::new());
        Ok(verb_ok(json!({ "created": write.created, "task": write.record })))
    }

    /// Create a task filed into `list`. The list definition is created when the
    /// agent names a list that does not exist yet, so the task never disappears
    /// from the sidebar.
    pub fn task_create_in_list(
        &self,
        mut draft: TaskDraft,
        list: Option<&str>,
    ) -> Result<Value, String> {
        if let Some(list) = list.map(str::trim).filter(|list| !list.is_empty()) {
            crate::task_lists::create(&self.data_root(), list, None)?;
            let mut extra = draft
                .extra_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .unwrap_or_else(|| json!({}));
            if let Some(object) = extra.as_object_mut() {
                object.insert("list".into(), json!(list));
            }
            draft.extra_json = Some(extra.to_string());
        }
        self.task_create(draft)
    }

    // ---- task lists (Configs/TaskLists.json) -----------------------------

    pub fn task_list_defs(&self) -> Result<Value, String> {
        let items = crate::task_lists::load(&self.data_root());
        Ok(verb_ok(json!({ "items": items })))
    }

    pub fn task_list_create(&self, name: &str, icon: Option<&str>) -> Result<Value, String> {
        let (list, created) = crate::task_lists::create(&self.data_root(), name, icon)?;
        Ok(verb_ok(json!({ "created": created, "list": list })))
    }

    /// Delete a list and detach its tasks back to the inbox, mirroring the UI.
    pub fn task_list_delete(&self, name: &str) -> Result<Value, String> {
        if !crate::task_lists::delete(&self.data_root(), name)? {
            return Err(format!("NOT_FOUND: list {name}"));
        }
        let moved = self.clear_task_list_tag(name)?;
        Ok(verb_ok(json!({ "deleted": true, "movedToInbox": moved })))
    }

    fn clear_task_list_tag(&self, name: &str) -> Result<usize, String> {
        let store = self.store();
        let db = store.lock();
        let affected: Vec<(String, String)> = {
            let mut statement = db
                .connection()
                .prepare(
                    "SELECT id, revision, extra_json FROM task_item \
                     WHERE deleted_at IS NULL AND extra_json IS NOT NULL",
                )
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            let mut affected = Vec::new();
            for row in rows {
                let (id, revision, extra) = row.map_err(|e| e.to_string())?;
                if task_list_name_of(&extra).as_deref() == Some(name) {
                    affected.push((id, revision));
                }
            }
            affected
        };
        let mut updated = Vec::new();
        for (id, revision) in affected {
            let patch = TaskPatch {
                extra_json: Some("{}".into()),
                ..TaskPatch::default()
            };
            if let Ok(record) = db.update_task(&id, &revision, &patch) {
                updated.push(record);
            }
        }
        drop(db);
        if !updated.is_empty() {
            self.emit_task_changed(updated.iter().collect(), Vec::new());
        }
        Ok(updated.len())
    }

    pub fn task_get(&self, id: &str) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .get_task(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("NOT_FOUND: task {id}"))?;
        Ok(verb_ok(json!({ "task": record })))
    }

    pub fn task_list(&self, query: TaskListQuery) -> Result<Value, String> {
        let items = self
            .store()
            .lock()
            .list_tasks(&query)
            .map_err(|e| e.to_string())?;
        Ok(verb_ok(json!({ "items": items })))
    }

    /// Open tasks whose due or reminder time has passed. This is the L1 badge
    /// fallback so a reminder is still visible when nothing else surfaced it.
    pub fn task_due_count(&self, at_ms: i64) -> Result<usize, String> {
        let db = self.store();
        let db = db.lock();
        let count: i64 = db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM task_item \
                 WHERE status = 'open' AND deleted_at IS NULL \
                   AND ((due_at IS NOT NULL AND due_at <= ?1) \
                     OR (remind_at IS NOT NULL AND remind_at <= ?1))",
                params![at_ms],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        Ok(count as usize)
    }

    pub fn task_update(
        &self,
        id: &str,
        expected_revision: Option<&str>,
        patch: &TaskPatch,
    ) -> Result<Value, String> {
        let store = self.store();
        let db = store.lock();
        let revision = match expected_revision {
            Some(revision) if !revision.is_empty() => revision.to_string(),
            _ => db
                .get_task(id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("NOT_FOUND: task {id}"))?
                .revision,
        };
        let record = db
            .update_task(id, &revision, patch)
            .map_err(|e| e.to_string())?;
        drop(db);
        self.emit_task_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "task": record })))
    }

    pub fn task_complete(&self, id: &str) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .complete_task(id)
            .map_err(|e| e.to_string())?;
        self.emit_task_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "task": record })))
    }

    pub fn task_reopen(&self, id: &str) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .reopen_task(id)
            .map_err(|e| e.to_string())?;
        self.emit_task_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "task": record })))
    }

    pub fn task_snooze(&self, id: &str, until: i64) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .snooze_task(id, until)
            .map_err(|e| e.to_string())?;
        self.emit_task_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "task": record })))
    }

    pub fn task_delete(&self, id: &str) -> Result<Value, String> {
        let store = self.store();
        let db = store.lock();
        let changed = db.soft_delete_task(id).map_err(|e| e.to_string())?;
        let deleted_at = db
            .get_task(id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("NOT_FOUND: task {id}"))?
            .deleted_at
            .ok_or_else(|| format!("NOT_FOUND: task {id}"))?;
        drop(db);
        self.emit_task_changed(Vec::new(), vec![id.to_string()]);
        Ok(verb_ok(json!({
            "deleted": changed,
            "id": id,
            "undoToken": format!("task:{id}:{deleted_at}"),
        })))
    }

    pub fn task_restore(&self, id: &str) -> Result<Value, String> {
        let record = self
            .store()
            .lock()
            .restore_task(id)
            .map_err(|e| e.to_string())?;
        self.emit_task_changed(vec![&record], Vec::new());
        Ok(verb_ok(json!({ "task": record })))
    }

    pub fn clip_to_task(&self, clip_id: &str) -> Result<Value, String> {
        self.clip_to_task_in_list(clip_id, None)
    }

    /// Like [`Self::clip_to_task`], but files the task into `list`. The dedupe
    /// key includes the list so one clip can be filed into several lists.
    pub fn clip_to_task_in_list(
        &self,
        clip_id: &str,
        list: Option<&str>,
    ) -> Result<Value, String> {
        let mut draft = self.task_draft_from_clip(clip_id)?;
        if let Some(list) = list.map(str::trim).filter(|list| !list.is_empty()) {
            crate::task_lists::create(&self.data_root(), list, None)?;
            draft.extra_json = Some(json!({ "list": list }).to_string());
            draft.dedupe_key = Some(format!("clip:{clip_id}:list:{list}"));
        }
        self.task_create(draft)
    }

    /// Insert agent-supplied text into clipboard history. Routed through the
    /// same burst insert as the manual "add text" action so history refreshes,
    /// dedupe and cleanup all behave identically.
    pub fn agent_clipboard_add(&self, text: &str) -> Result<Value, String> {
        let created = self.add_text(&json!({ "text": text }))?;
        Ok(verb_ok(created))
    }

    fn task_draft_from_clip(&self, clip_id: &str) -> Result<TaskDraft, String> {
        let clip = self
            .store()
            .lock()
            .get_clip(clip_id)
            .map_err(|e| e.to_string())?;
        let body = clip_text(&clip);
        Ok(TaskDraft {
            title: derived_title(&body),
            notes: body,
            source_clip_id: Some(clip_id.to_string()),
            dedupe_key: Some(format!("clip:{clip_id}")),
            ..TaskDraft::default()
        })
    }

    // ---- undo / purge ----------------------------------------------------

    /// Restore a soft-deleted memo or task from its `undoToken`.
    pub fn content_undo(&self, token: &str) -> Result<Value, String> {
        self.undo_content_token(token, now_ms())
    }

    pub(crate) fn undo_content_token(&self, token: &str, at_ms: i64) -> Result<Value, String> {
        let mut parts = token.splitn(3, ':');
        let entity = parts.next().unwrap_or_default();
        let id = parts.next().unwrap_or_default();
        let deleted_at: i64 = parts
            .next()
            .and_then(|raw| raw.parse().ok())
            .ok_or_else(|| "UNDO_TOKEN_INVALID: expected <entity>:<id>:<deletedAt>".to_string())?;
        if id.is_empty() {
            return Err("UNDO_TOKEN_INVALID: missing id".into());
        }
        if at_ms.saturating_sub(deleted_at) > UNDO_WINDOW_MS {
            return Err("UNDO_EXPIRED: the undo window has passed".into());
        }
        let store = self.store();
        let db = store.lock();
        match entity {
            "memo" => {
                let record = db
                    .get_memo(id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("NOT_FOUND: memo {id}"))?;
                if record.deleted_at != Some(deleted_at) {
                    return Err("UNDO_STALE: the memo changed after deletion".into());
                }
                let record = db.restore_memo(id).map_err(|e| e.to_string())?;
                drop(db);
                self.emit_memo_changed(vec![&record], Vec::new());
                Ok(verb_ok(json!({ "undone": true, "memo": record })))
            }
            "task" => {
                let record = db
                    .get_task(id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("NOT_FOUND: task {id}"))?;
                if record.deleted_at != Some(deleted_at) {
                    return Err("UNDO_STALE: the task changed after deletion".into());
                }
                let record = db.restore_task(id).map_err(|e| e.to_string())?;
                drop(db);
                self.emit_task_changed(vec![&record], Vec::new());
                Ok(verb_ok(json!({ "undone": true, "task": record })))
            }
            other => Err(format!("UNDO_TOKEN_INVALID: unknown entity {other}")),
        }
    }

    /// Hard-delete soft-deleted rows once their undo window has passed. Triggers
    /// remove the index and occurrence rows.
    pub fn purge_expired_content(&self, at_ms: i64) -> Result<usize, String> {
        let cutoff = at_ms.saturating_sub(UNDO_WINDOW_MS);
        let db = self.store();
        let db = db.lock();
        let memos = db
            .connection()
            .execute(
                "DELETE FROM memo_item WHERE deleted_at IS NOT NULL AND deleted_at <= ?1",
                params![cutoff],
            )
            .map_err(|e| e.to_string())?;
        let tasks = db
            .connection()
            .execute(
                "DELETE FROM task_item WHERE deleted_at IS NOT NULL AND deleted_at <= ?1",
                params![cutoff],
            )
            .map_err(|e| e.to_string())?;
        Ok(memos + tasks)
    }

    // ---- reminder kernel -------------------------------------------------

    /// Claim and fire every reminder due at `at_ms`. A reminder fires at most
    /// once per occurrence ledger entry, across restarts and instances.
    pub fn pump_agent_reminders(
        &self,
        at_ms: i64,
        limit: usize,
    ) -> Result<Vec<Value>, String> {
        let _ = self.purge_expired_content(at_ms);
        let limit = if limit == 0 {
            REMINDER_BATCH
        } else {
            limit.min(REMINDER_BATCH)
        };
        let mut fired: Vec<Value> = Vec::new();
        let store = self.store();
        let db = store.lock();
        let due = db.list_due_tasks(at_ms, limit).map_err(|e| e.to_string())?;
        for mut task in due {
            let fire_at = match (task.snooze_until, task.remind_at) {
                (Some(snooze), Some(remind)) if snooze <= at_ms => snooze.max(remind),
                (_, Some(remind)) => remind,
                _ => continue,
            };
            if !db
                .claim_task_occurrence(&task.id, fire_at)
                .map_err(|e| e.to_string())?
            {
                continue;
            }
            db.mark_task_occurrence_fired(&task.id, fire_at, at_ms)
                .map_err(|e| e.to_string())?;
            if task.snooze_until.is_some() {
                clear_task_snooze(&db, &task.id, at_ms)?;
                task.snooze_until = None;
            }
            fired.push(json!({ "task": to_value(&task), "fireAt": fire_at, "firedAt": at_ms }));
        }
        drop(db);
        for event in &fired {
            self.push_event("reminderDue", event.clone());
        }
        Ok(fired)
    }

    /// Milliseconds until the next reminder, capped so workers re-check wall
    /// clock changes; `None` means there is nothing scheduled.
    pub fn next_agent_reminder_delay(&self, at_ms: i64, cap_ms: i64) -> Option<i64> {
        let cap = if cap_ms <= 0 {
            REMINDER_MAX_SLEEP_MS
        } else {
            cap_ms
        };
        let db = self.store();
        let db = db.lock();
        let delay: Option<i64> = db
            .connection()
            .query_row(
                "SELECT MIN(COALESCE(MAX(snooze_until, remind_at), remind_at) - ?1) \
                 FROM task_item WHERE status = 'open' AND deleted_at IS NULL \
                   AND remind_at IS NOT NULL \
                   AND COALESCE(MAX(snooze_until, remind_at), remind_at) > ?1",
                params![at_ms],
                |row| row.get(0),
            )
            .ok()
            .flatten();
        delay.map(|delay| delay.clamp(1, cap))
    }

    // ---- verbs -----------------------------------------------------------

    pub(crate) fn execute_memo_verb(&self, action: &str, args: &[String]) -> Result<Value, String> {
        match action {
            "" | "list" | "ls" => self.memo_list(parse_memo_list(args)?),
            "add" | "new" => {
                let options = parse_memo_add(args)?;
                let mut draft = match options.from_clip.as_deref() {
                    Some(clip_id) => self.memo_draft_from_clip(clip_id)?,
                    None => MemoDraft::default(),
                };
                if let Some(title) = options.title {
                    draft.title = title;
                }
                if let Some(body) = options.body {
                    draft.body = body;
                }
                if let Some(format) = options.body_format {
                    draft.body_format = Some(format);
                }
                if !options.tags.is_empty() {
                    draft.tags = options.tags;
                }
                if let Some(dedupe) = options.dedupe_key {
                    draft.dedupe_key = Some(dedupe);
                }
                draft.is_pinned |= options.pinned;
                draft.is_archived |= options.archived;
                self.memo_create(draft)
            }
            "get" | "show" => self.memo_get(&required_id(args, "memo")?),
            "update" | "edit" => {
                let (id, revision, patch) = parse_memo_update(args)?;
                self.memo_update(&id, revision.as_deref(), &patch)
            }
            "delete" | "rm" => self.memo_delete(&required_id(args, "memo")?),
            "restore" | "undelete" => self.memo_restore(&required_id(args, "memo")?),
            "pin" => self.memo_set_pinned(&required_id(args, "memo")?, true),
            "unpin" => self.memo_set_pinned(&required_id(args, "memo")?, false),
            "archive" => self.memo_set_archived(&required_id(args, "memo")?, true),
            "unarchive" => self.memo_set_archived(&required_id(args, "memo")?, false),
            other => Err(format!("unknown memo action: {other}")),
        }
    }

    pub(crate) fn execute_task_verb(&self, action: &str, args: &[String]) -> Result<Value, String> {
        match action {
            "" | "list" | "ls" => self.task_list(parse_task_list(args)?),
            "add" | "new" => {
                let options = parse_task_add(args)?;
                let mut draft = match options.from_clip.as_deref() {
                    Some(clip_id) => self.task_draft_from_clip(clip_id)?,
                    None => TaskDraft::default(),
                };
                if let Some(title) = options.title {
                    draft.title = title;
                }
                if let Some(notes) = options.notes {
                    draft.notes = notes;
                }
                if !options.tags.is_empty() {
                    draft.tags = options.tags;
                }
                if let Some(priority) = options.priority {
                    draft.priority = priority;
                }
                if let Some(due_at) = options.due_at {
                    draft.due_at = Some(due_at);
                }
                if let Some(remind_at) = options.remind_at {
                    draft.remind_at = Some(remind_at);
                }
                if let Some(rrule) = options.rrule {
                    draft.rrule = Some(rrule);
                }
                if let Some(tz) = options.rrule_tz {
                    draft.rrule_tz = Some(tz);
                }
                if let Some(dedupe) = options.dedupe_key {
                    draft.dedupe_key = Some(dedupe);
                }
                self.task_create(draft)
            }
            "get" | "show" => self.task_get(&required_id(args, "task")?),
            "update" | "edit" => {
                let (id, revision, patch) = parse_task_update(args)?;
                self.task_update(&id, revision.as_deref(), &patch)
            }
            "done" | "complete" => self.task_complete(&required_id(args, "task")?),
            "reopen" | "undo" => self.task_reopen(&required_id(args, "task")?),
            "snooze" => {
                let (id, when) = required_id_and_time(args, "task")?;
                self.task_snooze(&id, parse_when(&when, now_ms())?)
            }
            "delete" | "rm" => self.task_delete(&required_id(args, "task")?),
            "restore" | "undelete" => self.task_restore(&required_id(args, "task")?),
            other => Err(format!("unknown task action: {other}")),
        }
    }

    pub(crate) fn execute_remind_verb(&self, action: &str, args: &[String]) -> Result<Value, String> {
        match action {
            "" | "tick" | "pump" => {
                let mut at_ms = now_ms();
                let mut limit = REMINDER_BATCH;
                let mut i = 0;
                while i < args.len() {
                    match args[i].as_str() {
                        "--now" => at_ms = parse_when(&take_value(args, &mut i, "--now")?, now_ms())?,
                        "--limit" => {
                            let raw = take_value(args, &mut i, "--limit")?;
                            limit = raw.parse().map_err(|_| format!("invalid --limit: {raw}"))?;
                        }
                        other => return Err(format!("unknown remind option: {other}")),
                    }
                    i += 1;
                }
                let fired = self.pump_agent_reminders(at_ms, limit)?;
                Ok(verb_ok(json!({ "fired": fired })))
            }
            "next" => {
                let at_ms = now_ms();
                Ok(verb_ok(json!({
                    "delayMs": self.next_agent_reminder_delay(at_ms, REMINDER_MAX_SLEEP_MS),
                })))
            }
            "snooze" => self.execute_task_verb("snooze", args),
            "purge" => Ok(verb_ok(json!({ "purged": self.purge_expired_content(now_ms())? }))),
            other => Err(format!("unknown remind action: {other}")),
        }
    }

    pub(crate) fn execute_content_verb(&self, action: &str, args: &[String]) -> Result<Value, String> {
        match action {
            "" | "undo" => {
                let token = match args.iter().find(|arg| !arg.starts_with('-')) {
                    Some(token) => token.clone(),
                    None => {
                        let mut i = 0;
                        let mut token = String::new();
                        while i < args.len() {
                            if args[i] == "--token" {
                                token = take_value(args, &mut i, "--token")?;
                            }
                            i += 1;
                        }
                        token
                    }
                };
                if token.is_empty() {
                    return Err("content undo requires an undoToken".into());
                }
                self.content_undo(&token)
            }
            "purge" => Ok(verb_ok(json!({ "purged": self.purge_expired_content(now_ms())? }))),
            other => Err(format!("unknown content action: {other}")),
        }
    }
}

fn clear_task_snooze(db: &AppStore, id: &str, at_ms: i64) -> Result<(), String> {
    db.connection()
        .execute(
            "UPDATE task_item SET snooze_until = NULL, updated_at = ?2, revision = ?3 WHERE id = ?1",
            params![id, at_ms, Uuid::new_v4().simple().to_string()],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn clip_text(clip: &ClipRecord) -> String {
    clip.body_text
        .clone()
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            if clip.file_paths.is_empty() {
                None
            } else {
                Some(clip.file_paths.join("\n"))
            }
        })
        .or_else(|| clip.title.clone())
        .unwrap_or_default()
}

/// Read the `list` tag a task carries in `extra_json`.
fn task_list_name_of(raw: &str) -> Option<String> {
    serde_json::from_str::<Value>(raw)
        .ok()?
        .get("list")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn derived_title(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    line.chars().take(60).collect()
}

// ---- small CLI helpers ---------------------------------------------------

fn take_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn positional(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|arg| !arg.starts_with('-'))
        .cloned()
        .collect()
}

fn required_id(args: &[String], entity: &str) -> Result<String, String> {
    args.iter()
        .find(|arg| !arg.starts_with('-'))
        .cloned()
        .ok_or_else(|| format!("{entity} id is required"))
}

fn required_id_and_time(args: &[String], entity: &str) -> Result<(String, String), String> {
    let values = positional(args);
    match (values.first(), values.get(1)) {
        (Some(id), Some(when)) => Ok((id.clone(), when.clone())),
        (Some(_), None) => Err(format!("{entity} snooze requires a duration or time")),
        _ => Err(format!("{entity} id is required")),
    }
}

fn parse_tags(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_when(raw: &str, now: i64) -> Result<i64, String> {
    if let Some(duration) = parse_duration_ms(raw) {
        return Ok(now.saturating_add(duration));
    }
    let raw = raw.trim();
    if let Ok(parsed) = DateTime::parse_from_rfc3339(raw) {
        return Ok(parsed.timestamp_millis());
    }
    for format in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(raw, format) {
            return local_to_ms(naive);
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        if let Some(naive) = date.and_hms_opt(0, 0, 0) {
            return local_to_ms(naive);
        }
    }
    if let Ok(epoch) = raw.parse::<i64>() {
        return Ok(epoch);
    }
    Err(format!("invalid time: {raw}"))
}

fn local_to_ms(naive: NaiveDateTime) -> Result<i64, String> {
    Local
        .from_local_datetime(&naive)
        .single()
        .or_else(|| Local.from_local_datetime(&naive).earliest())
        .map(|value| value.timestamp_millis())
        .ok_or_else(|| format!("ambiguous local time: {naive}"))
}

/// `30s`, `15m`, `2h`, `1d` (optional leading `+`).
fn parse_duration_ms(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let text = text.strip_prefix('+').unwrap_or(text);
    let mut chars = text.chars();
    let unit = chars.next_back()?;
    let number: i64 = chars.as_str().parse().ok()?;
    let factor = match unit {
        's' | 'S' => 1_000,
        'm' | 'M' => 60_000,
        'h' | 'H' => 3_600_000,
        'd' | 'D' => 86_400_000,
        _ => return None,
    };
    Some(number.saturating_mul(factor))
}

struct MemoAddOptions {
    title: Option<String>,
    body: Option<String>,
    body_format: Option<String>,
    tags: Vec<String>,
    pinned: bool,
    archived: bool,
    from_clip: Option<String>,
    dedupe_key: Option<String>,
}

fn parse_memo_add(args: &[String]) -> Result<MemoAddOptions, String> {
    let mut options = MemoAddOptions {
        title: None,
        body: None,
        body_format: None,
        tags: Vec::new(),
        pinned: false,
        archived: false,
        from_clip: None,
        dedupe_key: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" | "-t" => options.title = Some(take_value(args, &mut i, "--title")?),
            "--body" | "-b" => options.body = Some(take_value(args, &mut i, "--body")?),
            "--format" => options.body_format = Some(take_value(args, &mut i, "--format")?),
            "--tag" => options.tags.push(take_value(args, &mut i, "--tag")?),
            "--tags" => options
                .tags
                .extend(parse_tags(&take_value(args, &mut i, "--tags")?)),
            "--pin" => options.pinned = true,
            "--archived" => options.archived = true,
            "--from-clip" | "-c" => {
                options.from_clip = Some(take_value(args, &mut i, "--from-clip")?)
            }
            "--dedupe" => options.dedupe_key = Some(take_value(args, &mut i, "--dedupe")?),
            other if !other.starts_with('-') => {
                if options.title.is_none() {
                    options.title = Some(other.to_string());
                } else if options.body.is_none() {
                    options.body = Some(other.to_string());
                } else {
                    return Err(format!("unexpected memo argument: {other}"));
                }
            }
            other => return Err(format!("unknown memo option: {other}")),
        }
        i += 1;
    }
    Ok(options)
}

fn parse_memo_list(args: &[String]) -> Result<MemoListQuery, String> {
    let mut query = MemoListQuery::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--archived" => query.include_archived = true,
            "--deleted" => query.include_deleted = true,
            "--tag" => query.tag = Some(take_value(args, &mut i, "--tag")?),
            "--limit" => {
                let raw = take_value(args, &mut i, "--limit")?;
                query.limit = raw.parse().map_err(|_| format!("invalid --limit: {raw}"))?;
            }
            "--offset" => {
                let raw = take_value(args, &mut i, "--offset")?;
                query.offset = raw.parse().map_err(|_| format!("invalid --offset: {raw}"))?;
            }
            other => return Err(format!("unknown memo list option: {other}")),
        }
        i += 1;
    }
    Ok(query)
}

fn parse_memo_update(args: &[String]) -> Result<(String, Option<String>, MemoPatch), String> {
    let id = required_id(args, "memo")?;
    let mut revision = None;
    let mut patch = MemoPatch::default();
    let mut tags: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--revision" => revision = Some(take_value(args, &mut i, "--revision")?),
            "--title" | "-t" => patch.title = Some(take_value(args, &mut i, "--title")?),
            "--body" | "-b" => patch.body = Some(take_value(args, &mut i, "--body")?),
            "--format" => patch.body_format = Some(take_value(args, &mut i, "--format")?),
            "--tag" => tags.push(take_value(args, &mut i, "--tag")?),
            "--tags" => tags.extend(parse_tags(&take_value(args, &mut i, "--tags")?)),
            "--pin" => patch.is_pinned = Some(true),
            "--unpin" => patch.is_pinned = Some(false),
            "--archived" => patch.is_archived = Some(true),
            "--unarchive" => patch.is_archived = Some(false),
            other if other.starts_with('-') => {
                return Err(format!("unknown memo update option: {other}"))
            }
            _ => {}
        }
        i += 1;
    }
    if !tags.is_empty() {
        patch.tags = Some(tags);
    }
    Ok((id, revision, patch))
}

struct TaskAddOptions {
    title: Option<String>,
    notes: Option<String>,
    tags: Vec<String>,
    priority: Option<i32>,
    due_at: Option<i64>,
    remind_at: Option<i64>,
    rrule: Option<String>,
    rrule_tz: Option<String>,
    from_clip: Option<String>,
    dedupe_key: Option<String>,
}

fn parse_task_add(args: &[String]) -> Result<TaskAddOptions, String> {
    let now = now_ms();
    let mut options = TaskAddOptions {
        title: None,
        notes: None,
        tags: Vec::new(),
        priority: None,
        due_at: None,
        remind_at: None,
        rrule: None,
        rrule_tz: None,
        from_clip: None,
        dedupe_key: None,
    };
    let mut before: Option<i64> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" | "-t" => options.title = Some(take_value(args, &mut i, "--title")?),
            "--notes" | "-n" => options.notes = Some(take_value(args, &mut i, "--notes")?),
            "--tag" => options.tags.push(take_value(args, &mut i, "--tag")?),
            "--tags" => options
                .tags
                .extend(parse_tags(&take_value(args, &mut i, "--tags")?)),
            "--priority" | "-p" => {
                let raw = take_value(args, &mut i, "--priority")?;
                options.priority = Some(raw.parse().map_err(|_| format!("invalid --priority: {raw}"))?);
            }
            "--due" => options.due_at = Some(parse_when(&take_value(args, &mut i, "--due")?, now)?),
            "--remind" => {
                options.remind_at = Some(parse_when(&take_value(args, &mut i, "--remind")?, now)?)
            }
            "--before" => {
                let raw = take_value(args, &mut i, "--before")?;
                before = Some(
                    parse_duration_ms(&raw)
                        .ok_or_else(|| format!("invalid --before duration: {raw}"))?,
                );
            }
            "--rrule" => options.rrule = Some(take_value(args, &mut i, "--rrule")?),
            "--tz" => options.rrule_tz = Some(take_value(args, &mut i, "--tz")?),
            "--from-clip" | "-c" => {
                options.from_clip = Some(take_value(args, &mut i, "--from-clip")?)
            }
            "--dedupe" => options.dedupe_key = Some(take_value(args, &mut i, "--dedupe")?),
            other if !other.starts_with('-') => {
                if options.title.is_none() {
                    options.title = Some(other.to_string());
                } else if options.notes.is_none() {
                    options.notes = Some(other.to_string());
                } else {
                    return Err(format!("unexpected task argument: {other}"));
                }
            }
            other => return Err(format!("unknown task option: {other}")),
        }
        i += 1;
    }
    if options.remind_at.is_none() {
        if let (Some(due), Some(before)) = (options.due_at, before) {
            options.remind_at = Some(due.saturating_sub(before));
        }
    }
    Ok(options)
}

fn parse_task_list(args: &[String]) -> Result<TaskListQuery, String> {
    let now = now_ms();
    let mut query = TaskListQuery::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--status" => {
                let raw = take_value(args, &mut i, "--status")?;
                query.status = match raw.to_ascii_lowercase().as_str() {
                    "open" => Some(TaskStatus::Open),
                    "done" => Some(TaskStatus::Done),
                    "cancelled" | "canceled" => Some(TaskStatus::Cancelled),
                    "all" | "any" => None,
                    other => return Err(format!("unknown task status: {other}")),
                };
            }
            "--due" => query.due_before = Some(now),
            "--due-before" => {
                query.due_before = Some(parse_when(&take_value(args, &mut i, "--due-before")?, now)?)
            }
            "--tag" => query.tag = Some(take_value(args, &mut i, "--tag")?),
            "--deleted" => query.include_deleted = true,
            "--limit" => {
                let raw = take_value(args, &mut i, "--limit")?;
                query.limit = raw.parse().map_err(|_| format!("invalid --limit: {raw}"))?;
            }
            "--offset" => {
                let raw = take_value(args, &mut i, "--offset")?;
                query.offset = raw.parse().map_err(|_| format!("invalid --offset: {raw}"))?;
            }
            other => return Err(format!("unknown task list option: {other}")),
        }
        i += 1;
    }
    Ok(query)
}

fn parse_task_update(args: &[String]) -> Result<(String, Option<String>, TaskPatch), String> {
    let id = required_id(args, "task")?;
    let now = now_ms();
    let mut revision = None;
    let mut patch = TaskPatch::default();
    let mut tags: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--revision" => revision = Some(take_value(args, &mut i, "--revision")?),
            "--title" | "-t" => patch.title = Some(take_value(args, &mut i, "--title")?),
            "--notes" | "-n" => patch.notes = Some(take_value(args, &mut i, "--notes")?),
            "--tag" => tags.push(take_value(args, &mut i, "--tag")?),
            "--tags" => tags.extend(parse_tags(&take_value(args, &mut i, "--tags")?)),
            "--priority" | "-p" => {
                let raw = take_value(args, &mut i, "--priority")?;
                patch.priority = Some(raw.parse().map_err(|_| format!("invalid --priority: {raw}"))?);
            }
            "--due" => patch.due_at = Some(parse_when(&take_value(args, &mut i, "--due")?, now)?),
            "--remind" => {
                patch.remind_at = Some(parse_when(&take_value(args, &mut i, "--remind")?, now)?)
            }
            "--status" => {
                let raw = take_value(args, &mut i, "--status")?;
                patch.status = Some(match raw.to_ascii_lowercase().as_str() {
                    "open" => TaskStatus::Open,
                    "done" => TaskStatus::Done,
                    "cancelled" | "canceled" => TaskStatus::Cancelled,
                    other => return Err(format!("unknown task status: {other}")),
                });
            }
            "--rrule" => patch.rrule = Some(take_value(args, &mut i, "--rrule")?),
            "--tz" => patch.rrule_tz = Some(take_value(args, &mut i, "--tz")?),
            other if other.starts_with('-') => {
                return Err(format!("unknown task update option: {other}"))
            }
            _ => {}
        }
        i += 1;
    }
    if !tags.is_empty() {
        patch.tags = Some(tags);
    }
    Ok((id, revision, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, HostState) {
        crate::clipboard::force_headless(true);
        let dir = tempfile::tempdir().unwrap();
        let host = HostState::open(
            AppPaths::from_data_root(dir.path().join("BetterClipTauri")),
            28965,
        )
        .unwrap();
        (dir, host)
    }

    fn event_names(host: &HostState) -> Vec<String> {
        host.drain_push_events()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    #[test]
    fn memo_verbs_cover_create_read_update_delete_and_undo() {
        let (_dir, host) = fixture();
        let created = host
            .execute_verb(r#"memo add "会议纪要" --body "周五评审" --tag work"#)
            .unwrap();
        assert_eq!(created["created"], true);
        let id = created["memo"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["memo"]["tags"][0], "work");
        assert_eq!(event_names(&host), vec!["memoChanged".to_string()]);

        let listed = host.execute_verb("memo list --tag work").unwrap();
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);

        let updated = host
            .execute_verb(&format!("memo update {id} --body 已补充"))
            .unwrap();
        assert_eq!(updated["memo"]["body"], "已补充");

        let pinned = host.execute_verb(&format!("memo pin {id}")).unwrap();
        assert_eq!(pinned["memo"]["isPinned"], true);

        let deleted = host.execute_verb(&format!("memo delete {id}")).unwrap();
        let token = deleted["undoToken"].as_str().unwrap().to_string();

        let undone = host
            .execute_verb(&format!("content undo {token}"))
            .unwrap();
        assert_eq!(undone["undone"], true);
        let got = host.execute_verb(&format!("memo get {id}")).unwrap();
        assert!(got["memo"]["deletedAt"].is_null());
    }

    #[test]
    fn memo_duplicate_from_clip_returns_existing_record() {
        let (_dir, host) = fixture();
        let clip = ClipRecord::new_text("剪贴板里的段落", "fixture");
        host.store().lock().insert_clip(&clip, true).unwrap();

        let first = host
            .execute_verb(&format!("memo add --from-clip {}", clip.id))
            .unwrap();
        assert_eq!(first["created"], true);
        assert_eq!(first["memo"]["sourceClipId"], clip.id);
        let second = host
            .execute_verb(&format!("memo add --from-clip {}", clip.id))
            .unwrap();
        assert_eq!(second["created"], false);
        assert_eq!(second["memo"]["id"], first["memo"]["id"]);
    }

    #[test]
    fn task_lifecycle_fires_each_reminder_once() {
        let (_dir, host) = fixture();
        let now = Utc::now().timestamp_millis();
        let created = host
            .execute_verb(&format!(
                "task add \"提交周报\" --remind {}",
                now - 1_000
            ))
            .unwrap();
        let id = created["task"]["id"].as_str().unwrap().to_string();

        let fired = host.execute_verb("remind tick").unwrap();
        assert_eq!(fired["fired"].as_array().unwrap().len(), 1);
        assert!(event_names(&host).contains(&"reminderDue".to_string()));
        let again = host.execute_verb("remind tick").unwrap();
        assert!(again["fired"].as_array().unwrap().is_empty());

        host.execute_verb(&format!("task snooze {id} 1m")).unwrap();
        let future = Utc::now().timestamp_millis() + 61_000;
        let pending = host.pump_agent_reminders(future, 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(host.pump_agent_reminders(future, 10).unwrap().is_empty());

        let done = host.execute_verb(&format!("task done {id}")).unwrap();
        assert_eq!(done["task"]["status"], "done");
        assert!(host.pump_agent_reminders(future + 1, 10).unwrap().is_empty());
    }

    #[test]
    fn task_update_and_list_filters_by_status_and_due() {
        let (_dir, host) = fixture();
        let now = Utc::now().timestamp_millis();
        let created = host
            .execute_verb(&format!(
                "task add \"交报销\" --due {} --before 10m --tag finance",
                now + 3_600_000
            ))
            .unwrap();
        let id = created["task"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["task"]["status"], "open");
        let remind = created["task"]["remindAt"].as_i64().unwrap();
        assert_eq!(remind, now + 3_000_000);

        let open = host.execute_verb("task list --status open --tag finance").unwrap();
        assert_eq!(open["items"].as_array().unwrap().len(), 1);

        host.execute_verb(&format!("task update {id} --priority 5")).unwrap();
        let got = host.execute_verb(&format!("task get {id}")).unwrap();
        assert_eq!(got["task"]["priority"], 5);

        let deleted = host.execute_verb(&format!("task delete {id}")).unwrap();
        let token = deleted["undoToken"].as_str().unwrap().to_string();
        assert!(host.execute_verb("task list --status open").unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty());
        host.execute_verb(&format!("content undo {token}")).unwrap();
        assert_eq!(
            host.execute_verb("task list --status open").unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn due_count_tracks_due_reminders_and_ignores_future_or_done() {
        let (_dir, host) = fixture();
        let now = Utc::now().timestamp_millis();
        host.execute_verb(&format!("task add \"已到期\" --due {}", now - 1_000))
            .unwrap();
        host.execute_verb(&format!("task add \"提醒到点\" --remind {}", now - 1_000))
            .unwrap();
        host.execute_verb(&format!("task add \"以后\" --due {}", now + 3_600_000))
            .unwrap();
        let done = host
            .execute_verb(&format!("task add \"做完了\" --due {}", now - 1_000))
            .unwrap();
        let done_id = done["task"]["id"].as_str().unwrap().to_string();
        host.execute_verb(&format!("task done {done_id}")).unwrap();

        assert_eq!(host.task_due_count(now).unwrap(), 2);
        assert_eq!(host.task_due_count(now - 60_000).unwrap(), 0);
    }

    #[test]
    fn undo_token_expires_and_purge_removes_the_row() {
        let (_dir, host) = fixture();
        let created = host.execute_verb("memo add 短期备忘录").unwrap();
        let id = created["memo"]["id"].as_str().unwrap().to_string();
        let deleted = host.execute_verb(&format!("memo delete {id}")).unwrap();
        let token = deleted["undoToken"].as_str().unwrap().to_string();
        let deleted_at: i64 = token.rsplit(':').next().unwrap().parse().unwrap();

        let error = host
            .undo_content_token(&token, deleted_at + UNDO_WINDOW_MS + 1)
            .unwrap_err();
        assert!(error.contains("UNDO_EXPIRED"), "{error}");

        let purged = host
            .purge_expired_content(deleted_at + UNDO_WINDOW_MS + 1)
            .unwrap();
        assert_eq!(purged, 1);
        assert!(host
            .store()
            .lock()
            .get_memo(&id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn next_reminder_delay_is_capped_and_snooze_wins() {
        let (_dir, host) = fixture();
        let now = Utc::now().timestamp_millis();
        assert_eq!(host.next_agent_reminder_delay(now, 30_000), None);
        let created = host
            .execute_verb(&format!("task add 很快 --remind {}", now + 90_000))
            .unwrap();
        assert_eq!(
            host.next_agent_reminder_delay(now, 30_000),
            Some(30_000)
        );
        let id = created["task"]["id"].as_str().unwrap();
        host.execute_verb(&format!("task snooze {id} 1m")).unwrap();
        let delay = host.next_agent_reminder_delay(now, 120_000).unwrap();
        assert!(delay <= 120_000 && delay > 0, "{delay}");
    }

    #[test]
    fn idempotent_purge_does_not_touch_live_rows() {
        let (_dir, host) = fixture();
        host.execute_verb("memo add 保留").unwrap();
        assert_eq!(host.purge_expired_content(now_ms()).unwrap(), 0);
        assert_eq!(
            host.execute_verb("memo list").unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
