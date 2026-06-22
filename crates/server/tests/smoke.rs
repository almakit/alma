//! End-to-end MCP smoke over stdio.
//!
//! Drives the real `alma-server` binary one tool per process, all sharing a
//! single `ALMA_DB` on disk. Running each call in its own process is
//! deliberate: `rmcp` handles requests within one session concurrently, so a
//! single multi-call session cannot guarantee ordering. Separate processes
//! sharing the database also prove the change is persisted (the "another
//! harness sees it" property), not just held in memory.

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const SERVER_BIN: &str = env!("CARGO_BIN_EXE_alma-server");
const EXAMPLE_SEED: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/example-self.json"
);

fn unique_db_path() -> String {
    std::env::temp_dir()
        .join(format!("alma_smoke_{}.db", uuid::Uuid::new_v4()))
        .to_string_lossy()
        .into_owned()
}

fn remove_db(db: &str) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{db}{suffix}"));
    }
}

/// Spawns the server, runs a single `tools/call`, and returns the parsed tool
/// output (the inner JSON the tool serialized, not the JSON-RPC envelope).
fn call_tool(db: &str, name: &str, arguments: Value) -> Value {
    call_tool_with_env(db, &[], name, arguments)
}

fn call_tool_with_env(db: &str, env: &[(&str, &str)], name: &str, arguments: Value) -> Value {
    let message = call_raw(db, env, name, arguments);
    unwrap_tool_output(name, &message)
}

/// Drives the trusted admin surface by launching the binary with `--admin`.
fn call_admin_tool(db: &str, env: &[(&str, &str)], name: &str, arguments: Value) -> Value {
    let message = call_raw_with_args(db, env, &["--admin"], name, arguments);
    unwrap_tool_output(name, &message)
}

fn unwrap_tool_output(name: &str, message: &Value) -> Value {
    let text = message["result"]["content"][0]["text"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("no tool result for `{name}` in message:\n{message}"));
    serde_json::from_str(&text).expect("tool output is valid JSON")
}

/// Like [`call_tool_with_env`] but returns the raw JSON-RPC response message,
/// so tests can inspect transport-level errors (e.g. an unknown tool on the
/// agent surface).
fn call_raw(db: &str, env: &[(&str, &str)], name: &str, arguments: Value) -> Value {
    call_raw_with_args(db, env, &[], name, arguments)
}

fn call_raw_with_args(
    db: &str,
    env: &[(&str, &str)],
    args: &[&str],
    name: &str,
    arguments: Value,
) -> Value {
    let mut command = Command::new(SERVER_BIN);
    command
        .args(args)
        .env("ALMA_DB", db)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn alma-server");

    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0.0.0" }
        }
    });
    let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let call = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    });

    {
        let stdin = child.stdin.as_mut().expect("server stdin");
        writeln!(stdin, "{init}").expect("write initialize");
        writeln!(stdin, "{initialized}").expect("write initialized");
        writeln!(stdin, "{call}").expect("write tools/call");
    }
    drop(child.stdin.take());

    let output = child.wait_with_output().expect("server exits");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");

    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|message| message["id"] == json!(2))
        .unwrap_or_else(|| panic!("no response for `{name}` in stdout:\n{stdout}"))
}

#[test]
fn closed_loop_over_stdio_persists_across_processes() {
    let db = unique_db_path();
    let seeded = [("ALMA_SEED", EXAMPLE_SEED)];

    let view = call_tool_with_env(&db, &seeded, "alma_get_reading", json!({}));
    let before = view["facets"]["prefs.tone"]["confidence"]
        .as_f64()
        .expect("seeded prefs.tone confidence");

    let observed = call_tool(
        &db,
        "observe",
        json!({
            "dimension": "prefs.tone",
            "direction": "contradicts",
            "summary": "smoke: agent saw a tone shift"
        }),
    );
    assert_eq!(observed["observed"], "prefs.tone");

    let view_after = call_tool(&db, "alma_get_reading", json!({}));
    let after = view_after["facets"]["prefs.tone"]["confidence"]
        .as_f64()
        .expect("prefs.tone confidence after observe");
    assert!(
        after < before,
        "a contradicting observe in a separate process should lower confidence: {after} !< {before}"
    );

    let denied = call_tool(&db, "alma_get_reading", json!({ "dimensions": ["core"] }));
    assert_eq!(
        denied["code"], "SCOPE_EXCEEDED",
        "reading a non-default layer must be rejected by the default grant"
    );

    let audit = call_tool(&db, "audit", json!({}));
    let entries = audit.as_array().expect("audit returns an array");
    assert!(
        entries.len() >= 2,
        "expected the two successful reads in the audit log, got {}",
        entries.len()
    );
    assert!(
        entries.iter().all(|entry| entry["type"] == "view_served"),
        "audit must only contain served reads"
    );

    remove_db(&db);
}

const CLI_BIN: &str = env!("CARGO_BIN_EXE_alma");

