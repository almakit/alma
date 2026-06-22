//! Save-proposal lifecycle folded from the event log.
//!
//! This hardens the durable write path so consent is server-verifiable rather
//! than trusted: an agent stages a non-mutating [`Proposal`] (a `facet_proposed`
//! event), a human approves it out of band (a `proposal_approved` event minting
//! a one-time token), and the agent then redeems that token to persist the facet
//! (a `proposal_consumed` event). Every step is an auditable event, so a durable
//! facet can never be written on an agent's say-so alone.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::model::{Event, EventType};

/// Lifecycle state of a save proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    /// Awaiting a human decision.
    Pending,
    /// Approved; an unconsumed approval token exists.
    Approved,
    /// Approved and already redeemed to persist a facet.
    Consumed,
    /// Rejected by the human.
    Denied,
}

/// A staged, non-mutating proposal to persist a facet after human approval.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Proposal {
    /// Unique id (`prop_<uuid>`).
    pub proposal_id: String,
    /// Canonical dimension the facet would be written to.
    pub dimension: String,
    /// Exact value the approval is bound to.
    pub value: Value,
    /// Why the agent surfaced this candidate.
    pub reason: String,
    /// When the proposal was staged (RFC 3339).
    pub created_at: String,
    /// When the proposal (and any approval token) expires (RFC 3339).
    pub expires_at: String,
    /// Current lifecycle state.
    pub status: ProposalStatus,
}

impl Proposal {
    /// Whether the proposal's approval window has closed at `now`.
    #[must_use]
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        parse_time(&self.expires_at).is_some_and(|expiry| expiry < now)
    }
}

struct ProposalState {
    proposal: Proposal,
    token: Option<String>,
}

fn fold(events: &[Event]) -> BTreeMap<String, ProposalState> {
    let mut states: BTreeMap<String, ProposalState> = BTreeMap::new();
    for event in events {
        apply_event(&mut states, event);
    }
    states
}

fn apply_event(states: &mut BTreeMap<String, ProposalState>, event: &Event) {
    match event.r#type {
        EventType::FacetProposed => {
            if let Some(proposal) = parse_proposed(event) {
                states.insert(
                    proposal.proposal_id.clone(),
                    ProposalState {
                        proposal,
                        token: None,
                    },
                );
            }
        }
        EventType::ProposalApproved => apply_approved(states, event),
        EventType::ProposalDenied => transition(states, event, ProposalStatus::Denied),
        EventType::ProposalConsumed => transition(states, event, ProposalStatus::Consumed),
        _ => {}
    }
}

fn apply_approved(states: &mut BTreeMap<String, ProposalState>, event: &Event) {
    let Some(id) = payload_str(event, "proposal_id") else {
        return;
    };
    let Some(token) = payload_str(event, "token") else {
        return;
    };
    let Some(state) = states.get_mut(&id) else {
        return;
    };
    if state.proposal.status != ProposalStatus::Pending {
        return;
    }
    state.proposal.status = ProposalStatus::Approved;
    state.token = Some(token);
}

fn transition(states: &mut BTreeMap<String, ProposalState>, event: &Event, next: ProposalStatus) {
    let Some(id) = payload_str(event, "proposal_id") else {
        return;
    };
    let Some(state) = states.get_mut(&id) else {
        return;
    };
    if next == ProposalStatus::Denied && state.proposal.status != ProposalStatus::Pending {
        return;
    }
    state.proposal.status = next;
}

/// All proposals still awaiting a decision (status `pending`), oldest first.
#[must_use]
pub fn pending(events: &[Event]) -> Vec<Proposal> {
    let mut pending: Vec<Proposal> = fold(events)
        .into_values()
        .map(|state| state.proposal)
        .filter(|proposal| proposal.status == ProposalStatus::Pending)
        .collect();
    pending.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    pending
}

/// Looks up a proposal by id, in any state.
#[must_use]
pub fn find(events: &[Event], proposal_id: &str) -> Option<Proposal> {
    fold(events).remove(proposal_id).map(|state| state.proposal)
}

/// Finds the approved, unconsumed proposal bound to `token`, if any.
#[must_use]
pub fn find_by_token(events: &[Event], token: &str) -> Option<Proposal> {
    fold(events)
        .into_values()
        .find(|state| {
            state.token.as_deref() == Some(token)
                && state.proposal.status == ProposalStatus::Approved
        })
        .map(|state| state.proposal)
}

fn parse_proposed(event: &Event) -> Option<Proposal> {
    let payload = event.payload.as_ref()?;
    Some(Proposal {
        proposal_id: payload.get("proposal_id")?.as_str()?.to_string(),
        dimension: payload.get("dimension")?.as_str()?.to_string(),
        value: payload.get("value")?.clone(),
        reason: payload
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        created_at: payload.get("created_at")?.as_str()?.to_string(),
        expires_at: payload.get("expires_at")?.as_str()?.to_string(),
        status: ProposalStatus::Pending,
    })
}

fn payload_str(event: &Event, key: &str) -> Option<String> {
    event
        .payload
        .as_ref()?
        .get(key)?
        .as_str()
        .map(str::to_string)
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn proposed(id: &str, dimension: &str, value: Value, expires_at: &str) -> Event {
        Event::facet_proposed(
            "s",
            json!({
                "proposal_id": id,
                "dimension": dimension,
                "value": value,
                "reason": "stable pattern",
                "created_at": "2026-06-16T00:00:00Z",
                "expires_at": expires_at,
            }),
        )
    }

    #[test]
    fn pending_lists_only_unresolved_proposals() {
        let events = vec![
            proposed(
                "prop_1",
                "prefs.tone",
                json!("direct"),
                "2999-01-01T00:00:00Z",
            ),
            proposed(
                "prop_2",
                "prefs.format",
                json!("markdown"),
                "2999-01-01T00:00:00Z",
            ),
            Event::proposal_denied("s", json!({ "proposal_id": "prop_2" })),
        ];
        let pending = pending(&events);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].proposal_id, "prop_1");
    }

    #[test]
    fn approval_binds_a_token_to_the_proposal() {
        let events = vec![
            proposed(
                "prop_1",
                "prefs.tone",
                json!("direct"),
                "2999-01-01T00:00:00Z",
            ),
            Event::proposal_approved("s", json!({ "proposal_id": "prop_1", "token": "tok_abc" })),
        ];
        let found = find_by_token(&events, "tok_abc").unwrap();
        assert_eq!(found.proposal_id, "prop_1");
        assert_eq!(found.status, ProposalStatus::Approved);
        assert!(find_by_token(&events, "tok_missing").is_none());
    }

    #[test]
    fn consumed_token_is_no_longer_redeemable() {
        let events = vec![
            proposed(
                "prop_1",
                "prefs.tone",
                json!("direct"),
                "2999-01-01T00:00:00Z",
            ),
            Event::proposal_approved("s", json!({ "proposal_id": "prop_1", "token": "tok_abc" })),
            Event::proposal_consumed("s", json!({ "proposal_id": "prop_1", "token": "tok_abc" })),
        ];
        assert!(find_by_token(&events, "tok_abc").is_none());
        assert_eq!(
            find(&events, "prop_1").unwrap().status,
            ProposalStatus::Consumed
        );
    }

    #[test]
    fn expiry_is_detected_against_now() {
        let proposal = find(
            &[proposed(
                "prop_1",
                "prefs.tone",
                json!("direct"),
                "2000-01-01T00:00:00Z",
            )],
            "prop_1",
        )
        .unwrap();
        assert!(proposal.is_expired(Utc::now()));
    }
}
