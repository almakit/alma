//! Grants: scoped, purpose-bound consent derived from the event log.
//!
//! A grant authorizes reading a set of layers (`alma.{layer}.read`) and,
//! optionally, the write scopes `alma.observe` (weak signals), `alma.behavior`
//! (strong, evidence-backed signals), `alma.propose` (staging non-mutating save
//! proposals), and `alma.report` (explicit self-reports). All write paths are
//! additionally bounded by the grant's read scope. Grants are folded from
//! `grant_issued` / `grant_revoked` events, so consent is auditable and
//! revocation is just another event.

use std::collections::BTreeMap;
use std::fmt;

use alma_spec::{default_grant_for, default_scopes as spec_default_scopes};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{Event, EventType};

/// Well-known id of the auto-issued grant used for local, single-user access.
pub const DEFAULT_GRANT_ID: &str = "grt_alma";
/// Purpose recorded for the default grant.
pub const DEFAULT_PURPOSE: &str = "alma";

pub use alma_spec::{
    all_layers, default_grant_layers, is_known_scope, layer_of, layer_spec, read_scope,
    BEHAVIOR_SCOPE, CANONICAL_LAYERS, DEFAULT_GRANT_LAYERS, OBSERVE_SCOPE, PROPOSE_SCOPE,
    REPORT_SCOPE,
};

/// A scoped, purpose-bound authorization over the self model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Grant {
    /// Unique id (`grt_<uuid>`).
    pub grant_id: String,
    /// Scopes this grant authorizes (read/observe/behavior/propose).
    pub scopes: Vec<String>,
    /// Why the grant was issued; bound to every served read.
    pub purpose: String,
    /// Optional expiry (RFC 3339); `None` never expires.
    #[serde(default)]
    pub ttl: Option<String>,
    /// Whether hypotheses (ungrounded facets) are visible under this grant.
    #[serde(default)]
    pub include_hypotheses: bool,
    /// Dimensions or layers explicitly withheld from this grant.
    #[serde(default)]
    pub exclude_dimensions: Vec<String>,
    /// When the grant was issued (RFC 3339).
    pub issued_at: String,
}

impl Grant {
    /// Whether this grant authorizes sending observations.
    #[must_use]
    pub fn allows_observe(&self) -> bool {
        self.scopes.iter().any(|scope| scope == OBSERVE_SCOPE)
    }

    /// Whether this grant authorizes recording evidence-backed behaviors.
    #[must_use]
    pub fn allows_behavior(&self) -> bool {
        self.scopes.iter().any(|scope| scope == BEHAVIOR_SCOPE)
    }

    /// Whether this grant authorizes explicit self-reports.
    #[must_use]
    pub fn allows_report(&self) -> bool {
        self.scopes.iter().any(|scope| scope == REPORT_SCOPE)
    }

    /// Whether this grant authorizes staging non-mutating save proposals.
    #[must_use]
    pub fn allows_propose(&self) -> bool {
        self.scopes.iter().any(|scope| scope == PROPOSE_SCOPE)
    }

    /// Whether this grant authorizes reading a given dimension.
    #[must_use]
    pub fn allows_dimension(&self, dimension: &str) -> bool {
        if self.is_excluded(dimension) {
            return false;
        }
        let layer = layer_of(dimension);
        let scope = read_scope(layer);
        if !self.scopes.iter().any(|granted| granted == &scope) {
            return false;
        }
        if alma_spec::DEFAULT_GRANT_LAYERS.contains(&layer) {
            return default_grant_for(dimension);
        }
        true
    }

    fn is_excluded(&self, dimension: &str) -> bool {
        let layer = layer_of(dimension);
        self.exclude_dimensions
            .iter()
            .any(|excluded| excluded == dimension || excluded == layer)
    }

    fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.ttl
            .as_deref()
            .and_then(parse_time)
            .is_some_and(|expiry| expiry < now)
    }
}

/// Least-privilege agent scopes: Phase A read scopes plus `alma.observe` and
/// `alma.propose`. Strong write scopes (`alma.behavior`, `alma.report`) are not
/// included; durable writes require an explicit grant or human approval token.
#[must_use]
pub fn default_scopes() -> Vec<String> {
    spec_default_scopes()
}

