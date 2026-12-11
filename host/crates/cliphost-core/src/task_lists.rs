//! Task list definitions shared by the desktop UI and the agent surface.
//!
//! Lists live in `Configs/TaskLists.json` so both sides edit the same file;
//! the agent never keeps a second source of truth.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const TASK_LISTS_FILE: &str = "TaskLists.json";
const DEFAULT_ICON: &str = "📋";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskListDef {
    pub name: String,
    #[serde(default)]
    pub icon: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TaskListsFile {
    #[serde(default)]
    lists: Vec<TaskListDef>,
}

/// First-run lists, matching what the task page shows before anything is saved.
pub fn default_lists() -> Vec<TaskListDef> {
    [
        ("工作打卡", "⏰"),
        ("工作任务", "💼"),
        ("个人备忘", "🏠"),
        ("学习安排", "📘"),
    ]
    .into_iter()
    .map(|(name, icon)| TaskListDef {
        name: name.to_string(),
        icon: icon.to_string(),
    })
    .collect()
}

fn file_path(root: &Path) -> PathBuf {
    root.join("Configs").join(TASK_LISTS_FILE)
}

pub fn load(root: &Path) -> Vec<TaskListDef> {
    let mut lists = std::fs::read_to_string(file_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str::<TaskListsFile>(&raw).ok())
        .map(|file| file.lists)
        .unwrap_or_default();
    if lists.is_empty() {
        return default_lists();
    }
    for list in &mut lists {
        if list.icon.trim().is_empty() {
            list.icon = DEFAULT_ICON.into();
        }
    }
    lists
}

pub fn save(root: &Path, lists: &[TaskListDef]) -> Result<(), String> {
    let path = file_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let body = serde_json::to_vec_pretty(&TaskListsFile {
        lists: lists.to_vec(),
    })
    .map_err(|error| error.to_string())?;
    std::fs::write(path, body).map_err(|error| error.to_string())
}

/// Add a list. Returns `(list, created)`; an existing name is returned as-is.
pub fn create(
    root: &Path,
    name: &str,
    icon: Option<&str>,
) -> Result<(TaskListDef, bool), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("BAD_REQUEST: list name is required".into());
    }
    let mut lists = load(root);
    if let Some(existing) = lists.iter().find(|list| list.name == name) {
        return Ok((existing.clone(), false));
    }
    let icon = icon
        .map(str::trim)
        .filter(|icon| !icon.is_empty())
        .unwrap_or(DEFAULT_ICON)
        .to_string();
    let list = TaskListDef {
        name: name.to_string(),
        icon,
    };
    lists.push(list.clone());
    save(root, &lists)?;
    Ok((list, true))
}

/// Remove a list. Tasks filed under it are detached separately by the caller.
pub fn delete(root: &Path, name: &str) -> Result<bool, String> {
    let name = name.trim();
    let mut lists = load(root);
    let before = lists.len();
    lists.retain(|list| list.name != name);
    if lists.len() == before {
        return Ok(false);
    }
    save(root, &lists)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "trove-task-lists-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn empty_file_falls_back_to_defaults() {
        let root = temp_root("defaults");
        assert_eq!(load(&root), default_lists());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn create_is_idempotent_and_delete_removes() {
        let root = temp_root("create");
        let (list, created) = create(&root, " 测试清单 ", Some("🚀")).unwrap();
        assert!(created);
        assert_eq!(list.name, "测试清单");
        assert_eq!(list.icon, "🚀");
        let (_, created_again) = create(&root, "测试清单", None).unwrap();
        assert!(!created_again);
        assert!(load(&root).iter().any(|item| item.name == "测试清单"));
        assert!(delete(&root, "测试清单").unwrap());
        assert!(!load(&root).iter().any(|item| item.name == "测试清单"));
        std::fs::remove_dir_all(root).ok();
    }
}