/// Runs the human/admin CLI against the shared store and returns its stdout.
/// This is the out-of-band approval path a person uses (CLI or Companion);
/// the agent surface never sees it.
fn run_cli(db: &str, args: &[&str]) -> String {
    let output = Command::new(CLI_BIN)
        .env("ALMA_DB", db)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .expect("run alma cli");
    assert!(
        output.status.success(),
        "cli {args:?} failed with status {:?}",
        output.status
    );
    String::from_utf8(output.stdout).expect("utf8 cli stdout")
}

/// Extracts the one-time approval token the CLI prints after approval.
fn approval_token(cli_output: &str) -> String {
    cli_output
        .lines()
        .find_map(|line| line.strip_prefix("approval_token: "))
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("no approval_token in cli output:\n{cli_output}"))
}

#[test]
fn agent_record_facet_requires_human_approval_across_processes() {
    let db = unique_db_path();
    let no_seed = [("ALMA_NO_SEED", "1")];

    let before = call_tool_with_env(&db, &no_seed, "alma_get_reading", json!({}));
    assert!(
        before["facets"].get("craft.automation").is_none(),
        "fresh db should not have craft.automation yet"
    );

    let proposal = call_tool_with_env(
        &db,
        &no_seed,
        "alma_propose_facet",
        json!({
            "candidate_text": "I build automations in Rust with single responsibility",
            "reason": "stable professional preference stated in chat"
        }),
    );
    assert_eq!(proposal["proposed"], true);
    assert_eq!(proposal["dimension"], "craft.automation");
    assert!(proposal["confirmation_question"].is_string());
    let proposal_id = proposal["proposal_id"].as_str().expect("proposal_id");
    let approved_value = proposal["value"].clone();

    let unchanged = call_tool_with_env(&db, &no_seed, "alma_get_reading", json!({}));
    assert!(
        unchanged["facets"].get("craft.automation").is_none(),
        "proposal must not write before approval"
    );

    // Without a token the agent cannot persist the facet.
    let rejected = call_tool_with_env(
        &db,
        &no_seed,
        "alma_record_facet",
        json!({ "dimension": "craft.automation", "value": approved_value }),
    );
    assert_eq!(rejected["code"], "APPROVAL_REQUIRED");

    // The person approves out of band through the CLI and hands back the token.
    let token = approval_token(&run_cli(&db, &["approve-proposal", proposal_id]));

    let recorded = call_tool_with_env(
        &db,
        &no_seed,
        "alma_record_facet",
        json!({
            "dimension": "craft.automation",
            "value": approved_value,
            "approval_token": token,
        }),
    );
    assert_eq!(recorded["recorded"], "craft.automation");

    let after = call_tool_with_env(
        &db,
        &no_seed,
        "alma_get_reading",
        json!({ "question": "how should automations be built for this person?" }),
    );
    assert!(after["facets"].get("craft.automation").is_some());
    if let Some(focus) = after["focus"].as_array() {
        assert!(focus.iter().any(|dim| dim == "craft.automation"));
    }

    remove_db(&db);
}

/// Persists a facet through the full propose -> CLI approve -> redeem flow,
/// returning the agent's `alma_record_facet` result.
fn approve_and_record(db: &str, dimension: &str, value: Value, candidate: &str) -> Value {
    let no_seed = [("ALMA_NO_SEED", "1")];
    let proposal = call_tool_with_env(
        db,
        &no_seed,
        "alma_propose_facet",
        json!({
            "candidate_text": candidate,
            "dimension": dimension,
            "value": value,
            "reason": "stated preference"
        }),
    );
    let proposal_id = proposal["proposal_id"].as_str().expect("proposal_id");
    let token = approval_token(&run_cli(db, &["approve-proposal", proposal_id]));
    call_tool_with_env(
        db,
        &no_seed,
        "alma_record_facet",
        json!({ "dimension": dimension, "value": value, "approval_token": token }),
    )
}

#[test]
fn person_display_name_readable_under_default_grant() {
    let db = unique_db_path();

    let recorded = approve_and_record(
        &db,
        "person.display_name",
        json!("Buddy"),
        "My name is Buddy",
    );
    assert_eq!(recorded["recorded"], "person.display_name");

    let view = call_tool_with_env(
        &db,
        &[("ALMA_NO_SEED", "1")],
        "alma_get_reading",
        json!({ "dimensions": ["person.display_name"] }),
    );
    assert_eq!(
        view["facets"]["person.display_name"]["summary"],
        json!("Buddy")
    );

    remove_db(&db);
}

