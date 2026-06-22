//! Domain types.
//!
//! An [`Event`] is the append-only source of truth; a [`Facet`] is projected
//! state derived from the events by replay. These types are independent of any
//! storage backend (the SQL mapping lives in [`crate::sql`]).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Shape of a facet's value, used to pick a reconciliation strategy later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    /// Free-form text.
    Narrative,
    /// A numeric point on a scale.
    Scale,
    /// One or more discrete labels.
    Categorical,
}

/// Lifecycle of a projected facet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Proposed but not yet grounded by trusted evidence.
    Hypothesis,
    /// Grounded and confidently held.
    Active,
    /// A credible competing value is close behind the leader.
    Contested,
}

/// Whether a signal supports or contradicts a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// The signal argues for the value.
    Supports,
    /// The signal argues against the value.
    Contradicts,
}

impl Direction {
    /// Target value for the weighted average: 1.0 supports, 0.0 contradicts.
    #[must_use]
    pub fn target(self) -> f64 {
        match self {
            Direction::Supports => 1.0,
            Direction::Contradicts => 0.0,
        }
    }
}

/// Kind of event recorded in the log.
///
/// [`EventType::ClaimCreated`], [`EventType::AlmaReport`], [`EventType::Signal`],
/// [`EventType::DecayApplied`] and [`EventType::LensRemoved`] drive the facet
/// projection; the rest are consent, audit, entitlement and access-request meta
/// events folded by their own readers ([`crate::grants`], [`crate::store`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    /// A new claim asserted directly (seed or import).
    ClaimCreated,
    /// The subject confirming or stating a facet value about themselves.
    #[serde(rename = "alma_report", alias = "self_report")]
    AlmaReport,
    /// Evidence for or against a value (observation, behavior, prior).
    Signal,
    /// A grant was issued (consent).
    GrantIssued,
    /// A grant was revoked.
    GrantRevoked,
    /// A read was served (audit trail).
    ViewServed,
    /// A decay reference point folded during replay.
    DecayApplied,
    /// A paid Lens was entitled for installation.
    LensEntitled,
    /// A Lens was removed; its prior signals are tombstoned on replay.
    LensRemoved,
    /// A Lens entitlement was revoked.
    EntitlementRevoked,
    /// An out-of-band access request was made.
    AccessRequested,
    /// An access request was approved or denied.
    AccessRequestResolved,
    /// An agent staged a non-mutating facet save proposal awaiting approval.
    FacetProposed,
    /// A human approved a pending proposal, minting a one-time approval token.
    ProposalApproved,
    /// A human denied a pending proposal.
    ProposalDenied,
    /// An approval token was consumed to persist a durable facet.
    ProposalConsumed,
}

/// An immutable fact appended to the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Event {
    /// Unique id (`evt_<uuid>`).
    pub event_id: String,
    /// The person this event is about.
    pub subject_id: String,
    /// What kind of event this is.
    pub r#type: EventType,
    /// Target dimension, for claim/signal events.
    pub dimension: Option<String>,
    /// Asserted or proposed value.
    pub value: Option<Value>,
    /// Shape of `value`, when present.
    pub value_type: Option<ValueType>,
    /// Where the event came from (e.g. `alma_report`, `behavior`, `prior:<lens>`).
    pub source: Option<String>,
    /// Free-form payload for meta events (grants, audit, lifecycle).
    pub payload: Option<Value>,
    /// Whether a signal supports or contradicts the value.
    pub direction: Option<Direction>,
    /// Event timestamp (RFC 3339).
    pub at: String,
}

impl Event {
    /// Builds a self-reported `claim_created` event with a fresh id and timestamp.
    ///
    /// The resulting confidence is derived by the reconciliation engine from the
    /// `self_report` source weight, never set by the caller.
    #[must_use]
    pub fn claim_created(
        subject_id: &str,
        dimension: &str,
        value: Value,
        value_type: ValueType,
    ) -> Self {
        Self {
            event_id: new_id(),
            subject_id: subject_id.to_string(),
            r#type: EventType::ClaimCreated,
            dimension: Some(dimension.to_string()),
            value: Some(value),
            value_type: Some(value_type),
            source: Some("alma_report".to_string()),
            payload: None,
            direction: None,
            at: now_rfc3339(),
        }
    }

