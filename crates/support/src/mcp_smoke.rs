//! Stdio MCP smoke helper: spawn `alma-server`, call one tool, parse JSON output.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

/// Runs a single MCP `tools/call` against `server_bin` and returns parsed tool JSON.
pub fn call_tool(
    server_bin: &Path,
    alma_db: &Path,
    extra_env: &[(&str, &str)],
    tool_name: &str,
    arguments: Value,
) -> Result<Value> {
    let mut command = Command::new(server_bin);
    command
        .env("ALMA_DB", alma_db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, value) in extra_env {
        command.env(key, value);
    }

    let mut child = command
        .spawn()
        .with_context(|| format!("spawn {}", server_bin.display()))?;

    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "alma-smoke", "version": "0.0.0" }
        }
    });
    let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let call = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": tool_name, "arguments": arguments }
    });

    {
        let stdin = child.stdin.as_mut().context("server stdin")?;
        writeln!(stdin, "{init}")?;
        writeln!(stdin, "{initialized}")?;
        writeln!(stdin, "{call}")?;
    }
    drop(child.stdin.take());

    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(anyhow!(
            "alma-server exited with {} for tool `{tool_name}`",
            output.status
        ));
    }

    let stdout = String::from_utf8(output.stdout).context("utf8 stdout")?;
    let text = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|message| message["id"] == json!(2))
        .and_then(|message| {
            message["result"]["content"][0]["text"]
                .as_str()
                .map(str::to_owned)
        })
        .ok_or_else(|| anyhow!("no tool result for `{tool_name}` in stdout:\n{stdout}"))?;

    serde_json::from_str(&text).with_context(|| format!("parse tool output for `{tool_name}`"))
}

/// Smoke-check that `alma_get_reading` returns facets for the given database.
pub fn smoke_alma_get_reading(server_bin: &Path, alma_db: &Path) -> Result<Value> {
    call_tool(server_bin, alma_db, &[], "alma_get_reading", json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn call_tool_requires_existing_binary() {
        let missing = PathBuf::from("/nonexistent/alma-server");
        let db = PathBuf::from("/tmp/alma-smoke.db");
        let err = call_tool(&missing, &db, &[], "alma_get_reading", json!({})).unwrap_err();
        assert!(err.to_string().contains("spawn"));
    }
}
