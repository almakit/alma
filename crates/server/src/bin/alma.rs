//! Minimal local CLI for the self model.
//!
//! Reduces the friction of running Alma without an MCP client: `init` bootstraps
//! the store, `status`/`audit` inspect it, `revoke` manages consent,
//! `export`/`import` move a signed self between devices, `decay` runs
//! maintenance, `requests`/`approve`/`deny` handle out-of-band access, `key`
//! manages the signing identity, and `connect`/`setup` wire MCP hosts.

use std::path::{Path, PathBuf};

use alma_core::{export_self, import_self, ImportedSelf, SelfKey, Store};
use alma_support::boot;
use alma_support::keystore::{self, key_fingerprint, load_or_create_key, subject_id};
use alma_support::reset::{self, DeleteOptions, DeleteOutcome};
use anyhow::{anyhow, bail, Result};
use chrono::Utc;

#[path = "../cli/mod.rs"]
mod cli;

use cli::connect::{run as run_connect, ConnectOptions};
use cli::db_path;
use cli::doctor::run as run_doctor;
use cli::profile::edit as profile_edit;
use cli::setup::run as run_setup;

const DEFAULT_EXPORT_FILE: &str = "alma-export.jws";
const DEFAULT_AUDIT_LIMIT: usize = 20;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = args.first().map_or("status", String::as_str);

    match command {
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        "connect" => {
            let client = args.get(1).map_or("cursor", String::as_str);
            let flags: Vec<String> = args.iter().skip(2).cloned().collect();
            run_connect(ConnectOptions::parse(client, &flags))
        }
        "setup" | "quickstart" => {
            let client = args.get(1).map_or("cursor", String::as_str);
            run_setup(client)
        }
        "doctor" => run_doctor(),
        "delete" => run_delete(&args),
        "profile" => {
            let sub = args.get(1).map_or("edit", String::as_str);
            match sub {
                "edit" => profile_edit(),
                other => bail!("usage: alma profile edit (got '{other}')"),
            }
        }
        other => run_store_command(other, &args),
    }
}

/// Parsed flags for `alma delete`.
struct DeleteArgs {
    /// Skip the interactive `DELETE` confirmation (non-interactive use).
    assume_yes: bool,
    /// Preserve the signing identity (`keys/`).
    keep_key: bool,
}

fn parse_delete_args(args: &[String]) -> DeleteArgs {
    DeleteArgs {
        assume_yes: args.iter().any(|arg| arg == "--yes" || arg == "-y"),
        keep_key: args.iter().any(|arg| arg == "--keep-key"),
    }
}

/// Proceed only when explicitly waved through (`--yes`) or the person typed the
/// exact `DELETE` confirmation word.
#[must_use]
fn confirmed(assume_yes: bool, typed_answer: &str) -> bool {
    assume_yes || typed_answer.trim() == "DELETE"
}

/// Deletes the local Alma after a strong confirmation gate. Handled here (not in
/// [`run_store_command`]) so it never opens the store it is about to erase.
fn run_delete(args: &[String]) -> Result<()> {
    let opts = parse_delete_args(args);
    let path = db_path();
    announce_delete(&path, &opts);

    let answer = if opts.assume_yes {
        String::new()
    } else {
        cli::read_line("type DELETE to confirm: ")?
    };
    if !confirmed(opts.assume_yes, &answer) {
        println!("aborted (nothing deleted)");
        return Ok(());
    }

    let outcome = reset::delete_self(
        &path,
        DeleteOptions {
            delete_key: !opts.keep_key,
        },
    )?;
    report_delete(&outcome);
    Ok(())
}

fn announce_delete(path: &Path, opts: &DeleteArgs) {
    println!("This permanently deletes your local Alma. This cannot be undone.");
    println!("  store: {}", path.display());
    if opts.keep_key {
        println!("  keys:  kept (--keep-key)");
    } else {
        println!("  keys:  deleted (your signing identity will be reset)");
    }
    println!("Stop any running alma-server / MCP host first.");
    println!("Back up first with `alma export` if you want to keep a copy.");
}

fn report_delete(outcome: &DeleteOutcome) {
    if outcome.removed.is_empty() {
        println!("nothing to delete (no Alma found at that path)");
    } else {
        println!("deleted {} item(s):", outcome.removed.len());
        for path in &outcome.removed {
            println!("  {}", path.display());
        }
    }
    println!();
    println!("Start fresh anytime with `alma init` or by opening the Companion.");
    println!("Note: if ALMA_SEED is set, the next start repopulates from that seed.");
}

