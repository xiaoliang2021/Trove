//! Agent (MCP) access policy, on-disk discovery and capability switches.
//!
//! The token and switches only constrain the MCP channel. They are stored per
//! data root so two profiles never share a credential:
//!
//! * `agent-settings.json` — capability switches.
//! * `agent-token.json` — random token (never written into `mcp.json`).
//! * `agent-endpoint.json` — port/pid/start time, no secret; removed on exit.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const AGENT_SETTINGS_FILE: &str = "agent-settings.json";
pub const AGENT_TOKEN_FILE: &str = "agent-token.json";
pub const AGENT_ENDPOINT_FILE: &str = "agent-endpoint.json";

/// Every method the agent endpoint may reach. `/api/rpc` rejects all of them.
pub const AGENT_METHODS: &[&str] = &[
    "host.ping",
    "search.unified",
    "memo.list",
    "memo.get",
    "memo.create",
    "memo.update",
    "memo.delete",
    "task.list",
    "taskList.list",
    "taskList.create",
    "taskList.delete",
    "task.get",
    "task.due",
    "task.create",
    "task.update",
    "task.snooze",
    "task.complete",
    "task.reopen",
    "task.delete",
    "clip.toMemo",
    "clip.toTask",
    "content.undo",
    "agent.clipboard.search",
    "agent.clipboard.get",
    "agent.clipboard.add",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCapability {
    /// Memo/task reads are on as soon as the agent is enabled.
    Read,
    Write,
    Delete,
    ClipboardRead,
    /// Clipboard rows may be converted into memos/tasks.
    ClipboardTransfer,
}

pub fn is_agent_method(method: &str) -> bool {
    AGENT_METHODS.contains(&method)
}

/// Methods that exist only for the agent endpoint. `host.ping` stays on
/// `/api/rpc` because the native shell already uses it as a health probe.
pub fn is_agent_only_method(method: &str) -> bool {
    is_agent_method(method) && method != "host.ping"
}

pub fn required_capability(method: &str) -> Option<AgentCapability> {
    match method {
        "host.ping" | "search.unified" | "memo.list" | "memo.get" | "task.list" | "task.get"
        | "task.due" | "taskList.list" => Some(AgentCapability::Read),
        "agent.clipboard.search" | "agent.clipboard.get" => Some(AgentCapability::ClipboardRead),
        "memo.create" | "memo.update" | "task.create" | "task.update" | "task.snooze"
        | "task.complete" | "task.reopen" | "content.undo" | "taskList.create"
        | "agent.clipboard.add" => Some(AgentCapability::Write),
        "memo.delete" | "task.delete" | "taskList.delete" => Some(AgentCapability::Delete),
        "clip.toMemo" | "clip.toTask" => Some(AgentCapability::ClipboardTransfer),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentSettings {
    pub enabled: bool,
    pub clipboard_read: bool,
    pub write: bool,
    pub delete: bool,
    pub clipboard_transfer: bool,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            clipboard_read: false,
            write: false,
            delete: false,
            clipboard_transfer: false,
        }
    }
}

impl AgentSettings {
    pub fn allows(&self, capability: AgentCapability) -> bool {
        match capability {
            AgentCapability::Read => self.enabled,
            AgentCapability::Write => self.enabled && self.write,
            AgentCapability::Delete => self.enabled && self.delete,
            AgentCapability::ClipboardRead => self.enabled && self.clipboard_read,
            AgentCapability::ClipboardTransfer => {
                self.enabled && self.clipboard_read && self.write && self.clipboard_transfer
            }
        }
    }

    pub fn capability_json(&self) -> Value {
        serde_json::json!({
            "enabled": self.enabled,
            "clipboardRead": self.clipboard_read,
            "write": self.write,
            "delete": self.delete,
            "clipboardTransfer": self.clipboard_transfer,
        })
    }
}

#[derive(Debug, Clone)]
pub struct AgentDenial {
    /// Stable machine code surfaced through the RPC error object.
    pub code: &'static str,
    pub message: String,
}

/// Constant-time comparison so a wrong token cannot be probed by timing.
pub fn token_matches(expected: &str, provided: &str) -> bool {
    let expected = expected.as_bytes();
    let provided = provided.as_bytes();
    if expected.len() != provided.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(provided.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn settings_path(root: &Path) -> PathBuf {
    root.join(AGENT_SETTINGS_FILE)
}

fn token_path(root: &Path) -> PathBuf {
    root.join(AGENT_TOKEN_FILE)
}

pub fn endpoint_path(root: &Path) -> PathBuf {
    root.join(AGENT_ENDPOINT_FILE)
}

pub fn load_settings(root: &Path) -> AgentSettings {
    std::fs::read_to_string(settings_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_settings(root: &Path, settings: &AgentSettings) -> Result<(), String> {
    let body = serde_json::to_vec_pretty(settings).map_err(|error| error.to_string())?;
    write_private(&settings_path(root), &body)
}

pub fn load_token(root: &Path) -> Option<String> {
    std::fs::read_to_string(token_path(root))
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn generate_token() -> String {
    format!(
        "{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

pub fn ensure_token(root: &Path) -> Result<String, String> {
    if let Some(token) = load_token(root) {
        return Ok(token);
    }
    regenerate_token(root)
}

pub fn regenerate_token(root: &Path) -> Result<String, String> {
    let token = generate_token();
    write_private(&token_path(root), token.as_bytes())?;
    Ok(token)
}

/// Keep agent credentials readable only by the current user where supported.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .attributes(FILE_ATTRIBUTE_HIDDEN)
            .open(path)
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        std::fs::write(path, bytes).map_err(|error| error.to_string())
    }
}

/// Apply the settings form values. Omitted keys keep their current value.
pub fn apply_form_values(root: &Path, values: &Value) -> Result<AgentSettings, String> {
    let mut settings = load_settings(root);
    let read = |keys: &[&str]| -> Option<bool> {
        keys.iter()
            .find_map(|key| values.get(*key).and_then(Value::as_bool))
    };
    if let Some(value) = read(&["Enabled", "enabled"]) {
        settings.enabled = value;
    }
    if let Some(value) = read(&["ClipboardRead", "clipboardRead"]) {
        settings.clipboard_read = value;
    }
    if let Some(value) = read(&["Write", "write"]) {
        settings.write = value;
    }
    if let Some(value) = read(&["Delete", "delete"]) {
        settings.delete = value;
    }
    if let Some(value) = read(&["ClipboardTransfer", "clipboardTransfer"]) {
        settings.clipboard_transfer = value;
    }
    save_settings(root, &settings)?;
    if values
        .get("RegenerateToken")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        regenerate_token(root)?;
    } else if settings.enabled {
        ensure_token(root)?;
    }
    Ok(settings)
}

/// `mcp.json` snippet the settings page can copy. The token never appears here.
/// The command is absolute so clients that do not inherit `PATH` (Claude
/// Desktop, Cursor, Trae and most IDEs) can still launch the server.
pub fn mcp_json_snippet(root: &Path) -> String {
    let command = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("cliphost-mcp.exe")))
        .filter(|path| path.exists())
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "cliphost-mcp.exe".into());
    let body = serde_json::json!({
        "mcpServers": {
            "trove": {
                "command": command,
                "args": ["--data-root", root.display().to_string()]
            }
        }
    });
    serde_json::to_string_pretty(&body).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEndpoint {
    pub port: u16,
    pub pid: u32,
    pub started_at: String,
}

/// Process start time is captured once so the endpoint file and `/api/health`
/// can be compared by an MCP client.
pub fn process_started_at() -> &'static str {
    static STARTED_AT: OnceLock<String> = OnceLock::new();
    STARTED_AT.get_or_init(|| Utc::now().to_rfc3339())
}

pub fn write_agent_endpoint(root: &Path, port: u16) -> Result<(), String> {
    let endpoint = AgentEndpoint {
        port,
        pid: std::process::id(),
        started_at: process_started_at().to_string(),
    };
    let body = serde_json::to_vec_pretty(&endpoint).map_err(|error| error.to_string())?;
    if let Some(parent) = endpoint_path(root).parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(endpoint_path(root), body).map_err(|error| error.to_string())
}

pub fn load_agent_endpoint(root: &Path) -> Result<AgentEndpoint, String> {
    let text = std::fs::read_to_string(endpoint_path(root))
        .map_err(|_| "HOST_NOT_RUNNING: agent endpoint file is missing".to_string())?;
    serde_json::from_str(&text).map_err(|_| "HOST_NOT_RUNNING: agent endpoint file is invalid".to_string())
}

/// Only the owning process removes the discovery file, so a restart cannot
/// delete the fresh file written by its successor.
pub fn remove_agent_endpoint(root: &Path) {
    let Ok(endpoint) = load_agent_endpoint(root) else {
        return;
    };
    if endpoint.pid == std::process::id() {
        let _ = std::fs::remove_file(endpoint_path(root));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_fully_locked_down() {
        let settings = AgentSettings::default();
        assert!(!settings.enabled);
        for capability in [
            AgentCapability::Read,
            AgentCapability::Write,
            AgentCapability::Delete,
            AgentCapability::ClipboardRead,
            AgentCapability::ClipboardTransfer,
        ] {
            assert!(!settings.allows(capability));
        }
    }

    #[test]
    fn settings_roundtrip_and_token_is_separate() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(load_settings(root), AgentSettings::default());
        let mut settings = AgentSettings::default();
        settings.enabled = true;
        settings.clipboard_read = true;
        save_settings(root, &settings).unwrap();
        assert!(settings_path(root).exists());
        assert!(!token_path(root).exists());
        let token = ensure_token(root).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(load_token(root).as_deref(), Some(token.as_str()));
        assert!(token_matches(&token, &token));
        assert!(!token_matches(&token, "wrong"));
        let regenerated = regenerate_token(root).unwrap();
        assert_ne!(regenerated, token);
        assert!(!token_matches(&regenerated, &token));
    }

    #[test]
    fn form_values_generate_a_token_only_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        apply_form_values(root, &serde_json::json!({"Enabled": false})).unwrap();
        assert!(load_token(root).is_none());
        apply_form_values(root, &serde_json::json!({"Enabled": true})).unwrap();
        let first = load_token(root).expect("token");
        apply_form_values(root, &serde_json::json!({"RegenerateToken": true})).unwrap();
        let second = load_token(root).expect("token");
        assert_ne!(first, second);
        assert!(load_settings(root).enabled);
    }

    #[test]
    fn endpoint_write_read_and_owner_removal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_agent_endpoint(root, 29123).unwrap();
        let endpoint = load_agent_endpoint(root).unwrap();
        assert_eq!(endpoint.port, 29123);
        assert_eq!(endpoint.pid, std::process::id());
        assert!(!endpoint.started_at.is_empty());
        let body = std::fs::read_to_string(endpoint_path(root)).unwrap();
        assert!(!body.contains("token"));
        remove_agent_endpoint(root);
        assert!(!endpoint_path(root).exists());
    }

    #[test]
    fn method_capabilities_cover_the_agent_surface() {
        for method in AGENT_METHODS {
            assert!(required_capability(method).is_some(), "{method}");
        }
        assert_eq!(
            required_capability("memo.delete"),
            Some(AgentCapability::Delete)
        );
        assert_eq!(
            required_capability("clip.toMemo"),
            Some(AgentCapability::ClipboardTransfer)
        );
        assert!(!is_agent_method("clip.items.search"));
        assert!(!is_agent_method("clip.items.clear.all"));
    }
}