#[test]
fn spirituality_requires_explicit_scope() {
    let db = unique_db_path();
    let no_seed = [("ALMA_NO_SEED", "1")];

    // Under the default grant the agent cannot even stage a proposal for an
    // out-of-scope sensitive layer: the read-layer scope bounds the write path.
    let proposed = call_tool_with_env(
        &db,
        &no_seed,
        "alma_propose_facet",
        json!({
            "candidate_text": "Keep my spiritual beliefs private",
            "dimension": "spirituality.beliefs",
            "value": "private",
            "reason": "stated preference"
        }),
    );
    assert_eq!(proposed["code"], "SCOPE_EXCEEDED");

    // Reads of the layer are denied too.
    let denied = call_tool_with_env(
        &db,
        &no_seed,
        "alma_get_reading",
        json!({ "dimensions": ["spirituality.beliefs"] }),
    );
    assert_eq!(denied["code"], "SCOPE_EXCEEDED");

    remove_db(&db);
}

#[test]
fn agent_surface_cannot_issue_grants() {
    let db = unique_db_path();

    let response = call_raw(
        &db,
        &[("ALMA_NO_SEED", "1")],
        "issue_grant",
        json!({ "scopes": ["alma.core.read"], "purpose": "escalation" }),
    );
    assert!(
        response.get("error").is_some() && response.get("result").is_none(),
        "agent surface must reject the human-only issue_grant tool: {response}"
    );

    remove_db(&db);
}

#[test]
fn agent_surface_cannot_export_bundle() {
    let db = unique_db_path();

    let response = call_raw(
        &db,
        &[("ALMA_NO_SEED", "1")],
        "alma_export_bundle",
        json!({}),
    );
    assert!(
        response.get("error").is_some() && response.get("result").is_none(),
        "agent surface must reject the human-only alma_export_bundle tool: {response}"
    );

    remove_db(&db);
}

#[test]
fn admin_surface_can_issue_grants() {
    let db = unique_db_path();

    let grant = call_admin_tool(
        &db,
        &[("ALMA_NO_SEED", "1")],
        "issue_grant",
        json!({ "scopes": ["alma.core.read"], "purpose": "human admin" }),
    );
    assert!(
        grant.get("grant_id").is_some(),
        "admin surface must expose issue_grant: {grant}"
    );

    remove_db(&db);
}

fn dimension_keys(value: &Value) -> Vec<String> {
    value["dimensions"]
        .as_array()
        .expect("list_dimensions returns a dimensions array")
        .iter()
        .map(|dim| dim["key"].as_str().expect("dimension key").to_string())
        .collect()
}

#[test]
fn list_dimensions_routes_intent_across_themes_over_stdio() {
    let db = unique_db_path();
    let no_seed = [("ALMA_NO_SEED", "1")];

    let name = call_tool_with_env(
        &db,
        &no_seed,
        "list_dimensions",
        json!({ "query": "what is my name?" }),
    );
    assert_eq!(
        dimension_keys(&name).first().map(String::as_str),
        Some("person.display_name"),
        "a name question must rank person.display_name first"
    );

    for (query, expected) in [
        ("how should I answer?", "prefs.answer_structure"),
        ("what are my values?", "values.named"),
        ("how do I test my code?", "craft.testing"),
        ("what should I avoid?", "prefs.avoid"),
    ] {
        let out = call_tool_with_env(&db, &no_seed, "list_dimensions", json!({ "query": query }));
        assert!(
            dimension_keys(&out).contains(&expected.to_string()),
            "query {query:?} should surface {expected}: {:?}",
            dimension_keys(&out)
        );
    }

    remove_db(&db);
}

#[test]
fn list_dimensions_hides_sensitive_layers_from_the_default_grant() {
    let db = unique_db_path();
    let no_seed = [("ALMA_NO_SEED", "1")];

    let agent = call_tool_with_env(
        &db,
        &no_seed,
        "list_dimensions",
        json!({ "query": "what are my spiritual beliefs?" }),
    );
    assert!(
        !dimension_keys(&agent).contains(&"spirituality.beliefs".to_string()),
        "the default grant must not expose sensitive spirituality dimensions"
    );

    let admin = call_admin_tool(
        &db,
        &no_seed,
        "list_dimensions",
        json!({ "query": "what are my spiritual beliefs?" }),
    );
    assert!(
        dimension_keys(&admin).contains(&"spirituality.beliefs".to_string()),
        "the admin surface should see the full registry"
    );

    remove_db(&db);
}

#[test]
fn reading_unknown_dimension_returns_suggestions_over_stdio() {
    let db = unique_db_path();
    let no_seed = [("ALMA_NO_SEED", "1")];

    let out = call_tool_with_env(
        &db,
        &no_seed,
        "alma_get_reading",
        json!({ "dimensions": ["identity.name"] }),
    );
    assert_eq!(out["code"], "UNKNOWN_DIMENSION");
    let suggestions: Vec<&str> = out["suggestions"]
        .as_array()
        .expect("suggestions array")
        .iter()
        .map(|key| key.as_str().expect("suggestion key"))
        .collect();
    assert!(
        suggestions.contains(&"person.display_name"),
        "an off-registry name key should suggest person.display_name: {suggestions:?}"
    );

    remove_db(&db);
}
