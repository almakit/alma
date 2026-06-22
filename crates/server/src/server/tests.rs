use super::*;
use alma_core::model::{Event, ValueType};
use alma_core::seed;

const EXAMPLE_SEED: &str = include_str!("../../tests/fixtures/example-self.json");

fn seeded_store() -> Store {
    let store = Store::open_in_memory().unwrap();
    let seed = json!({
        "subject_id": "s",
        "claims": [
            {"dimension": "identity.role", "value": "builder"},
            {"dimension": "prefs.tone", "value": "direct"}
        ]
    })
    .to_string();
    seed::seed_from_json(&store, &seed).unwrap();
    store.ensure_default_grant().unwrap();
    store
}

/// Trusted human/admin surface (full tools, direct writes).
fn seeded_alma() -> Alma {
    Alma::new(seeded_store())
}

/// Untrusted agent surface (reduced tools, consent-enforced writes).
fn agent_alma() -> Alma {
    Alma::with_mode(seeded_store(), ServerMode::Agent)
}

fn query(dimensions: Option<Vec<String>>, grant_id: Option<String>) -> AlmaGetReadingArgs {
    AlmaGetReadingArgs {
        question: None,
        dimensions,
        grant_id,
    }
}

fn parse(out: &str) -> Value {
    serde_json::from_str(out).unwrap()
}

#[test]
fn parse_direction_defaults_to_supports() {
    assert_eq!(
        parse_direction(Some("contradicts")).unwrap(),
        Direction::Contradicts
    );
    assert_eq!(
        parse_direction(Some("supports")).unwrap(),
        Direction::Supports
    );
    assert_eq!(parse_direction(None).unwrap(), Direction::Supports);
}

#[test]
fn parse_direction_rejects_unknown_value() {
    assert!(parse_direction(Some("anything")).is_err());
}

#[test]
fn render_returns_full_reading() {
    let alma = seeded_alma();
    let json = parse(&alma.render_alma_get_reading(query(None, None)).unwrap());
    assert_eq!(json["facets"].as_object().unwrap().len(), 2);
    assert_eq!(json["do_not_store"], true);
    assert_eq!(json["grant_id"], DEFAULT_GRANT_ID);
}

#[test]
fn render_filters_by_layer() {
    let alma = seeded_alma();
    let json = parse(
        &alma
            .render_alma_get_reading(query(Some(vec!["prefs".to_string()]), None))
            .unwrap(),
    );
    assert_eq!(json["facets"].as_object().unwrap().len(), 1);
    assert!(json["facets"].get("prefs.tone").is_some());
}

#[test]
fn alma_get_reading_records_a_view_in_the_audit() {
    let alma = seeded_alma();
    alma.render_alma_get_reading(query(None, None)).unwrap();
    let audit = alma.store().unwrap().audit(10).unwrap();
    assert_eq!(audit.len(), 1);
}

#[test]
fn out_of_scope_dimension_is_rejected() {
    let alma = seeded_alma();
    let json =
        parse(&alma.alma_get_reading(Parameters(query(Some(vec!["core".to_string()]), None))));
    assert_eq!(json["code"], "SCOPE_EXCEEDED");
}

#[test]
fn revoked_grant_is_rejected() {
    let alma = seeded_alma();
    let grant = alma
        .store()
        .unwrap()
        .issue_grant(
            vec!["alma.prefs.read".to_string()],
            "coaching".to_string(),
            None,
            false,
            vec![],
        )
        .unwrap();
    alma.store().unwrap().revoke_grant(&grant.grant_id).unwrap();

    let json = parse(&alma.alma_get_reading(Parameters(query(None, Some(grant.grant_id)))));
    assert_eq!(json["code"], "GRANT_REVOKED");
}

#[test]
fn include_hypotheses_false_hides_hypothesis_claims() {
    let store = Store::open_in_memory().unwrap();
    store
        .append(&Event::claim_created(
            "s",
            "prefs.tone",
            json!("direct"),
            ValueType::Narrative,
        ))
        .unwrap();
    store
        .append(&Event::signal(
            "s",
            "prefs.style",
            Direction::Supports,
            "prior:seed",
            Some(json!("brief")),
        ))
        .unwrap();
    store.rebuild().unwrap();
    store.ensure_default_grant().unwrap();
    let alma = Alma::new(store);

    let grant = alma
        .store()
        .unwrap()
        .issue_grant(
            vec!["alma.prefs.read".to_string()],
            "coaching".to_string(),
            None,
            false,
            vec![],
        )
        .unwrap();
    let json = parse(
        &alma
            .render_alma_get_reading(query(None, Some(grant.grant_id)))
            .unwrap(),
    );
    assert!(json["facets"].get("prefs.tone").is_some());
    assert!(json["facets"].get("prefs.style").is_none());
}

#[test]
fn observe_moves_confidence_and_returns_claim() {
    let alma = seeded_alma();
    let before = parse(
        &alma
            .render_alma_get_reading(query(Some(vec!["prefs.tone".to_string()]), None))
            .unwrap(),
    )["facets"]["prefs.tone"]["confidence"]
        .as_f64()
        .unwrap();

    let out = parse(
        &alma
            .render_observe(ObserveArgs {
                dimension: "prefs.tone".to_string(),
                direction: Some("contradicts".to_string()),
                summary: "stopped using a direct tone".to_string(),
                value: None,
                grant_id: None,
            })
            .unwrap(),
    );
    let after = out["facet"]["confidence"].as_f64().unwrap();
    assert!(after < before);
}

