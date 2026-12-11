//! Storage-layer tests for the M1 memo/task tables and trigram FTS mirror.

use super::*;
use crate::memo::{MemoDraft, MemoListQuery, MemoPatch};
use crate::storage_core;
use crate::store::{AppStore, StoreError};
use crate::task::{TaskDraft, TaskListQuery, TaskStatus};
use rusqlite::params;
use tempfile::tempdir;

fn store() -> (tempfile::TempDir, AppStore) {
    let dir = tempdir().unwrap();
    let store = AppStore::open(&dir.path().join("userdata.db")).unwrap();
    (dir, store)
}

fn schema_count(store: &AppStore, name: &str) -> i64 {
    store
        .connection()
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn schema_install_is_idempotent() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("userdata.db");
    drop(AppStore::open(&path).unwrap());
    let store = AppStore::open(&path).unwrap();
    for table in [
        "memo_item",
        "task_item",
        "task_occurrence",
        "content_doc",
        "content_fts",
    ] {
        assert_eq!(schema_count(&store, table), 1, "{table}");
    }
    for trigger in [
        "memo_fts_ai",
        "memo_fts_au",
        "memo_fts_ad",
        "task_fts_ai",
        "task_fts_au",
        "task_fts_ad",
    ] {
        assert_eq!(schema_count(&store, trigger), 1, "{trigger}");
    }
}

#[test]
fn existing_core_store_gains_content_schema() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("userdata.db");
    drop(AppStore::open(&path).unwrap());

    // Simulate a database created before memos and tasks existed: the core
    // schema is present, the content objects are not.
    let legacy = rusqlite::Connection::open(&path).unwrap();
    legacy
        .execute_batch(
            "DROP TABLE IF EXISTS content_fts;
             DROP TABLE IF EXISTS content_doc;
             DROP TABLE IF EXISTS task_occurrence;
             DROP TABLE IF EXISTS task_item;
             DROP TABLE IF EXISTS memo_item;",
        )
        .unwrap();
    for trigger in [
        "memo_fts_ai",
        "memo_fts_au",
        "memo_fts_ad",
        "task_fts_ai",
        "task_fts_au",
        "task_fts_ad",
    ] {
        legacy
            .execute_batch(&format!("DROP TRIGGER IF EXISTS {trigger};"))
            .unwrap();
    }
    drop(legacy);

    let store = AppStore::open(&path).unwrap();
    for table in [
        "memo_item",
        "task_item",
        "task_occurrence",
        "content_doc",
        "content_fts",
    ] {
        assert_eq!(schema_count(&store, table), 1, "{table}");
    }
    for trigger in [
        "memo_fts_ai",
        "memo_fts_au",
        "memo_fts_ad",
        "task_fts_ai",
        "task_fts_au",
        "task_fts_ad",
    ] {
        assert_eq!(schema_count(&store, trigger), 1, "{trigger}");
    }
}

#[test]
fn document_store_gains_content_schema_and_memo_search() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("userdata.db");
    {
        let legacy = rusqlite::Connection::open(&path).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE clip_item (
                     Id NVARCHAR(255) PRIMARY KEY NOT NULL,
                     Data TEXT, ObjectType NVARCHAR(100),
                     CreatedTime DATETIME NOT NULL, UpdateTime DATETIME NOT NULL);
                 CREATE TABLE favor_item (
                     Id NVARCHAR(255) PRIMARY KEY NOT NULL,
                     Data TEXT, ObjectType NVARCHAR(100),
                     CreatedTime DATETIME NOT NULL, UpdateTime DATETIME NOT NULL);",
            )
            .unwrap();
    }

    let store = AppStore::open(&path).unwrap();
    assert!(store.is_document_store());
    for table in [
        "memo_item",
        "task_item",
        "task_occurrence",
        "content_doc",
        "content_fts",
    ] {
        assert_eq!(schema_count(&store, table), 1, "{table}");
    }
    for trigger in [
        "memo_fts_ai",
        "memo_fts_au",
        "memo_fts_ad",
        "task_fts_ai",
        "task_fts_au",
        "task_fts_ad",
    ] {
        assert_eq!(schema_count(&store, trigger), 1, "{trigger}");
    }

    let memo = store
        .create_memo(&MemoDraft {
            title: "文档库备忘录".into(),
            body: "升级后仍然可写".into(),
            ..Default::default()
        })
        .unwrap();
    let hits = store.search_content("文档库", 20).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entity_id, memo.record.id);
}

