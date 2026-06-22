//! Access surface layered on the event log: grants, observations and read audit.
//!
//! Every operation here appends an event; current grants and the audit trail are
//! folded from the log on demand (low volume, no separate projection needed).

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{anyhow, ensure, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use super::Store;
use crate::catalog::{self, LensTier};
use crate::cold_start::{self, CandidateFacet};
use crate::grants::{self, AccessError, Grant};
use crate::lens::LensInput;
use crate::model::{Direction, Event, EventType, Facet, Status};
use crate::proposals::{self, Proposal, ProposalStatus};
use crate::reconcile::source_weight;

const PRIOR_PREFIX: &str = "prior:";

const DEFAULT_SUBJECT: &str = "self_local";

/// Hours a staged save proposal (and its approval token) remains valid.
pub const PROPOSAL_TTL_HOURS: i64 = 24;

/// One source's aggregated contribution to a claim, with no raw evidence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceContribution {
    /// The contributing source label.
    pub source: String,
    /// How many signals came from it.
    pub signals: usize,
    /// Total weight it contributed.
    pub weight: f64,
}

/// How a claim's confidence was built: the current state plus a per-source
/// breakdown. Deliberately omits raw evidence summaries (only sources and
/// weights), so provenance never leaks the underlying evidence.
#[derive(Debug, Serialize)]
pub struct Explanation {
    /// Dimension being explained.
    pub dimension: String,
    /// Current confidence of the leading value.
    pub confidence: f64,
    /// Lifecycle status of the facet.
    pub status: Status,
    /// Accumulated evidence mass behind the leader.
    pub evidence_mass: f64,
    /// Whether the facet is contested.
    pub contested: bool,
    /// Per-source breakdown of the evidence (no raw summaries).
    pub provenance: Vec<SourceContribution>,
}

/// A pending out-of-band request for a grant, awaiting the subject's decision.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccessRequest {
    /// Unique id (`req_<uuid>`).
    pub request_id: String,
    /// Scopes the request asks for.
    pub scopes: Vec<String>,
    /// Purpose the requested grant would carry.
    pub purpose: String,
    /// Optional lifetime in days for the grant if approved.
    pub ttl_days: Option<i64>,
    /// Optional human-readable note.
    pub note: Option<String>,
}