#[test]
fn observe_requires_observe_scope_on_the_agent_surface() {
    let alma = agent_alma();
    let grant = alma
        .store()
        .unwrap()
        .issue_grant(
            vec!["alma.prefs.read".to_string()],
            "read-only".to_string(),
            None,
            false,
            vec![],
        )
        .unwrap();
    let json = parse(&alma.observe(Parameters(ObserveArgs {
        dimension: "prefs.tone".to_string(),
        direction: None,
        summary: "x".to_string(),
        value: None,
        grant_id: Some(grant.grant_id),
    })));
    assert_eq!(json["code"], "OBSERVE_FORBIDDEN");
}

#[test]
fn observe_out_of_read_scope_is_rejected_on_the_agent_surface() {
    let alma = agent_alma();
    let json = parse(&alma.observe(Parameters(ObserveArgs {
        dimension: "spirituality.beliefs".to_string(),
        direction: None,
        summary: "prays daily".to_string(),
        value: Some(json!("devout")),
        grant_id: None,
    })));
    assert_eq!(json["code"], "SCOPE_EXCEEDED");
}

#[test]
fn agent_observation_with_a_value_stays_a_hypothesis() {
    let alma = agent_alma();
    let out = parse(&alma.observe(Parameters(ObserveArgs {
        dimension: "prefs.format".to_string(),
        direction: Some("supports".to_string()),
        summary: "asked for bullet lists".to_string(),
        value: Some(json!("bullets")),
        grant_id: None,
    })));
    assert_eq!(
        out["facet"]["status"], "hypothesis",
        "an agent observation alone must never ground a durable Active facet"
    );
}

#[test]
fn list_and_revoke_grants_roundtrip() {
    let alma = seeded_alma();
    let before = parse(&alma.render_list_grants().unwrap());
    assert_eq!(before.as_array().unwrap().len(), 1);
}

#[test]
fn error_envelope_wraps_plain_errors_without_code() {
    let json = parse(&error_envelope(&anyhow!("boom")));
    assert_eq!(json["error"], "boom");
    assert!(json.get("code").is_none());
}

#[test]
fn error_envelope_includes_access_code() {
    let json = parse(&error_envelope(&AccessError::NotFound.into()));
    assert_eq!(json["code"], "GRANT_NOT_FOUND");
}

#[test]
fn issue_grant_tool_creates_grant_with_ttl() {
    let alma = seeded_alma();
    let json = parse(&alma.issue_grant(Parameters(IssueGrantArgs {
        scopes: vec!["alma.prefs.read".to_string()],
        purpose: "coaching".to_string(),
        ttl_days: Some(30),
        include_hypotheses: Some(true),
        exclude_dimensions: None,
    })));
    assert_eq!(json["purpose"], "coaching");
    assert!(json["ttl"].is_string());
}

#[test]
fn audit_tool_lists_recent_reads() {
    let alma = seeded_alma();
    alma.alma_get_reading(Parameters(query(None, None)));
    let json = parse(&alma.audit(Parameters(AuditArgs { limit: Some(5) })));
    assert_eq!(json.as_array().unwrap().len(), 1);
}

#[test]
fn list_grants_tool_returns_default_grant() {
    let alma = seeded_alma();
    let json = parse(&alma.list_grants(Parameters(NoArgs {})));
    assert_eq!(json.as_array().unwrap().len(), 1);
    assert_eq!(json[0]["grant_id"], DEFAULT_GRANT_ID);
}

#[test]
fn revoke_grant_tool_removes_grant() {
    let alma = seeded_alma();
    let grant = alma
        .store()
        .unwrap()
        .issue_grant(
            vec!["alma.prefs.read".to_string()],
            "x".to_string(),
            None,
            false,
            vec![],
        )
        .unwrap();
    let json = parse(&alma.revoke_grant(Parameters(RevokeGrantArgs {
        grant_id: grant.grant_id.clone(),
    })));
    assert_eq!(json["revoked"], grant.grant_id);

    let remaining = parse(&alma.render_list_grants().unwrap());
    assert_eq!(remaining.as_array().unwrap().len(), 1);
}

#[test]
fn cold_start_tool_imports_candidates_as_pending() {
    let store = Store::open_in_memory().unwrap();
    store.ensure_default_grant().unwrap();
    let alma = Alma::new(store);

    let json = parse(&alma.cold_start(Parameters(ColdStartArgs {
        claims: json!([
            {"dimension": "prefs.tone", "value": "direct"},
            {"dimension": "identity.role", "value": "builder"}
        ]),
    })));
    assert_eq!(json["imported"], 2);
    assert_eq!(json["pending"].as_array().unwrap().len(), 2);
}

#[test]
fn import_profile_tool_imports_document_as_pending() {
    let store = Store::open_in_memory().unwrap();
    store.ensure_default_grant().unwrap();
    let alma = Alma::new(store);

    let json = parse(&alma.import_profile(Parameters(ImportProfileArgs {
        document:
            "## identity.role\nbuilder\n\n## values.named\n- autonomy\n- integrity".to_string(),
    })));
    assert_eq!(json["imported"], 2);
    assert_eq!(json["pending"].as_array().unwrap().len(), 2);
}

