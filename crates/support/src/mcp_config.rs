//! Cursor / Claude Desktop MCP config merge, apply, check, and repair.
//!
//! Keeps Alma's `mcpServers.alma` entry in sync with the local `alma-server`
//! binary and `ALMA_DB` so Companion, CLI, and MCP hosts read the same store.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

const ALMA_SERVER_KEY: &str = "alma";
const MCP_SERVERS_KEY: &str = "mcpServers";

/// Where to write or read an MCP config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpConfigTarget {
    /// Project-local `.cursor/mcp.json`.
    Workspace,
    /// User-level `~/.cursor/mcp.json`.
    Global,
}

/// Result of applying an MCP config change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyResult {
    /// Config path that was written (or would be written on dry-run).
    pub path: PathBuf,
    /// Backup path when an existing file was preserved.
    pub backup: Option<PathBuf>,
    /// Whether the file was actually written (`false` on dry-run).
    pub written: bool,
}

/// Outcome of validating an existing Alma MCP entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCheckReport {
    /// Config file exists and parses as JSON.
    pub config_readable: bool,
    /// An `alma` entry exists under `mcpServers`.
    pub alma_entry_found: bool,
    /// The configured `command` path exists on disk.
    pub command_exists: bool,
    /// `env.ALMA_DB` matches the expected database path (when both are set).
    pub alma_db_matches: bool,
    /// Human-readable issues for doctor / checklist UI.
    pub issues: Vec<String>,
}

impl McpCheckReport {
    /// Whether the config looks healthy enough for an agent to use Alma.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.config_readable
            && self.alma_entry_found
            && self.command_exists
            && self.alma_db_matches
            && self.issues.is_empty()
    }
}

/// Builds the `mcpServers.alma` object for a given server binary and database.
#[must_use]
pub fn alma_server_entry(server_command: &str, alma_db: &Path) -> Value {
    json!({
        "command": server_command,
        "env": {
            "ALMA_DB": alma_db.to_string_lossy(),
        }
    })
}

/// Wraps an Alma server entry in the standard `mcpServers` envelope.
#[must_use]
pub fn mcp_config_envelope(server_command: &str, alma_db: &Path) -> Value {
    json!({
        MCP_SERVERS_KEY: {
            ALMA_SERVER_KEY: alma_server_entry(server_command, alma_db)
        }
    })
}

/// Resolves the MCP config path for Cursor.
#[must_use]
pub fn cursor_config_path(target: McpConfigTarget, home: Option<&Path>, cwd: &Path) -> PathBuf {
    match target {
        McpConfigTarget::Workspace => cwd.join(".cursor").join("mcp.json"),
        McpConfigTarget::Global => global_cursor_config_path(home),
    }
}

/// User-level Cursor MCP config (`~/.cursor/mcp.json`).
#[must_use]
pub fn global_cursor_config_path(home: Option<&Path>) -> PathBuf {
    let base = home.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    base.join(".cursor").join("mcp.json")
}

/// Claude Desktop config path on macOS (documented for connect snippets).
#[must_use]
pub fn claude_desktop_config_path(home: Option<&Path>) -> PathBuf {
    let base = home.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    base.join("Library")
        .join("Application Support")
        .join("Claude")
        .join("claude_desktop_config.json")
}

/// Reads an MCP config file, returning an empty object when missing.
pub fn read_mcp_config(path: &Path) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let raw = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("parse JSON at {}", path.display()))
}

/// Merges the Alma entry into `existing`, preserving other `mcpServers` keys.
///
/// Errors when `existing` carries a non-object `mcpServers` value, since merging
/// would otherwise discard or misread the caller's data.
pub fn merge_alma_entry(existing: &Value, server_command: &str, alma_db: &Path) -> Result<Value> {
    let mut root = match existing.as_object() {
        Some(map) => map.clone(),
        None => serde_json::Map::new(),
    };
    let servers = root
        .entry(MCP_SERVERS_KEY)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("`{MCP_SERVERS_KEY}` is not a JSON object"))?;
    servers.insert(
        ALMA_SERVER_KEY.to_string(),
        alma_server_entry(server_command, alma_db),
    );
    Ok(Value::Object(root))
}

