//! `alma setup` / `alma quickstart`: guided first-run wizard.

use alma_core::onboarding::{interview_for, OnboardingTrack};
use alma_core::Store;
use alma_support::mcp_config::{apply_mcp_config, cursor_config_path};
use alma_support::mcp_smoke::smoke_alma_get_reading;
use anyhow::{bail, Result};
use serde_json::Value;

use super::connect::pick_cursor_target;
use super::{db_path, ensure_db_parent, parse_yes_no, read_line, server_command_path};

/// Runs the interactive setup wizard for a host client (today: `cursor`).
pub fn run(client: &str) -> Result<()> {
    if client != "cursor" {
        bail!("setup currently supports `cursor` only (got '{client}')");
    }

    let db = db_path();
    let server = server_command_path();
    ensure_db_parent(&db)?;

    println!("Alma setup — create your self and connect Cursor\n");

    if !server.exists() {
        println!("Warning: alma-server not found at {}.", server.display());
        println!("Build first: cd alma && cargo build --release\n");
    } else {
        println!("Found alma-server at {}", server.display());
    }
    println!("Database: {}\n", db.display());

    let store = Store::open(&db)?;
    let event_count = store.count()?;
    if event_count == 0 {
        println!("Starting with an empty self.\n");
    } else {
        println!("Existing self found ({event_count} events). Skipping bootstrap.\n");
    }

    if should_run_terminal_onboarding(&store)? {
        run_terminal_onboarding(&store)?;
    }

    store.rebuild()?;
    store.ensure_default_grant()?;

    let target = pick_cursor_target()?;
    let home = std::env::var("HOME").ok().map(std::path::PathBuf::from);
    let cwd = std::env::current_dir()?;
    let config_path = cursor_config_path(target, home.as_deref(), &cwd);

    let apply = parse_yes_no(
        &read_line(&format!(
            "Write Cursor MCP config to {}? [Y/n]: ",
            config_path.display()
        ))?,
        true,
    );
    if apply {
        let result = apply_mcp_config(&config_path, &server.to_string_lossy(), &db, false)?;
        println!("Wrote {}", result.path.display());
        if let Some(backup) = result.backup {
            println!("Backup: {}", backup.display());
        }
    }

    println!("\nRunning MCP smoke test (alma_get_reading)...");
    match smoke_alma_get_reading(&server, &db) {
        Ok(view) => {
            let facets = view
                .get("facets")
                .and_then(Value::as_object)
                .map_or(0, serde_json::Map::len);
            println!("Alma is connected — alma_get_reading returned {facets} facet(s).");
            println!(
                "Reload Cursor (Settings → MCP → refresh), then ask your agent to use alma_get_reading."
            );
        }
        Err(err) => {
            println!("Smoke test failed: {err}");
            println!("Try: alma doctor");
        }
    }

    println!("\nOptional: run `alma-companion` to review facets and export a Reading.");
    Ok(())
}

fn should_run_terminal_onboarding(store: &Store) -> Result<bool> {
    let facets = store.read_facets(None)?;
    if !facets.is_empty() {
        return Ok(false);
    }
    Ok(parse_yes_no(
        &read_line("Answer a few questions now to build your profile? [Y/n]: ")?,
        true,
    ))
}

fn run_terminal_onboarding(store: &Store) -> Result<()> {
    let track_input = read_line("Fast (6 questions) or full? [f/F]: ")?;
    let track = if track_input.eq_ignore_ascii_case("f") {
        OnboardingTrack::Fast
    } else {
        OnboardingTrack::Full
    };
    let prompts = interview_for(track);
    println!();

    for (index, prompt) in prompts.iter().enumerate() {
        println!("({}/{}) {}", index + 1, prompts.len(), prompt.question);
        println!("  → {}", prompt.dimension);
        let answer = read_line("> ")?;
        if answer.is_empty() {
            continue;
        }
        store.record_facet(prompt.dimension, Value::String(answer))?;
    }

    println!("\nRecorded your answers as self-reports.\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_yes_defaults() {
        assert!(parse_yes_no("", true));
        assert!(!parse_yes_no("n", true));
    }
}