impl AccessRequest {
    fn from_event(event: &Event) -> Option<Self> {
        let payload = event.payload.as_ref()?;
        Some(Self {
            request_id: payload.get("request_id")?.as_str()?.to_string(),
            scopes: payload
                .get("scopes")?
                .as_array()?
                .iter()
                .filter_map(|scope| scope.as_str().map(str::to_string))
                .collect(),
            purpose: payload.get("purpose")?.as_str()?.to_string(),
            ttl_days: payload.get("ttl_days").and_then(Value::as_i64),
            note: payload
                .get("note")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }
}

impl Store {
    /// Auto-issues the default local grant if no active one exists, and migrates
    /// a legacy default grant down to least privilege if it predates the
    /// consent-token model.
    pub fn ensure_default_grant(&self) -> Result<()> {
        let events = self.list_ordered()?;
        match grants::resolve(&events, Utc::now(), grants::DEFAULT_GRANT_ID) {
            Ok(grant) => self.migrate_default_grant_if_needed(&grant),
            Err(AccessError::Revoked | AccessError::Expired) => Ok(()),
            Err(AccessError::NotFound) => {
                let grant = grants::default_grant(&Utc::now().to_rfc3339());
                self.append_grant(&grant)
            }
            Err(other) => Err(other.into()),
        }
    }

    /// Downgrades a legacy default grant that still carries strong write scopes
    /// (`alma.behavior`/`alma.report`) to the current least-privilege set,
    /// appending a fresh `grant_issued` so the change is auditable and the old
    /// scopes remain visible in the log. Custom read scopes are preserved.
    fn migrate_default_grant_if_needed(&self, grant: &Grant) -> Result<()> {
        if !grant.allows_behavior() && !grant.allows_report() {
            return Ok(());
        }
        let mut scopes: Vec<String> = grant
            .scopes
            .iter()
            .filter(|scope| {
                scope.as_str() != grants::BEHAVIOR_SCOPE && scope.as_str() != grants::REPORT_SCOPE
            })
            .cloned()
            .collect();
        if !scopes.iter().any(|scope| scope == grants::PROPOSE_SCOPE) {
            scopes.push(grants::PROPOSE_SCOPE.to_string());
        }
        let migrated = Grant {
            scopes,
            issued_at: Utc::now().to_rfc3339(),
            ..grant.clone()
        };
        self.append_grant(&migrated)
    }

    /// Issues a grant (auto-approved locally) and returns it.
    pub fn issue_grant(
        &self,
        scopes: Vec<String>,
        purpose: String,
        ttl: Option<String>,
        include_hypotheses: bool,
        exclude_dimensions: Vec<String>,
    ) -> Result<Grant> {
        let grant = Grant {
            grant_id: new_grant_id(),
            scopes,
            purpose,
            ttl,
            include_hypotheses,
            exclude_dimensions,
            issued_at: Utc::now().to_rfc3339(),
        };
        self.append_grant(&grant)?;
        Ok(grant)
    }

    /// Revokes a grant by id (idempotent; revocation is just an event).
    pub fn revoke_grant(&self, grant_id: &str) -> Result<()> {
        let subject = self.access_subject()?;
        self.append(&Event::grant_revoked(&subject, grant_id))
    }

    /// Currently active grants.
    pub fn active_grants(&self) -> Result<Vec<Grant>> {
        Ok(grants::active_grants(&self.list_ordered()?, Utc::now()))
    }

    /// Records a `view_served` audit event for a served read.
    pub fn record_view(&self, payload: Value) -> Result<()> {
        let subject = self.access_subject()?;
        self.append(&Event::view_served(&subject, payload))
    }

    /// Appends an observation as an `agent_observation` signal, re-projects, and
    /// returns the affected claim. Errors with `DimensionNotFound` when the
    /// observation produced no claim (e.g. a valueless signal on an unknown
    /// dimension), so the caller never mistakes a no-op for success.
    pub fn observe(
        &self,
        dimension: &str,
        direction: Direction,
        summary: &str,
        value: Option<Value>,
    ) -> Result<Facet> {
        let subject = self.access_subject()?;
        self.append(&Event::observation(
            &subject, dimension, direction, summary, value,
        ))?;
        self.rebuild()?;
        self.require_facet(dimension)
    }

    /// Imports candidate facets (parsed from JSON) as `prior:*` signals and
    /// re-projects. Returns how many candidates were ingested.
    pub fn cold_start(&self, json: &str) -> Result<usize> {
        let candidates = cold_start::parse_candidates(json)?;
        self.cold_start_from(&candidates)
    }

    /// Imports already-parsed candidates as `prior:*` signals and re-projects.
    pub fn cold_start_from(&self, candidates: &[CandidateFacet]) -> Result<usize> {
        let subject = self.access_subject()?;
        for candidate in candidates {
            self.append(&candidate.to_event(&subject))?;
        }
        self.rebuild()?;
        Ok(candidates.len())
    }

    /// Imports a verified event log into a **fresh** store: replays the events
    /// and rebuilds the projection, so the imported self is reconstructed rather
    /// than trusted. Refuses a non-empty store (merge is out of scope).
    pub fn import_events(&self, events: &[Event]) -> Result<usize> {
        ensure!(
            self.count()? == 0,
            "import requires an empty store (found existing events)"
        );
        for event in events {
            self.append(event)?;
        }
        self.rebuild()?;
        Ok(events.len())
    }

    /// Merges imported events into a (possibly non-empty) store, appending only
    /// those whose `event_id` is new, then re-projecting. Returns how many were
    /// added; re-importing the same bundle is a no-op.
    pub fn import_events_merge(&self, events: &[Event]) -> Result<usize> {
        let existing: BTreeSet<String> = self
            .list_ordered()?
            .into_iter()
            .map(|event| event.event_id)
            .collect();
        let mut added = 0;
        for event in events {
            if existing.contains(&event.event_id) {
                continue;
            }
            self.append(event)?;
            added += 1;
        }
        self.rebuild()?;
        Ok(added)
    }

    /// Installs a lens: appends its `prior:<lens_id>` signals (native namespaced
    /// facets plus mapped canonical priors) and re-projects. Returns how many
    /// signals were ingested. Lens facets are hypotheses until confirmed.
    ///
    /// Paid Lenses (per [`crate::catalog`]) require a prior entitlement; without
    /// one this errors with `EntitlementRequired`. Free and unlisted Lenses
    /// install directly.
    pub fn add_lens(&self, input: &LensInput) -> Result<usize> {
        if catalog::tier_of(&input.lens_id) == LensTier::Paid
            && !self.is_entitled(&input.lens_id)?
        {
            return Err(AccessError::EntitlementRequired(input.lens_id.clone()).into());
        }
        let subject = self.access_subject()?;
        let events = input.to_events(&subject);
        for event in &events {
            self.append(event)?;
        }
        self.rebuild()?;
        Ok(events.len())
    }

    /// Records an entitlement to install a (paid) Lens. This is the local
    /// entitlement stand-in (this build has no billing backend); it only
    /// appends a `lens_entitled` event and does not touch the projection. An
    /// optional `ttl` (RFC 3339) expires the entitlement.
    pub fn entitle_lens(&self, lens_id: &str, ttl: Option<&str>) -> Result<()> {
        let subject = self.access_subject()?;
        self.append(&Event::lens_entitled(&subject, lens_id, ttl))
    }

    /// Revokes a (paid) Lens entitlement so `add_lens` gates it again.
    pub fn revoke_entitlement(&self, lens_id: &str) -> Result<()> {
        let subject = self.access_subject()?;
        self.append(&Event::entitlement_revoked(&subject, lens_id))
    }

    /// Lens ids the subject is currently entitled to: folded from
    /// `lens_entitled` / `entitlement_revoked` events, with expired entitlements
    /// (those past their `ttl`) dropped.
    pub fn entitled_lenses(&self) -> Result<Vec<String>> {
        let now = Utc::now();
        let mut expiry: BTreeMap<String, Option<DateTime<Utc>>> = BTreeMap::new();
        for event in self.list_ordered()? {
            let Some(lens_id) = lens_id_payload(&event) else {
                continue;
            };
            match event.r#type {
                EventType::LensEntitled => {
                    expiry.insert(lens_id, entitlement_ttl(&event));
                }
                EventType::EntitlementRevoked => {
                    expiry.remove(&lens_id);
                }
                _ => {}
            }
        }
        Ok(expiry
            .into_iter()
            .filter(|(_, ttl)| ttl.is_none_or(|deadline| deadline > now))
            .map(|(lens_id, _)| lens_id)
            .collect())
    }

    /// Whether the subject is entitled to a given Lens.
    pub fn is_entitled(&self, lens_id: &str) -> Result<bool> {
        Ok(self
            .entitled_lenses()?
            .iter()
            .any(|entitled| entitled == lens_id))
    }

    /// Lens ids currently installed, identified by their native namespace: a
    /// `prior:<lens_id>` signal whose dimension is `{lens_id}.*`. Generic prior
    /// imports (which target canonical dimensions) are excluded, and lenses
    /// tombstoned by a later `lens_removed` (with no re-install after it) drop out.
    pub fn installed_lenses(&self) -> Result<Vec<String>> {
        let events = self.list_ordered()?;
        let removed_at = last_removed_index(&events);
        let mut lenses: BTreeSet<String> = BTreeSet::new();
        for (index, event) in events.iter().enumerate() {
            let Some(lens_id) = native_lens_id(event) else {
                continue;
            };
            if removed_at
                .get(&lens_id)
                .is_none_or(|&removed| index > removed)
            {
                lenses.insert(lens_id);
            }
        }
        Ok(lenses.into_iter().collect())
    }

    /// Removes an installed Lens: appends a `lens_removed` tombstone and
    /// re-projects, so its native facets and mapped priors drop from the model.
    /// Re-installing later works because the tombstone only affects earlier events.
    pub fn remove_lens(&self, lens_id: &str) -> Result<()> {
        let subject = self.access_subject()?;
        self.append(&Event::lens_removed(&subject, lens_id))?;
        self.rebuild()
    }

    /// Reads the native facets of a lens: those whose dimension is `{lens_id}.*`.
    /// Mapped priors (on canonical dimensions) are reached via [`Self::read_facets`].
    pub fn read_lens(&self, lens_id: &str) -> Result<Vec<Facet>> {
        let prefix = format!("{lens_id}.");
        Ok(self
            .read_facets(None)?
            .into_iter()
            .filter(|facet| facet.dimension.starts_with(&prefix))
            .collect())
    }

    /// Records a person-approved facet value as an `alma_report` assertion.
    pub fn record_facet(&self, dimension: &str, value: Value) -> Result<Facet> {
        let subject = self.access_subject()?;
        let value_type = crate::model::value_type_of(&value);
        self.append(&Event::alma_report(&subject, dimension, value, value_type))?;
        self.rebuild()?;
        self.require_facet(dimension)
    }

    /// Alias for [`Self::record_facet`].
    pub fn self_report(&self, dimension: &str, value: Value) -> Result<Facet> {
        self.record_facet(dimension, value)
    }

    /// Stages a non-mutating save proposal for human approval and returns it.
    ///
    /// This appends only a `facet_proposed` meta event; the projection is left
    /// untouched until the proposal is approved and its token redeemed via
    /// [`Self::record_facet_with_token`].
    pub fn propose_facet(&self, dimension: &str, value: Value, reason: &str) -> Result<Proposal> {
        let subject = self.access_subject()?;
        let now = Utc::now();
        let proposal = Proposal {
            proposal_id: new_proposal_id(),
            dimension: dimension.to_string(),
            value,
            reason: reason.to_string(),
            created_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::hours(PROPOSAL_TTL_HOURS)).to_rfc3339(),
            status: ProposalStatus::Pending,
        };
        self.append(&Event::facet_proposed(
            &subject,
            serde_json::json!({
                "proposal_id": proposal.proposal_id,
                "dimension": proposal.dimension,
                "value": proposal.value,
                "reason": proposal.reason,
                "created_at": proposal.created_at,
                "expires_at": proposal.expires_at,
            }),
        ))?;
        Ok(proposal)
    }