fn run_store_command(command: &str, args: &[String]) -> Result<()> {
    let store = Store::open(&db_path())?;
    match command {
        "init" => init(&store),
        "status" => print_status(&store),
        "audit" => print_audit(&store, parsed_limit(args)),
        "revoke" => {
            let grant_id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: alma revoke <grant_id>"))?;
            revoke(&store, grant_id)
        }
        "export" => {
            let out = args.get(1).map_or_else(default_export_path, PathBuf::from);
            export(&store, &keystore::key_path(&db_path()), &out)
        }
        "import" => {
            let input = first_positional(args)
                .ok_or_else(|| anyhow!("usage: alma import <file> [--merge]"))?;
            let merge = args.iter().any(|arg| arg == "--merge");
            import(&store, Path::new(input), merge)
        }
        "decay" => decay(&store),
        "proposals" => print_proposals(&store),
        "approve-proposal" => {
            let proposal_id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: alma approve-proposal <proposal_id>"))?;
            approve_proposal(&store, proposal_id)
        }
        "deny-proposal" => {
            let proposal_id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: alma deny-proposal <proposal_id>"))?;
            deny_proposal(&store, proposal_id)
        }
        "requests" => print_requests(&store),
        "approve" => {
            let request_id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: alma approve <request_id>"))?;
            approve(&store, request_id)
        }
        "deny" => {
            let request_id = args
                .get(1)
                .ok_or_else(|| anyhow!("usage: alma deny <request_id>"))?;
            deny(&store, request_id)
        }
        "key" => {
            let sub = args.get(1).map_or("show", String::as_str);
            key_command(sub)
        }
        other => {
            print_help();
            bail!("unknown command '{other}'")
        }
    }
}

fn first_positional(args: &[String]) -> Option<&str> {
    args.iter()
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .map(String::as_str)
}

fn decay(store: &Store) -> Result<()> {
    store.apply_decay(Utc::now())?;
    println!("decay applied");
    print_status(store)
}

fn print_requests(store: &Store) -> Result<()> {
    let requests = store.pending_requests()?;
    println!("{}", serde_json::to_string_pretty(&requests)?);
    Ok(())
}

fn print_proposals(store: &Store) -> Result<()> {
    let proposals = store.pending_proposals()?;
    println!("{}", serde_json::to_string_pretty(&proposals)?);
    Ok(())
}

fn approve_proposal(store: &Store, proposal_id: &str) -> Result<()> {
    let token = store.approve_proposal(proposal_id)?;
    println!("approved {proposal_id}");
    println!("approval_token: {token}");
    println!("hand this token to the agent to redeem via alma_record_facet");
    Ok(())
}

fn deny_proposal(store: &Store, proposal_id: &str) -> Result<()> {
    store.deny_proposal(proposal_id)?;
    println!("denied {proposal_id}");
    Ok(())
}

fn approve(store: &Store, request_id: &str) -> Result<()> {
    let grant = store.approve_request(request_id)?;
    println!("approved {request_id} -> grant {}", grant.grant_id);
    Ok(())
}

fn deny(store: &Store, request_id: &str) -> Result<()> {
    store.deny_request(request_id)?;
    println!("denied {request_id}");
    Ok(())
}

fn key_command(sub: &str) -> Result<()> {
    let path = keystore::key_path(&db_path());
    match sub {
        "show" => {
            println!("{}", keystore::key_show(&path)?);
            Ok(())
        }
        "rotate" => {
            let key = keystore::rotate_key(&path)?;
            println!("rotated -> key {}", key_fingerprint(&key.public_bytes()));
            Ok(())
        }
        other => bail!("usage: alma key <show|rotate> (got '{other}')"),
    }
}

fn init(store: &Store) -> Result<()> {
    let outcome = boot::bootstrap_store(store, None)?;
    let message = if outcome.seeded {
        "initialized (seeded from ALMA_SEED)"
    } else if outcome.was_empty {
        "initialized (empty self)"
    } else {
        "initialized (existing event log kept)"
    };
    println!("{message}");
    print_status(store)
}

fn print_status(store: &Store) -> Result<()> {
    let events = store.count()?;
    let facets = store.read_facets(None)?.len();
    let hypotheses = store.pending_hypotheses()?.len();
    let grants = store.active_grants()?.len();
    println!("events:        {events}");
    println!("facets:        {facets} ({hypotheses} awaiting confirmation)");
    println!("active grants: {grants}");
    Ok(())
}

fn print_audit(store: &Store, limit: usize) -> Result<()> {
    let entries = store.audit(limit)?;
    println!("{}", serde_json::to_string_pretty(&entries)?);
    Ok(())
}