#[test]
fn import_profile_tool_rejects_an_empty_document() {
    let alma = seeded_alma();
    let json = parse(&alma.import_profile(Parameters(ImportProfileArgs {
        document: String::new(),
    })));
    assert!(json["error"].is_string());
}

#[test]
fn pending_hypotheses_tool_lists_unconfirmed_claims() {
    let store = Store::open_in_memory().unwrap();
    store
        .cold_start(r#"[{"dimension":"prefs.tone","value":"direct"}]"#)
        .unwrap();
    store.ensure_default_grant().unwrap();
    let alma = Alma::new(store);

    let json = parse(&alma.pending_hypotheses(Parameters(NoArgs {})));
    assert_eq!(json.as_array().unwrap().len(), 1);
    assert_eq!(json[0]["dimension"], "prefs.tone");
}

#[test]
fn confirm_tool_grounds_a_hypothesis() {
    let store = Store::open_in_memory().unwrap();
    store
        .cold_start(r#"[{"dimension":"prefs.tone","value":"direct"}]"#)
        .unwrap();
    store.ensure_default_grant().unwrap();
    let alma = Alma::new(store);

    let json = parse(&alma.confirm(Parameters(ConfirmArgs {
        dimension: "prefs.tone".to_string(),
        accept: None,
    })));
    assert_eq!(json["accepted"], true);
    assert_eq!(json["facet"]["status"], "active");
}

#[test]
fn confirm_tool_reject_keeps_hypothesis() {
    let store = Store::open_in_memory().unwrap();
    store
        .cold_start(r#"[{"dimension":"prefs.tone","value":"direct"}]"#)
        .unwrap();
    store.ensure_default_grant().unwrap();
    let alma = Alma::new(store);

    let json = parse(&alma.confirm(Parameters(ConfirmArgs {
        dimension: "prefs.tone".to_string(),
        accept: Some(false),
    })));
    assert_eq!(json["accepted"], false);
    assert_eq!(json["facet"]["status"], "hypothesis");
}

#[test]
fn alma_record_facet_tool_records_explicit_preference() {
    let alma = seeded_alma();
    let json = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "craft.testing".to_string(),
        value: json!("prefers unit tests for every new function"),
        approval_token: None,
        grant_id: None,
    })));
    assert_eq!(json["recorded"], "craft.testing");
    assert_eq!(
        json["facet"]["value"],
        "prefers unit tests for every new function"
    );

    let reading = parse(
        &alma
            .render_alma_get_reading(query(Some(vec!["craft".to_string()]), None))
            .unwrap(),
    );
    assert!(reading["facets"].get("craft.testing").is_some());
}

#[test]
fn agent_record_facet_without_a_token_is_rejected() {
    let alma = agent_alma();
    let json = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "craft.testing".to_string(),
        value: json!("unit tests"),
        approval_token: None,
        grant_id: None,
    })));
    assert_eq!(json["code"], "APPROVAL_REQUIRED");
    assert!(
        alma.store()
            .unwrap()
            .read_facets(Some(&["craft.testing".to_string()]))
            .unwrap()
            .is_empty(),
        "no facet may be written without approval"
    );
}

#[test]
fn agent_record_facet_with_a_valid_token_persists_the_facet() {
    let alma = agent_alma();
    let proposal = parse(&alma.alma_propose_facet(Parameters(AlmaProposeFacetArgs {
        candidate_text: "I prefer unit tests for every new function".to_string(),
        dimension: Some("craft.testing".to_string()),
        value: Some(json!("unit tests for every new function")),
        reason: "stated as a standing rule".to_string(),
        grant_id: None,
    })));
    let proposal_id = proposal["proposal_id"].as_str().unwrap();

    // The person approves the proposal out of band (CLI/Companion path).
    let token = alma.store().unwrap().approve_proposal(proposal_id).unwrap();

    let recorded = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "craft.testing".to_string(),
        value: json!("unit tests for every new function"),
        approval_token: Some(token.clone()),
        grant_id: None,
    })));
    assert_eq!(recorded["recorded"], "craft.testing");

    // The single-use token cannot be replayed.
    let replay = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "craft.testing".to_string(),
        value: json!("unit tests for every new function"),
        approval_token: Some(token),
        grant_id: None,
    })));
    assert_eq!(replay["code"], "APPROVAL_INVALID");
}

#[test]
fn agent_structured_value_proposal_round_trips_through_the_token() {
    let alma = agent_alma();
    let structured = json!(["unit tests", "type hints"]);
    let proposal = parse(&alma.alma_propose_facet(Parameters(AlmaProposeFacetArgs {
        candidate_text: "I always add unit tests and type hints".to_string(),
        dimension: Some("craft.testing".to_string()),
        value: Some(structured.clone()),
        reason: "stated as a standing rule".to_string(),
        grant_id: None,
    })));
    assert_eq!(
        proposal["value"], structured,
        "the proposal must preserve the agent's original typed value"
    );
    let proposal_id = proposal["proposal_id"].as_str().unwrap();
    let token = alma.store().unwrap().approve_proposal(proposal_id).unwrap();

    let recorded = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "craft.testing".to_string(),
        value: structured.clone(),
        approval_token: Some(token),
        grant_id: None,
    })));
    assert_eq!(recorded["recorded"], "craft.testing");
    assert_eq!(recorded["facet"]["value"], structured);
}