/// The auto-issued least-privilege agent grant for local access: Phase A read
/// scopes (not `spirituality`) plus `alma.observe` and `alma.propose`, with
/// hypotheses included.
#[must_use]
pub fn default_grant(issued_at: &str) -> Grant {
    Grant {
        grant_id: DEFAULT_GRANT_ID.to_string(),
        scopes: default_scopes(),
        purpose: DEFAULT_PURPOSE.to_string(),
        ttl: None,
        include_hypotheses: true,
        exclude_dimensions: Vec::new(),
        issued_at: issued_at.to_string(),
    }
}

/// Folds the log into the currently active grants (revoked/expired removed).
#[must_use]
pub fn active_grants(events: &[Event], now: DateTime<Utc>) -> Vec<Grant> {
    let mut grants: BTreeMap<String, Grant> = BTreeMap::new();
    for event in events {
        match event.r#type {
            EventType::GrantIssued => {
                if let Some(grant) = parse_grant(event) {
                    grants.insert(grant.grant_id.clone(), grant);
                }
            }
            EventType::GrantRevoked => {
                if let Some(id) = revoked_id(event) {
                    grants.remove(&id);
                }
            }
            _ => {}
        }
    }
    grants
        .into_values()
        .filter(|grant| !grant.is_expired(now))
        .collect()
}

/// Resolves a grant by id, distinguishing not-found, revoked and expired.
pub fn resolve(events: &[Event], now: DateTime<Utc>, grant_id: &str) -> Result<Grant, AccessError> {
    let mut found: Option<Grant> = None;
    let mut revoked = false;
    for event in events {
        match event.r#type {
            EventType::GrantIssued => {
                if let Some(grant) = parse_grant(event).filter(|g| g.grant_id == grant_id) {
                    found = Some(grant);
                    revoked = false;
                }
            }
            EventType::GrantRevoked => {
                if revoked_id(event).as_deref() == Some(grant_id) {
                    revoked = true;
                }
            }
            _ => {}
        }
    }
    if revoked {
        return Err(AccessError::Revoked);
    }
    let grant = found.ok_or(AccessError::NotFound)?;
    if grant.is_expired(now) {
        return Err(AccessError::Expired);
    }
    Ok(grant)
}

/// Errors if any requested dimension/layer falls outside the grant's scope.
pub fn ensure_in_scope(grant: &Grant, requested: &[String]) -> Result<(), AccessError> {
    for dimension in requested {
        if !grant.allows_dimension(dimension) {
            return Err(AccessError::ScopeExceeded(dimension.clone()));
        }
    }
    Ok(())
}

fn parse_grant(event: &Event) -> Option<Grant> {
    serde_json::from_value(event.payload.as_ref()?.clone()).ok()
}

