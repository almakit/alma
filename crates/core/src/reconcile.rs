//! Reconciliation engine.
//!
//! Pure, deterministic projection from the event log to the current set of
//! claims. Confidence is a mass-weighted average of signals against a low prior;
//! competing values for the same dimension are kept side by side until one
//! prevails; time decay is folded in via explicit `decay_applied` events so a
//! replay never depends on the wall clock.
//!
//! Every numeric threshold below is a starting calibration point, not a law.

use std::borrow::Cow;
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::model::{Alternative, Direction, Event, EventType, Facet, Status, ValueType};

const PRIOR_PREFIX: &str = "prior:";

/// Prior belief seeded for any freshly seen value (Bayesian-style baseline).
const PRIOR_CONFIDENCE: f64 = 0.2;
/// Virtual mass of the prior; higher means new evidence moves slower.
const PRIOR_MASS: f64 = 1.0;

/// Below this a claim is only a hypothesis.
const HYPOTHESIS_THRESHOLD: f64 = 0.35;
/// A competing value must reach this confidence to contest the leader.
const CONTEST_THRESHOLD: f64 = 0.6;
/// While the gap between leader and runner-up is under this, the claim is contested.
const CONTEST_MARGIN: f64 = 0.2;

const WEIGHT_BEHAVIOR: f64 = 0.8;
const WEIGHT_SELF_REPORT: f64 = 0.5;
const WEIGHT_AGENT_OBSERVATION: f64 = 0.4;
const WEIGHT_PRIOR_SOURCE: f64 = 0.2;
const WEIGHT_DEFAULT: f64 = 0.3;

/// Decay rate per day for volatile dimensions (state.*); ~35-day half-life.
const LAMBDA_FAST: f64 = 0.02;
/// Decay rate per day for stable dimensions; ~1-year half-life.
const LAMBDA_SLOW: f64 = 0.002;
/// No decay (curated or definitional dimensions).
const LAMBDA_NONE: f64 = 0.0;

const SECONDS_PER_DAY: f64 = 86_400.0;

/// Trust assigned to a signal based on where it came from.
#[must_use]
pub fn source_weight(source: Option<&str>) -> f64 {
    match source {
        Some("behavior") => WEIGHT_BEHAVIOR,
        Some("alma_report" | "self_report") => WEIGHT_SELF_REPORT,
        Some("agent_observation") => WEIGHT_AGENT_OBSERVATION,
        Some(other) if other.starts_with("prior:") => WEIGHT_PRIOR_SOURCE,
        _ => WEIGHT_DEFAULT,
    }
}

/// Per-day decay rate for the layer a dimension belongs to.
#[must_use]
pub fn decay_lambda(dimension: &str) -> f64 {
    match dimension.split('.').next().unwrap_or_default() {
        "state" => LAMBDA_FAST,
        "values" | "core" | "narrative" => LAMBDA_NONE,
        _ => LAMBDA_SLOW,
    }
}

/// Replays the log into the current claim per dimension. Contributions from
/// removed lenses are tombstoned first, so a `lens_removed` event makes that
/// lens's facets and mapped priors disappear from the projection.
#[must_use]
pub fn reconcile(events: &[Event]) -> BTreeMap<String, Facet> {
    let events = apply_lens_removals(events);
    let mut state: BTreeMap<String, Dimension> = BTreeMap::new();
    for event in events.iter() {
        apply(&mut state, event);
    }
    state
        .into_iter()
        .filter_map(|(dimension, acc)| acc.project(dimension))
        .map(|claim| (claim.dimension.clone(), claim))
        .collect()
}

/// Drops every `prior:<lens_id>` event that precedes a later `lens_removed` for
/// the same lens. Re-installing after a removal works because only events before
/// the last tombstone are dropped. Returns the input untouched when nothing was
/// removed, so the common path stays allocation-free.
fn apply_lens_removals(events: &[Event]) -> Cow<'_, [Event]> {
    let mut last_removed: BTreeMap<&str, usize> = BTreeMap::new();
    for (index, event) in events.iter().enumerate() {
        if event.r#type != EventType::LensRemoved {
            continue;
        }
        if let Some(lens_id) = lens_id_payload(event) {
            last_removed.insert(lens_id, index);
        }
    }
    if last_removed.is_empty() {
        return Cow::Borrowed(events);
    }
    let kept = events
        .iter()
        .enumerate()
        .filter(|(index, event)| match prior_lens_id(event) {
            Some(lens_id) => last_removed.get(lens_id).is_none_or(|&at| *index > at),
            None => true,
        })
        .map(|(_, event)| event.clone())
        .collect();
    Cow::Owned(kept)
}

