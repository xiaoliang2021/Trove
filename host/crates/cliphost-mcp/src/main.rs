//! `cliphost-mcp` — stdio MCP server for ClipHost.
//!
//! stdout is reserved for the protocol stream; every diagnostic goes to stderr.

mod client;
mod server;
mod tools;

use std::error::Error;
use std::path::PathBuf;

use cliphost_core::paths::AppPaths;
use rmcp::ServiceExt;
use server::CliphostMcp;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let data_root = match parse_args()? {
        Some(root) => root,
        None => AppPaths::resolve()?.data_root,
    };
    let service = CliphostMcp::new(data_root)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| std::io::Error::other(format!("MCP initialize failed: {error}")))?;
    service
        .waiting()
        .await
        .map_err(|error| std::io::Error::other(format!("MCP loop failed: {error}")))?;
    Ok(())
}

fn parse_args() -> Result<Option<PathBuf>, Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let mut root = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-root" => {
                let value = args
                    .next()
                    .ok_or("--data-root requires a directory path")?;
                root = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                eprintln!("cliphost-mcp [--data-root <dir>]");
                std::process::exit(0);
            }
            "--version" | "-V" => {
                eprintln!("cliphost-mcp {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    Ok(root)
}
