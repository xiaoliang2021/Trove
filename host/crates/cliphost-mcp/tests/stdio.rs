//! Real stdio handshake: stdout must contain only JSON-RPC frames.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

#[test]
fn stdio_initialize_and_list_tools_emit_pure_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cliphost-mcp"))
        .arg("--data-root")
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cliphost-mcp");
    let stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if sender.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"test\",\"version\":\"0\"}}}\n",
        )
        .unwrap();
    let initialize = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("initialize response");
    let initialize: serde_json::Value = serde_json::from_str(&initialize).expect("stdout is JSON");
    assert!(initialize.get("result").is_some(), "{initialize}");
    assert_eq!(initialize["id"], 1);

    stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n")
        .unwrap();
    let tools = receiver
        .recv_timeout(Duration::from_secs(15))
        .expect("tools response");
    let tools: serde_json::Value = serde_json::from_str(&tools).expect("stdout is JSON");
    let names: Vec<String> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    for expected in [
        "search_all",
        "create_memo",
        "complete_task",
        "add_from_clipboard",
        "content_undo",
    ] {
        assert!(names.contains(&expected.to_string()), "missing {expected}: {names:?}");
    }
    let _ = child.kill();
    let _ = child.wait();
}