/// Pretty-printed snippet for manual paste (legacy `connect` default).
pub fn connect_snippet_text(
    target_label: &str,
    server_command: &str,
    alma_db: &Path,
) -> Result<String> {
    let config = mcp_config_envelope(server_command, alma_db);
    let serialized = serde_json::to_string_pretty(&config).context("serialize MCP config")?;
    Ok(format!("// paste into {target_label}\n{serialized}"))
}

/// Writes merged config to `path`, backing up an existing file first.
pub fn apply_mcp_config(
    path: &Path,
    server_command: &str,
    alma_db: &Path,
    dry_run: bool,
) -> Result<ApplyResult> {
    let existing = read_mcp_config(path)?;
    let merged = merge_alma_entry(&existing, server_command, alma_db)?;
    let backup = if path.exists() {
        Some(backup_config_path(path))
    } else {
        None
    };

    if dry_run {
        return Ok(ApplyResult {
            path: path.to_path_buf(),
            backup,
            written: false,
        });
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
    }

    if let Some(ref backup_path) = backup {
        std::fs::copy(path, backup_path)
            .with_context(|| format!("backup to {}", backup_path.display()))?;
    }

    let serialized = serde_json::to_string_pretty(&merged)?;
    std::fs::write(path, format!("{serialized}\n"))
        .with_context(|| format!("write {}", path.display()))?;

    Ok(ApplyResult {
        path: path.to_path_buf(),
        backup,
        written: true,
    })
}

/// Validates the Alma MCP entry at `path` against expected binary and database.
#[must_use]
pub fn check_mcp_config(
    path: &Path,
    expected_command: &Path,
    expected_db: &Path,
) -> McpCheckReport {
    let mut report = McpCheckReport {
        config_readable: false,
        alma_entry_found: false,
        command_exists: false,
        alma_db_matches: false,
        issues: Vec::new(),
    };

    let config = match read_mcp_config(path) {
        Ok(value) => {
            report.config_readable = true;
            value
        }
        Err(err) => {
            report.issues.push(format!("{}: {err}", path.display()));
            return report;
        }
    };

    if !path.exists() {
        report
            .issues
            .push(format!("missing config: {}", path.display()));
        return report;
    }

    let Some(entry) = config
        .get(MCP_SERVERS_KEY)
        .and_then(|servers| servers.get(ALMA_SERVER_KEY))
    else {
        report.issues.push(format!(
            "no `{ALMA_SERVER_KEY}` entry in {}",
            path.display()
        ));
        return report;
    };
    report.alma_entry_found = true;

    let command = entry
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if command.is_empty() {
        report.issues.push("alma entry missing command".to_string());
    } else if Path::new(command).exists() {
        report.command_exists = true;
    } else {
        report.issues.push(format!("command not found: {command}"));
    }

    if expected_command.exists() && !command.is_empty() {
        let expected = expected_command.to_string_lossy();
        if command != expected {
            report.issues.push(format!(
                "command mismatch: config has `{command}`, expected `{expected}`"
            ));
        }
    }

    let configured_db = entry
        .get("env")
        .and_then(|env| env.get("ALMA_DB"))
        .and_then(Value::as_str);
    let expected_db = expected_db.to_string_lossy();
    match configured_db {
        Some(db) if db == expected_db => {
            report.alma_db_matches = true;
        }
        Some(db) => {
            report.issues.push(format!(
                "ALMA_DB mismatch: config has `{db}`, expected `{expected_db}`"
            ));
        }
        None => {
            report
                .issues
                .push("alma entry missing env.ALMA_DB".to_string());
        }
    }

    report
}

/// Repairs the Alma entry at `path` (same as apply, but only when issues exist).
pub fn repair_mcp_config(
    path: &Path,
    server_command: &str,
    alma_db: &Path,
    dry_run: bool,
) -> Result<ApplyResult> {
    apply_mcp_config(path, server_command, alma_db, dry_run)
}

