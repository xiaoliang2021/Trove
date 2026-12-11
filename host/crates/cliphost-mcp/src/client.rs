//! Loopback JSON-RPC client. Deliberately dependency-free: the MCP server only
//! talks to 127.0.0.1 and validates the endpoint pid/time before sending anything.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use cliphost_core::agent_access;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    fn host_not_running(message: impl Into<String>) -> Self {
        Self::new("HOST_NOT_RUNNING", message)
    }
}

pub fn rpc_call(root: &Path, method: &str, params: Value) -> Result<Value, RpcError> {
    let endpoint = agent_access::load_agent_endpoint(root)
        .map_err(|_| RpcError::host_not_running("Trove is not running (agent-endpoint.json missing)."))?;
    let token = agent_access::load_token(root).ok_or_else(|| {
        RpcError::new(
            "AGENT_DISABLED",
            "AI agent is disabled or has no token; enable it in Trove settings.",
        )
    })?;
    verify_host(&endpoint).map_err(|error| {
        RpcError::host_not_running(format!(
            "Trove endpoint is stale ({}). Start Trove and try again.",
            error.message
        ))
    })?;
    let body = json!({
        "id": format!("mcp-{}", uuid_like()),
        "method": method,
        "params": params,
    })
    .to_string();
    let (status, response) = post(
        endpoint.port,
        "/api/agent/rpc",
        &[
            ("Content-Type", "application/json"),
            ("X-Clip-Agent-Token", token.as_str()),
            ("Connection", "close"),
        ],
        &body,
    )
    .map_err(|message| RpcError::host_not_running(message))?;
    let value: Value = serde_json::from_str(&response).map_err(|error| {
        RpcError::new(
            "INTERNAL_ERROR",
            format!("Invalid response from Trove ({status}): {error}"),
        )
    })?;
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
    }
    let error = value.get("error").cloned().unwrap_or(Value::Null);
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| match status {
            401 => "UNAUTHORIZED".to_string(),
            403 => "FORBIDDEN".to_string(),
            _ => "INTERNAL_ERROR".to_string(),
        });
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("Trove returned HTTP {status}"));
    Err(RpcError::new(code, message))
}

fn verify_host(endpoint: &agent_access::AgentEndpoint) -> Result<(), RpcError> {
    // `agent-endpoint.json` is written before the local service finishes
    // warming up, so the first call after launch can see `ok:false` for a
    // moment. Retry briefly instead of telling the agent the host is dead.
    let mut last = None;
    for attempt in 0..4 {
        match verify_host_once(endpoint) {
            Ok(()) => return Ok(()),
            Err(error) => last = Some(error),
        }
        if attempt < 3 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last.expect("at least one health check ran"))
}

fn verify_host_once(endpoint: &agent_access::AgentEndpoint) -> Result<(), RpcError> {
    let (status, body) = get(endpoint.port, "/api/health").map_err(|message| {
        RpcError::host_not_running(format!("health check failed: {message}"))
    })?;
    if status != 200 {
        return Err(RpcError::host_not_running(format!(
            "health check returned HTTP {status}"
        )));
    }
    let value: Value = serde_json::from_str(&body).map_err(|_| {
        RpcError::host_not_running("health check returned invalid JSON")
    })?;
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(RpcError::host_not_running("health check is not ok"));
    }
    if let Some(pid) = value.get("processId").and_then(Value::as_u64) {
        if pid != u64::from(endpoint.pid) {
            return Err(RpcError::host_not_running(format!(
                "endpoint pid {} does not match health pid {pid}",
                endpoint.pid
            )));
        }
    }
    if let (Some(expected), Some(actual)) = (
        value.get("startedAt").and_then(Value::as_str),
        Some(endpoint.started_at.as_str()),
    ) {
        if expected != actual {
            return Err(RpcError::host_not_running(
                "endpoint start time does not match health",
            ));
        }
    }
    Ok(())
}

fn get(port: u16, path: &str) -> Result<(u16, String), String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).map_err(|error| error.to_string())?;
    let timeout = Some(Duration::from_secs(3));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    read_response(&mut stream)
}

fn post(
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, String), String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|error| format!("cannot connect to Trove on 127.0.0.1:{port}: {error}"))?;
    let timeout = Some(Duration::from_secs(10));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    read_response(&mut stream)
}

fn read_response(stream: &mut TcpStream) -> Result<(u16, String), String> {
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|error| error.to_string())?;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| "malformed HTTP status".to_string())?;
    let chunked = head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked");
    let body = if chunked {
        decode_chunked(&raw[split + 4..])?
    } else {
        raw[split + 4..].to_vec()
    };
    let body = String::from_utf8_lossy(&body).to_string();
    Ok((status, body))
}

fn decode_chunked(mut input: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    loop {
        let line_end = input
            .windows(2)
            .position(|window| window == b"\r\n")
            .ok_or_else(|| "malformed chunk header".to_string())?;
        let line = String::from_utf8_lossy(&input[..line_end]).to_string();
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| "malformed chunk size".to_string())?;
        input = &input[line_end + 2..];
        if size == 0 {
            break;
        }
        if input.len() < size {
            return Err("truncated chunk".into());
        }
        output.extend_from_slice(&input[..size]);
        input = &input[size..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    Ok(output)
}

fn uuid_like() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}{:x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_endpoint_is_host_not_running() {
        let dir = tempfile::tempdir().unwrap();
        let error = rpc_call(dir.path(), "host.ping", json!({})).unwrap_err();
        assert_eq!(error.code, "HOST_NOT_RUNNING");
    }

    #[test]
    fn missing_token_is_agent_disabled() {
        let dir = tempfile::tempdir().unwrap();
        agent_access::write_agent_endpoint(dir.path(), 9).unwrap();
        let error = rpc_call(dir.path(), "host.ping", json!({})).unwrap_err();
        assert_eq!(error.code, "AGENT_DISABLED");
    }

    #[test]
    fn stale_endpoint_is_host_not_running() {
        let dir = tempfile::tempdir().unwrap();
        agent_access::write_agent_endpoint(dir.path(), 9).unwrap();
        agent_access::ensure_token(dir.path()).unwrap();
        let error = rpc_call(dir.path(), "host.ping", json!({})).unwrap_err();
        assert_eq!(error.code, "HOST_NOT_RUNNING");
    }
}