/// The lens id of an event sourced from a lens (`prior:<lens_id>`).
fn prior_lens_id(event: &Event) -> Option<&str> {
    event.source.as_deref()?.strip_prefix(PRIOR_PREFIX)
}

/// The `lens_id` carried by a `lens_removed` event's payload.
fn lens_id_payload(event: &Event) -> Option<&str> {
    event.payload.as_ref()?.get("lens_id")?.as_str()
}

/// One competing value and the evidence accumulated for it.
struct Candidate {
    value: Value,
    value_type: ValueType,
    confidence: f64,
    mass: f64,
    grounded: bool,
}

impl Candidate {
    fn seeded(value: Value, value_type: ValueType) -> Self {
        Self {
            value,
            value_type,
            confidence: PRIOR_CONFIDENCE,
            mass: PRIOR_MASS,
            grounded: false,
        }
    }

    fn observe(&mut self, target: f64, weight: f64, grounding: bool) {
        self.confidence =
            ((self.confidence * self.mass) + (weight * target)) / (self.mass + weight);
        self.confidence = self.confidence.clamp(0.0, 1.0);
        self.mass += weight;
        self.grounded |= grounding;
    }

    fn decay(&mut self, factor: f64) {
        self.confidence = (self.confidence * factor).clamp(0.0, 1.0);
    }
}

/// Accumulated state for a single dimension during replay.
struct Dimension {
    subject_id: String,
    candidates: Vec<Candidate>,
    updated_at: String,
}

impl Dimension {
    fn new(subject_id: String) -> Self {
        Self {
            subject_id,
            candidates: Vec::new(),
            updated_at: String::new(),
        }
    }

    fn leading_value(&self) -> Option<Value> {
        self.candidates
            .iter()
            .min_by(|a, b| leader_order(a, b))
            .map(|c| c.value.clone())
    }

    fn candidate_for(&mut self, value: Value, value_type: ValueType) -> &mut Candidate {
        let value = normalize_value(value);
        let index = match self.candidates.iter().position(|c| c.value == value) {
            Some(index) => {
                // Later evidence refreshes the recorded value shape.
                self.candidates[index].value_type = value_type;
                index
            }
            None => {
                self.candidates.push(Candidate::seeded(value, value_type));
                self.candidates.len() - 1
            }
        };
        &mut self.candidates[index]
    }

    fn apply_decay(&mut self, dimension: &str, now: DateTime<Utc>) {
        let lambda = decay_lambda(dimension);
        if lambda == LAMBDA_NONE {
            return;
        }
        let Some(elapsed_days) = elapsed_days(&self.updated_at, now) else {
            return;
        };
        let factor = (-lambda * elapsed_days).exp();
        for candidate in &mut self.candidates {
            candidate.decay(factor);
        }
        self.updated_at = now.to_rfc3339();
    }

    fn project(mut self, dimension: String) -> Option<Facet> {
        if self.candidates.is_empty() {
            return None;
        }
        self.candidates.sort_by(leader_order);
        let runner_up = self.candidates.get(1).and_then(|second| {
            let leader = &self.candidates[0];
            let close = (leader.confidence - second.confidence) < CONTEST_MARGIN;
            let credible = second.confidence >= CONTEST_THRESHOLD && second.grounded;
            (close && credible).then(|| Alternative {
                value: second.value.clone(),
                confidence: second.confidence,
            })
        });

        let leader = &self.candidates[0];
        let status = status_for(leader.confidence, leader.grounded, runner_up.is_some());
        Some(Facet {
            dimension,
            subject_id: self.subject_id,
            value: leader.value.clone(),
            value_type: leader.value_type,
            confidence: leader.confidence,
            status,
            evidence_mass: leader.mass,
            updated_at: self.updated_at,
            alternative: runner_up,
        })
    }
}