fn revoked_id(event: &Event) -> Option<String> {
    event
        .payload
        .as_ref()?
        .get("grant_id")?
        .as_str()
        .map(str::to_string)
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Access and tool failures, mapped to stable protocol error codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessError {
    /// No grant with the given id exists.
    NotFound,
    /// The grant was revoked.
    Revoked,
    /// The grant is past its TTL.
    Expired,
    /// The request touched a dimension outside the grant's scope.
    ScopeExceeded(String),
    /// The grant does not authorize agent observations.
    ObserveForbidden,
    /// The grant does not authorize evidence-backed behavior records.
    BehaviorForbidden,
    /// The grant does not authorize explicit self-reports.
    ReportForbidden,
    /// The grant does not authorize staging save proposals.
    ProposeForbidden,
    /// A durable write requires a human approval token that was not supplied.
    ApprovalRequired,
    /// The supplied approval token is unknown, denied, already consumed, or does
    /// not match the requested dimension and value.
    ApprovalInvalid,
    /// The approval token (or its proposal) has expired.
    ApprovalExpired,
    /// The tool is restricted to the human/admin surface and is not callable by
    /// an agent.
    AdminRequired,
    /// A scope string is malformed or not a recognized Alma scope.
    UnknownScope(String),
    /// An input failed validation (size limit, shape, or empty required field).
    InvalidInput(String),
    /// A write (observe/confirm) produced no claim for the dimension, so the
    /// call was a silent no-op. Surfaced instead of returning an empty result.
    DimensionNotFound(String),
    /// Installing a paid Lens requires an entitlement the subject does not hold.
    EntitlementRequired(String),
}

impl AccessError {
    /// Stable protocol error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            AccessError::NotFound => "GRANT_NOT_FOUND",
            AccessError::Revoked => "GRANT_REVOKED",
            AccessError::Expired => "GRANT_EXPIRED",
            AccessError::ScopeExceeded(_) => "SCOPE_EXCEEDED",
            AccessError::ObserveForbidden => "OBSERVE_FORBIDDEN",
            AccessError::BehaviorForbidden => "BEHAVIOR_FORBIDDEN",
            AccessError::ReportForbidden => "REPORT_FORBIDDEN",
            AccessError::ProposeForbidden => "PROPOSE_FORBIDDEN",
            AccessError::ApprovalRequired => "APPROVAL_REQUIRED",
            AccessError::ApprovalInvalid => "APPROVAL_INVALID",
            AccessError::ApprovalExpired => "APPROVAL_EXPIRED",
            AccessError::AdminRequired => "ADMIN_REQUIRED",
            AccessError::UnknownScope(_) => "UNKNOWN_SCOPE",
            AccessError::InvalidInput(_) => "INVALID_INPUT",
            AccessError::DimensionNotFound(_) => "DIMENSION_NOT_FOUND",
            AccessError::EntitlementRequired(_) => "ENTITLEMENT_REQUIRED",
        }
    }
}

impl fmt::Display for AccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccessError::NotFound => write!(f, "grant not found"),
            AccessError::Revoked => write!(f, "grant revoked"),
            AccessError::Expired => write!(f, "grant expired"),
            AccessError::ScopeExceeded(dimension) => {
                write!(f, "dimension out of scope: {dimension}")
            }
            AccessError::ObserveForbidden => write!(f, "observe not permitted by this grant"),
            AccessError::BehaviorForbidden => {
                write!(f, "behavior records not permitted by this grant")
            }
            AccessError::ReportForbidden => {
                write!(f, "alma_record_facet not permitted by this grant")
            }
            AccessError::ProposeForbidden => {
                write!(f, "save proposals not permitted by this grant")
            }
            AccessError::ApprovalRequired => {
                write!(
                    f,
                    "a durable facet write requires a human approval token; propose first, then have the person approve it"
                )
            }
            AccessError::ApprovalInvalid => {
                write!(
                    f,
                    "approval token is unknown, denied, already used, or does not match this dimension and value"
                )
            }
            AccessError::ApprovalExpired => write!(f, "approval token has expired"),
            AccessError::AdminRequired => {
                write!(f, "this action is restricted to the human/admin surface")
            }
            AccessError::UnknownScope(scope) => write!(f, "unknown scope: {scope}"),
            AccessError::InvalidInput(reason) => write!(f, "invalid input: {reason}"),
            AccessError::DimensionNotFound(dimension) => {
                write!(f, "no claim produced for dimension: {dimension}")
            }
            AccessError::EntitlementRequired(lens_id) => {
                write!(f, "paid lens requires an entitlement: {lens_id}")
            }
        }
    }
}