fn revoke(store: &Store, grant_id: &str) -> Result<()> {
    store.revoke_grant(grant_id)?;
    println!("revoked {grant_id}");
    Ok(())
}

fn export(store: &Store, key_path: &Path, out: &Path) -> Result<()> {
    let key = load_or_create_key(key_path)?;
    let count = export_to(store, &key, out)?;
    println!(
        "exported {count} events to {} (signed with key {})",
        out.display(),
        key_fingerprint(&key.public_bytes())
    );
    Ok(())
}

fn export_to(store: &Store, key: &SelfKey, out: &Path) -> Result<usize> {
    let events = store.list_ordered()?;
    let envelope = export_self(&events, &subject_id(store)?, key, Utc::now())?;
    std::fs::write(out, envelope)?;
    Ok(events.len())
}

fn import(store: &Store, input: &Path, merge: bool) -> Result<()> {
    let (imported, applied) = import_from(store, input, merge)?;
    let verb = if merge { "merged" } else { "imported" };
    println!(
        "{verb} {applied} events (subject {}, key {})",
        imported.meta.subject_id,
        key_fingerprint(&imported.public_key)
    );
    print_status(store)
}

fn import_from(store: &Store, input: &Path, merge: bool) -> Result<(ImportedSelf, usize)> {
    let envelope = std::fs::read_to_string(input)?;
    let imported = import_self(&envelope)?;
    let applied = if merge {
        store.import_events_merge(&imported.events)?
    } else {
        store.import_events(&imported.events)?
    };
    Ok((imported, applied))
}

fn default_export_path() -> PathBuf {
    PathBuf::from(DEFAULT_EXPORT_FILE)
}