    /// Proposals awaiting a human decision (oldest first).
    pub fn pending_proposals(&self) -> Result<Vec<Proposal>> {
        Ok(proposals::pending(&self.list_ordered()?))
    }

    /// Approves a pending proposal, minting and returning a one-time approval
    /// token the person hands to the agent to redeem.
    pub fn approve_proposal(&self, proposal_id: &str) -> Result<String> {
        let events = self.list_ordered()?;
        let proposal = proposals::find(&events, proposal_id)
            .ok_or_else(|| anyhow!("no proposal with id {proposal_id}"))?;
        ensure!(
            proposal.status == ProposalStatus::Pending,
            "proposal {proposal_id} is not pending"
        );
        if proposal.is_expired(Utc::now()) {
            return Err(AccessError::ApprovalExpired.into());
        }
        let token = new_proposal_token();
        let subject = self.access_subject()?;
        self.append(&Event::proposal_approved(
            &subject,
            serde_json::json!({ "proposal_id": proposal_id, "token": token }),
        ))?;
        Ok(token)
    }

    /// Denies a pending proposal. Errors if it is unknown or already resolved.
    pub fn deny_proposal(&self, proposal_id: &str) -> Result<()> {
        let events = self.list_ordered()?;
        let proposal = proposals::find(&events, proposal_id)
            .ok_or_else(|| anyhow!("no proposal with id {proposal_id}"))?;
        ensure!(
            proposal.status == ProposalStatus::Pending,
            "proposal {proposal_id} is not pending"
        );
        let subject = self.access_subject()?;
        self.append(&Event::proposal_denied(
            &subject,
            serde_json::json!({ "proposal_id": proposal_id }),
        ))
    }