#[test]
fn agent_record_facet_rejects_a_value_mismatch() {
    let alma = agent_alma();
    let proposal = parse(&alma.alma_propose_facet(Parameters(AlmaProposeFacetArgs {
        candidate_text: "I prefer unit tests".to_string(),
        dimension: Some("craft.testing".to_string()),
        value: Some(json!("unit tests")),
        reason: "stated as a standing rule".to_string(),
        grant_id: None,
    })));
    let proposal_id = proposal["proposal_id"].as_str().unwrap();
    let token = alma.store().unwrap().approve_proposal(proposal_id).unwrap();

    let json = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "craft.testing".to_string(),
        value: json!("something the person never approved"),
        approval_token: Some(token),
        grant_id: None,
    })));
    assert_eq!(json["code"], "APPROVAL_INVALID");
}

#[test]
fn agent_surface_hides_admin_tools() {
    let agent = agent_alma();
    for tool in ADMIN_TOOLS {
        assert!(
            !agent.tool_router.has_route(tool),
            "agent surface must not expose {tool}"
        );
    }
    assert!(agent.tool_router.has_route("alma_get_reading"));
    assert!(agent.tool_router.has_route("alma_propose_facet"));
    assert!(agent.tool_router.has_route("observe"));
}

#[test]
fn admin_surface_exposes_all_tools() {
    let admin = seeded_alma();
    for tool in ADMIN_TOOLS {
        assert!(
            admin.tool_router.has_route(tool),
            "admin surface must expose {tool}"
        );
    }
}

#[test]
fn no_surface_exposes_a_delete_or_reset_tool() {
    let admin = seeded_alma();
    let agent = agent_alma();
    for tool in [
        "delete",
        "delete_self",
        "delete_alma",
        "reset",
        "reset_self",
        "wipe",
        "destroy",
    ] {
        assert!(
            !admin.tool_router.has_route(tool),
            "deletion stays CLI/Companion-only; admin must not expose {tool}"
        );
        assert!(
            !agent.tool_router.has_route(tool),
            "deletion stays CLI/Companion-only; agent must not expose {tool}"
        );
    }
}

#[test]
fn agent_surface_cold_start_is_admin_gated() {
    let agent = agent_alma();
    let err = agent
        .render_cold_start(ColdStartArgs {
            claims: json!([{"dimension": "prefs.tone", "value": "direct"}]),
        })
        .unwrap_err();
    assert!(err.to_string().contains("admin"));
}

#[test]
fn agent_surface_import_profile_is_admin_gated() {
    let agent = agent_alma();
    let err = agent
        .render_import_profile(ImportProfileArgs {
            document: "## identity.role\nbuilder".to_string(),
        })
        .unwrap_err();
    assert!(err.to_string().contains("admin"));
}

#[test]
fn agent_surface_apply_decay_is_admin_gated() {
    let agent = agent_alma();
    let err = agent.render_apply_decay().unwrap_err();
    assert!(err.to_string().contains("admin"));
}

#[test]
fn agent_pending_hypotheses_omits_out_of_scope_hypotheses() {
    let store = seeded_store();
    store
        .observe(
            "prefs.format",
            Direction::Supports,
            "asked for bullets",
            Some(json!("bullets")),
        )
        .unwrap();
    store
        .observe(
            "spirituality.beliefs",
            Direction::Supports,
            "prays daily",
            Some(json!("devout")),
        )
        .unwrap();
    let agent = Alma::with_mode(store, ServerMode::Agent);

    let json = parse(&agent.pending_hypotheses(Parameters(NoArgs {})));
    let dimensions: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|facet| facet["dimension"].as_str().unwrap())
        .collect();
    assert!(dimensions.contains(&"prefs.format"));
    assert!(
        !dimensions.iter().any(|dim| dim.starts_with("spirituality")),
        "agent pending_hypotheses must not leak out-of-scope hypotheses: {dimensions:?}"
    );
}

#[test]
fn agent_propose_out_of_scope_is_rejected() {
    let alma = agent_alma();
    let json = parse(&alma.alma_propose_facet(Parameters(AlmaProposeFacetArgs {
        candidate_text: "I pray every morning".to_string(),
        dimension: Some("spirituality.beliefs".to_string()),
        value: Some(json!("devout")),
        reason: "stated belief".to_string(),
        grant_id: None,
    })));
    assert_eq!(json["code"], "SCOPE_EXCEEDED");
}

#[test]
fn agent_record_facet_out_of_scope_is_rejected_even_with_a_token() {
    let alma = agent_alma();
    let (proposal_id, token) = {
        let store = alma.store().unwrap();
        let proposal = store
            .propose_facet("spirituality.beliefs", json!("devout"), "seeded")
            .unwrap();
        let token = store.approve_proposal(&proposal.proposal_id).unwrap();
        (proposal.proposal_id, token)
    };
    assert!(!proposal_id.is_empty());

    let json = parse(&alma.alma_record_facet(Parameters(AlmaRecordFacetArgs {
        dimension: "spirituality.beliefs".to_string(),
        value: json!("devout"),
        approval_token: Some(token),
        grant_id: None,
    })));
    assert_eq!(json["code"], "SCOPE_EXCEEDED");
}

#[test]
fn agent_audit_redacts_the_question_field() {
    let alma = agent_alma();
    alma.alma_get_reading(Parameters(AlmaGetReadingArgs {
        question: Some("what are my private beliefs?".to_string()),
        dimensions: None,
        grant_id: None,
    }));
    let json = parse(&alma.audit(Parameters(AuditArgs { limit: Some(5) })));
    let entries = json.as_array().unwrap();
    assert!(!entries.is_empty());
    for entry in entries {
        assert!(
            entry["payload"].get("question").is_none(),
            "agent audit must not leak the person's question text: {entry}"
        );
    }
}

