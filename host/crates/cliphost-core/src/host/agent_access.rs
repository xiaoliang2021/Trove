//! Host-side agent endpoint policy and unified search (M7).
//!
//! All Agent methods are routed through `/api/agent/rpc`; the policy lives here
//! so tests and the HTTP layer share one implementation.

use super::*;
use crate::agent_access::{
    self, AgentCapability, AgentDenial, AgentSettings, AGENT_METHODS,
};
use crate::ceabox::{CeaBoxPage, CeaBoxSource};
use crate::task::{TaskListQuery, TaskStatus};

fn param_str<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| params.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn param_i64(params: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .find_map(|key| params.get(*key).and_then(Value::as_i64))
}

impl HostState {
    pub fn agent_settings(&self) -> AgentSettings {
        agent_access::load_settings(&self.data_root())
    }

    pub fn agent_settings_value(&self) -> Value {
        let root = self.data_root();
        let settings = agent_access::load_settings(&root);
        let token = agent_access::load_token(&root).unwrap_or_default();
        let mut value = settings.capability_json();
        value["token"] = json!(token);
        value["mcpJson"] = json!(agent_access::mcp_json_snippet(&root));
        value["endpoint"] = json!(agent_access::endpoint_path(&root).display().to_string());
        value
    }

    pub fn agent_update_settings(&self, values: &Value) -> Result<Value, String> {
        let root = self.data_root();
        agent_access::apply_form_values(&root, values)?;
        Ok(self.agent_settings_value())
    }

    /// Validate token, method whitelist and capability switches in the order
    /// required by the plan: token → whitelist → capability.
    pub fn agent_authorize(
        &self,
        token: Option<&str>,
        method: &str,
    ) -> Result<(), AgentDenial> {
        let root = self.data_root();
        let settings = agent_access::load_settings(&root);
        if !settings.enabled {
            return Err(AgentDenial {
                code: "AGENT_DISABLED",
                message: "AI agent access is disabled.".into(),
            });
        }
        let Some(expected) = agent_access::load_token(&root) else {
            return Err(AgentDenial {
                code: "AGENT_DISABLED",
                message: "AI agent has no token yet.".into(),
            });
        };
        let Some(provided) = token.map(str::trim).filter(|value| !value.is_empty()) else {
            return Err(AgentDenial {
                code: "UNAUTHORIZED",
                message: "X-Clip-Agent-Token is required.".into(),
            });
        };
        if !agent_access::token_matches(&expected, provided) {
            return Err(AgentDenial {
                code: "UNAUTHORIZED",
                message: "Invalid agent token.".into(),
            });
        }
        if !AGENT_METHODS.contains(&method) {
            return Err(AgentDenial {
                code: "NOT_SUPPORTED",
                message: format!("Method not allowed for the agent endpoint: {method}"),
            });
        }
        if let Some(capability) = agent_access::required_capability(method) {
            if !settings.allows(capability) {
                let name = match capability {
                    AgentCapability::Read => "read",
                    AgentCapability::Write => "agent.write",
                    AgentCapability::Delete => "agent.delete",
                    AgentCapability::ClipboardRead => "agent.clipboard.read",
                    AgentCapability::ClipboardTransfer => "agent.clipboard.transfer",
                };
                return Err(AgentDenial {
                    code: "FORBIDDEN",
                    message: format!("{name} is disabled in settings."),
                });
            }
        }
        Ok(())
    }

    /// Unified search over the same CeaBox ranking. When clipboard reads are
    /// off, `all` silently degrades to memo/task; explicitly asking for a
    /// clipboard source is rejected instead of returning an empty page.
    pub fn search_unified(&self, params: &Value) -> Result<Value, String> {
        let settings = self.agent_settings();
        let mut source = CeaBoxSource::parse(
            param_str(params, &["source", "type"]).unwrap_or("all"),
        );
        if !settings.clipboard_read {
            match source {
                CeaBoxSource::All => source = CeaBoxSource::Content,
                CeaBoxSource::Clipboard | CeaBoxSource::Favorite | CeaBoxSource::Action => {
                    return Err(
                        "FORBIDDEN: agent.clipboard.read is disabled; search memos or tasks instead."
                            .into(),
                    )
                }
                _ => {}
            }
        }
        if !settings.enabled {
            return Err("AGENT_DISABLED: AI agent access is disabled.".into());
        }
        let query = param_str(params, &["query", "q"]).unwrap_or("").to_string();
        let skip = param_i64(params, &["skip", "offset"])
            .unwrap_or(0)
            .max(0) as usize;
        let take = param_i64(params, &["take", "limit"])
            .unwrap_or(20)
            .clamp(1, crate::ceabox::MAX_PAGE_SIZE as i64) as usize;
        let page: CeaBoxPage = self.ceabox_search(&query, source, skip, take)?;
        serde_json::to_value(page).map_err(|error| error.to_string())
    }

    /// Proxy clipboard reads behind the capability switch. Uses a synthetic
    /// session id: `clip.items.search` only requires a non-empty value.
    pub fn agent_clipboard_search(&self, params: &Value) -> Result<Value, String> {
        let query = param_str(params, &["query", "q"]).unwrap_or("");
        let skip = param_i64(params, &["skip", "offset"]).unwrap_or(0).max(0);
        let take = param_i64(params, &["take", "limit"]).unwrap_or(50).clamp(1, 500);
        self.search_items(&json!({
            "webSessionId": "agent",
            "query": query,
            "skip": skip,
            "take": take,
        }))
    }

    pub fn agent_clipboard_get(&self, params: &Value) -> Result<Value, String> {
        let id = param_str(params, &["id", "clipId"])
            .ok_or_else(|| "BAD_REQUEST: id is required".to_string())?;
        self.detail(&json!({ "id": id }))
    }

    /// `task.due` mirrors the due badge: open tasks whose due or reminder time
    /// has passed by `at` (defaults to now).
    pub fn task_due(&self, params: &Value) -> Result<Value, String> {
        let at = param_i64(params, &["at", "atMs", "now"])
            .unwrap_or_else(|| Utc::now().timestamp_millis());
        let limit = param_i64(params, &["limit", "take"])
            .unwrap_or(50)
            .clamp(1, 500) as usize;
        let items = self
            .store()
            .lock()
            .list_tasks(&TaskListQuery {
                status: Some(TaskStatus::Open),
                due_before: Some(at),
                limit,
                ..Default::default()
            })
            .map_err(|error| error.to_string())?;
        Ok(crate::verb::verb_ok(json!({ "items": items, "at": at })))
    }
}
