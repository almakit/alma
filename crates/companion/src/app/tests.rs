use super::*;
use alma_core::model::{Event, ValueType};
use serde_json::json;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::empty())
}

fn app_with_facets() -> App {
    let store = Store::open_in_memory().unwrap();
    for (dimension, value) in [
        ("identity.role", json!("builder")),
        ("prefs.tone", json!("direct")),
        ("values.named", json!("honesty")),
    ] {
        store
            .append(&Event::claim_created(
                "s",
                dimension,
                value,
                ValueType::Narrative,
            ))
            .unwrap();
    }
    store.rebuild().unwrap();
    App::from_store(store, PathBuf::from("."), PathBuf::from("./keys/ed25519")).unwrap()
}

#[test]
fn tab_cycles_forward_and_back() {
    let mut app = app_with_facets();
    assert_eq!(app.tab, Tab::Facets);
    app.handle_key(key(KeyCode::Tab)).unwrap();
    assert_eq!(app.tab, Tab::Reading);
    app.handle_key(key(KeyCode::BackTab)).unwrap();
    assert_eq!(app.tab, Tab::Facets);
}

#[test]
fn quit_keys_set_the_flag() {
    let mut app = app_with_facets();
    app.handle_key(key(KeyCode::Char('q'))).unwrap();
    assert!(app.should_quit);
}

#[test]
fn selection_moves_and_clamps() {
    let mut app = app_with_facets();
    assert_eq!(app.selected, 0);
    app.move_selection(-1);
    assert_eq!(app.selected, 0);
    app.move_selection(100);
    assert_eq!(app.selected, app.filtered().len() - 1);
}

#[test]
fn layer_filter_narrows_facets() {
    let mut app = app_with_facets();
    assert_eq!(app.filtered().len(), 3);
    while app.active_layer() != "prefs" {
        app.cycle_layer();
    }
    let filtered = app.filtered();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].dimension, "prefs.tone");
}

#[test]
fn self_report_adds_a_facet_through_the_kernel() {
    let mut app = app_with_facets();
    let before = app.facets.len();
    app.handle_key(key(KeyCode::Char('a'))).unwrap();
    assert_eq!(app.overlay, Overlay::SelfReport);
    for c in "craft.style".chars() {
        app.handle_key(key(KeyCode::Char(c))).unwrap();
    }
    app.handle_key(key(KeyCode::Tab)).unwrap();
    for c in "pragmatic".chars() {
        app.handle_key(key(KeyCode::Char(c))).unwrap();
    }
    app.handle_key(key(KeyCode::Enter)).unwrap();
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.facets.len(), before + 1);
    assert!(app.facets.iter().any(|f| f.dimension == "craft.style"));
}

#[test]
fn self_report_requires_both_fields() {
    let mut app = app_with_facets();
    app.handle_key(key(KeyCode::Char('a'))).unwrap();
    app.handle_key(key(KeyCode::Enter)).unwrap();
    assert_eq!(app.overlay, Overlay::SelfReport);
    assert!(app.status.contains("required"));
}

