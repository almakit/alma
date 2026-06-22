//! `alma doctor`: diagnose binaries, database, grants, and MCP config.

use std::path::{Path, PathBuf};

use alma_core::Store;
use alma_support::mcp_config::{check_mcp_config, cursor_config_path, McpConfigTarget};
use alma_support::mcp_smoke::smoke_alma_get_reading;
use anyhow::Result;
use serde_json::json;

use super::{db_path, ensure_db_parent, server_command_path};

/// Runs health checks and prints a JSON report.
pub fn run() -> Result<()> {
    let report = build_report()?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// Builds the doctor JSON report for the env-resolved database (testable without stdout).
pub fn build_report() -> Result<serde_json::Value> {
    build_report_for(&db_path())
}

/// Builds the doctor JSON report for an explicit database path, avoiding reliance on
/// the global `ALMA_DB` environment variable (used directly by tests).
pub fn build_report_for(db: &Path) -> Result<serde_json::Value> {
    let server = server_command_path();
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    let cwd = std::env::current_dir()?;

    let server_exists = server.exists();
    let db_parent_ok = ensure_db_parent(db).is_ok();

    let store_report = match Store::open(db) {
        Ok(store) => {
            let events = store.count().unwrap_or(0);
            let facets = store.read_facets(None).map(|f| f.len()).unwrap_or(0);
            let grants = store.active_grants().map(|g| g.len()).unwrap_or(0);
            json!({
                "ok": true,
                "events": events,
                "facets": facets,
                "active_grants": grants,
            })
        }
        Err(err) => json!({ "ok": false, "error": err.to_string() }),
    };

    let workspace_config = cursor_config_path(McpConfigTarget::Workspace, home.as_deref(), &cwd);
    let global_config = cursor_config_path(McpConfigTarget::Global, home.as_deref(), &cwd);
    let workspace_check = check_mcp_config(&workspace_config, &server, db);
    let global_check = check_mcp_config(&global_config, &server, db);

    let smoke = smoke_alma_get_reading(&server, db)
        .map(|view| {
            json!({
                "ok": true,
                "facet_count": view.get("facets").and_then(|f| f.as_object()).map_or(0, serde_json::Map::len),
            })
        })
        .unwrap_or_else(|err| json!({ "ok": false, "error": err.to_string() }));

    let healthy = server_exists
        && db_parent_ok
        && store_report.get("ok") == Some(&json!(true))
        && smoke.get("ok") == Some(&json!(true))
        && (workspace_check.is_healthy() || global_check.is_healthy());

    Ok(json!({
        "status": if healthy { "ok" } else { "issues" },
        "alma_server": {
            "path": server,
            "exists": server_exists,
        },
        "database": {
            "path": db,
            "parent_writable": db_parent_ok,
            "store": store_report,
        },
        "mcp": {
            "workspace": {
                "path": workspace_config,
                "healthy": workspace_check.is_healthy(),
                "issues": workspace_check.issues,
            },
            "global": {
                "path": global_config,
                "healthy": global_check.is_healthy(),
                "issues": global_check.issues,
            },
        },
        "smoke_alma_get_reading": smoke,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alma_core::Store;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn build_report_returns_json_object() {
        let dir = std::env::temp_dir().join(format!(
            "alma-doctor-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("alma.db");
        let _store = Store::open(&db).unwrap();
        let report = build_report_for(&db).unwrap();
        assert!(report.get("status").is_some());
        assert!(report.get("database").is_some());
        for suffix in ["", "-wal", "-shm"] {
            std::fs::remove_file(format!("{}{suffix}", db.display())).ok();
        }
        std::fs::remove_dir(&dir).ok();
    }
}