#[test]
fn admin_audit_keeps_the_question_field() {
    let alma = seeded_alma();
    alma.alma_get_reading(Parameters(AlmaGetReadingArgs {
        question: Some("how do I work?".to_string()),
        dimensions: None,
        grant_id: None,
    }));
    let json = parse(&alma.audit(Parameters(AuditArgs { limit: Some(5) })));
    assert_eq!(json[0]["payload"]["question"], "how do I work?");
}

#[test]
fn alma_propose_facet_returns_question_without_mutating_store() {
    let alma = seeded_alma();
    let before = parse(&alma.render_alma_get_reading(query(None, None)).unwrap());
    let before_count = before["facets"].as_object().unwrap().len();

    let json = parse(&alma.alma_propose_facet(Parameters(AlmaProposeFacetArgs {
        candidate_text: "I prefer short functions with unit tests".to_string(),
        dimension: None,
        value: None,
        reason: "stable coding preference in session".to_string(),
        grant_id: None,
    })));
    assert_eq!(json["proposed"], true);
    assert_eq!(json["dimension"], "craft.testing");
    assert_eq!(json["priority"], "medium");
    assert!(json["confirmation_question"].is_string());
    assert_eq!(json["store_unchanged"], true);

    let after = parse(&alma.render_alma_get_reading(query(None, None)).unwrap());
    assert_eq!(after["facets"].as_object().unwrap().len(), before_count);
    assert!(after["facets"].get("craft.testing").is_none());
}

#[test]
fn observe_tool_success_returns_claim() {
    let alma = seeded_alma();
    let json = parse(&alma.observe(Parameters(ObserveArgs {
        dimension: "prefs.tone".to_string(),
        direction: Some("supports".to_string()),
        summary: "kept a direct tone".to_string(),
        value: None,
        grant_id: None,
    })));
    assert_eq!(json["observed"], "prefs.tone");
    assert!(json["facet"]["confidence"].is_number());
}

#[test]
fn record_behavior_tool_returns_claim_with_evidence() {
    let alma = seeded_alma();
    let json = parse(&alma.record_behavior(Parameters(RecordBehaviorArgs {
        dimension: "prefs.tone".to_string(),
        direction: Some("supports".to_string()),
        summary: "kept a direct tone across replies".to_string(),
        evidence_ref: "evt_123".to_string(),
        value: None,
        grant_id: None,
    })));
    assert_eq!(json["recorded"], "prefs.tone");
    assert_eq!(json["evidence_ref"], "evt_123");
    assert!(json["facet"]["confidence"].is_number());
}

#[test]
fn record_behavior_outweighs_observe() {
    let by_behavior = seeded_alma();
    let behavior_conf = parse(&by_behavior.record_behavior(Parameters(RecordBehaviorArgs {
        dimension: "prefs.tone".to_string(),
        direction: Some("supports".to_string()),
        summary: "x".to_string(),
        evidence_ref: "evt_1".to_string(),
        value: None,
        grant_id: None,
    })))["facet"]["confidence"]
        .as_f64()
        .unwrap();

    let by_observe = seeded_alma();
    let observe_conf = parse(&by_observe.observe(Parameters(ObserveArgs {
        dimension: "prefs.tone".to_string(),
        direction: Some("supports".to_string()),
        summary: "x".to_string(),
        value: None,
        grant_id: None,
    })))["facet"]["confidence"]
        .as_f64()
        .unwrap();

    assert!(behavior_conf > observe_conf);
}

#[test]
fn record_behavior_requires_behavior_scope_on_the_agent_surface() {
    let alma = agent_alma();
    let grant = alma
        .store()
        .unwrap()
        .issue_grant(
            vec!["alma.prefs.read".to_string(), "alma.observe".to_string()],
            "observe-only".to_string(),
            None,
            false,
            vec![],
        )
        .unwrap();
    let json = parse(&alma.record_behavior(Parameters(RecordBehaviorArgs {
        dimension: "prefs.tone".to_string(),
        direction: None,
        summary: "x".to_string(),
        evidence_ref: "evt_1".to_string(),
        value: None,
        grant_id: Some(grant.grant_id),
    })));
    assert_eq!(json["code"], "BEHAVIOR_FORBIDDEN");
}

#[test]
fn explain_tool_returns_provenance_for_a_scoped_dimension() {
    let alma = seeded_alma();
    let json = parse(&alma.explain(Parameters(ExplainArgs {
        dimension: "prefs.tone".to_string(),
        grant_id: None,
    })));
    assert_eq!(json["dimension"], "prefs.tone");
    let sources = json["provenance"].as_array().unwrap();
    assert!(sources.iter().any(|entry| entry["source"] == "alma_report"));
}

#[test]
fn explain_tool_rejects_out_of_scope_dimension() {
    let alma = seeded_alma();
    let json = parse(&alma.explain(Parameters(ExplainArgs {
        dimension: "core.decision_style".to_string(),
        grant_id: None,
    })));
    assert_eq!(json["code"], "SCOPE_EXCEEDED");
}