#[test]
fn storage_contract_is_unchanged() {
    let before = storage_core::schema_checksum();
    let (_dir, store) = store();
    assert_eq!(before, storage_core::schema_checksum());

    for table in [
        "memo_item",
        "task_item",
        "task_occurrence",
        "content_doc",
        "content_fts",
    ] {
        assert!(!storage_core::AUX_TABLES.contains(&table), "{table}");
    }

    let clip_triggers: i64 = store
        .connection()
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'clip_item'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(clip_triggers, 0);
}

#[test]
fn two_char_chinese_is_searchable_via_like_fallback() {
    let (_dir, store) = store();
    let memo = store
        .create_memo(&MemoDraft {
            title: "会议纪要".into(),
            body: "今天讨论了预算".into(),
            ..Default::default()
        })
        .unwrap();
    assert!(memo.created);

    let hits = store.search_content("会议", 20).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entity_type, "memo");
    assert_eq!(hits[0].entity_id, memo.record.id);
}

#[test]
fn three_char_chinese_and_phrase_search_use_fts() {
    let (_dir, store) = store();
    let task = store
        .create_task(&TaskDraft {
            title: "报销单审批".into(),
            ..Default::default()
        })
        .unwrap();

    let hits = store.search_content("报销单", 20).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entity_type, "task");
    assert_eq!(hits[0].entity_id, task.record.id);

    let phrase = store.search_content("报销单审批", 20).unwrap();
    assert_eq!(phrase.len(), 1);
}