/// Deterministic ordering of candidates from strongest to weakest leader:
/// highest confidence first, then greatest evidence mass, then a stable value
/// tie-break. Without the secondary keys, equal-confidence candidates would sort
/// by insertion/merge order, making the projected leader non-deterministic.
fn leader_order(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    total_cmp(b.confidence, a.confidence)
        .then_with(|| total_cmp(b.mass, a.mass))
        .then_with(|| value_sort_key(&a.value).cmp(&value_sort_key(&b.value)))
}

/// Stable string key for tie-breaking otherwise-equal candidates.
fn value_sort_key(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Collapses trivially-different values to one identity (e.g. surrounding
/// whitespace) so the same answer is not split across competing candidates.
fn normalize_value(value: Value) -> Value {
    match value {
        Value::String(s) => Value::String(s.trim().to_string()),
        other => other,
    }
}

fn status_for(confidence: f64, grounded: bool, contested: bool) -> Status {
    if !grounded || confidence < HYPOTHESIS_THRESHOLD {
        return Status::Hypothesis;
    }
    if contested {
        return Status::Contested;
    }
    Status::Active
}

fn apply(state: &mut BTreeMap<String, Dimension>, event: &Event) {
    match event.r#type {
        EventType::DecayApplied => apply_decay(state, event),
        EventType::ClaimCreated | EventType::AlmaReport => apply_assertion(state, event),
        EventType::Signal => apply_signal(state, event),
        _ => {}
    }
}

fn apply_decay(state: &mut BTreeMap<String, Dimension>, event: &Event) {
    let Some(now) = parse_time(&event.at) else {
        return;
    };
    for (dimension, acc) in state.iter_mut() {
        acc.apply_decay(dimension, now);
    }
}

fn apply_assertion(state: &mut BTreeMap<String, Dimension>, event: &Event) {
    let (Some(dimension), Some(value)) = (&event.dimension, &event.value) else {
        return;
    };
    let value_type = event
        .value_type
        .unwrap_or_else(|| crate::model::value_type_of(value));
    let weight = source_weight(event.source.as_deref());
    // Assertions (seeded claims and human-approved alma_report writes) are
    // first-class and always ground the claim.
    let grounding = true;

    let acc = state
        .entry(dimension.clone())
        .or_insert_with(|| Dimension::new(event.subject_id.clone()));
    acc.candidate_for(value.clone(), value_type).observe(
        Direction::Supports.target(),
        weight,
        grounding,
    );
    acc.updated_at = event.at.clone();
}

fn apply_signal(state: &mut BTreeMap<String, Dimension>, event: &Event) {
    let Some(dimension) = &event.dimension else {
        return;
    };
    let direction = event.direction.unwrap_or(Direction::Supports);
    let weight = source_weight(event.source.as_deref());
    let grounding =
        is_grounding_source(event.source.as_deref()) && direction == Direction::Supports;

    let Some(acc) = resolve_target_dimension(state, event, dimension) else {
        return;
    };

    let value = match &event.value {
        Some(value) => value.clone(),
        None => match acc.leading_value() {
            Some(value) => value,
            None => return,
        },
    };
    let value_type = event
        .value_type
        .unwrap_or_else(|| crate::model::value_type_of(&value));

    acc.candidate_for(value, value_type)
        .observe(direction.target(), weight, grounding);
    acc.updated_at = event.at.clone();
}

fn resolve_target_dimension<'a>(
    state: &'a mut BTreeMap<String, Dimension>,
    event: &Event,
    dimension: &str,
) -> Option<&'a mut Dimension> {
    if event.value.is_some() {
        return Some(
            state
                .entry(dimension.to_string())
                .or_insert_with(|| Dimension::new(event.subject_id.clone())),
        );
    }
    state.get_mut(dimension)
}

/// Whether a signal source grounds a claim (lets it leave `Hypothesis`).
///
/// Only first-class human-backed signals ground: evidence-backed `behavior`,
/// explicit `self_report`, and human-approved `alma_report` (e.g. `confirm`).
/// Weak `agent_observation` signals and `prior:*` imports move confidence but
/// never, on their own, promote a facet to `Active`; durable values must come
/// through the approval-token write path or an approved behavior grant.
fn is_grounding_source(source: Option<&str>) -> bool {
    matches!(source, Some("behavior" | "self_report" | "alma_report"))
}

