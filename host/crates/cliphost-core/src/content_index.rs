//! Unified content storage for memos and tasks plus the shared FTS5 index.
//!
//! The clipboard/favorite tables are intentionally untouched: they keep using
//! the incremental scan in `native_ceabox_search`. Only `memo_item` and
//! `task_item` are mirrored into `content_fts` (tokenizer `trigram`) through
//! `content_doc` rowid mapping, so a `MATCH` never has to scan an UNINDEXED
//! entity id column.
//!
//! These objects are created by `store.rs::migrate()` for native userdatabases
//! only. They must never be registered in `storage_core::AUX_TABLES` (that list
//! requires exactly three guard triggers per table) and the FTS5 shadow tables
//! must never be whitelisted.

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::store::StoreError;
use crate::store_connection::StoreConnection;

/// Idempotent DDL for memo/task storage, the occurrence ledger and the shared
/// trigram FTS index. Triggers keep `content_doc` and `content_fts` consistent
/// for inserts, updates and hard deletes.
pub(crate) const CONTENT_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS memo_item (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    body_format TEXT NOT NULL DEFAULT 'markdown',
    tags TEXT NOT NULL DEFAULT '[]',
    is_pinned INTEGER NOT NULL DEFAULT 0,
    is_archived INTEGER NOT NULL DEFAULT 0,
    source_clip_id TEXT,
    dedupe_key TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER,
    revision TEXT NOT NULL,
    extra_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_memo_order ON memo_item(is_pinned DESC, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_memo_dedupe ON memo_item(dedupe_key, deleted_at);

CREATE TABLE IF NOT EXISTS task_item (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    notes TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'open',
    priority INTEGER NOT NULL DEFAULT 0,
    tags TEXT NOT NULL DEFAULT '[]',
    due_at INTEGER,
    dtstart INTEGER,
    remind_at INTEGER,
    remind_offset_ms INTEGER,
    rrule TEXT,
    rrule_tz TEXT,
    snooze_until INTEGER,
    completed_at INTEGER,
    source_clip_id TEXT,
    dedupe_key TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER,
    revision TEXT NOT NULL,
    extra_json TEXT
);
CREATE INDEX IF NOT EXISTS idx_task_status_due ON task_item(status, due_at);
CREATE INDEX IF NOT EXISTS idx_task_remind ON task_item(status, remind_at);
CREATE INDEX IF NOT EXISTS idx_task_dedupe ON task_item(dedupe_key, status, deleted_at);

CREATE TABLE IF NOT EXISTS task_occurrence (
    task_id TEXT NOT NULL,
    fire_at INTEGER NOT NULL,
    fired_at INTEGER,
    PRIMARY KEY (task_id, fire_at)
);

CREATE TABLE IF NOT EXISTS content_doc (
    doc_id INTEGER PRIMARY KEY,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    UNIQUE (entity_type, entity_id)
);

CREATE VIRTUAL TABLE IF NOT EXISTS content_fts USING fts5(
    title, body, tags, tokenize = 'trigram'
);

CREATE TRIGGER IF NOT EXISTS memo_fts_ai AFTER INSERT ON memo_item BEGIN
    INSERT INTO content_doc(entity_type, entity_id) VALUES ('memo', NEW.id);
    INSERT INTO content_fts(rowid, title, body, tags)
        SELECT doc_id, NEW.title, NEW.body, NEW.tags FROM content_doc
        WHERE entity_type = 'memo' AND entity_id = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS memo_fts_au AFTER UPDATE ON memo_item BEGIN
    DELETE FROM content_fts WHERE rowid IN (
        SELECT doc_id FROM content_doc WHERE entity_type = 'memo' AND entity_id = NEW.id
    );
    INSERT INTO content_fts(rowid, title, body, tags)
        SELECT doc_id, NEW.title, NEW.body, NEW.tags FROM content_doc
        WHERE entity_type = 'memo' AND entity_id = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS memo_fts_ad AFTER DELETE ON memo_item BEGIN
    DELETE FROM content_fts WHERE rowid IN (
        SELECT doc_id FROM content_doc WHERE entity_type = 'memo' AND entity_id = OLD.id
    );
    DELETE FROM content_doc WHERE entity_type = 'memo' AND entity_id = OLD.id;
END;

CREATE TRIGGER IF NOT EXISTS task_fts_ai AFTER INSERT ON task_item BEGIN
    INSERT INTO content_doc(entity_type, entity_id) VALUES ('task', NEW.id);
    INSERT INTO content_fts(rowid, title, body, tags)
        SELECT doc_id, NEW.title, NEW.notes, NEW.tags FROM content_doc
        WHERE entity_type = 'task' AND entity_id = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS task_fts_au AFTER UPDATE ON task_item BEGIN
    DELETE FROM content_fts WHERE rowid IN (
        SELECT doc_id FROM content_doc WHERE entity_type = 'task' AND entity_id = NEW.id
    );
    INSERT INTO content_fts(rowid, title, body, tags)
        SELECT doc_id, NEW.title, NEW.notes, NEW.tags FROM content_doc
        WHERE entity_type = 'task' AND entity_id = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS task_fts_ad AFTER DELETE ON task_item BEGIN
    DELETE FROM content_fts WHERE rowid IN (
        SELECT doc_id FROM content_doc WHERE entity_type = 'task' AND entity_id = OLD.id
    );
    DELETE FROM content_doc WHERE entity_type = 'task' AND entity_id = OLD.id;
    DELETE FROM task_occurrence WHERE task_id = OLD.id;
END;
"#;

/// A single unified-search result row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentHit {
    /// `"memo"` or `"task"`.
    pub entity_type: String,
    pub entity_id: String,
    pub title: String,
}

pub(crate) fn install(conn: &StoreConnection) -> Result<(), StoreError> {
    conn.execute_schema_batch(CONTENT_SCHEMA)?;
    Ok(())
}

/// Populate `content_doc` / `content_fts` for rows that predate the triggers.
/// Bounded batches keep a large legacy database from blocking startup.
pub(crate) fn backfill(conn: &StoreConnection) -> Result<usize, StoreError> {
    const BATCH: i64 = 500;
    let mut total = 0usize;
    for _ in 0..64 {
        let mut changed = 0usize;
        for (entity_type, table, body_column) in
            [("memo", "memo_item", "body"), ("task", "task_item", "notes")]
        {
            let docs_sql = format!(
                "INSERT INTO content_doc(entity_type, entity_id) \
                 SELECT '{entity_type}', s.id FROM {table} s \
                 WHERE NOT EXISTS (SELECT 1 FROM content_doc d \
                     WHERE d.entity_type = '{entity_type}' AND d.entity_id = s.id) \
                 LIMIT {BATCH}"
            );
            changed += conn.execute(&docs_sql, [])?;
            let fts_sql = format!(
                "INSERT INTO content_fts(rowid, title, body, tags) \
                 SELECT d.doc_id, s.title, s.{body_column}, s.tags \
                 FROM content_doc d JOIN {table} s ON s.id = d.entity_id \
                 WHERE d.entity_type = '{entity_type}' \
                   AND NOT EXISTS (SELECT 1 FROM content_fts f WHERE f.rowid = d.doc_id) \
                 LIMIT {BATCH}"
            );
            changed += conn.execute(&fts_sql, [])?;
        }
        total += changed;
        if changed == 0 {
            break;
        }
    }
    Ok(total)
}

/// Search memos and tasks. Tokens of three or more characters go through the
/// trigram FTS index (each token quoted as a phrase so `"-*` cannot raise a
/// syntax error); shorter tokens use a bounded `LIKE ... ESCAPE '\'` fallback
/// because trigram cannot match fewer than three characters. Soft-deleted rows
/// are always excluded.
pub(crate) fn search_on(
    conn: &StoreConnection,
    query: &str,
    limit: usize,
) -> Result<Vec<ContentHit>, StoreError> {
    use std::collections::HashSet;

    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }

    let mut hits: Vec<ContentHit> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut long_tokens: Vec<&str> = Vec::new();
    let mut short_tokens: Vec<&str> = Vec::new();
    for token in trimmed.split_whitespace() {
        if token.chars().count() >= 3 {
            long_tokens.push(token);
        } else {
            short_tokens.push(token);
        }
    }

    if !long_tokens.is_empty() {
        let expression = long_tokens
            .iter()
            .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut statement = conn.prepare(
            r#"SELECT d.entity_type, d.entity_id, COALESCE(m.title, t.title, '')
               FROM content_fts
               JOIN content_doc d ON d.doc_id = content_fts.rowid
               LEFT JOIN memo_item m ON d.entity_type = 'memo' AND m.id = d.entity_id
               LEFT JOIN task_item t ON d.entity_type = 'task' AND t.id = d.entity_id
               WHERE content_fts MATCH ?1
                 AND ((d.entity_type = 'memo' AND m.deleted_at IS NULL)
                   OR (d.entity_type = 'task' AND t.deleted_at IS NULL))
               ORDER BY bm25(content_fts)
               LIMIT ?2"#,
        )?;
        let rows = statement.query_map(params![expression, limit as i64], |row| {
            Ok(ContentHit {
                entity_type: row.get(0)?,
                entity_id: row.get(1)?,
                title: row.get(2)?,
            })
        })?;
        for row in rows {
            let hit = row?;
            if seen.insert((hit.entity_type.clone(), hit.entity_id.clone())) {
                hits.push(hit);
            }
        }
    }

    for token in short_tokens {
        if hits.len() >= limit {
            break;
        }
        let pattern = format!("%{}%", escape_like(token));
        let mut statement = conn.prepare(
            r#"SELECT 'memo', m.id, m.title FROM memo_item m
                 WHERE m.deleted_at IS NULL
                   AND (m.title LIKE ?1 ESCAPE '\' OR m.body LIKE ?1 ESCAPE '\' OR m.tags LIKE ?1 ESCAPE '\')
               UNION ALL
               SELECT 'task', t.id, t.title FROM task_item t
                 WHERE t.deleted_at IS NULL
                   AND (t.title LIKE ?1 ESCAPE '\' OR t.notes LIKE ?1 ESCAPE '\' OR t.tags LIKE ?1 ESCAPE '\')
               LIMIT ?2"#,
        )?;
        let rows = statement.query_map(params![pattern, limit as i64], |row| {
            Ok(ContentHit {
                entity_type: row.get(0)?,
                entity_id: row.get(1)?,
                title: row.get(2)?,
            })
        })?;
        for row in rows {
            let hit = row?;
            if seen.insert((hit.entity_type.clone(), hit.entity_id.clone())) {
                hits.push(hit);
            }
        }
    }

    hits.truncate(limit);
    Ok(hits)
}

fn escape_like(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

impl crate::store::AppStore {
    /// Unified search over memos and tasks (see [`search_on`]).
    pub fn search_content(&self, query: &str, limit: usize) -> Result<Vec<ContentHit>, StoreError> {
        search_on(self.connection(), query, limit)
    }

    /// Backfill the index for rows written before the triggers existed.
    pub fn backfill_content_index(&self) -> Result<usize, StoreError> {
        backfill(self.connection())
    }
}

#[cfg(test)]
#[path = "content_store_tests.rs"]
mod content_store_tests;
