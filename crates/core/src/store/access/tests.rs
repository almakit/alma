use super::*;
use crate::grants::DEFAULT_GRANT_ID;
use crate::model::ValueType;
use serde_json::json;

fn store_with_claim() -> Store {
    let store = Store::open_in_memory().unwrap();
    store
        .append(&Event::claim_created(
            "s",
            "craft.style",
            json!("pragmatic"),
            ValueType::Narrative,
        ))
        .unwrap();
    store.rebuild().unwrap();
    store
}

#[test]
fn ensure_default_grant_is_idempotent() {
    let store = Store::open_in_memory().unwrap();
    store.ensure_default_grant().unwrap();
    store.ensure_default_grant().unwrap();
    let active = store.active_grants().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].grant_id, DEFAULT_GRANT_ID);
}

#[test]
fn propose_facet_stages_without_mutating_the_projection() {
    let store = Store::open_in_memory().unwrap();
    let before = store.read_facets(None).unwrap().len();

    let proposal = store
        .propose_facet("prefs.tone", json!("direct"), "stated preference")
        .unwrap();

    assert_eq!(proposal.status, crate::proposals::ProposalStatus::Pending);
    assert_eq!(store.read_facets(None).unwrap().len(), before);
    assert_eq!(store.pending_proposals().unwrap().len(), 1);
}

#[test]
fn approve_then_redeem_token_persists_the_facet_exactly_once() {
    let store = Store::open_in_memory().unwrap();
    let proposal = store
        .propose_facet("prefs.tone", json!("direct"), "stated preference")
        .unwrap();
    let token = store.approve_proposal(&proposal.proposal_id).unwrap();
    assert!(store.pending_proposals().unwrap().is_empty());

    let facet = store
        .record_facet_with_token("prefs.tone", &json!("direct"), &token, Utc::now())
        .unwrap();
    assert_eq!(facet.dimension, "prefs.tone");

    let replay = store.record_facet_with_token("prefs.tone", &json!("direct"), &token, Utc::now());
    assert_eq!(
        downcast_access(replay),
        Some(AccessError::ApprovalInvalid),
        "a single-use token must not be redeemable twice"
    );
}

#[test]
fn redeeming_a_token_for_a_different_value_is_rejected() {
    let store = Store::open_in_memory().unwrap();
    let proposal = store
        .propose_facet("prefs.tone", json!("direct"), "stated preference")
        .unwrap();
    let token = store.approve_proposal(&proposal.proposal_id).unwrap();

    let result = store.record_facet_with_token("prefs.tone", &json!("warm"), &token, Utc::now());
    assert_eq!(downcast_access(result), Some(AccessError::ApprovalInvalid));
}

#[test]
fn expired_approval_token_cannot_be_redeemed() {
    let store = Store::open_in_memory().unwrap();
    let proposal = store
        .propose_facet("prefs.tone", json!("direct"), "stated preference")
        .unwrap();
    let token = store.approve_proposal(&proposal.proposal_id).unwrap();

    let after_window = Utc::now() + chrono::Duration::hours(PROPOSAL_TTL_HOURS + 1);
    let result =
        store.record_facet_with_token("prefs.tone", &json!("direct"), &token, after_window);
    assert_eq!(downcast_access(result), Some(AccessError::ApprovalExpired));
}

#[test]
fn approving_an_expired_proposal_is_rejected() {
    let store = Store::open_in_memory().unwrap();
    let past = Utc::now() - chrono::Duration::hours(PROPOSAL_TTL_HOURS + 2);
    store
        .append(&Event::facet_proposed(
            "s",
            json!({
                "proposal_id": "prop_stale",
                "dimension": "prefs.tone",
                "value": "direct",
                "reason": "stale",
                "created_at": past.to_rfc3339(),
                "expires_at": (past + chrono::Duration::hours(PROPOSAL_TTL_HOURS)).to_rfc3339(),
            }),
        ))
        .unwrap();

    let err = store.approve_proposal("prop_stale").unwrap_err();
    assert_eq!(
        err.downcast::<AccessError>().ok(),
        Some(AccessError::ApprovalExpired),
        "an expired proposal must not mint an approval token"
    );
}

#[test]
fn a_structured_value_proposal_round_trips_through_the_token() {
    let store = Store::open_in_memory().unwrap();
    let structured = json!({"style": "bullets", "depth": 2});
    let proposal = store
        .propose_facet("prefs.format", structured.clone(), "structured preference")
        .unwrap();
    let token = store.approve_proposal(&proposal.proposal_id).unwrap();

    let facet = store
        .record_facet_with_token("prefs.format", &structured, &token, Utc::now())
        .unwrap();
    assert_eq!(facet.value, structured);
}

