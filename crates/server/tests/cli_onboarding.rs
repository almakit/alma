//! CLI onboarding integration tests (connect apply + MCP smoke).

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use alma_support::mcp_config::{apply_mcp_config, check_mcp_config, merge_alma_entry};
use alma_support::mcp_smoke::smoke_alma_get_reading;
use serde_json::json;

const SERVER_BIN: &str = env!("CARGO_BIN_EXE_alma-server");

fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("alma-cli-{name}-{nanos}"))
}

#[test]
fn connect_apply_then_check_and_smoke_alma_get_reading() {
    let dir = temp_dir("apply");
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("alma.db");
    let config = dir.join("mcp.json");

    let server = PathBuf::from(SERVER_BIN);
    assert!(server.exists(), "alma-server binary must exist for smoke");

    let result = apply_mcp_config(&config, &server.to_string_lossy(), &db, false).unwrap();
    assert!(result.written);

    let report = check_mcp_config(&config, &server, &db);
    assert!(report.is_healthy(), "{:?}", report.issues);

    let view = smoke_alma_get_reading(&server, &db).expect("alma_get_reading smoke");
    assert!(view.get("facets").is_some());

    std::fs::remove_file(&config).ok();
    if let Some(backup) = result.backup {
        std::fs::remove_file(backup).ok();
    }
    for suffix in ["", "-wal", "-shm"] {
        std::fs::remove_file(format!("{}{suffix}", db.display())).ok();
    }
    std::fs::remove_dir(&dir).ok();
}

#[test]
fn merge_alma_entry_includes_env_db() {
    let merged = merge_alma_entry(
        &json!({}),
        "/bin/alma-server",
        std::path::Path::new("/x.db"),
    )
    .unwrap();
    assert_eq!(merged["mcpServers"]["alma"]["env"]["ALMA_DB"], "/x.db");
}
