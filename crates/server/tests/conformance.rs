//! Executes Alma's implementation-neutral behavioral conformance fixtures.

use std::fs;
use std::path::{Path, PathBuf};

use alma_core::grants::{self, AccessError, Grant};
use alma_core::lens::parse_lens;
use alma_core::model::{Direction, Event, ValueType};
use alma_core::portability::{export_self, import_self};
use alma_core::{SelfKey, Store};
use alma_server::view;
use alma_spec::{is_canonical_layer, layer_of, WIRE_VERSION};
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

const SUBJECT: &str = "sub_conformance";
const ISSUED_AT: &str = "2026-06-16T00:00:00Z";

#[derive(Debug, Deserialize)]
struct ConformanceCase {
    name: String,
    category: String,
    #[serde(default)]
    initial_events: Vec<Event>,
    grant: Option<GrantCase>,
    operation: Operation,
    expected: Expected,
}

#[derive(Debug, Deserialize)]
struct GrantCase {
    grant_id: String,
    scopes: Vec<String>,
    purpose: String,
    #[serde(default = "default_include_hypotheses")]
    include_hypotheses: bool,
    #[serde(default)]
    exclude_dimensions: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Operation {
    GetReading {
        dimensions: Option<Vec<String>>,
        question: Option<String>,
    },
    RecordFacet {
        dimension: String,
        value: Value,
    },
    Observe {
        dimension: String,
        direction: Direction,
        summary: String,
        value: Option<Value>,
    },
    RecordBehavior {
        dimension: String,
        direction: Direction,
        summary: String,
        evidence_ref: String,
        value: Option<Value>,
    },
    CompareSignalWeights {
        dimension: String,
        initial_value: Value,
        direction: Direction,
        summary: String,
        evidence_ref: String,
    },
    ParseLensInput {
        input: Value,
    },
    ImportTamperedExport,
    ProposeFacet {
        dimension: String,
        value: Value,
        reason: String,
    },
    RecordFacetWithApproval {
        dimension: String,
        value: Value,
    },
    RecordFacetTokenInvalid {
        dimension: String,
        value: Value,
        scenario: String,
    },
    RevokeThenRead {
        dimensions: Option<Vec<String>>,
    },
    DenyProposalThenApprove {
        dimension: String,
        value: Value,
        reason: String,
    },
    RedeemExpiredToken {
        dimension: String,
        value: Value,
    },
    RecordFacetAgentSurface {
        dimension: String,
        value: Value,
        approval_token: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
struct Expected {
    status: ExpectedStatus,
    error_code: Option<String>,
    error_contains: Option<String>,
    #[serde(default)]
    facets_present: Vec<String>,
    #[serde(default)]
    facets_absent: Vec<String>,
    audit_view_served_delta: Option<usize>,
    behavior_changes_more_than_observe: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExpectedStatus {
    Ok,
    Error,
}

struct ProtocolError {
    code: Option<String>,
    message: String,
}

type ProtocolResult = std::result::Result<Value, ProtocolError>;

#[test]
fn conformance_cases_pass() {
    for case in load_cases().expect("load conformance cases") {
        run_case(&case).unwrap_or_else(|err| {
            panic!("{} [{}] failed: {err:#}", case.name, case.category);
        });
    }
}

fn load_cases() -> Result<Vec<ConformanceCase>> {
    let mut files: Vec<PathBuf> = fs::read_dir(cases_dir())?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.sort();
    files
        .into_iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .map(|path| {
            let content =
                fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
            serde_json::from_str(&content).with_context(|| format!("parse {}", path.display()))
        })
        .collect()
}

fn cases_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("conformance")
        .join(WIRE_VERSION)
        .join("cases")
}

fn run_case(case: &ConformanceCase) -> Result<()> {
    let store = Store::open_in_memory()?;
    for event in &case.initial_events {
        store.append(event)?;
    }
    store.rebuild()?;
    if let Some(grant) = &case.grant {
        install_grant(&store, grant)?;
    }

    let audit_before = store.audit(100)?.len();
    let result = execute(&store, case);
    let audit_after = store.audit(100)?.len();

    assert_expected(case, result, audit_after.saturating_sub(audit_before))
}

fn install_grant(store: &Store, grant: &GrantCase) -> Result<()> {
    let grant = Grant {
        grant_id: grant.grant_id.clone(),
        scopes: grant.scopes.clone(),
        purpose: grant.purpose.clone(),
        ttl: None,
        include_hypotheses: grant.include_hypotheses,
        exclude_dimensions: grant.exclude_dimensions.clone(),
        issued_at: ISSUED_AT.to_string(),
    };
    store.append(&Event::grant_issued(SUBJECT, serde_json::to_value(grant)?))
}

fn execute(store: &Store, case: &ConformanceCase) -> ProtocolResult {
    match &case.operation {
        Operation::GetReading {
            dimensions,
            question,
        } => get_reading(store, case, dimensions.clone(), question.clone()),
        Operation::RecordFacet { dimension, value } => {
            let grant = active_grant(store, case)?;
            if !grant.allows_report() {
                return access_error(AccessError::ReportForbidden);
            }
            store
                .record_facet(dimension, value.clone())
                .map(|facet| json!({ "facet": facet }))
                .map_err(protocol_error)
        }
        Operation::Observe {
            dimension,
            direction,
            summary,
            value,
        } => {
            let grant = active_grant(store, case)?;
            if !grant.allows_observe() {
                return access_error(AccessError::ObserveForbidden);
            }
            store
                .observe(dimension, *direction, summary, value.clone())
                .map(|facet| json!({ "facet": facet }))
                .map_err(protocol_error)
        }
        Operation::RecordBehavior {
            dimension,
            direction,
            summary,
            evidence_ref,
            value,
        } => {
            let grant = active_grant(store, case)?;
            if !grant.allows_behavior() {
                return access_error(AccessError::BehaviorForbidden);
            }
            store
                .record_behavior(dimension, *direction, summary, evidence_ref, value.clone())
                .map(|facet| json!({ "facet": facet }))
                .map_err(protocol_error)
        }
        Operation::CompareSignalWeights {
            dimension,
            initial_value,
            direction,
            summary,
            evidence_ref,
        } => compare_signal_weights(
            dimension,
            initial_value.clone(),
            *direction,
            summary,
            evidence_ref,
        ),
        Operation::ParseLensInput { input } => {
            let payload = serde_json::to_string(input).map_err(protocol_error)?;
            parse_lens(&payload)
                .map(|lens| json!({ "lens_id": lens.lens_id }))
                .map_err(|err| coded_error("LENS_INPUT_INVALID", err))
        }
        Operation::ImportTamperedExport => import_tampered_export(),
        Operation::ProposeFacet {
            dimension,
            value,
            reason,
        } => {
            let grant = active_grant(store, case)?;
            if !grant.allows_propose() {
                return access_error(AccessError::ProposeForbidden);
            }
            grants::ensure_in_scope(&grant, std::slice::from_ref(dimension))
                .map_err(access_protocol_error)?;
            store
                .propose_facet(dimension, value.clone(), reason)
                .map(|proposal| json!({ "proposal_id": proposal.proposal_id }))
                .map_err(store_error)
        }
        Operation::RecordFacetWithApproval { dimension, value } => {
            record_facet_with_approval(store, case, dimension, value.clone())
        }
        Operation::RecordFacetTokenInvalid {
            dimension,
            value,
            scenario,
        } => record_facet_token_invalid(store, dimension, value.clone(), scenario),
        Operation::RevokeThenRead { dimensions } => {
            revoke_then_read(store, case, dimensions.clone())
        }
        Operation::DenyProposalThenApprove {
            dimension,
            value,
            reason,
        } => deny_proposal_then_approve(store, case, dimension, value.clone(), reason),
        Operation::RedeemExpiredToken { dimension, value } => {
            redeem_expired_token(store, dimension, value.clone())
        }
        Operation::RecordFacetAgentSurface {
            dimension,
            value,
            approval_token,
        } => record_facet_agent_surface(
            store,
            case,
            dimension,
            value.clone(),
            approval_token.as_deref(),
        ),
    }
}

/// Revokes the active grant, then attempts a read; mirrors a consumer whose
/// access was pulled mid-session. The read must fail closed (`GRANT_REVOKED`).
fn revoke_then_read(
    store: &Store,
    case: &ConformanceCase,
    dimensions: Option<Vec<String>>,
) -> ProtocolResult {
    let grant = active_grant(store, case)?;
    store
        .append(&Event::grant_revoked(SUBJECT, &grant.grant_id))
        .map_err(protocol_error)?;
    get_reading(store, case, dimensions, None)
}

/// A denied proposal yields no approval token and cannot later be approved, so
/// the durable-write path stays closed once the person says no.
fn deny_proposal_then_approve(
    store: &Store,
    case: &ConformanceCase,
    dimension: &str,
    value: Value,
    reason: &str,
) -> ProtocolResult {
    let grant = active_grant(store, case)?;
    if !grant.allows_propose() {
        return access_error(AccessError::ProposeForbidden);
    }
    let proposal = store
        .propose_facet(dimension, value, reason)
        .map_err(store_error)?;
    store
        .deny_proposal(&proposal.proposal_id)
        .map_err(store_error)?;
    store
        .approve_proposal(&proposal.proposal_id)
        .map(|token| json!({ "token": token }))
        .map_err(store_error)
}

/// An approval token cannot outlive its proposal window: redeeming after expiry
/// must fail with `APPROVAL_EXPIRED` even though the token was once valid.
fn redeem_expired_token(store: &Store, dimension: &str, value: Value) -> ProtocolResult {
    let token = approved_token(store, dimension, value.clone())?;
    let well_past_expiry = Utc::now() + chrono::Duration::days(365);
    store
        .record_facet_with_token(dimension, &value, &token, well_past_expiry)
        .map(|facet| json!({ "facet": facet }))
        .map_err(store_error)
}

/// Mirrors the agent surface's durable-write gate: a `propose`-scoped agent that
/// calls record_facet without an approval token is rejected (`APPROVAL_REQUIRED`).
fn record_facet_agent_surface(
    store: &Store,
    case: &ConformanceCase,
    dimension: &str,
    value: Value,
    approval_token: Option<&str>,
) -> ProtocolResult {
    let grant = active_grant(store, case)?;
    if !grant.allows_propose() {
        return access_error(AccessError::ProposeForbidden);
    }
    let token = approval_token
        .filter(|token| !token.trim().is_empty())
        .ok_or(())
        .map_err(|()| access_protocol_error(AccessError::ApprovalRequired))?;
    redeem(store, dimension, &value, token)
}

/// Drives the full consent path (propose, human approval, redeem) so a durable
/// write is only possible with a server-minted, single-use approval token.
fn record_facet_with_approval(
    store: &Store,
    case: &ConformanceCase,
    dimension: &str,
    value: Value,
) -> ProtocolResult {
    let grant = active_grant(store, case)?;
    if !grant.allows_propose() {
        return access_error(AccessError::ProposeForbidden);
    }
    let token = approved_token(store, dimension, value.clone())?;
    store
        .record_facet_with_token(dimension, &value, &token, Utc::now())
        .map(|facet| json!({ "facet": facet }))
        .map_err(store_error)
}

/// Exercises the rejection paths of the approval token: a forged token, a
/// value the person never approved, and replaying a single-use token.
fn record_facet_token_invalid(
    store: &Store,
    dimension: &str,
    value: Value,
    scenario: &str,
) -> ProtocolResult {
    match scenario {
        "forged" => redeem(store, dimension, &value, "tok_forged"),
        "mismatch" => {
            let token = approved_token(store, dimension, value)?;
            let other = json!("a value the person never approved");
            redeem(store, dimension, &other, &token)
        }
        "replay" => {
            let token = approved_token(store, dimension, value.clone())?;
            redeem(store, dimension, &value, &token)?;
            redeem(store, dimension, &value, &token)
        }
        other => Err(protocol_error(format!("unknown scenario {other}"))),
    }
}

fn approved_token(store: &Store, dimension: &str, value: Value) -> Result<String, ProtocolError> {
    let proposal = store
        .propose_facet(dimension, value, "conformance")
        .map_err(store_error)?;
    store
        .approve_proposal(&proposal.proposal_id)
        .map_err(store_error)
}

fn redeem(store: &Store, dimension: &str, value: &Value, token: &str) -> ProtocolResult {
    store
        .record_facet_with_token(dimension, value, token, Utc::now())
        .map(|facet| json!({ "facet": facet }))
        .map_err(store_error)
}

fn get_reading(
    store: &Store,
    case: &ConformanceCase,
    dimensions: Option<Vec<String>>,
    question: Option<String>,
) -> ProtocolResult {
    let events = store.list_ordered().map_err(protocol_error)?;
    let grant_id = case
        .grant
        .as_ref()
        .map(|grant| grant.grant_id.as_str())
        .ok_or_else(|| ProtocolError {
            code: Some("GRANT_NOT_FOUND".to_string()),
            message: "conformance case has no grant".to_string(),
        })?;
    let grant = grants::resolve(&events, Utc::now(), grant_id).map_err(access_protocol_error)?;
    if let Some(dimensions) = &dimensions {
        grants::ensure_in_scope(&grant, dimensions).map_err(access_protocol_error)?;
    }
    let visible: Vec<_> = store
        .read_facets(dimensions.as_deref())
        .map_err(protocol_error)?
        .into_iter()
        .filter(|facet| grant.allows_dimension(&facet.dimension))
        .filter(|facet| is_canonical_layer(layer_of(&facet.dimension)))
        .filter(|facet| {
            grant.include_hypotheses || facet.status != alma_core::model::Status::Hypothesis
        })
        .collect();
    store
        .record_view(json!({
            "grant_id": grant.grant_id,
            "purpose": grant.purpose,
            "dimensions": dimensions,
            "question": question.clone()
        }))
        .map_err(protocol_error)?;
    let reading = view::build_reading(
        question,
        visible,
        &grant.purpose,
        &grant.grant_id,
        grant.exclude_dimensions,
    );
    serde_json::to_value(reading).map_err(protocol_error)
}

fn active_grant(
    store: &Store,
    case: &ConformanceCase,
) -> std::result::Result<Grant, ProtocolError> {
    let grant_id = case
        .grant
        .as_ref()
        .map(|grant| grant.grant_id.as_str())
        .ok_or_else(|| ProtocolError {
            code: Some("GRANT_NOT_FOUND".to_string()),
            message: "conformance case has no grant".to_string(),
        })?;
    let events = store.list_ordered().map_err(protocol_error)?;
    grants::resolve(&events, Utc::now(), grant_id).map_err(access_protocol_error)
}

fn compare_signal_weights(
    dimension: &str,
    initial_value: Value,
    direction: Direction,
    summary: &str,
    evidence_ref: &str,
) -> ProtocolResult {
    let observe_store = weighted_store(dimension, initial_value.clone()).map_err(protocol_error)?;
    let behavior_store = weighted_store(dimension, initial_value).map_err(protocol_error)?;
    let baseline = observe_store
        .read_facets(Some(&[dimension.to_string()]))
        .map_err(protocol_error)?
        .first()
        .ok_or_else(|| ProtocolError {
            code: None,
            message: format!("missing baseline facet for {dimension}"),
        })?
        .confidence;

    let observed = observe_store
        .observe(dimension, direction, summary, None)
        .map_err(protocol_error)?
        .confidence;
    let behaved = behavior_store
        .record_behavior(dimension, direction, summary, evidence_ref, None)
        .map_err(protocol_error)?
        .confidence;

    Ok(json!({
        "behavior_changes_more_than_observe": (baseline - behaved).abs() > (baseline - observed).abs()
    }))
}

fn weighted_store(dimension: &str, value: Value) -> Result<Store> {
    let store = Store::open_in_memory()?;
    store.append(&Event::claim_created(
        SUBJECT,
        dimension,
        value,
        ValueType::Narrative,
    ))?;
    store.rebuild()?;
    Ok(store)
}

fn import_tampered_export() -> ProtocolResult {
    let key = SelfKey::generate().map_err(protocol_error)?;
    let envelope = export_self(&[], SUBJECT, &key, Utc::now()).map_err(protocol_error)?;
    let mut parts: Vec<String> = envelope.split('.').map(str::to_string).collect();
    let Some(payload) = parts.get_mut(1) else {
        return Err(protocol_error("missing payload segment"));
    };
    let replacement = if payload.starts_with('A') { 'B' } else { 'A' };
    payload.replace_range(0..1, &replacement.to_string());
    let tampered = parts.join(".");
    import_self(&tampered)
        .map(|imported| json!({ "events": imported.events.len() }))
        .map_err(|err| coded_error("EXPORT_VERIFICATION_FAILED", err))
}

fn assert_expected(
    case: &ConformanceCase,
    result: ProtocolResult,
    audit_delta: usize,
) -> Result<()> {
    if let Some(expected_delta) = case.expected.audit_view_served_delta {
        if audit_delta != expected_delta {
            return Err(anyhow!(
                "audit delta mismatch: expected {expected_delta}, got {audit_delta}"
            ));
        }
    }

    match (case.expected.status, result) {
        (ExpectedStatus::Ok, Ok(value)) => assert_ok_expectations(case, &value),
        (ExpectedStatus::Ok, Err(err)) => Err(anyhow!("expected ok, got error: {}", err.message)),
        (ExpectedStatus::Error, Ok(value)) => Err(anyhow!("expected error, got ok: {value}")),
        (ExpectedStatus::Error, Err(err)) => assert_error_expectations(case, &err),
    }
}

fn assert_ok_expectations(case: &ConformanceCase, value: &Value) -> Result<()> {
    for dimension in &case.expected.facets_present {
        if value["facets"].get(dimension).is_none() {
            return Err(anyhow!(
                "expected facet {dimension} to be present in {value}"
            ));
        }
    }
    for dimension in &case.expected.facets_absent {
        if value["facets"].get(dimension).is_some() {
            return Err(anyhow!(
                "expected facet {dimension} to be absent in {value}"
            ));
        }
    }
    if let Some(expected) = case.expected.behavior_changes_more_than_observe {
        let actual = value["behavior_changes_more_than_observe"]
            .as_bool()
            .ok_or_else(|| anyhow!("missing behavior_changes_more_than_observe bool in {value}"))?;
        if actual != expected {
            return Err(anyhow!(
                "behavior weight mismatch: expected {expected}, got {actual}"
            ));
        }
    }
    Ok(())
}

fn assert_error_expectations(case: &ConformanceCase, err: &ProtocolError) -> Result<()> {
    if let Some(expected_code) = &case.expected.error_code {
        if err.code.as_deref() != Some(expected_code.as_str()) {
            return Err(anyhow!(
                "error code mismatch: expected {expected_code}, got {:?} ({})",
                err.code,
                err.message
            ));
        }
    }
    if let Some(needle) = &case.expected.error_contains {
        if !err.message.contains(needle) {
            return Err(anyhow!(
                "error message mismatch: expected substring '{needle}', got '{}'",
                err.message
            ));
        }
    }
    Ok(())
}

fn protocol_error(err: impl std::fmt::Display) -> ProtocolError {
    ProtocolError {
        code: None,
        message: err.to_string(),
    }
}

/// Maps a store error to a protocol error, recovering the stable
/// [`AccessError`] code when the failure carries one.
fn store_error(err: anyhow::Error) -> ProtocolError {
    match err.downcast::<AccessError>() {
        Ok(access) => access_protocol_error(access),
        Err(other) => protocol_error(other),
    }
}

fn coded_error(code: &str, err: impl std::fmt::Display) -> ProtocolError {
    ProtocolError {
        code: Some(code.to_string()),
        message: err.to_string(),
    }
}

fn access_error(err: AccessError) -> ProtocolResult {
    Err(access_protocol_error(err))
}

fn access_protocol_error(err: AccessError) -> ProtocolError {
    ProtocolError {
        code: Some(err.code().to_string()),
        message: err.to_string(),
    }
}

fn default_include_hypotheses() -> bool {
    true
}