fn backup_config_path(path: &Path) -> PathBuf {
    let file_name = path.file_name().map_or_else(
        || "mcp.json".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.with_file_name(format!("{file_name}.bak"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("alma-mcp-{name}-{nanos}"))
    }

    #[test]
    fn merge_preserves_other_servers() {
        let existing = json!({
            "mcpServers": {
                "other": { "command": "/bin/other" }
            }
        });
        let merged =
            merge_alma_entry(&existing, "/bin/alma-server", Path::new("/tmp/x.db")).unwrap();
        assert!(merged["mcpServers"]["other"].is_object());
        assert_eq!(merged["mcpServers"]["alma"]["command"], "/bin/alma-server");
        assert_eq!(merged["mcpServers"]["alma"]["env"]["ALMA_DB"], "/tmp/x.db");
    }

    #[test]
    fn merge_rejects_non_object_servers() {
        let existing = json!({ "mcpServers": 5 });
        let result = merge_alma_entry(&existing, "/bin/alma-server", Path::new("/tmp/x.db"));
        assert!(result.is_err());
    }

    #[test]
    fn apply_writes_config_and_backup() {
        let dir = temp_path("apply");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp.json");
        std::fs::write(&path, r#"{"mcpServers":{"x":{"command":"y"}}}"#).unwrap();

        let result =
            apply_mcp_config(&path, "/bin/alma-server", Path::new("/data/alma.db"), false).unwrap();
        assert!(result.written);
        assert!(result.backup.as_ref().is_some_and(|p| p.exists()));

        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved["mcpServers"]["x"].is_object());
        assert_eq!(
            saved["mcpServers"]["alma"]["env"]["ALMA_DB"],
            "/data/alma.db"
        );

        std::fs::remove_file(&path).ok();
        if let Some(backup) = result.backup {
            std::fs::remove_file(backup).ok();
        }
        std::fs::remove_dir(dir).ok();
    }

    #[test]
    fn dry_run_does_not_write() {
        let path = temp_path("dry");
        let before_exists = path.exists();
        let result =
            apply_mcp_config(&path, "/bin/alma-server", Path::new("/data/alma.db"), true).unwrap();
        assert!(!result.written);
        assert_eq!(path.exists(), before_exists);
    }

    #[test]
    fn check_reports_missing_entry() {
        let dir = temp_path("check");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp.json");
        std::fs::write(&path, r#"{"mcpServers":{}}"#).unwrap();
        let report = check_mcp_config(&path, Path::new("/bin/alma-server"), Path::new("/x.db"));
        assert!(!report.is_healthy());
        assert!(!report.alma_entry_found);
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir(dir).ok();
    }

    #[test]
    fn repair_mcp_config_updates_broken_entry() {
        let dir = temp_path("repair");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp.json");
        std::fs::write(&path, r#"{"mcpServers":{"alma":{"command":"/old"}}}"#).unwrap();
        let result =
            repair_mcp_config(&path, "/bin/alma-server", Path::new("/data/alma.db"), false)
                .unwrap();
        assert!(result.written);
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved["mcpServers"]["alma"]["env"]["ALMA_DB"],
            "/data/alma.db"
        );
        std::fs::remove_file(&path).ok();
        if let Some(backup) = result.backup {
            std::fs::remove_file(backup).ok();
        }
        std::fs::remove_dir(dir).ok();
    }

    #[test]
    fn check_passes_when_entry_matches() {
        let dir = temp_path("healthy");
        std::fs::create_dir_all(&dir).unwrap();
        let server = dir.join("alma-server");
        std::fs::write(&server, "bin").unwrap();
        let db = dir.join("alma.db");
        std::fs::write(&db, "").unwrap();
        let path = dir.join("mcp.json");
        let merged = merge_alma_entry(&json!({}), &server.to_string_lossy(), &db).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&merged).unwrap()).unwrap();

        let report = check_mcp_config(&path, &server, &db);
        assert!(report.is_healthy(), "{:?}", report.issues);

        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&server).ok();
        std::fs::remove_file(&db).ok();
        std::fs::remove_dir(dir).ok();
    }

    #[test]
    fn invalid_json_is_reported() {
        let dir = temp_path("bad-json");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mcp.json");
        std::fs::write(&path, "{not json").unwrap();
        let report = check_mcp_config(&path, Path::new("/x"), Path::new("/y"));
        assert!(!report.config_readable);
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir(dir).ok();
    }
}