#[test]
fn denied_proposal_cannot_be_approved() {
    let store = Store::open_in_memory().unwrap();
    let proposal = store
        .propose_facet("prefs.tone", json!("direct"), "stated preference")
        .unwrap();
    store.deny_proposal(&proposal.proposal_id).unwrap();

    assert!(store.pending_proposals().unwrap().is_empty());
    assert!(
        store.approve_proposal(&proposal.proposal_id).is_err(),
        "a denied proposal must not be approvable"
    );
}

#[test]
fn forged_token_is_rejected() {
    let store = Store::open_in_memory().unwrap();
    let result =
        store.record_facet_with_token("prefs.tone", &json!("direct"), "tok_forged", Utc::now());
    assert_eq!(downcast_access(result), Some(AccessError::ApprovalInvalid));
}

#[test]
fn confirm_requires_an_existing_claim() {
    let store = Store::open_in_memory().unwrap();
    let result = store.confirm("prefs.tone", true);
    assert_eq!(
        downcast_access(result),
        Some(AccessError::DimensionNotFound("prefs.tone".to_string())),
        "there must be an existing claim to confirm"
    );
}

fn downcast_access(result: Result<Facet>) -> Option<AccessError> {
    result
        .err()
        .and_then(|err| err.downcast::<AccessError>().ok())
}

#[test]
fn ensure_default_grant_downgrades_a_legacy_broad_grant() {
    let store = Store::open_in_memory().unwrap();
    let legacy = crate::grants::Grant {
        grant_id: DEFAULT_GRANT_ID.to_string(),
        scopes: vec![
            "alma.prefs.read".to_string(),
            crate::grants::OBSERVE_SCOPE.to_string(),
            crate::grants::BEHAVIOR_SCOPE.to_string(),
            crate::grants::REPORT_SCOPE.to_string(),
        ],
        purpose: "alma".to_string(),
        ttl: None,
        include_hypotheses: true,
        exclude_dimensions: vec![],
        issued_at: Utc::now().to_rfc3339(),
    };
    store
        .append(&Event::grant_issued(
            "s",
            serde_json::to_value(&legacy).unwrap(),
        ))
        .unwrap();

    store.ensure_default_grant().unwrap();

    let grants = store.active_grants().unwrap();
    assert_eq!(grants.len(), 1);
    let migrated = &grants[0];
    assert!(
        !migrated.allows_behavior(),
        "migration must strip the legacy behavior scope"
    );
    assert!(
        !migrated.allows_report(),
        "migration must strip the legacy report scope"
    );
    assert!(
        migrated.allows_propose(),
        "migration must grant the propose scope"
    );
    assert!(
        migrated
            .scopes
            .iter()
            .any(|scope| scope == "alma.prefs.read"),
        "migration must preserve custom read scopes"
    );
}

#[test]
fn ensure_default_grant_leaves_a_least_privilege_grant_untouched() {
    let store = Store::open_in_memory().unwrap();
    store.ensure_default_grant().unwrap();
    let before = store.list_ordered().unwrap().len();

    store.ensure_default_grant().unwrap();

    assert_eq!(
        store.list_ordered().unwrap().len(),
        before,
        "a current least-privilege grant must not be re-issued"
    );
}

#[test]
fn revoked_default_grant_is_not_reissued_on_ensure() {
    let store = Store::open_in_memory().unwrap();
    store.ensure_default_grant().unwrap();
    store.revoke_grant(DEFAULT_GRANT_ID).unwrap();
    assert!(store.active_grants().unwrap().is_empty());

    store.ensure_default_grant().unwrap();

    assert!(
        store.active_grants().unwrap().is_empty(),
        "a revoked default grant must stay revoked across boots"
    );
}

#[test]
fn issue_then_revoke_updates_active_grants() {
    let store = Store::open_in_memory().unwrap();
    let grant = store
        .issue_grant(
            vec!["alma.prefs.read".to_string()],
            "coaching".to_string(),
            None,
            false,
            vec![],
        )
        .unwrap();
    assert_eq!(store.active_grants().unwrap().len(), 1);

    store.revoke_grant(&grant.grant_id).unwrap();
    assert!(store.active_grants().unwrap().is_empty());
}