    /// Redeems a single-use human approval token to persist a durable facet,
    /// binding the write to the exact approved dimension and value. Errors with
    /// `ApprovalInvalid`/`ApprovalExpired` when the token is unknown, mismatched,
    /// already consumed, or past its window.
    pub fn record_facet_with_token(
        &self,
        dimension: &str,
        value: &Value,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<Facet> {
        let events = self.list_ordered()?;
        let proposal =
            proposals::find_by_token(&events, token).ok_or(AccessError::ApprovalInvalid)?;
        if proposal.is_expired(now) {
            return Err(AccessError::ApprovalExpired.into());
        }
        if proposal.dimension != dimension || &proposal.value != value {
            return Err(AccessError::ApprovalInvalid.into());
        }
        let subject = self.access_subject()?;
        let value_type = crate::model::value_type_of(value);
        self.append(&Event::alma_report(
            &subject,
            dimension,
            value.clone(),
            value_type,
        ))?;
        self.append(&Event::proposal_consumed(
            &subject,
            serde_json::json!({ "proposal_id": proposal.proposal_id, "token": token }),
        ))?;
        self.rebuild()?;
        self.require_facet(dimension)
    }

    /// Records the subject's answer to a hypothesis as a `self_report` signal:
    /// accepting grounds the leading value, rejecting contradicts it. Returns
    /// the affected claim after reconciliation. Errors with `DimensionNotFound`
    /// when there is no hypothesis to answer for the dimension.
    pub fn confirm(&self, dimension: &str, accept: bool) -> Result<Facet> {
        // A confirmation answers an existing claim; refuse up front when there is
        // nothing to confirm rather than appending an inert signal.
        self.require_facet(dimension)?;
        let subject = self.access_subject()?;
        let direction = if accept {
            Direction::Supports
        } else {
            Direction::Contradicts
        };
        self.append(&Event::signal(
            &subject,
            dimension,
            direction,
            "alma_report",
            None,
        ))?;
        self.rebuild()?;
        self.require_facet(dimension)
    }

    /// Explains how a claim's confidence was built: its current state plus the
    /// signals grouped by source. Errors with `DimensionNotFound` when the
    /// dimension has no claim. Never exposes raw evidence summaries.
    pub fn explain(&self, dimension: &str) -> Result<Explanation> {
        let claim = self.require_facet(dimension)?;
        let mut by_source: BTreeMap<String, (usize, f64)> = BTreeMap::new();
        for event in self.list_ordered()? {
            if event.dimension.as_deref() != Some(dimension) {
                continue;
            }
            if !is_evidence(event.r#type) {
                continue;
            }
            let weight = source_weight(event.source.as_deref());
            let entry = by_source
                .entry(event.source.unwrap_or_else(|| "unknown".to_string()))
                .or_insert((0, 0.0));
            entry.0 += 1;
            entry.1 += weight;
        }
        let provenance = by_source
            .into_iter()
            .map(|(source, (signals, weight))| SourceContribution {
                source,
                signals,
                weight,
            })
            .collect();
        Ok(Explanation {
            dimension: claim.dimension,
            confidence: claim.confidence,
            status: claim.status,
            evidence_mass: claim.evidence_mass,
            contested: claim.status == Status::Contested || claim.alternative.is_some(),
            provenance,
        })
    }

    /// Facets still awaiting confirmation (status `hypothesis`).
    pub fn pending_hypotheses(&self) -> Result<Vec<Facet>> {
        Ok(self
            .read_facets(None)?
            .into_iter()
            .filter(|facet| facet.status == Status::Hypothesis)
            .collect())
    }

    /// Appends a `behavior` signal (strongest source, evidence-backed),
    /// re-projects, and returns the affected claim after reconciliation. Errors
    /// with `DimensionNotFound` when the signal produced no claim.
    pub fn record_behavior(
        &self,
        dimension: &str,
        direction: Direction,
        summary: &str,
        evidence_ref: &str,
        value: Option<Value>,
    ) -> Result<Facet> {
        let subject = self.access_subject()?;
        self.append(&Event::behavior(
            &subject,
            dimension,
            direction,
            summary,
            evidence_ref,
            value,
        ))?;
        self.rebuild()?;
        self.require_facet(dimension)
    }

    /// Most recent `view_served` events, newest last, capped at `limit`.
    pub fn audit(&self, limit: usize) -> Result<Vec<Event>> {
        let mut served: Vec<Event> = self
            .list_ordered()?
            .into_iter()
            .filter(|event| event.r#type == EventType::ViewServed)
            .collect();
        let start = served.len().saturating_sub(limit);
        Ok(served.split_off(start))
    }

    /// Records an out-of-band access request an agent makes for a grant the
    /// subject can later approve or deny. Returns the request id.
    pub fn request_access(
        &self,
        scopes: Vec<String>,
        purpose: String,
        ttl_days: Option<i64>,
        note: Option<String>,
    ) -> Result<String> {
        let request_id = new_request_id();
        let subject = self.access_subject()?;
        self.append(&Event::access_requested(
            &subject,
            serde_json::json!({
                "request_id": request_id,
                "scopes": scopes,
                "purpose": purpose,
                "ttl_days": ttl_days,
                "note": note,
            }),
        ))?;
        Ok(request_id)
    }

    /// Access requests still awaiting a decision (requested minus resolved).
    pub fn pending_requests(&self) -> Result<Vec<AccessRequest>> {
        let mut pending: BTreeMap<String, AccessRequest> = BTreeMap::new();
        for event in self.list_ordered()? {
            match event.r#type {
                EventType::AccessRequested => {
                    if let Some(request) = AccessRequest::from_event(&event) {
                        pending.insert(request.request_id.clone(), request);
                    }
                }
                EventType::AccessRequestResolved => {
                    if let Some(id) = request_id_payload(&event) {
                        pending.remove(&id);
                    }
                }
                _ => {}
            }
        }
        Ok(pending.into_values().collect())
    }

    /// Approves a pending access request by issuing the grant it asked for and
    /// recording the resolution. Errors if the request is unknown or resolved.
    pub fn approve_request(&self, request_id: &str) -> Result<Grant> {
        let request = self
            .pending_requests()?
            .into_iter()
            .find(|request| request.request_id == request_id)
            .ok_or_else(|| anyhow!("no pending access request with id {request_id}"))?;
        let ttl = request
            .ttl_days
            .map(|days| (Utc::now() + chrono::Duration::days(days)).to_rfc3339());
        let grant = self.issue_grant(request.scopes, request.purpose, ttl, false, Vec::new())?;
        let subject = self.access_subject()?;
        self.append(&Event::access_request_resolved(
            &subject,
            serde_json::json!({
                "request_id": request_id,
                "status": "approved",
                "grant_id": grant.grant_id,
            }),
        ))?;
        Ok(grant)
    }

    /// Denies a pending access request. Errors if it is unknown or resolved.
    pub fn deny_request(&self, request_id: &str) -> Result<()> {
        let known = self
            .pending_requests()?
            .iter()
            .any(|request| request.request_id == request_id);
        ensure!(known, "no pending access request with id {request_id}");
        let subject = self.access_subject()?;
        self.append(&Event::access_request_resolved(
            &subject,
            serde_json::json!({ "request_id": request_id, "status": "denied" }),
        ))
    }

    /// The current claim for `dimension`, or `DimensionNotFound` when none
    /// exists (used after writes to turn a silent no-op into an explicit error).
    fn require_facet(&self, dimension: &str) -> Result<Facet> {
        self.read_facets(Some(&[dimension.to_string()]))?
            .into_iter()
            .next()
            .ok_or_else(|| AccessError::DimensionNotFound(dimension.to_string()).into())
    }

    fn append_grant(&self, grant: &Grant) -> Result<()> {
        let subject = self.access_subject()?;
        self.append(&Event::grant_issued(&subject, serde_json::to_value(grant)?))
    }

    fn access_subject(&self) -> Result<String> {
        Ok(self.read_facets(None)?.first().map_or_else(
            || DEFAULT_SUBJECT.to_string(),
            |claim| claim.subject_id.clone(),
        ))
    }
}

fn new_grant_id() -> String {
    format!("grt_{}", uuid::Uuid::new_v4())
}

fn new_request_id() -> String {
    format!("req_{}", uuid::Uuid::new_v4())
}

fn new_proposal_id() -> String {
    format!("prop_{}", uuid::Uuid::new_v4())
}

fn new_proposal_token() -> String {
    format!("tok_{}", uuid::Uuid::new_v4())
}

/// Whether an event type carries evidence that moves a claim's confidence.
fn is_evidence(event_type: EventType) -> bool {
    matches!(
        event_type,
        EventType::ClaimCreated | EventType::AlmaReport | EventType::Signal
    )
}

/// The `lens_id` carried by a lens lifecycle event's payload.
fn lens_id_payload(event: &Event) -> Option<String> {
    event
        .payload
        .as_ref()?
        .get("lens_id")?
        .as_str()
        .map(str::to_string)
}

/// The `request_id` carried by an access-request resolution event.
fn request_id_payload(event: &Event) -> Option<String> {
    event
        .payload
        .as_ref()?
        .get("request_id")?
        .as_str()
        .map(str::to_string)
}

/// The expiry deadline of a `lens_entitled` event, if it carries a `ttl`.
fn entitlement_ttl(event: &Event) -> Option<DateTime<Utc>> {
    event
        .payload
        .as_ref()?
        .get("ttl")?
        .as_str()
        .and_then(|ttl| DateTime::parse_from_rfc3339(ttl).ok())
        .map(|deadline| deadline.with_timezone(&Utc))
}

/// The lens id of a native lens install event (`prior:<lens_id>` source whose
/// dimension is `{lens_id}.*`), if any.
fn native_lens_id(event: &Event) -> Option<String> {
    let lens_id = event.source.as_deref()?.strip_prefix(PRIOR_PREFIX)?;
    let dimension = event.dimension.as_deref()?;
    dimension
        .starts_with(&format!("{lens_id}."))
        .then(|| lens_id.to_string())
}

/// The log index of the last `lens_removed` tombstone per lens id.
fn last_removed_index(events: &[Event]) -> BTreeMap<String, usize> {
    let mut removed: BTreeMap<String, usize> = BTreeMap::new();
    for (index, event) in events.iter().enumerate() {
        if event.r#type != EventType::LensRemoved {
            continue;
        }
        if let Some(lens_id) = lens_id_payload(event) {
            removed.insert(lens_id, index);
        }
    }
    removed
}

#[cfg(test)]
mod tests;