fn parsed_limit(args: &[String]) -> usize {
    args.get(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(DEFAULT_AUDIT_LIMIT)
}

fn print_help() {
    println!("alma - local self model CLI");
    println!();
    println!("usage:");
    println!("  alma quickstart [cursor]    guided setup: profile + connect + smoke");
    println!("  alma setup [cursor]         same as quickstart");
    println!("  alma doctor                 diagnose binaries, DB, MCP, and alma_get_reading");
    println!("  alma profile edit           write/open alma-profile-template.md");
    println!("  alma init                   bootstrap the store (seed + default grant)");
    println!("  alma status                 show event/facet/grant counts");
    println!("  alma audit [limit]          print recent reads");
    println!("  alma revoke <grant_id>      revoke a grant");
    println!(
        "  alma export [file]          write a signed, portable Alma export (default alma-export.jws)"
    );
    println!(
        "  alma import <file> [--merge]  verify and replay a self export (empty store, or merge)"
    );
    println!("  alma decay                  apply due time decay to facets");
    println!("  alma proposals              list pending save proposals awaiting approval");
    println!(
        "  alma approve-proposal <id>  approve a save proposal and mint a one-time approval token"
    );
    println!("  alma deny-proposal <id>     deny a pending save proposal");
    println!("  alma requests               list pending access requests");
    println!("  alma approve <id>           approve a pending access request (issues a grant)");
    println!("  alma deny <id>              deny a pending access request");
    println!("  alma key <show|rotate>      show or rotate the signing key");
    println!(
        "  alma delete [--yes] [--keep-key]  permanently delete your local Alma (store + keys)"
    );
    println!(
        "  alma connect <cursor|claude> [--print|--apply|--check|--repair] [--global|--workspace]"
    );
    println!();
    println!("environment:");
    println!("  ALMA_DB       path to the SQLite store (default ~/.alma/alma.db)");
    println!(
        "  ALMA_SEED     JSON seed file to populate an empty store (a new self is blank by default)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alma_support::mcp_config::connect_snippet_text;
    use cli::server_command_path;
    use keystore::KEY_FILE_MODE;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn init_seeds_and_ensures_a_grant() {
        let store = Store::open_in_memory().unwrap();
        init(&store).unwrap();
        assert!(store.count().unwrap() > 0);
        assert_eq!(store.active_grants().unwrap().len(), 1);
    }

    #[test]
    fn connect_snippet_supports_known_clients() {
        let db = db_path();
        let server = server_command_path();
        let snippet =
            connect_snippet_text(".cursor/mcp.json", &server.to_string_lossy(), &db).unwrap();
        assert!(snippet.contains("mcpServers"));
        assert!(snippet.contains("ALMA_DB"));
    }

    #[test]
    fn parsed_limit_defaults_when_absent_or_invalid() {
        assert_eq!(parsed_limit(&["audit".to_string()]), DEFAULT_AUDIT_LIMIT);
        assert_eq!(
            parsed_limit(&["audit".to_string(), "x".to_string()]),
            DEFAULT_AUDIT_LIMIT
        );
        assert_eq!(parsed_limit(&["audit".to_string(), "5".to_string()]), 5);
    }

    fn temp_path(name: &str) -> PathBuf {
        let unique = format!("alma-test-{}-{name}", uuid::Uuid::new_v4());
        std::env::temp_dir().join(unique)
    }

    #[test]
    fn load_or_create_key_persists_and_reloads_the_same_key() {
        let path = temp_path("key");
        let created = load_or_create_key(&path).unwrap();
        let reloaded = load_or_create_key(&path).unwrap();
        assert_eq!(created.public_bytes(), reloaded.public_bytes());
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            KEY_FILE_MODE
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn export_then_import_round_trips_into_a_fresh_store() {
        let source = Store::open_in_memory().unwrap();
        init(&source).unwrap();
        let key = SelfKey::generate().unwrap();
        let file = temp_path("export.jws");
        let exported = export_to(&source, &key, &file).unwrap();

        let fresh = Store::open_in_memory().unwrap();
        let (imported, applied) = import_from(&fresh, &file, false).unwrap();

        assert_eq!(applied, exported);
        assert_eq!(imported.events.len(), exported);
        assert_eq!(
            fresh.read_facets(None).unwrap(),
            source.read_facets(None).unwrap()
        );
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn import_rejects_a_tampered_export() {
        let source = Store::open_in_memory().unwrap();
        init(&source).unwrap();
        let key = SelfKey::generate().unwrap();
        let file = temp_path("tampered.jws");
        export_to(&source, &key, &file).unwrap();
        let mut envelope = std::fs::read_to_string(&file).unwrap();
        envelope.insert(0, 'x');
        std::fs::write(&file, envelope).unwrap();

        let fresh = Store::open_in_memory().unwrap();
        assert!(import_from(&fresh, &file, false).is_err());
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn key_fingerprint_is_eight_hex_chars() {
        let fingerprint = key_fingerprint(&[0xab; 32]);
        assert_eq!(fingerprint, "abababab");
    }

    #[test]
    fn rotate_key_changes_fingerprint_and_archives_the_old_key() {
        let path = temp_path("rotate");
        let original = load_or_create_key(&path).unwrap();
        let rotated = keystore::rotate_key(&path).unwrap();
        assert_ne!(original.public_bytes(), rotated.public_bytes());

        let archives: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{}.", path.file_name().unwrap().to_string_lossy()))
            })
            .collect();
        assert_eq!(archives.len(), 1);
        assert_eq!(
            std::fs::metadata(archives[0].path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            KEY_FILE_MODE
        );

        for archive in archives {
            std::fs::remove_file(archive.path()).ok();
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn import_merge_into_a_seeded_store_dedupes() {
        let source = Store::open_in_memory().unwrap();
        init(&source).unwrap();
        let key = SelfKey::generate().unwrap();
        let file = temp_path("merge.jws");
        export_to(&source, &key, &file).unwrap();

        let target = Store::open_in_memory().unwrap();
        init(&target).unwrap();
        let before = target.count().unwrap();
        let (_, first_applied) = import_from(&target, &file, true).unwrap();
        let after_first = target.count().unwrap();
        assert!(after_first >= before);

        let (_, second_applied) = import_from(&target, &file, true).unwrap();
        assert!(first_applied >= second_applied);
        assert_eq!(second_applied, 0);
        assert_eq!(target.count().unwrap(), after_first);
        std::fs::remove_file(&file).ok();
    }

    #[test]
    fn decay_then_status_and_audit_report_cleanly() {
        let store = Store::open_in_memory().unwrap();
        init(&store).unwrap();
        decay(&store).unwrap();
        print_status(&store).unwrap();
        print_audit(&store, 5).unwrap();
        print_requests(&store).unwrap();
    }

    #[test]
    fn approve_clears_a_pending_request() {
        let store = Store::open_in_memory().unwrap();
        let request_id = store
            .request_access(
                vec!["alma.identity.read".to_string()],
                "coaching".to_string(),
                None,
                None,
            )
            .unwrap();
        assert_eq!(store.pending_requests().unwrap().len(), 1);

        approve(&store, &request_id).unwrap();
        assert!(store.pending_requests().unwrap().is_empty());
    }

    #[test]
    fn approve_proposal_mints_a_token_and_clears_the_pending_proposal() {
        let store = Store::open_in_memory().unwrap();
        let proposal = store
            .propose_facet("craft.testing", json!("unit tests"), "stated preference")
            .unwrap();
        assert_eq!(store.pending_proposals().unwrap().len(), 1);

        approve_proposal(&store, &proposal.proposal_id).unwrap();
        assert!(store.pending_proposals().unwrap().is_empty());

        let facet = store
            .record_facet_with_token(
                "craft.testing",
                &json!("unit tests"),
                &store
                    .approve_proposal(
                        &store
                            .propose_facet("craft.testing", json!("unit tests"), "again")
                            .unwrap()
                            .proposal_id,
                    )
                    .unwrap(),
                Utc::now(),
            )
            .unwrap();
        assert_eq!(facet.dimension, "craft.testing");
    }

    #[test]
    fn deny_proposal_clears_a_pending_proposal() {
        let store = Store::open_in_memory().unwrap();
        let proposal = store
            .propose_facet("craft.testing", json!("unit tests"), "stated preference")
            .unwrap();

        deny_proposal(&store, &proposal.proposal_id).unwrap();
        assert!(store.pending_proposals().unwrap().is_empty());
    }

    #[test]
    fn print_proposals_runs_with_a_pending_proposal() {
        let store = Store::open_in_memory().unwrap();
        store
            .propose_facet("craft.testing", json!("unit tests"), "stated preference")
            .unwrap();
        print_proposals(&store).unwrap();
    }

    #[test]
    fn deny_clears_a_pending_request() {
        let store = Store::open_in_memory().unwrap();
        let request_id = store
            .request_access(
                vec!["alma.identity.read".to_string()],
                "coaching".to_string(),
                None,
                None,
            )
            .unwrap();

        deny(&store, &request_id).unwrap();
        assert!(store.pending_requests().unwrap().is_empty());
    }

    #[test]
    fn revoke_removes_the_default_grant() {
        let store = Store::open_in_memory().unwrap();
        store.ensure_default_grant().unwrap();
        let grant_id = store.active_grants().unwrap()[0].grant_id.clone();

        revoke(&store, &grant_id).unwrap();
        assert!(store.active_grants().unwrap().is_empty());
    }

    #[test]
    fn first_positional_skips_flags() {
        let args = vec![
            "import".to_string(),
            "--merge".to_string(),
            "export.jws".to_string(),
        ];
        assert_eq!(first_positional(&args), Some("export.jws"));
        assert_eq!(first_positional(&["import".to_string()]), None);
    }

    #[test]
    fn default_export_path_uses_the_default_file() {
        assert_eq!(default_export_path(), PathBuf::from(DEFAULT_EXPORT_FILE));
    }

    #[test]
    fn print_help_runs() {
        print_help();
    }

    #[test]
    fn parse_delete_args_reads_flags() {
        let none = parse_delete_args(&["delete".to_string()]);
        assert!(!none.assume_yes);
        assert!(!none.keep_key);

        let both = parse_delete_args(&[
            "delete".to_string(),
            "--yes".to_string(),
            "--keep-key".to_string(),
        ]);
        assert!(both.assume_yes);
        assert!(both.keep_key);

        assert!(parse_delete_args(&["delete".to_string(), "-y".to_string()]).assume_yes);
    }

    #[test]
    fn confirmed_requires_the_exact_word_or_assume_yes() {
        assert!(confirmed(true, ""));
        assert!(confirmed(false, "DELETE"));
        assert!(confirmed(false, "  DELETE  "));
        assert!(!confirmed(false, "delete"));
        assert!(!confirmed(false, "no"));
    }

    #[test]
    fn delete_then_bootstrap_yields_a_fresh_blank_self() {
        let dir = std::env::temp_dir().join(format!("alma-delete-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("alma.db");

        {
            let store = Store::open(&db).unwrap();
            init(&store).unwrap();
            store
                .record_facet("identity.role", json!("builder"))
                .unwrap();
            assert!(!store.read_facets(None).unwrap().is_empty());
        }
        assert!(db.exists());

        let outcome = reset::delete_self(&db, DeleteOptions::default()).unwrap();
        assert!(outcome.removed.contains(&db));
        assert!(!db.exists());

        let store = Store::open(&db).unwrap();
        boot::bootstrap_store(&store, None).unwrap();
        assert!(store.read_facets(None).unwrap().is_empty());
        assert_eq!(store.active_grants().unwrap().len(), 1);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn report_delete_handles_empty_and_populated_outcomes() {
        report_delete(&DeleteOutcome::default());
        report_delete(&DeleteOutcome {
            removed: vec![PathBuf::from("/tmp/alma.db")],
            missing: vec![],
        });
    }
}