#[test]
fn observe_updates_claim_confidence() {
    let store = store_with_claim();
    let before = store.read_facets(None).unwrap()[0].confidence;

    let updated = store
        .observe(
            "craft.style",
            Direction::Contradicts,
            "stopped doing it",
            None,
        )
        .unwrap();
    assert!(updated.confidence < before);
}

#[test]
fn self_report_creates_a_new_facet() {
    let store = Store::open_in_memory().unwrap();
    let facet = store
        .self_report("identity.role", json!("builder"))
        .unwrap();
    assert_eq!(facet.dimension, "identity.role");
    assert_eq!(facet.value, json!("builder"));
    assert!(facet.confidence > 0.0);
}

#[test]
fn self_report_reinforces_confidence_and_survives_replay() {
    let store = store_with_claim();
    let before = store.read_facets(None).unwrap()[0].confidence;
    store
        .self_report("craft.style", json!("pragmatic"))
        .unwrap();
    let after = store
        .read_facets(Some(&["craft.style".to_string()]))
        .unwrap()[0]
        .confidence;
    assert!(after > before);

    store.rebuild().unwrap();
    let replayed = store
        .read_facets(Some(&["craft.style".to_string()]))
        .unwrap()[0]
        .confidence;
    assert!((replayed - after).abs() < f64::EPSILON);
}

#[test]
fn explain_aggregates_provenance_by_source() {
    let store = store_with_claim();
    store
        .observe("craft.style", Direction::Supports, "did it again", None)
        .unwrap();

    let explanation = store.explain("craft.style").unwrap();

    assert_eq!(explanation.dimension, "craft.style");
    let sources: Vec<&str> = explanation
        .provenance
        .iter()
        .map(|entry| entry.source.as_str())
        .collect();
    assert!(sources.contains(&"alma_report"));
    assert!(sources.contains(&"agent_observation"));
    assert!(explanation.evidence_mass > 0.0);
}

#[test]
fn explain_unknown_dimension_errors() {
    let store = Store::open_in_memory().unwrap();
    let err = store.explain("nope.dim").unwrap_err();
    assert_eq!(
        err.downcast_ref::<AccessError>(),
        Some(&AccessError::DimensionNotFound("nope.dim".to_string()))
    );
}

#[test]
fn observe_on_unknown_dimension_without_value_errors() {
    let store = store_with_claim();
    let err = store
        .observe("craft.unknown", Direction::Supports, "noop", None)
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<AccessError>(),
        Some(&AccessError::DimensionNotFound("craft.unknown".to_string()))
    );
}

#[test]
fn cold_start_creates_pending_hypotheses() {
    let store = Store::open_in_memory().unwrap();
    let imported = store
        .cold_start(
            r#"[{"dimension":"prefs.tone","value":"direct"},
                    {"dimension":"identity.role","value":"builder"}]"#,
        )
        .unwrap();
    assert_eq!(imported, 2);

    let pending = store.pending_hypotheses().unwrap();
    assert_eq!(pending.len(), 2);
    assert!(pending
        .iter()
        .all(|claim| claim.status == Status::Hypothesis));
}