    /// Builds an `alma_report` event: the person directly asserting a facet value.
    /// Confidence is always derived by the reconciliation engine from the
    /// `alma_report` weight.
    #[must_use]
    pub fn alma_report(
        subject_id: &str,
        dimension: &str,
        value: Value,
        value_type: ValueType,
    ) -> Self {
        Self {
            event_id: new_id(),
            subject_id: subject_id.to_string(),
            r#type: EventType::AlmaReport,
            dimension: Some(dimension.to_string()),
            value: Some(value),
            value_type: Some(value_type),
            source: Some("alma_report".to_string()),
            payload: None,
            direction: None,
            at: now_rfc3339(),
        }
    }

    /// Alias for [`Self::alma_report`].
    #[must_use]
    pub fn self_report(
        subject_id: &str,
        dimension: &str,
        value: Value,
        value_type: ValueType,
    ) -> Self {
        Self::alma_report(subject_id, dimension, value, value_type)
    }

    /// Builds a `signal` event. With `value = None` the signal targets the
    /// dimension's current leading value; with a value it can propose a
    /// competing one.
    #[must_use]
    pub fn signal(
        subject_id: &str,
        dimension: &str,
        direction: Direction,
        source: &str,
        value: Option<Value>,
    ) -> Self {
        let value_type = value.as_ref().map(value_type_of);
        Self {
            event_id: new_id(),
            subject_id: subject_id.to_string(),
            r#type: EventType::Signal,
            dimension: Some(dimension.to_string()),
            value,
            value_type,
            source: Some(source.to_string()),
            payload: None,
            direction: Some(direction),
            at: now_rfc3339(),
        }
    }

    /// Builds a `decay_applied` marker carrying the reference time at which decay
    /// is computed. Applies to every dimension during replay.
    #[must_use]
    pub fn decay_applied(now: DateTime<Utc>) -> Self {
        Self {
            event_id: new_id(),
            subject_id: "*".to_string(),
            r#type: EventType::DecayApplied,
            dimension: None,
            value: None,
            value_type: None,
            source: None,
            payload: None,
            direction: None,
            at: now.to_rfc3339(),
        }
    }

    /// Builds an `agent_observation` signal carrying a human-readable summary in
    /// its payload. With `value = None` it targets the leading value.
    #[must_use]
    pub fn observation(
        subject_id: &str,
        dimension: &str,
        direction: Direction,
        summary: &str,
        value: Option<Value>,
    ) -> Self {
        let mut event = Event::signal(subject_id, dimension, direction, "agent_observation", value);
        event.payload = Some(serde_json::json!({ "summary": summary }));
        event
    }

    /// Builds a `behavior` signal: the strongest source, carrying a summary and
    /// a reference to the concrete evidence backing it. With `value = None` it
    /// targets the leading value.
    #[must_use]
    pub fn behavior(
        subject_id: &str,
        dimension: &str,
        direction: Direction,
        summary: &str,
        evidence_ref: &str,
        value: Option<Value>,
    ) -> Self {
        let mut event = Event::signal(subject_id, dimension, direction, "behavior", value);
        event.payload = Some(serde_json::json!({
            "summary": summary,
            "evidence_ref": evidence_ref,
        }));
        event
    }