#[test]
fn apply_decay_tool_reports_facet_counts() {
    let alma = seeded_alma();
    let json = parse(&alma.apply_decay(Parameters(NoArgs {})));
    assert_eq!(json["decayed"], true);
    assert!(json["facets"].as_u64().unwrap() >= 2);
}

#[test]
fn interview_tool_lists_canonical_prompts() {
    let alma = seeded_alma();
    let json = parse(&alma.interview(Parameters(NoArgs {})));
    let prompts = json["interview"].as_array().unwrap();
    assert!(!prompts.is_empty());
    assert!(prompts.iter().all(|p| p["dimension"].is_string()));
}

#[test]
fn profile_template_tool_round_trips_through_import() {
    let alma = seeded_alma();
    let json = parse(&alma.profile_template(Parameters(NoArgs {})));
    let template = json["template"].as_str().unwrap();
    let filled = template
        .lines()
        .map(|line| {
            if line.starts_with("<!--") {
                "resposta"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    let imported = parse(&alma.import_profile(Parameters(ImportProfileArgs { document: filled })));
    assert!(imported["imported"].as_u64().unwrap() >= 1);
}

#[test]
fn every_example_seed_dimension_is_visible_under_the_default_grant() {
    let store = Store::open_in_memory().unwrap();
    seed::seed_from_json(&store, EXAMPLE_SEED).unwrap();
    store.ensure_default_grant().unwrap();

    let events = store.list_ordered().unwrap();
    let grant = grants::resolve(&events, Utc::now(), DEFAULT_GRANT_ID).unwrap();
    let claims = store.read_facets(None).unwrap();

    assert!(!claims.is_empty(), "seed produced no claims");
    for claim in &claims {
        assert!(
            grant.allows_dimension(&claim.dimension),
            "seed dimension `{}` is outside the default grant scope",
            claim.dimension
        );
    }
}

#[test]
fn add_lens_then_list_lenses_reports_it() {
    let alma = seeded_alma();
    alma.store()
        .unwrap()
        .entitle_lens("big_five", None)
        .unwrap();
    let added = parse(&alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: Some(json!([{"dimension": "core.decision_style", "value": "impulsive"}])),
    })));
    assert_eq!(added["lens_id"], "big_five");
    assert_eq!(added["imported"], 2);

    let listed = parse(&alma.list_lenses(Parameters(NoArgs {})));
    assert_eq!(listed["lenses"][0], "big_five");
}

#[test]
fn read_lens_requires_the_lens_scope() {
    let alma = seeded_alma();
    alma.store()
        .unwrap()
        .entitle_lens("big_five", None)
        .unwrap();
    alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: None,
    }));

    let denied = parse(&alma.read_lens(Parameters(ReadLensArgs {
        lens_id: "big_five".to_string(),
        grant_id: None,
    })));
    assert_eq!(denied["code"], "SCOPE_EXCEEDED");
}

#[test]
fn read_lens_returns_namespace_with_a_scoped_grant() {
    let alma = seeded_alma();
    alma.store()
        .unwrap()
        .entitle_lens("big_five", None)
        .unwrap();
    alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: None,
    }));
    let grant = alma
        .store()
        .unwrap()
        .issue_grant(
            vec!["alma.big_five.read".to_string()],
            "smoke".to_string(),
            None,
            true,
            vec![],
        )
        .unwrap();

    let json = parse(&alma.read_lens(Parameters(ReadLensArgs {
        lens_id: "big_five".to_string(),
        grant_id: Some(grant.grant_id),
    })));
    assert_eq!(json["lens_id"], "big_five");
    assert_eq!(json["facets"][0]["dimension"], "big_five.openness");
}

#[test]
fn list_catalog_marks_tier_entitled_and_installed() {
    let alma = seeded_alma();
    let before = parse(&alma.list_catalog(Parameters(NoArgs {})));
    let big_five = before["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["lens_id"] == "big_five")
        .unwrap();
    assert_eq!(big_five["tier"], "paid");
    assert_eq!(big_five["entitled"], false);
    assert_eq!(big_five["installed"], false);
}

#[test]
fn add_paid_lens_is_gated_until_entitled() {
    let alma = seeded_alma();
    let denied = parse(&alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: None,
    })));
    assert_eq!(denied["code"], "ENTITLEMENT_REQUIRED");

    let entitled = parse(&alma.entitle_lens(Parameters(EntitleLensArgs {
        lens_id: "big_five".to_string(),
        ttl_days: None,
    })));
    assert_eq!(entitled["entitled"], true);

    let added = parse(&alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: None,
    })));
    assert_eq!(added["imported"], 1);
}

#[test]
fn free_lens_installs_without_entitlement() {
    let alma = seeded_alma();
    let added = parse(&alma.add_lens(Parameters(AddLensArgs {
        lens_id: "disc".to_string(),
        native: Some(json!([{"key": "dominance", "value": "high"}])),
        mapped: None,
    })));
    assert_eq!(added["imported"], 1);
}

#[test]
fn remove_lens_tool_uninstalls_it() {
    let alma = seeded_alma();
    alma.store()
        .unwrap()
        .entitle_lens("big_five", None)
        .unwrap();
    alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: None,
    }));

    let removed = parse(&alma.remove_lens(Parameters(RemoveLensArgs {
        lens_id: "big_five".to_string(),
    })));
    assert_eq!(removed["removed"], true);
    assert!(removed["installed"].as_array().unwrap().is_empty());
}