#[test]
fn confirming_a_hypothesis_raises_confidence() {
    let store = Store::open_in_memory().unwrap();
    store
        .cold_start(r#"[{"dimension":"state.goal","value":"ship","source":"prior:big_five"}]"#)
        .unwrap();
    store.rebuild().unwrap();
    let mut app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    let facet = app.selected_facet().unwrap();
    assert_eq!(facet.status, Status::Hypothesis);
    let before = facet.confidence;

    app.handle_key(key(KeyCode::Enter)).unwrap();
    assert_eq!(app.overlay, Overlay::Detail);
    app.handle_key(key(KeyCode::Char('y'))).unwrap();

    let after = app
        .facets
        .iter()
        .find(|f| f.dimension == "state.goal")
        .unwrap();
    assert!(after.confidence > before);
}

#[test]
fn fast_onboarding_records_fast_track_facets() {
    let store = Store::open_in_memory().unwrap();
    let mut app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    app.overlay = Overlay::None;
    app.handle_key(key(KeyCode::Char('o'))).unwrap();
    app.handle_key(key(KeyCode::Char('f'))).unwrap();

    let prompt_count = interview_for(OnboardingTrack::Fast).len();
    for i in 0..prompt_count {
        for c in format!("answer {i}").chars() {
            app.handle_key(key(KeyCode::Char(c))).unwrap();
        }
        app.handle_key(key(KeyCode::Enter)).unwrap();
    }
    app.handle_key(key(KeyCode::Char('y'))).unwrap();
    assert_eq!(app.facets.len(), prompt_count);
}

#[test]
fn empty_store_opens_welcome_overlay() {
    let store = Store::open_in_memory().unwrap();
    let app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    assert_eq!(app.overlay, Overlay::Welcome);
}

#[test]
fn onboarding_commits_collected_answers() {
    let store = Store::open_in_memory().unwrap();
    let mut app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    app.handle_key(key(KeyCode::Char('o'))).unwrap();
    assert_eq!(app.overlay, Overlay::Onboarding);
    app.handle_key(key(KeyCode::Char('c'))).unwrap();

    let prompt_count = interview().len();
    for i in 0..prompt_count {
        for c in format!("answer {i}").chars() {
            app.handle_key(key(KeyCode::Char(c))).unwrap();
        }
        app.handle_key(key(KeyCode::Enter)).unwrap();
    }
    assert!(app.onboarding().unwrap().is_preview());
    app.handle_key(key(KeyCode::Char('y'))).unwrap();
    assert!(matches!(app.overlay, Overlay::Message(_)));
    assert_eq!(app.facets.len(), prompt_count);
}

#[test]
fn export_reading_writes_a_block() {
    let app = app_with_facets();
    let path = std::env::temp_dir().join(format!("alma-reading-{}.md", uuid::Uuid::new_v4()));
    app.write_reading_to(&path).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("# Reading"));
    std::fs::remove_file(&path).ok();
}

#[test]
fn export_self_round_trips_events() {
    let app = app_with_facets();
    let key = alma_core::SelfKey::generate().unwrap();
    let path = std::env::temp_dir().join(format!("alma-self-{}.jws", uuid::Uuid::new_v4()));
    let count = app.export_self_to(&key, &path).unwrap();
    assert!(count > 0);
    let envelope = std::fs::read_to_string(&path).unwrap();
    let imported = alma_core::import_self(&envelope).unwrap();
    assert_eq!(imported.events.len(), count);
    std::fs::remove_file(&path).ok();
}

#[test]
fn validate_dimension_rejects_bad_shapes() {
    assert!(validate_dimension("prefs").is_err());
    assert!(validate_dimension("unknown.role").is_err());
    assert!(validate_dimension("prefs.tone").is_ok());
}

#[test]
fn self_report_preset_cycles_professional_dimensions() {
    let mut app = app_with_facets();
    app.handle_key(key(KeyCode::Char('a'))).unwrap();
    app.handle_key(key(KeyCode::Char('p'))).unwrap();
    assert_eq!(app.self_report_form().dimension, "craft.code_style");
    app.handle_key(key(KeyCode::Char('p'))).unwrap();
    assert_eq!(app.self_report_form().dimension, "craft.testing");
}

#[test]
fn resolve_profile_path_is_relative_to_data_dir() {
    let path = resolve_profile_path(Path::new("/data"), "profile.md");
    assert_eq!(path, PathBuf::from("/data/profile.md"));
}