    /// Builds a `grant_issued` audit event carrying the grant in its payload.
    #[must_use]
    pub fn grant_issued(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::GrantIssued, payload)
    }

    /// Builds a `grant_revoked` audit event referencing a grant id.
    #[must_use]
    pub fn grant_revoked(subject_id: &str, grant_id: &str) -> Self {
        Self::meta(
            subject_id,
            EventType::GrantRevoked,
            serde_json::json!({ "grant_id": grant_id }),
        )
    }

    /// Builds a `view_served` audit event describing a served read.
    #[must_use]
    pub fn view_served(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::ViewServed, payload)
    }

    /// Builds a `lens_entitled` event granting the right to install a paid Lens.
    /// An optional `ttl` (RFC 3339) expires the entitlement.
    #[must_use]
    pub fn lens_entitled(subject_id: &str, lens_id: &str, ttl: Option<&str>) -> Self {
        Self::meta(
            subject_id,
            EventType::LensEntitled,
            serde_json::json!({ "lens_id": lens_id, "ttl": ttl }),
        )
    }

    /// Builds an `entitlement_revoked` event withdrawing the right to install a Lens.
    #[must_use]
    pub fn entitlement_revoked(subject_id: &str, lens_id: &str) -> Self {
        Self::meta(
            subject_id,
            EventType::EntitlementRevoked,
            serde_json::json!({ "lens_id": lens_id }),
        )
    }

    /// Builds a `lens_removed` event that tombstones a Lens's prior signals so
    /// the projection drops its contribution on replay.
    #[must_use]
    pub fn lens_removed(subject_id: &str, lens_id: &str) -> Self {
        Self::meta(
            subject_id,
            EventType::LensRemoved,
            serde_json::json!({ "lens_id": lens_id }),
        )
    }

    /// Builds an `access_requested` event: an agent asks, out of band, for a
    /// grant the subject can later approve or deny.
    #[must_use]
    pub fn access_requested(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::AccessRequested, payload)
    }

    /// Builds an `access_request_resolved` event recording approval (with the
    /// issued grant id) or denial of a prior request.
    #[must_use]
    pub fn access_request_resolved(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::AccessRequestResolved, payload)
    }

    /// Builds a `facet_proposed` event staging a save proposal for human review.
    #[must_use]
    pub fn facet_proposed(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::FacetProposed, payload)
    }

    /// Builds a `proposal_approved` event minting a one-time approval token.
    #[must_use]
    pub fn proposal_approved(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::ProposalApproved, payload)
    }

    /// Builds a `proposal_denied` event rejecting a pending proposal.
    #[must_use]
    pub fn proposal_denied(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::ProposalDenied, payload)
    }

    /// Builds a `proposal_consumed` event recording that an approval token was
    /// spent to persist a durable facet.
    #[must_use]
    pub fn proposal_consumed(subject_id: &str, payload: Value) -> Self {
        Self::meta(subject_id, EventType::ProposalConsumed, payload)
    }

    fn meta(subject_id: &str, event_type: EventType, payload: Value) -> Self {
        Self {
            event_id: new_id(),
            subject_id: subject_id.to_string(),
            r#type: event_type,
            dimension: None,
            value: None,
            value_type: None,
            source: None,
            payload: Some(payload),
            direction: None,
            at: now_rfc3339(),
        }
    }
}

/// A competing value kept alongside a contested facet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Alternative {
    /// The competing value.
    pub value: Value,
    /// Its current confidence.
    pub confidence: f64,
}

/// The current, projected value for a single dimension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Facet {
    /// The dimension this facet projects.
    pub dimension: String,
    /// The person this facet is about.
    pub subject_id: String,
    /// The leading value.
    pub value: Value,
    /// Shape of the value.
    pub value_type: ValueType,
    /// Confidence in the leading value (0.0-1.0).
    pub confidence: f64,
    /// Lifecycle status of the facet.
    pub status: Status,
    /// Accumulated evidence mass behind the leader.
    pub evidence_mass: f64,
    /// When the facet was last updated (RFC 3339).
    pub updated_at: String,
    /// A close competing value, when the facet is contested.
    pub alternative: Option<Alternative>,
}

/// Picks a value type from a JSON value (arrays are categorical, numbers scale).
#[must_use]
pub fn value_type_of(value: &Value) -> ValueType {
    if value.is_array() {
        ValueType::Categorical
    } else if value.is_number() {
        ValueType::Scale
    } else {
        ValueType::Narrative
    }
}

