//! `alma connect`: print, apply, check, and repair MCP host configuration.

use std::path::{Path, PathBuf};

use alma_support::mcp_config::{
    apply_mcp_config, check_mcp_config, claude_desktop_config_path, connect_snippet_text,
    cursor_config_path, McpConfigTarget,
};
use anyhow::{bail, Result};
use serde_json::json;

use super::{db_path, read_line, server_command_path};

/// Flags parsed from `alma connect <client> [flags]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectOptions {
    pub client: String,
    pub print_only: bool,
    pub apply: bool,
    pub check: bool,
    pub repair: bool,
    pub dry_run: bool,
    pub workspace: bool,
    pub global: bool,
}

impl ConnectOptions {
    /// Parses connect subcommand arguments after the client name.
    pub fn parse(client: &str, args: &[String]) -> Self {
        let mut opts = Self {
            client: client.to_string(),
            print_only: false,
            apply: false,
            check: false,
            repair: false,
            dry_run: false,
            workspace: false,
            global: false,
        };
        for arg in args {
            match arg.as_str() {
                "--print" => opts.print_only = true,
                "--apply" => opts.apply = true,
                "--check" => opts.check = true,
                "--repair" => opts.repair = true,
                "--dry-run" => opts.dry_run = true,
                "--workspace" => opts.workspace = true,
                "--global" => opts.global = true,
                _ => {}
            }
        }
        if !opts.apply && !opts.check && !opts.repair {
            opts.print_only = true;
        }
        opts
    }
}

/// Runs `alma connect` with the parsed options.
pub fn run(opts: ConnectOptions) -> Result<()> {
    let db = db_path();
    let server = server_command_path();
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    let cwd = std::env::current_dir()?;

    let target_label = match opts.client.as_str() {
        "cursor" => {
            if opts.global || (!opts.workspace && !opts.apply && opts.print_only) {
                "~/.cursor/mcp.json"
            } else if opts.workspace {
                ".cursor/mcp.json"
            } else {
                ".cursor/mcp.json or ~/.cursor/mcp.json"
            }
        }
        "claude" => "claude_desktop_config.json",
        other => bail!("unknown client '{other}' (use 'cursor' or 'claude')"),
    };

    if opts.print_only && !opts.apply && !opts.check && !opts.repair {
        println!(
            "{}",
            connect_snippet_text(target_label, &server.to_string_lossy(), &db)?
        );
        return Ok(());
    }

    let config_path = resolve_config_path(&opts, home.as_deref(), &cwd)?;

    if opts.check {
        return print_check(&config_path, &server, &db);
    }

    if opts.repair || opts.apply {
        let verb = if opts.repair { "repair" } else { "apply" };
        let result = apply_mcp_config(&config_path, &server.to_string_lossy(), &db, opts.dry_run)?;
        if opts.dry_run {
            println!(
                "dry-run: would {verb} Alma entry at {}",
                result.path.display()
            );
        } else if result.written {
            println!("{verb}d Alma MCP config at {}", result.path.display());
            if let Some(backup) = result.backup {
                println!("backup: {}", backup.display());
            }
            println!("Reload Cursor (Settings → MCP → refresh) to pick up changes.");
        }
        return Ok(());
    }

    Ok(())
}

fn resolve_config_path(opts: &ConnectOptions, home: Option<&Path>, cwd: &Path) -> Result<PathBuf> {
    match opts.client.as_str() {
        "cursor" => {
            let target = if opts.global {
                McpConfigTarget::Global
            } else {
                McpConfigTarget::Workspace
            };
            Ok(cursor_config_path(target, home, cwd))
        }
        "claude" => Ok(claude_desktop_config_path(home)),
        other => bail!("unknown client '{other}'"),
    }
}

fn print_check(config_path: &Path, server: &Path, db: &Path) -> Result<()> {
    let report = check_mcp_config(config_path, server, db);
    let status = if report.is_healthy() { "ok" } else { "issues" };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "path": config_path,
            "status": status,
            "config_readable": report.config_readable,
            "alma_entry_found": report.alma_entry_found,
            "command_exists": report.command_exists,
            "alma_db_matches": report.alma_db_matches,
            "issues": report.issues,
        }))?
    );
    if report.is_healthy() {
        Ok(())
    } else {
        bail!("MCP config check failed")
    }
}

/// Interactive target picker when applying without explicit --workspace/--global.
pub fn pick_cursor_target() -> Result<McpConfigTarget> {
    let choice = read_line(
        "Write MCP config to [w]orkspace .cursor/mcp.json or [g]lobal ~/.cursor/mcp.json? [w]: ",
    )?;
    Ok(if choice.eq_ignore_ascii_case("g") {
        McpConfigTarget::Global
    } else {
        McpConfigTarget::Workspace
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_print_mode() {
        let opts = ConnectOptions::parse("cursor", &[]);
        assert!(opts.print_only);
        assert!(!opts.apply);
    }

    #[test]
    fn run_print_mode_succeeds() {
        run(ConnectOptions::parse("cursor", &[])).unwrap();
    }

    #[test]
    fn resolve_config_path_global() {
        let opts = ConnectOptions::parse("cursor", &["--global".to_string()]);
        let home = std::path::Path::new("/home/u");
        let cwd = std::path::Path::new("/proj");
        let path = resolve_config_path(&opts, Some(home), cwd).unwrap();
        assert_eq!(path, home.join(".cursor").join("mcp.json"));
    }

    #[test]
    fn parse_collects_all_flags() {
        let opts = ConnectOptions::parse(
            "cursor",
            &[
                "--apply".to_string(),
                "--check".to_string(),
                "--repair".to_string(),
                "--dry-run".to_string(),
                "--workspace".to_string(),
                "--global".to_string(),
            ],
        );
        assert!(opts.apply && opts.check && opts.repair);
        assert!(opts.dry_run && opts.workspace && opts.global);
        assert!(!opts.print_only);
    }

    #[test]
    fn resolve_config_path_claude_and_unknown_client() {
        let home = std::path::Path::new("/home/u");
        let cwd = std::path::Path::new("/proj");

        let claude = ConnectOptions::parse("claude", &[]);
        assert!(resolve_config_path(&claude, Some(home), cwd).is_ok());

        let unknown = ConnectOptions::parse("nope", &[]);
        assert!(resolve_config_path(&unknown, Some(home), cwd).is_err());
    }

    #[test]
    fn print_check_reports_issues_for_missing_config() {
        let dir = std::env::temp_dir().join(format!("alma-connect-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join("missing-parent").join("mcp.json");
        let err = print_check(
            &path,
            std::path::Path::new("/bin/x"),
            std::path::Path::new("/y.db"),
        );
        assert!(err.is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