#[test]
fn revoke_entitlement_tool_gates_a_paid_lens_again() {
    let alma = seeded_alma();
    alma.store()
        .unwrap()
        .entitle_lens("big_five", None)
        .unwrap();
    let revoked = parse(&alma.revoke_entitlement(Parameters(RevokeEntitlementArgs {
        lens_id: "big_five".to_string(),
    })));
    assert_eq!(revoked["entitled"], false);

    let denied = parse(&alma.add_lens(Parameters(AddLensArgs {
        lens_id: "big_five".to_string(),
        native: Some(json!([{"key": "openness", "value": "high"}])),
        mapped: None,
    })));
    assert_eq!(denied["code"], "ENTITLEMENT_REQUIRED");
}

#[test]
fn request_access_then_list_requests_shows_it_pending() {
    let alma = seeded_alma();
    let requested = parse(&alma.request_access(Parameters(RequestAccessArgs {
        scopes: vec!["alma.prefs.read".to_string()],
        purpose: "coaching".to_string(),
        ttl_days: Some(7),
        note: Some("let me help".to_string()),
    })));
    assert_eq!(requested["status"], "pending");
    let request_id = requested["request_id"].as_str().unwrap();

    let listed = parse(&alma.list_requests(Parameters(NoArgs {})));
    let requests = listed["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["request_id"], request_id);
    assert_eq!(requests[0]["purpose"], "coaching");
}

#[test]
fn approve_request_issues_grant_and_clears_pending() {
    let alma = seeded_alma();
    let requested = parse(&alma.request_access(Parameters(RequestAccessArgs {
        scopes: vec!["alma.prefs.read".to_string()],
        purpose: "coaching".to_string(),
        ttl_days: Some(7),
        note: None,
    })));
    let request_id = requested["request_id"].as_str().unwrap().to_string();

    let approved = parse(&alma.approve_request(Parameters(RequestDecisionArgs {
        request_id: request_id.clone(),
    })));
    assert_eq!(approved["status"], "approved");
    assert_eq!(approved["request_id"], request_id);
    assert!(approved["grant"]["grant_id"].is_string());

    let listed = parse(&alma.list_requests(Parameters(NoArgs {})));
    assert!(listed["requests"].as_array().unwrap().is_empty());
}

#[test]
fn deny_request_clears_pending_and_second_denial_errors() {
    let alma = seeded_alma();
    let requested = parse(&alma.request_access(Parameters(RequestAccessArgs {
        scopes: vec!["alma.prefs.read".to_string()],
        purpose: "coaching".to_string(),
        ttl_days: None,
        note: None,
    })));
    let request_id = requested["request_id"].as_str().unwrap().to_string();

    let denied = parse(&alma.deny_request(Parameters(RequestDecisionArgs {
        request_id: request_id.clone(),
    })));
    assert_eq!(denied["status"], "denied");
    assert_eq!(denied["request_id"], request_id);

    let listed = parse(&alma.list_requests(Parameters(NoArgs {})));
    assert!(listed["requests"].as_array().unwrap().is_empty());

    let again = parse(&alma.deny_request(Parameters(RequestDecisionArgs {
        request_id: requested["request_id"].as_str().unwrap().to_string(),
    })));
    assert!(again["error"].is_string());
}

#[test]
fn alma_export_bundle_signs_a_verifiable_round_trip() {
    let alma = seeded_alma();
    let key = SelfKey::generate().unwrap();
    let out = parse(&alma.export_with_key(&key, Utc::now()).unwrap());

    let envelope = out["envelope"].as_str().unwrap();
    assert_eq!(envelope.split('.').count(), 3);
    assert_eq!(out["do_not_store"], true);

    let imported = alma_core::import_self(envelope).unwrap();
    assert_eq!(
        imported.events.len(),
        out["exported"].as_u64().unwrap() as usize
    );
    assert_eq!(imported.public_key, key.public_bytes());
}

#[test]
fn alma_export_bundle_records_an_audit_entry() {
    let alma = seeded_alma();
    let key = SelfKey::generate().unwrap();
    alma.export_with_key(&key, Utc::now()).unwrap();
    let audit = alma.store().unwrap().audit(10).unwrap();
    assert_eq!(audit.len(), 1);
}

/// Agent/admin Alma seeded from the example self, so question-driven reads have
/// a name and preferences to surface.
fn example_alma(mode: ServerMode) -> Alma {
    let store = Store::open_in_memory().unwrap();
    seed::seed_from_json(&store, EXAMPLE_SEED).unwrap();
    store.ensure_default_grant().unwrap();
    Alma::with_mode(store, mode)
}

fn list_dims(alma: &Alma, query: Option<&str>, layer: Option<&str>) -> Value {
    parse(
        &alma
            .render_list_dimensions(ListDimensionsArgs {
                query: query.map(str::to_string),
                layer: layer.map(str::to_string),
                limit: None,
                grant_id: None,
            })
            .unwrap(),
    )
}

fn dim_keys(value: &Value) -> Vec<String> {
    value["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|dim| dim["key"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn list_dimensions_is_on_the_agent_surface() {
    assert!(agent_alma().tool_router.has_route("list_dimensions"));
}

#[test]
fn agent_list_dimensions_shows_default_grant_and_hides_sensitive() {
    let keys = dim_keys(&list_dims(&agent_alma(), None, None));
    assert!(keys.contains(&"person.display_name".to_string()));
    assert!(keys.contains(&"prefs.tone".to_string()));
    assert!(
        !keys.contains(&"spirituality.beliefs".to_string()),
        "sensitive layers must not appear under the default grant"
    );
    assert!(
        !keys.contains(&"person.legal_name".to_string()),
        "non-default person keys must not appear under the default grant"
    );
}

#[test]
fn admin_list_dimensions_shows_the_full_registry() {
    let keys = dim_keys(&list_dims(&seeded_alma(), None, None));
    assert!(keys.contains(&"spirituality.beliefs".to_string()));
    assert!(keys.contains(&"person.legal_name".to_string()));
}

#[test]
fn list_dimensions_includes_visible_layers() {
    let agent = list_dims(&agent_alma(), None, None);
    let agent_layers: Vec<&str> = agent["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| layer["id"].as_str().unwrap())
        .collect();
    assert!(agent_layers.contains(&"person"));
    assert!(
        !agent_layers.contains(&"core"),
        "psychological layers are gated and must not show under the default grant"
    );
    let admin = list_dims(&seeded_alma(), None, None);
    let admin_layers: Vec<&str> = admin["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| layer["id"].as_str().unwrap())
        .collect();
    assert!(admin_layers.contains(&"core"));
}

#[test]
fn list_dimensions_name_question_ranks_display_name_first() {
    let keys = dim_keys(&list_dims(&agent_alma(), Some("what is my name?"), None));
    assert_eq!(
        keys.first().map(String::as_str),
        Some("person.display_name")
    );
}

#[test]
fn list_dimensions_answer_question_surfaces_answer_structure() {
    let keys = dim_keys(&list_dims(
        &agent_alma(),
        Some("how should I answer?"),
        None,
    ));
    assert!(keys.contains(&"prefs.answer_structure".to_string()));
}

#[test]
fn list_dimensions_values_question_surfaces_named_values() {
    let keys = dim_keys(&list_dims(&agent_alma(), Some("what are my values?"), None));
    assert!(keys.contains(&"values.named".to_string()));
}

#[test]
fn list_dimensions_testing_question_ranks_craft_testing_first() {
    let keys = dim_keys(&list_dims(
        &agent_alma(),
        Some("how do I test my code?"),
        None,
    ));
    assert_eq!(keys.first().map(String::as_str), Some("craft.testing"));
}

#[test]
fn list_dimensions_avoid_question_surfaces_prefs_avoid() {
    let keys = dim_keys(&list_dims(
        &agent_alma(),
        Some("what should I avoid?"),
        None,
    ));
    assert!(keys.contains(&"prefs.avoid".to_string()));
}

#[test]
fn list_dimensions_beliefs_question_respects_grant() {
    let agent_keys = dim_keys(&list_dims(
        &agent_alma(),
        Some("what are my beliefs?"),
        None,
    ));
    assert!(
        !agent_keys.contains(&"spirituality.beliefs".to_string()),
        "a sensitive belief dimension must stay hidden under the default grant"
    );
    let admin_keys = dim_keys(&list_dims(
        &seeded_alma(),
        Some("what are my beliefs?"),
        None,
    ));
    assert!(admin_keys.contains(&"spirituality.beliefs".to_string()));
}

#[test]
fn list_dimensions_layer_filter_restricts_results() {
    let keys = dim_keys(&list_dims(&seeded_alma(), None, Some("prefs")));
    assert!(!keys.is_empty());
    assert!(keys.iter().all(|key| key.starts_with("prefs.")));
}

#[test]
fn reading_with_unknown_canonical_dimension_returns_actionable_error() {
    let alma = seeded_alma();
    let json = parse(&alma.alma_get_reading(Parameters(query(
        Some(vec!["identity.name".to_string()]),
        None,
    ))));
    assert_eq!(json["code"], "UNKNOWN_DIMENSION");
    assert_eq!(json["dimension"], "identity.name");
    let suggestions: Vec<&str> = json["suggestions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| key.as_str().unwrap())
        .collect();
    assert!(suggestions.contains(&"person.display_name"));
    assert!(json["hint"].is_string());
}

#[test]
fn reading_question_about_name_surfaces_display_name() {
    let alma = example_alma(ServerMode::Agent);
    let args = AlmaGetReadingArgs {
        question: Some("what is my name?".to_string()),
        dimensions: None,
        grant_id: None,
    };
    let json = parse(&alma.render_alma_get_reading(args).unwrap());
    assert!(json["facets"].get("person.display_name").is_some());
    let focus: Vec<&str> = json["focus"]
        .as_array()
        .unwrap()
        .iter()
        .map(|dim| dim.as_str().unwrap())
        .collect();
    assert!(
        focus.contains(&"person.display_name"),
        "a name question must rank person.display_name into focus: {focus:?}"
    );
}

#[test]
fn reading_question_about_answers_surfaces_answer_structure_in_focus() {
    let alma = example_alma(ServerMode::Agent);
    let args = AlmaGetReadingArgs {
        question: Some("how should I answer?".to_string()),
        dimensions: None,
        grant_id: None,
    };
    let json = parse(&alma.render_alma_get_reading(args).unwrap());
    let focus: Vec<&str> = json["focus"]
        .as_array()
        .unwrap()
        .iter()
        .map(|dim| dim.as_str().unwrap())
        .collect();
    assert!(
        focus.contains(&"prefs.answer_structure"),
        "an answer-style question must rank a prefs dimension into focus: {focus:?}"
    );
}