fn new_id() -> String {
    format!("evt_{}", uuid::Uuid::new_v4())
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claim_created_populates_required_fields() {
        let event = Event::claim_created(
            "subj",
            "identity.role",
            json!("builder"),
            ValueType::Narrative,
        );

        assert_eq!(event.r#type, EventType::ClaimCreated);
        assert_eq!(event.subject_id, "subj");
        assert_eq!(event.dimension.as_deref(), Some("identity.role"));
        assert_eq!(event.value, Some(json!("builder")));
        assert_eq!(event.source.as_deref(), Some("alma_report"));
        assert!(event.direction.is_none());
        assert!(event.event_id.starts_with("evt_"));
        assert!(!event.at.is_empty());
    }

    #[test]
    fn signal_infers_value_type_and_keeps_direction() {
        let categorical = Event::signal(
            "s",
            "values.named",
            Direction::Supports,
            "behavior",
            Some(json!(["a", "b"])),
        );
        assert_eq!(categorical.r#type, EventType::Signal);
        assert_eq!(categorical.direction, Some(Direction::Supports));
        assert_eq!(categorical.value_type, Some(ValueType::Categorical));

        let scale = Event::signal(
            "s",
            "prefs.energy",
            Direction::Supports,
            "behavior",
            Some(json!(7)),
        );
        assert_eq!(scale.value_type, Some(ValueType::Scale));

        let targeted = Event::signal("s", "prefs.tone", Direction::Contradicts, "behavior", None);
        assert!(targeted.value.is_none());
        assert!(targeted.value_type.is_none());
    }

    #[test]
    fn decay_applied_carries_reference_time() {
        let now = Utc::now();
        let event = Event::decay_applied(now);
        assert_eq!(event.r#type, EventType::DecayApplied);
        assert_eq!(event.at, now.to_rfc3339());
    }

    #[test]
    fn direction_target_maps_to_extremes() {
        assert_eq!(Direction::Supports.target(), 1.0);
        assert_eq!(Direction::Contradicts.target(), 0.0);
    }

    #[test]
    fn enums_serialize_to_snake_case() {
        assert_eq!(
            serde_json::to_value(EventType::GrantIssued).unwrap(),
            json!("grant_issued")
        );
        assert_eq!(
            serde_json::to_value(Direction::Contradicts).unwrap(),
            json!("contradicts")
        );
    }

    #[test]
    fn observation_is_an_agent_signal_with_summary_payload() {
        let event = Event::observation(
            "s",
            "craft.style",
            Direction::Supports,
            "rewrote nested ifs as early returns",
            None,
        );
        assert_eq!(event.r#type, EventType::Signal);
        assert_eq!(event.source.as_deref(), Some("agent_observation"));
        assert_eq!(event.direction, Some(Direction::Supports));
        assert_eq!(
            event.payload.unwrap()["summary"],
            "rewrote nested ifs as early returns"
        );
    }

    #[test]
    fn behavior_is_a_strong_signal_with_evidence_ref() {
        let event = Event::behavior(
            "s",
            "core.decision_style",
            Direction::Supports,
            "decided only after gathering data over two days",
            "evt_4471",
            None,
        );
        assert_eq!(event.r#type, EventType::Signal);
        assert_eq!(event.source.as_deref(), Some("behavior"));
        assert_eq!(event.direction, Some(Direction::Supports));
        let payload = event.payload.unwrap();
        assert_eq!(payload["evidence_ref"], "evt_4471");
        assert_eq!(
            payload["summary"],
            "decided only after gathering data over two days"
        );
    }

    #[test]
    fn value_type_of_maps_json_shapes() {
        assert_eq!(value_type_of(&json!(["a", "b"])), ValueType::Categorical);
        assert_eq!(value_type_of(&json!(42)), ValueType::Scale);
        assert_eq!(value_type_of(&json!(2.5)), ValueType::Scale);
        assert_eq!(value_type_of(&json!("text")), ValueType::Narrative);
        assert_eq!(value_type_of(&json!({"k": "v"})), ValueType::Narrative);
    }

    #[test]
    fn meta_events_carry_payload_and_type() {
        let issued = Event::grant_issued("s", json!({ "grant_id": "grt_x" }));
        assert_eq!(issued.r#type, EventType::GrantIssued);
        assert_eq!(issued.payload.unwrap()["grant_id"], "grt_x");

        let revoked = Event::grant_revoked("s", "grt_x");
        assert_eq!(revoked.r#type, EventType::GrantRevoked);
        assert_eq!(revoked.payload.unwrap()["grant_id"], "grt_x");

        let served = Event::view_served("s", json!({ "dimensions": ["prefs"] }));
        assert_eq!(served.r#type, EventType::ViewServed);
        assert_eq!(served.payload.unwrap()["dimensions"][0], "prefs");
    }

    #[test]
    fn lifecycle_events_carry_their_subject() {
        let entitled = Event::lens_entitled("s", "big_five", Some("2026-01-01T00:00:00Z"));
        assert_eq!(entitled.r#type, EventType::LensEntitled);
        assert_eq!(entitled.payload.as_ref().unwrap()["lens_id"], "big_five");
        assert_eq!(entitled.payload.unwrap()["ttl"], "2026-01-01T00:00:00Z");

        let revoked = Event::entitlement_revoked("s", "big_five");
        assert_eq!(revoked.r#type, EventType::EntitlementRevoked);

        let removed = Event::lens_removed("s", "big_five");
        assert_eq!(removed.r#type, EventType::LensRemoved);
        assert_eq!(removed.payload.unwrap()["lens_id"], "big_five");

        let requested = Event::access_requested("s", json!({ "request_id": "req_1" }));
        assert_eq!(requested.r#type, EventType::AccessRequested);

        let resolved = Event::access_request_resolved(
            "s",
            json!({ "request_id": "req_1", "status": "denied" }),
        );
        assert_eq!(resolved.r#type, EventType::AccessRequestResolved);
        assert_eq!(resolved.payload.unwrap()["status"], "denied");
    }
}