#[test]
fn profile_import_commits_hypotheses() {
    let dir = std::env::temp_dir().join(format!("alma-profile-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let profile = dir.join("profile.md");
    std::fs::write(
        &profile,
        "## identity.role\nbuilder\n\n## prefs.tone\ndirect\n",
    )
    .unwrap();

    let store = Store::open_in_memory().unwrap();
    let mut app = App::from_store(store, dir.clone(), dir.join("keys/ed25519")).unwrap();
    app.handle_key(key(KeyCode::Char('i'))).unwrap();
    for c in "profile.md".chars() {
        app.handle_key(key(KeyCode::Char(c))).unwrap();
    }
    app.handle_key(key(KeyCode::Enter)).unwrap();
    assert!(app.profile_import().unwrap().is_preview());
    app.handle_key(key(KeyCode::Char('y'))).unwrap();

    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(app.facets.len(), 2);
    assert!(app.facets.iter().all(|f| f.status == Status::Hypothesis));

    std::fs::remove_file(&profile).ok();
    std::fs::remove_dir(&dir).ok();
}

#[test]
fn consent_approves_pending_request() {
    let store = Store::open_in_memory().unwrap();
    let request_id = store
        .request_access(
            vec!["alma.prefs.read".to_string()],
            "coach".to_string(),
            Some(7),
            Some("session".to_string()),
        )
        .unwrap();
    let mut app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    app.overlay = Overlay::None;
    app.tab = Tab::Consent;
    app.handle_key(key(KeyCode::Char('y'))).unwrap();
    assert!(app.pending_requests.is_empty());
    assert!(app.status.contains(&format!("approved {request_id}")));
}

#[test]
fn consent_denies_pending_request() {
    let store = Store::open_in_memory().unwrap();
    let request_id = store
        .request_access(
            vec!["alma.craft.read".to_string()],
            "review".to_string(),
            None,
            None,
        )
        .unwrap();
    let mut app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    app.overlay = Overlay::None;
    app.tab = Tab::Consent;
    app.handle_key(key(KeyCode::Char('n'))).unwrap();
    assert!(app.pending_requests.is_empty());
    assert!(app.status.contains(&format!("denied {request_id}")));
}

fn app_with_proposal() -> (App, String) {
    let store = Store::open_in_memory().unwrap();
    let proposal = store
        .propose_facet("prefs.tone", json!("direct"), "stated preference")
        .unwrap();
    let mut app = App::from_store(store, PathBuf::from("."), PathBuf::from("./k")).unwrap();
    app.overlay = Overlay::None;
    app.tab = Tab::Consent;
    (app, proposal.proposal_id)
}

#[test]
fn consent_approves_a_proposal_and_surfaces_the_token() {
    let (mut app, proposal_id) = app_with_proposal();
    assert_eq!(app.pending_proposals.len(), 1);

    app.handle_key(key(KeyCode::Char(' '))).unwrap();
    assert_eq!(app.consent_focus, ConsentFocus::Proposals);
    app.handle_key(key(KeyCode::Char('y'))).unwrap();

    assert!(app.pending_proposals.is_empty());
    assert!(app
        .status
        .contains(&format!("approved proposal {proposal_id}")));
    match &app.overlay {
        Overlay::Message(text) => assert!(
            text.contains("token"),
            "approval should surface the minted token: {text}"
        ),
        other => panic!("expected a token message overlay, got {other:?}"),
    }
}

#[test]
fn consent_denies_a_proposal() {
    let (mut app, proposal_id) = app_with_proposal();
    app.handle_key(key(KeyCode::Char(' '))).unwrap();
    app.handle_key(key(KeyCode::Char('n'))).unwrap();
    assert!(app.pending_proposals.is_empty());
    assert!(app
        .status
        .contains(&format!("denied proposal {proposal_id}")));
}

#[test]
fn proposal_detail_overlay_opens_and_approves() {
    let (mut app, _id) = app_with_proposal();
    app.handle_key(key(KeyCode::Char(' '))).unwrap();
    app.handle_key(key(KeyCode::Enter)).unwrap();
    assert_eq!(app.overlay, Overlay::ProposalDetail);
    assert!(app.proposal_detail().is_some());

    app.handle_key(key(KeyCode::Char('y'))).unwrap();
    assert!(app.pending_proposals.is_empty());
    assert!(matches!(app.overlay, Overlay::Message(_)));
}

#[test]
fn proposal_detail_overlay_denies() {
    let (mut app, proposal_id) = app_with_proposal();
    app.handle_key(key(KeyCode::Char(' '))).unwrap();
    app.handle_key(key(KeyCode::Enter)).unwrap();
    assert_eq!(app.overlay, Overlay::ProposalDetail);

    app.handle_key(key(KeyCode::Char('n'))).unwrap();
    assert!(app.pending_proposals.is_empty());
    assert_eq!(app.overlay, Overlay::None);
    assert!(app
        .status
        .contains(&format!("denied proposal {proposal_id}")));
}

#[test]
fn consent_focus_toggles_between_lists() {
    let (mut app, _id) = app_with_proposal();
    assert_eq!(app.consent_focus, ConsentFocus::Requests);
    app.toggle_consent_focus();
    assert_eq!(app.consent_focus, ConsentFocus::Proposals);
    app.toggle_consent_focus();
    assert_eq!(app.consent_focus, ConsentFocus::Requests);
}

fn app_on_disk() -> (App, PathBuf) {
    let dir = std::env::temp_dir().join(format!("alma-companion-delete-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("alma.db");
    let mut app = App::open(&db).unwrap();
    app.store
        .record_facet("identity.role", json!("builder"))
        .unwrap();
    app.refresh().unwrap();
    app.overlay = Overlay::None;
    (app, db)
}

#[test]
fn delete_overlay_opens_from_help() {
    let (mut app, dir) = app_on_disk();
    app.tab = Tab::Help;
    app.handle_key(key(KeyCode::Char('D'))).unwrap();
    assert_eq!(app.overlay, Overlay::DeleteConfirm);
    std::fs::remove_dir_all(dir.parent().unwrap()).ok();
}

#[test]
fn delete_cancel_leaves_files_intact() {
    let (mut app, db) = app_on_disk();
    app.tab = Tab::Help;
    app.handle_key(key(KeyCode::Char('D'))).unwrap();
    app.handle_key(key(KeyCode::Esc)).unwrap();

    assert_eq!(app.overlay, Overlay::None);
    assert!(!app.should_quit);
    assert!(db.exists(), "cancelling must not delete the store");
    std::fs::remove_dir_all(db.parent().unwrap()).ok();
}

#[test]
fn delete_requires_the_exact_confirmation_word() {
    let (mut app, db) = app_on_disk();
    app.tab = Tab::Help;
    app.handle_key(key(KeyCode::Char('D'))).unwrap();
    for c in "nope".chars() {
        app.handle_key(key(KeyCode::Char(c))).unwrap();
    }
    app.handle_key(key(KeyCode::Enter)).unwrap();

    assert_eq!(app.overlay, Overlay::DeleteConfirm);
    assert!(!app.should_quit);
    assert!(db.exists());
    std::fs::remove_dir_all(db.parent().unwrap()).ok();
}

#[test]
fn confirmed_delete_wipes_files_and_quits() {
    let (mut app, db) = app_on_disk();
    assert!(db.exists());
    app.tab = Tab::Help;
    app.handle_key(key(KeyCode::Char('D'))).unwrap();
    for c in "DELETE".chars() {
        app.handle_key(key(KeyCode::Char(c))).unwrap();
    }
    app.handle_key(key(KeyCode::Enter)).unwrap();

    assert!(app.should_quit, "a confirmed delete should quit the app");
    assert_eq!(app.overlay, Overlay::None);
    assert!(!db.exists(), "the store file must be gone");
    assert!(
        !alma_support::keystore::key_path(&db).exists(),
        "the signing key must be gone by default"
    );
    std::fs::remove_dir_all(db.parent().unwrap()).ok();
}