#[test]
fn confirm_grounds_a_hypothesis_into_active() {
    let store = Store::open_in_memory().unwrap();
    store
        .cold_start(r#"[{"dimension":"prefs.tone","value":"direct"}]"#)
        .unwrap();

    let confirmed = store.confirm("prefs.tone", true).unwrap();
    assert_eq!(confirmed.status, Status::Active);
    assert!(store.pending_hypotheses().unwrap().is_empty());
}

#[test]
fn confirm_without_a_hypothesis_errors() {
    let store = Store::open_in_memory().unwrap();
    let err = store.confirm("prefs.tone", true).unwrap_err();
    assert_eq!(
        err.downcast_ref::<AccessError>(),
        Some(&AccessError::DimensionNotFound("prefs.tone".to_string()))
    );
}

#[test]
fn rejecting_keeps_hypothesis_and_lowers_confidence() {
    let store = Store::open_in_memory().unwrap();
    store
        .cold_start(r#"[{"dimension":"prefs.tone","value":"direct"}]"#)
        .unwrap();
    let before = store.read_facets(None).unwrap()[0].confidence;

    let rejected = store.confirm("prefs.tone", false).unwrap();
    assert_eq!(rejected.status, Status::Hypothesis);
    assert!(rejected.confidence < before);
}

#[test]
fn record_behavior_grounds_hypothesis_and_outweighs_observation() {
    let by_behavior = Store::open_in_memory().unwrap();
    by_behavior
        .cold_start(r#"[{"dimension":"core.decision_style","value":"deliberate"}]"#)
        .unwrap();
    let behavior_claim = by_behavior
        .record_behavior(
            "core.decision_style",
            Direction::Supports,
            "decided after two days of data gathering",
            "evt_x",
            None,
        )
        .unwrap();
    assert_eq!(behavior_claim.status, Status::Active);

    let by_observation = Store::open_in_memory().unwrap();
    by_observation
        .cold_start(r#"[{"dimension":"core.decision_style","value":"deliberate"}]"#)
        .unwrap();
    let observation_claim = by_observation
        .observe(
            "core.decision_style",
            Direction::Supports,
            "seemed deliberate",
            None,
        )
        .unwrap();

    assert!(behavior_claim.confidence > observation_claim.confidence);
}

fn big_five_lens() -> LensInput {
    crate::lens::parse_lens(
        r#"{
                "lens_id": "big_five",
                "native": [{"key": "openness", "value": "high"}],
                "mapped": [{"dimension": "core.decision_style", "value": "impulsive"}]
            }"#,
    )
    .unwrap()
}

#[test]
fn add_lens_lands_native_and_mapped_as_hypotheses() {
    let store = Store::open_in_memory().unwrap();
    store.entitle_lens("big_five", None).unwrap();
    let imported = store.add_lens(&big_five_lens()).unwrap();
    assert_eq!(imported, 2);

    let all = store.read_facets(None).unwrap();
    assert!(all.iter().all(|facet| facet.status == Status::Hypothesis));
    assert!(all
        .iter()
        .any(|facet| facet.dimension == "big_five.openness"));
    assert!(all
        .iter()
        .any(|facet| facet.dimension == "core.decision_style"));
}

#[test]
fn read_lens_returns_only_the_namespace() {
    let store = Store::open_in_memory().unwrap();
    store.entitle_lens("big_five", None).unwrap();
    store.add_lens(&big_five_lens()).unwrap();

    let native = store.read_lens("big_five").unwrap();
    assert_eq!(native.len(), 1);
    assert_eq!(native[0].dimension, "big_five.openness");
}

#[test]
fn installed_lenses_detects_lens_but_not_generic_priors() {
    let store = Store::open_in_memory().unwrap();
    store.entitle_lens("big_five", None).unwrap();
    store.add_lens(&big_five_lens()).unwrap();
    store
        .cold_start(r#"[{"dimension":"prefs.tone","value":"direct"}]"#)
        .unwrap();

    assert_eq!(store.installed_lenses().unwrap(), vec!["big_five"]);
}

#[test]
fn explain_keeps_the_lens_as_provenance_on_mapped_dimensions() {
    let store = Store::open_in_memory().unwrap();
    store.entitle_lens("big_five", None).unwrap();
    store.add_lens(&big_five_lens()).unwrap();

    let explanation = store.explain("core.decision_style").unwrap();
    let sources: Vec<&str> = explanation
        .provenance
        .iter()
        .map(|entry| entry.source.as_str())
        .collect();
    assert!(sources.contains(&"prior:big_five"));
}

#[test]
fn add_paid_lens_without_entitlement_is_rejected() {
    let store = Store::open_in_memory().unwrap();
    let err = store.add_lens(&big_five_lens()).unwrap_err();
    assert_eq!(
        err.downcast_ref::<AccessError>(),
        Some(&AccessError::EntitlementRequired("big_five".to_string()))
    );
    assert!(store.read_facets(None).unwrap().is_empty());
}

#[test]
fn entitlement_unlocks_a_paid_lens() {
    let store = Store::open_in_memory().unwrap();
    assert!(!store.is_entitled("big_five").unwrap());

    store.entitle_lens("big_five", None).unwrap();
    assert!(store.is_entitled("big_five").unwrap());
    assert_eq!(store.entitled_lenses().unwrap(), vec!["big_five"]);

    let imported = store.add_lens(&big_five_lens()).unwrap();
    assert_eq!(imported, 2);
}

#[test]
fn free_lens_installs_without_entitlement() {
    let store = Store::open_in_memory().unwrap();
    let disc = crate::lens::parse_lens(
        r#"{"lens_id":"disc","native":[{"key":"dominance","value":"high"}]}"#,
    )
    .unwrap();

    let imported = store.add_lens(&disc).unwrap();
    assert_eq!(imported, 1);
    assert!(!store.is_entitled("disc").unwrap());
}

#[test]
fn signed_export_imports_into_a_fresh_store_with_identical_facets() {
    let source = store_with_claim();
    source
        .observe("craft.style", Direction::Supports, "did it again", None)
        .unwrap();
    let key = crate::portability::SelfKey::generate().unwrap();
    let envelope =
        crate::portability::export_self(&source.list_ordered().unwrap(), "s", &key, Utc::now())
            .unwrap();

    let imported = crate::portability::import_self(&envelope).unwrap();
    let fresh = Store::open_in_memory().unwrap();
    let count = fresh.import_events(&imported.events).unwrap();

    assert_eq!(count, source.count().unwrap() as usize);
    assert_eq!(
        fresh.read_facets(None).unwrap(),
        source.read_facets(None).unwrap()
    );
}

#[test]
fn import_into_a_non_empty_store_is_rejected() {
    let store = store_with_claim();
    let err = store.import_events(&[]).unwrap_err();
    assert!(err.to_string().contains("empty store"));
}

#[test]
fn record_view_then_audit_returns_recent_reads() {
    let store = store_with_claim();
    store.record_view(json!({ "dimensions": ["a"] })).unwrap();
    store.record_view(json!({ "dimensions": ["b"] })).unwrap();
    store.record_view(json!({ "dimensions": ["c"] })).unwrap();

    let recent = store.audit(2).unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[1].payload.as_ref().unwrap()["dimensions"][0], "c");
}

#[test]
fn remove_lens_drops_its_facets_and_uninstalls_it() {
    let store = Store::open_in_memory().unwrap();
    store.entitle_lens("big_five", None).unwrap();
    store.add_lens(&big_five_lens()).unwrap();
    assert_eq!(store.installed_lenses().unwrap(), vec!["big_five"]);

    store.remove_lens("big_five").unwrap();
    assert!(store.installed_lenses().unwrap().is_empty());
    assert!(store.read_lens("big_five").unwrap().is_empty());
    assert!(store.read_facets(None).unwrap().is_empty());
}

#[test]
fn revoked_entitlement_gates_a_paid_lens_again() {
    let store = Store::open_in_memory().unwrap();
    store.entitle_lens("big_five", None).unwrap();
    assert!(store.is_entitled("big_five").unwrap());

    store.revoke_entitlement("big_five").unwrap();
    assert!(!store.is_entitled("big_five").unwrap());
    assert!(store.add_lens(&big_five_lens()).is_err());
}

#[test]
fn expired_entitlement_is_not_active() {
    let store = Store::open_in_memory().unwrap();
    let past = (Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    store.entitle_lens("big_five", Some(&past)).unwrap();
    assert!(!store.is_entitled("big_five").unwrap());

    let future = (Utc::now() + chrono::Duration::days(1)).to_rfc3339();
    store.entitle_lens("big_five", Some(&future)).unwrap();
    assert!(store.is_entitled("big_five").unwrap());
}

#[test]
fn import_merge_adds_only_new_events_and_is_idempotent() {
    let source = store_with_claim();
    let events = source.list_ordered().unwrap();

    let target = Store::open_in_memory().unwrap();
    let first = target.import_events_merge(&events).unwrap();
    assert_eq!(first, events.len());

    let second = target.import_events_merge(&events).unwrap();
    assert_eq!(second, 0);
    assert_eq!(target.count().unwrap(), source.count().unwrap());
}

#[test]
fn access_request_can_be_approved_into_a_grant() {
    let store = store_with_claim();
    let request_id = store
        .request_access(
            vec!["alma.prefs.read".to_string()],
            "coaching".to_string(),
            Some(7),
            Some("let me coach you".to_string()),
        )
        .unwrap();
    assert_eq!(store.pending_requests().unwrap().len(), 1);

    let grant = store.approve_request(&request_id).unwrap();
    assert_eq!(grant.purpose, "coaching");
    assert!(grant.ttl.is_some());
    assert!(store.pending_requests().unwrap().is_empty());
    assert!(store
        .active_grants()
        .unwrap()
        .iter()
        .any(|active| active.grant_id == grant.grant_id));
}

#[test]
fn access_request_can_be_denied() {
    let store = store_with_claim();
    let request_id = store
        .request_access(
            vec!["alma.core.read".to_string()],
            "audit".to_string(),
            None,
            None,
        )
        .unwrap();

    store.deny_request(&request_id).unwrap();
    assert!(store.pending_requests().unwrap().is_empty());
    assert!(store.deny_request(&request_id).is_err());
}