impl std::error::Error for AccessError {}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn issue(grant: &Grant) -> Event {
        Event::grant_issued("s", serde_json::to_value(grant).unwrap())
    }

    #[test]
    fn default_grant_is_least_privilege() {
        let grant = default_grant("2026-01-01T00:00:00Z");
        assert!(grant.allows_observe());
        assert!(grant.allows_propose());
        assert!(
            !grant.allows_behavior(),
            "default grant must not allow strong behavior writes"
        );
        assert!(
            !grant.allows_report(),
            "default grant must not allow durable report writes without approval"
        );
        assert!(grant.allows_dimension("identity.role"));
        assert!(grant.allows_dimension("prefs.tone"));
        assert!(grant.allows_dimension("person.display_name"));
        assert!(!grant.allows_dimension("person.birth_date"));
        assert!(!grant.allows_dimension("spirituality.beliefs"));
        assert!(!grant.allows_dimension("core.decision_style"));
    }

    #[test]
    fn active_grants_folds_issue_and_revoke() {
        let now = Utc::now();
        let grant = default_grant(&now.to_rfc3339());
        let events = vec![issue(&grant)];
        assert_eq!(active_grants(&events, now).len(), 1);

        let revoked = vec![issue(&grant), Event::grant_revoked("s", DEFAULT_GRANT_ID)];
        assert!(active_grants(&revoked, now).is_empty());
    }

    #[test]
    fn active_grants_drops_expired() {
        let now = Utc::now();
        let mut grant = default_grant(&now.to_rfc3339());
        grant.ttl = Some((now - Duration::days(1)).to_rfc3339());
        assert!(active_grants(&[issue(&grant)], now).is_empty());
    }

    #[test]
    fn resolve_distinguishes_states() {
        let now = Utc::now();
        let grant = default_grant(&now.to_rfc3339());

        assert_eq!(
            resolve(&[], now, DEFAULT_GRANT_ID),
            Err(AccessError::NotFound)
        );
        assert!(resolve(&[issue(&grant)], now, DEFAULT_GRANT_ID).is_ok());

        let revoked = vec![issue(&grant), Event::grant_revoked("s", DEFAULT_GRANT_ID)];
        assert_eq!(
            resolve(&revoked, now, DEFAULT_GRANT_ID),
            Err(AccessError::Revoked)
        );

        let mut expired_grant = default_grant(&now.to_rfc3339());
        expired_grant.ttl = Some((now - Duration::days(1)).to_rfc3339());
        assert_eq!(
            resolve(&[issue(&expired_grant)], now, DEFAULT_GRANT_ID),
            Err(AccessError::Expired)
        );
    }

    #[test]
    fn ensure_in_scope_rejects_out_of_scope() {
        let grant = default_grant("2026-01-01T00:00:00Z");
        assert!(ensure_in_scope(&grant, &["prefs.tone".to_string()]).is_ok());
        assert_eq!(
            ensure_in_scope(&grant, &["spirituality.beliefs".to_string()]),
            Err(AccessError::ScopeExceeded(
                "spirituality.beliefs".to_string()
            ))
        );
    }

    #[test]
    fn exclude_dimensions_blocks_reads() {
        let mut grant = default_grant("2026-01-01T00:00:00Z");
        grant.exclude_dimensions = vec!["prefs.tone".to_string()];
        assert!(!grant.allows_dimension("prefs.tone"));
        assert!(grant.allows_dimension("identity.role"));
    }

    #[test]
    fn access_error_codes_match_protocol() {
        assert_eq!(AccessError::NotFound.code(), "GRANT_NOT_FOUND");
        assert_eq!(AccessError::Revoked.code(), "GRANT_REVOKED");
        assert_eq!(AccessError::Expired.code(), "GRANT_EXPIRED");
        assert_eq!(
            AccessError::ScopeExceeded("x".to_string()).code(),
            "SCOPE_EXCEEDED"
        );
        assert_eq!(AccessError::ObserveForbidden.code(), "OBSERVE_FORBIDDEN");
        assert_eq!(AccessError::BehaviorForbidden.code(), "BEHAVIOR_FORBIDDEN");
        assert_eq!(AccessError::ReportForbidden.code(), "REPORT_FORBIDDEN");
        assert_eq!(AccessError::ProposeForbidden.code(), "PROPOSE_FORBIDDEN");
        assert_eq!(AccessError::ApprovalRequired.code(), "APPROVAL_REQUIRED");
        assert_eq!(AccessError::ApprovalInvalid.code(), "APPROVAL_INVALID");
        assert_eq!(AccessError::ApprovalExpired.code(), "APPROVAL_EXPIRED");
        assert_eq!(AccessError::AdminRequired.code(), "ADMIN_REQUIRED");
        assert_eq!(
            AccessError::UnknownScope("x".to_string()).code(),
            "UNKNOWN_SCOPE"
        );
        assert_eq!(
            AccessError::InvalidInput("x".to_string()).code(),
            "INVALID_INPUT"
        );
    }
}