#[test]
fn tags_are_indexed() {
    let (_dir, store) = store();
    store
        .create_memo(&MemoDraft {
            title: "note".into(),
            tags: vec!["invoice-2026".into()],
            ..Default::default()
        })
        .unwrap();
    let hits = store.search_content("invoice", 20).unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn special_characters_never_raise_sql_errors() {
    let (_dir, store) = store();
    store
        .create_memo(&MemoDraft {
            title: "C++ a-b 100%".into(),
            body: "a\"b and -报销".into(),
            ..Default::default()
        })
        .unwrap();

    for query in ["a-b", "a\"b", "C++", "-报销", "\"未闭合", "100%", "a_b", "✕✕"] {
        let result = store.search_content(query, 10);
        assert!(result.is_ok(), "query {query:?} raised {:?}", result.err());
    }
    let cxx = store.search_content("C++", 10).unwrap();
    assert_eq!(cxx.len(), 1);
}

#[test]
fn fts_mirror_tracks_update_and_hard_delete() {
    let (_dir, store) = store();
    let memo = store
        .create_memo(&MemoDraft {
            title: "alpha".into(),
            body: "firstbodytokens".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(store.search_content("firstbodytokens", 10).unwrap().len(), 1);

    let updated = store
        .update_memo(
            &memo.record.id,
            &memo.record.revision,
            &MemoPatch {
                body: Some("secondbodytokens".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(updated.body, "secondbodytokens");
    assert_eq!(store.search_content("firstbodytokens", 10).unwrap().len(), 0);
    assert_eq!(store.search_content("secondbodytokens", 10).unwrap().len(), 1);

    let docs: i64 = store
        .connection()
        .query_row(
            "SELECT count(*) FROM content_doc WHERE entity_type = 'memo'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(docs, 1, "rowid mapping must stay one-to-one across updates");

    assert!(store.purge_memo(&updated.id).unwrap());
    let docs: i64 = store
        .connection()
        .query_row(
            "SELECT count(*) FROM content_doc WHERE entity_type = 'memo'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let fts: i64 = store
        .connection()
        .query_row("SELECT count(*) FROM content_fts", [], |row| row.get(0))
        .unwrap();
    assert_eq!(docs, 0);
    assert_eq!(fts, 0);
}

#[test]
fn soft_delete_hides_from_search_until_restored() {
    let (_dir, store) = store();
    let memo = store
        .create_memo(&MemoDraft {
            title: "会议记录".into(),
            ..Default::default()
        })
        .unwrap();

    assert!(store.soft_delete_memo(&memo.record.id).unwrap());
    assert_eq!(store.search_content("会议", 10).unwrap().len(), 0);
    assert!(store
        .get_memo(&memo.record.id)
        .unwrap()
        .unwrap()
        .deleted_at
        .is_some());

    store.restore_memo(&memo.record.id).unwrap();
    assert_eq!(store.search_content("会议", 10).unwrap().len(), 1);
    assert!(store
        .get_memo(&memo.record.id)
        .unwrap()
        .unwrap()
        .deleted_at
        .is_none());
}

#[test]
fn memo_dedupe_returns_existing_record() {
    let (_dir, store) = store();
    let first = store
        .create_memo(&MemoDraft {
            title: "first".into(),
            dedupe_key: Some("clip:abc".into()),
            ..Default::default()
        })
        .unwrap();
    let second = store
        .create_memo(&MemoDraft {
            title: "second".into(),
            dedupe_key: Some("clip:abc".into()),
            ..Default::default()
        })
        .unwrap();

    assert!(first.created);
    assert!(!second.created);
    assert_eq!(first.record.id, second.record.id);
    assert_eq!(second.record.title, "first");
}

#[test]
fn stale_revision_is_rejected() {
    let (_dir, store) = store();
    let memo = store
        .create_memo(&MemoDraft {
            title: "x".into(),
            ..Default::default()
        })
        .unwrap();
    let error = store
        .update_memo(&memo.record.id, "stale", &MemoPatch::default())
        .unwrap_err();
    assert!(matches!(error, StoreError::Core(ref text) if text.contains("WRITE_CONFLICT")));
}

#[test]
fn memo_listing_filters_archived_and_tags() {
    let (_dir, store) = store();
    let active = store
        .create_memo(&MemoDraft {
            title: "active".into(),
            tags: vec!["work".into()],
            ..Default::default()
        })
        .unwrap();
    store
        .create_memo(&MemoDraft {
            title: "archived".into(),
            tags: vec!["home".into()],
            is_archived: true,
            ..Default::default()
        })
        .unwrap();

    let visible = store.list_memos(&MemoListQuery::default()).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, active.record.id);

    let all = store
        .list_memos(&MemoListQuery {
            include_archived: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(all.len(), 2);

    let tagged = store
        .list_memos(&MemoListQuery {
            tag: Some("work".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0].id, active.record.id);
}

#[test]
fn task_status_machine_and_due_feed() {
    let (_dir, store) = store();
    let task = store
        .create_task(&TaskDraft {
            title: "call".into(),
            due_at: Some(5_000),
            remind_at: Some(4_000),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(task.record.status, TaskStatus::Open);
    assert_eq!(task.record.dtstart, Some(5_000));

    assert_eq!(store.list_due_tasks(4_500, 50).unwrap().len(), 1);

    store.snooze_task(&task.record.id, 9_000).unwrap();
    assert!(store.list_due_tasks(4_500, 50).unwrap().is_empty());

    let done = store.complete_task(&task.record.id).unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    assert!(done.completed_at.is_some());

    let reopened = store.reopen_task(&task.record.id).unwrap();
    assert_eq!(reopened.status, TaskStatus::Open);
    assert!(reopened.completed_at.is_none());
}

#[test]
fn task_listing_filters_status_and_tag() {
    let (_dir, store) = store();
    let open = store
        .create_task(&TaskDraft {
            title: "open".into(),
            tags: vec!["work".into()],
            ..Default::default()
        })
        .unwrap();
    let done = store
        .create_task(&TaskDraft {
            title: "done".into(),
            ..Default::default()
        })
        .unwrap();
    store.complete_task(&done.record.id).unwrap();

    let open_only = store
        .list_tasks(&TaskListQuery {
            status: Some(TaskStatus::Open),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(open_only.len(), 1);
    assert_eq!(open_only[0].id, open.record.id);

    let tagged = store
        .list_tasks(&TaskListQuery {
            tag: Some("work".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(tagged.len(), 1);
}

#[test]
fn task_occurrence_claim_is_exactly_once_and_purged_with_task() {
    let (_dir, store) = store();
    let task = store
        .create_task(&TaskDraft {
            title: "repeat".into(),
            remind_at: Some(1_000),
            ..Default::default()
        })
        .unwrap();

    assert!(store.claim_task_occurrence(&task.record.id, 1_000).unwrap());
    assert!(!store.claim_task_occurrence(&task.record.id, 1_000).unwrap());

    store
        .mark_task_occurrence_fired(&task.record.id, 1_000, 2_000)
        .unwrap();
    let occurrences = store.list_task_occurrences(&task.record.id).unwrap();
    assert_eq!(occurrences.len(), 1);
    assert_eq!(occurrences[0].fired_at, Some(2_000));

    assert!(store.purge_task(&task.record.id).unwrap());
    assert!(store.list_task_occurrences(&task.record.id).unwrap().is_empty());
}
