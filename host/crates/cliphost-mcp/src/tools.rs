//! Tool catalog and MCP name → bridge method mapping.
//!
//! Schemas stay JSON-only: the server never re-implements business rules, it
//! only forwards to `/api/agent/rpc` where switches, confirmations and undo
//! tokens are enforced.

use rmcp::model::{JsonObject, Tool};
use serde_json::{Value, json};

#[cfg(test)]
pub const TOOL_NAMES: &[&str] = &[
    "host_status",
    "search_all",
    "list_memos",
    "get_memo",
    "create_memo",
    "update_memo",
    "delete_memo",
    "list_tasks",
    "get_task",
    "get_due_tasks",
    "create_task",
    "update_task",
    "snooze_task",
    "complete_task",
    "reopen_task",
    "delete_task",
    "add_from_clipboard",
    "clipboard_search",
    "clipboard_get",
    "clipboard_add",
    "list_task_lists",
    "create_task_list",
    "delete_task_list",
    "content_undo",
];

pub fn tool_catalog() -> Vec<Tool> {
    vec![
        tool(
            "host_status",
            "Check whether the Trove host is running and which agent capabilities are enabled. Call this first when a tool reports HOST_NOT_RUNNING.",
            json!({}),
            &[],
        ),
        tool(
            "search_all",
            "Unified search across memos, tasks and (when allowed) clipboard history and favorites. Clipboard sources are silently cropped to memos/tasks when clipboard reading is disabled.",
            json!({
                "query": { "type": "string", "description": "Search text; empty lists recent items." },
                "source": { "type": "string", "enum": ["all", "memo", "task", "clipboard", "favorite", "action"], "description": "Optional source filter." },
                "skip": { "type": "integer", "minimum": 0 },
                "take": { "type": "integer", "minimum": 1, "maximum": 200 }
            }),
            &[],
        ),
        tool(
            "list_memos",
            "List memos, newest first. Archived and deleted rows are hidden unless requested.",
            json!({
                "includeArchived": { "type": "boolean" },
                "includeDeleted": { "type": "boolean" },
                "tag": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
                "offset": { "type": "integer", "minimum": 0 }
            }),
            &[],
        ),
        tool(
            "get_memo",
            "Read one memo by id, including its current revision.",
            json!({ "id": { "type": "string" } }),
            &["id"],
        ),
        tool(
            "create_memo",
            "Create a memo. Requires the agent write switch. Use sourceClipId when the memo came from a clipboard row.",
            json!({
                "title": { "type": "string" },
                "body": { "type": "string" },
                "bodyFormat": { "type": "string", "enum": ["plain", "markdown"] },
                "tags": { "type": "array", "items": { "type": "string" } },
                "isPinned": { "type": "boolean" },
                "isArchived": { "type": "boolean" },
                "sourceClipId": { "type": "string" },
                "dedupeKey": { "type": "string" }
            }),
            &["title"],
        ),
        tool(
            "update_memo",
            "Update a memo. revision is required (from get/list) to detect concurrent edits.",
            json!({
                "id": { "type": "string" },
                "revision": { "type": "string" },
                "title": { "type": "string" },
                "body": { "type": "string" },
                "bodyFormat": { "type": "string", "enum": ["plain", "markdown"] },
                "tags": { "type": "array", "items": { "type": "string" } },
                "isPinned": { "type": "boolean" },
                "isArchived": { "type": "boolean" }
            }),
            &["id", "revision"],
        ),
        tool(
            "delete_memo",
            "Delete a memo. Pass confirm=true; the response carries an undo token.",
            json!({
                "id": { "type": "string" },
                "confirm": { "type": "boolean", "description": "Must be true." }
            }),
            &["id", "confirm"],
        ),
        tool(
            "list_tasks",
            "List tasks. dueBefore is epoch milliseconds.",
            json!({
                "status": { "type": "string", "enum": ["open", "done", "all"] },
                "dueBefore": { "type": "integer" },
                "includeDeleted": { "type": "boolean" },
                "tag": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
                "offset": { "type": "integer", "minimum": 0 }
            }),
            &[],
        ),
        tool(
            "get_task",
            "Read one task by id, including its revision.",
            json!({ "id": { "type": "string" } }),
            &["id"],
        ),
        tool(
            "get_due_tasks",
            "Open tasks whose due or reminder time has passed (defaults to now).",
            json!({
                "at": { "type": "integer", "description": "Epoch milliseconds; defaults to now." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500 }
            }),
            &[],
        ),
        tool(
            "create_task",
            "Create a task. Times are epoch milliseconds; rrule is an RFC 5545 string. Pass list to file it into a task list (created automatically when missing).",
            json!({
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "list": { "type": "string", "description": "Task list name, e.g. 工作任务." },
                "dueAt": { "type": "integer" },
                "remindAt": { "type": "integer" },
                "rrule": { "type": "string" },
                "rruleTz": { "type": "string" },
                "priority": { "type": "integer" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "dedupeKey": { "type": "string" }
            }),
            &["title"],
        ),
        tool(
            "update_task",
            "Update a task. revision is required to detect concurrent edits.",
            json!({
                "id": { "type": "string" },
                "revision": { "type": "string" },
                "title": { "type": "string" },
                "notes": { "type": "string" },
                "dueAt": { "type": "integer" },
                "remindAt": { "type": "integer" },
                "rrule": { "type": "string" },
                "rruleTz": { "type": "string" },
                "priority": { "type": "integer" },
                "tags": { "type": "array", "items": { "type": "string" } }
            }),
            &["id", "revision"],
        ),
        tool(
            "snooze_task",
            "Snooze a task until the given epoch millisecond timestamp.",
            json!({
                "id": { "type": "string" },
                "until": { "type": "integer" }
            }),
            &["id", "until"],
        ),
        tool(
            "complete_task",
            "Mark an open task as done. Recurring tasks roll to their next occurrence.",
            json!({ "id": { "type": "string" } }),
            &["id"],
        ),
        tool(
            "reopen_task",
            "Reopen a completed task.",
            json!({ "id": { "type": "string" } }),
            &["id"],
        ),
        tool(
            "delete_task",
            "Delete a task. Pass confirm=true; the response carries an undo token.",
            json!({
                "id": { "type": "string" },
                "confirm": { "type": "boolean", "description": "Must be true." }
            }),
            &["id", "confirm"],
        ),
        tool(
            "add_from_clipboard",
            "Turn a clipboard row into a memo or task. Requires clipboard read, write and clipboard transfer switches.",
            json!({
                "clipId": { "type": "string" },
                "target": { "type": "string", "enum": ["memo", "task"] }
            }),
            &["clipId", "target"],
        ),
        tool(
            "clipboard_search",
            "Search clipboard history. Requires the clipboard read switch.",
            json!({
                "query": { "type": "string" },
                "skip": { "type": "integer", "minimum": 0 },
                "take": { "type": "integer", "minimum": 1, "maximum": 500 }
            }),
            &[],
        ),
        tool(
            "clipboard_get",
            "Read one clipboard row by id. Requires the clipboard read switch.",
            json!({ "id": { "type": "string" } }),
            &["id"],
        ),
        tool(
            "clipboard_add",
            "Write text into Trove clipboard history (it appears in the clipboard window, not on the system clipboard). Requires the agent write switch.",
            json!({
                "text": { "type": "string", "description": "Text to store as one history item." }
            }),
            &["text"],
        ),
        tool(
            "list_task_lists",
            "List task lists (the sidebar of the task page) with their icons.",
            json!({}),
            &[],
        ),
        tool(
            "create_task_list",
            "Create a task list. An existing name is returned as-is. Requires the agent write switch.",
            json!({
                "name": { "type": "string" },
                "icon": { "type": "string", "description": "Emoji or img:<absolute path>; defaults to 📋." }
            }),
            &["name"],
        ),
        tool(
            "delete_task_list",
            "Delete a task list. Its tasks move back to the inbox. Pass confirm=true; requires the delete switch.",
            json!({
                "name": { "type": "string" },
                "confirm": { "type": "boolean", "description": "Must be true." }
            }),
            &["name", "confirm"],
        ),
        tool(
            "content_undo",
            "Undo a deletion using the undo token returned by delete_memo/delete_task.",
            json!({ "undoToken": { "type": "string" } }),
            &["undoToken"],
        ),
    ]
}

fn tool(name: &'static str, description: &'static str, properties: Value, required: &[&str]) -> Tool {
    let properties = properties.as_object().cloned().unwrap_or_default();
    let required: Vec<Value> = required.iter().map(|name| json!(name)).collect();
    let mut schema = json!({
        "type": "object",
        "properties": properties,
    });
    if !required.is_empty() {
        schema["required"] = Value::Array(required);
    }
    schema["additionalProperties"] = json!(false);
    Tool::new(name, description, schema.as_object().cloned().unwrap_or_default())
}

/// Map an MCP tool call onto a bridge method. Arguments are forwarded verbatim;
/// only `target` (an MCP-side discriminator) is removed.
pub fn map_call(name: &str, arguments: JsonObject) -> Result<(String, Value), String> {
    let mut params = Value::Object(arguments);
    let method = match name {
        "host_status" => "host.ping",
        "search_all" => "search.unified",
        "list_memos" => "memo.list",
        "get_memo" => "memo.get",
        "create_memo" => "memo.create",
        "update_memo" => "memo.update",
        "delete_memo" => "memo.delete",
        "list_tasks" => "task.list",
        "get_task" => "task.get",
        "get_due_tasks" => "task.due",
        "create_task" => "task.create",
        "update_task" => "task.update",
        "snooze_task" => "task.snooze",
        "complete_task" => "task.complete",
        "reopen_task" => "task.reopen",
        "delete_task" => "task.delete",
        "list_task_lists" => "taskList.list",
        "create_task_list" => "taskList.create",
        "delete_task_list" => "taskList.delete",
        "add_from_clipboard" => {
            let target = params
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(object) = params.as_object_mut() {
                object.remove("target");
            }
            match target.as_str() {
                "memo" => "clip.toMemo",
                "task" => "clip.toTask",
                _ => return Err("target must be memo or task".to_string()),
            }
        }
        "clipboard_search" => "agent.clipboard.search",
        "clipboard_get" => "agent.clipboard.get",
        "clipboard_add" => "agent.clipboard.add",
        "content_undo" => "content.undo",
        other => return Err(format!("Unknown tool: {other}")),
    };
    Ok((method.to_string(), params))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_method_mapping_and_object_schema() {
        for tool in tool_catalog() {
            assert!(
                TOOL_NAMES.contains(&tool.name.as_ref()),
                "unexpected tool {}",
                tool.name
            );
            assert_eq!(tool.input_schema.get("type"), Some(&json!("object")));
            if tool.name == "add_from_clipboard" {
                continue;
            }
            let (method, _) = map_call(&tool.name, JsonObject::new())
                .unwrap_or_else(|error| panic!("missing mapping for {}: {error}", tool.name));
            assert!(!method.is_empty());
        }
        assert_eq!(tool_catalog().len(), TOOL_NAMES.len());
    }

    #[test]
    fn clipboard_target_selects_the_method_and_drops_the_discriminator() {
        let mut args = JsonObject::new();
        args.insert("clipId".into(), json!("clip-1"));
        args.insert("target".into(), json!("task"));
        let (method, params) = map_call("add_from_clipboard", args).unwrap();
        assert_eq!(method, "clip.toTask");
        assert!(params.get("target").is_none());
        assert_eq!(params.get("clipId"), Some(&json!("clip-1")));
    }

    #[test]
    fn unknown_tools_are_rejected() {
        assert!(map_call("nope", JsonObject::new()).is_err());
    }
}