fn elapsed_days(from: &str, to: DateTime<Utc>) -> Option<f64> {
    let start = parse_time(from)?;
    let seconds = (to - start).num_seconds() as f64;
    Some((seconds / SECONDS_PER_DAY).max(0.0))
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn total_cmp(a: f64, b: f64) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    fn at(days: i64) -> String {
        (Utc::now() + Duration::days(days)).to_rfc3339()
    }

    fn assertion(dimension: &str, value: Value, source: &str, at: &str) -> Event {
        let mut event = Event::claim_created("s", dimension, value, ValueType::Narrative);
        event.source = Some(source.to_string());
        event.at = at.to_string();
        event
    }

    fn signal(dimension: &str, direction: Direction, source: &str, value: Option<Value>) -> Event {
        let mut event = Event::signal("s", dimension, direction, source, value);
        event.at = at(0);
        event
    }

    #[test]
    fn source_weight_maps_known_sources() {
        assert_eq!(source_weight(Some("behavior")), WEIGHT_BEHAVIOR);
        assert_eq!(source_weight(Some("self_report")), WEIGHT_SELF_REPORT);
        assert_eq!(source_weight(Some("prior:archetype")), WEIGHT_PRIOR_SOURCE);
        assert_eq!(source_weight(None), WEIGHT_DEFAULT);
    }

    #[test]
    fn decay_lambda_depends_on_layer() {
        assert_eq!(decay_lambda("state.goal"), LAMBDA_FAST);
        assert_eq!(decay_lambda("values.named"), LAMBDA_NONE);
        assert_eq!(decay_lambda("identity.role"), LAMBDA_SLOW);
    }

    #[test]
    fn single_self_report_is_active_above_prior() {
        let events = vec![assertion(
            "identity.role",
            json!("builder"),
            "self_report",
            &at(0),
        )];
        let claims = reconcile(&events);
        let claim = &claims["identity.role"];
        assert_eq!(claim.status, Status::Active);
        assert!(claim.confidence > PRIOR_CONFIDENCE);
        assert!(claim.confidence < CONTEST_THRESHOLD);
    }

    #[test]
    fn prior_only_signals_never_exceed_hypothesis() {
        let mut events = Vec::new();
        for _ in 0..10 {
            events.push(signal(
                "identity.role",
                Direction::Supports,
                "prior:archetype",
                Some(json!("builder")),
            ));
        }
        let claims = reconcile(&events);
        assert_eq!(claims["identity.role"].status, Status::Hypothesis);
    }

    #[test]
    fn whitespace_only_value_differences_merge_into_one_candidate() {
        let events = vec![
            signal(
                "identity.role",
                Direction::Supports,
                "behavior",
                Some(json!("builder")),
            ),
            signal(
                "identity.role",
                Direction::Supports,
                "behavior",
                Some(json!("  builder  ")),
            ),
        ];
        let claims = reconcile(&events);
        let claim = &claims["identity.role"];
        assert_eq!(claim.value, json!("builder"));
        assert!(
            claim.alternative.is_none(),
            "trimmed duplicates must not split into a contested alternative"
        );
    }

    #[test]
    fn tied_candidates_break_deterministically_by_value() {
        let events = vec![
            signal(
                "identity.role",
                Direction::Supports,
                "behavior",
                Some(json!("zeta")),
            ),
            signal(
                "identity.role",
                Direction::Supports,
                "behavior",
                Some(json!("alpha")),
            ),
        ];
        let leader = reconcile(&events)["identity.role"].value.clone();
        // Equal confidence and mass: the stable value tie-break wins regardless
        // of insertion order.
        assert_eq!(leader, json!("alpha"));
    }

    #[test]
    fn supporting_signals_increase_confidence() {
        let base = reconcile(&[assertion(
            "craft.style",
            json!("pragmatic"),
            "self_report",
            &at(0),
        )]);
        let reinforced = reconcile(&[
            assertion("craft.style", json!("pragmatic"), "self_report", &at(0)),
            signal("craft.style", Direction::Supports, "behavior", None),
        ]);
        assert!(reinforced["craft.style"].confidence > base["craft.style"].confidence);
    }

    #[test]
    fn contradicting_signal_lowers_confidence() {
        let base = reconcile(&[assertion(
            "craft.style",
            json!("pragmatic"),
            "self_report",
            &at(0),
        )]);
        let challenged = reconcile(&[
            assertion("craft.style", json!("pragmatic"), "self_report", &at(0)),
            signal("craft.style", Direction::Contradicts, "behavior", None),
        ]);
        assert!(challenged["craft.style"].confidence < base["craft.style"].confidence);
    }

    #[test]
    fn competing_value_creates_contested_claim_with_alternative() {
        let mut events = Vec::new();
        for _ in 0..4 {
            events.push(signal(
                "identity.role",
                Direction::Supports,
                "behavior",
                Some(json!("builder")),
            ));
        }
        for _ in 0..4 {
            events.push(signal(
                "identity.role",
                Direction::Supports,
                "behavior",
                Some(json!("leader")),
            ));
        }
        let claims = reconcile(&events);
        let claim = &claims["identity.role"];
        assert_eq!(claim.status, Status::Contested);
        assert!(claim.alternative.is_some());
    }

    #[test]
    fn decay_event_pushes_stale_volatile_claim_to_hypothesis() {
        let events = vec![
            assertion("state.goal", json!("ship-m2"), "self_report", &at(0)),
            Event::decay_applied(Utc::now() + Duration::days(400)),
        ];
        let claims = reconcile(&events);
        let claim = &claims["state.goal"];
        assert_eq!(claim.status, Status::Hypothesis);
        assert!(claim.confidence < HYPOTHESIS_THRESHOLD);
    }

    #[test]
    fn no_decay_layer_is_untouched_by_decay_event() {
        let events = vec![
            assertion("values.named", json!(["honesty"]), "self_report", &at(0)),
            Event::decay_applied(Utc::now() + Duration::days(5000)),
        ];
        let before = reconcile(&[assertion(
            "values.named",
            json!(["honesty"]),
            "self_report",
            &at(0),
        )]);
        let after = reconcile(&events);
        assert_eq!(
            after["values.named"].confidence,
            before["values.named"].confidence
        );
    }

    #[test]
    fn empty_log_projects_nothing() {
        assert!(reconcile(&[]).is_empty());
    }

    #[test]
    fn lens_removed_drops_native_and_mapped_contributions() {
        let mut native = signal(
            "big_five.openness",
            Direction::Supports,
            "prior:big_five",
            Some(json!("high")),
        );
        native.at = at(0);
        let mut mapped = signal(
            "core.decision_style",
            Direction::Supports,
            "prior:big_five",
            Some(json!("impulsive")),
        );
        mapped.at = at(0);

        let installed = reconcile(&[native.clone(), mapped.clone()]);
        assert!(installed.contains_key("big_five.openness"));
        assert!(installed.contains_key("core.decision_style"));

        let removed = reconcile(&[
            native.clone(),
            mapped.clone(),
            Event::lens_removed("s", "big_five"),
        ]);
        assert!(removed.is_empty());

        let reinstalled = reconcile(&[
            native.clone(),
            mapped,
            Event::lens_removed("s", "big_five"),
            native,
        ]);
        assert!(reinstalled.contains_key("big_five.openness"));
        assert!(!reinstalled.contains_key("core.decision_style"));
    }

    #[test]
    fn behavior_moves_more_than_self_report() {
        let by_self = reconcile(&[assertion(
            "core.decision_style",
            json!("deliberate"),
            "self_report",
            &at(0),
        )]);
        let by_behavior = reconcile(&[assertion(
            "core.decision_style",
            json!("deliberate"),
            "behavior",
            &at(0),
        )]);
        let claim = &by_behavior["core.decision_style"];
        assert_eq!(claim.status, Status::Active);
        assert!(claim.confidence > by_self["core.decision_style"].confidence);
    }

    #[test]
    fn psychological_layers_decay_per_their_dimension() {
        let with_decay = reconcile(&[
            assertion(
                "core.decision_style",
                json!("deliberate"),
                "behavior",
                &at(0),
            ),
            assertion("state.goals", json!("ship-m5"), "behavior", &at(0)),
            Event::decay_applied(Utc::now() + Duration::days(400)),
        ]);
        let baseline = reconcile(&[
            assertion(
                "core.decision_style",
                json!("deliberate"),
                "behavior",
                &at(0),
            ),
            assertion("state.goals", json!("ship-m5"), "behavior", &at(0)),
        ]);

        assert_eq!(
            with_decay["core.decision_style"].confidence,
            baseline["core.decision_style"].confidence
        );
        assert!(with_decay["state.goals"].confidence < baseline["state.goals"].confidence);
    }
}
