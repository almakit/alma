//! Property tests for the reconciliation engine's core invariants:
//! convergence, stability under contradiction, honest decay, and auditability
//! (determinism plus parity between the pure engine and the store projection).

use alma_core::model::{Direction, Event, Status, ValueType};
use alma_core::{reconcile, Store};
use chrono::{Duration, Utc};
use proptest::prelude::*;
use serde_json::json;

const DIMENSIONS: [&str; 3] = ["identity.role", "prefs.tone", "craft.style"];
const VALUES: [&str; 3] = ["a", "b", "c"];

fn build_events(ops: &[(usize, usize, u8)]) -> Vec<Event> {
    ops.iter()
        .map(|&(dim, val, kind)| {
            let dimension = DIMENSIONS[dim];
            let value = json!(VALUES[val]);
            match kind {
                0 => Event::claim_created("s", dimension, value, ValueType::Narrative),
                1 => Event::signal("s", dimension, Direction::Supports, "behavior", Some(value)),
                2 => Event::signal(
                    "s",
                    dimension,
                    Direction::Contradicts,
                    "behavior",
                    Some(value),
                ),
                _ => Event::signal("s", dimension, Direction::Supports, "behavior", None),
            }
        })
        .collect()
}

fn op_strategy() -> impl Strategy<Value = (usize, usize, u8)> {
    (0usize..DIMENSIONS.len(), 0usize..VALUES.len(), 0u8..4)
}

proptest! {
    /// Convergence: accumulating supporting evidence never lowers confidence.
    #[test]
    fn supporting_evidence_is_monotonic(extra in 1usize..25) {
        let mut events =
            vec![Event::claim_created("s", "identity.role", json!("v"), ValueType::Narrative)];
        for _ in 0..extra {
            events.push(Event::signal(
                "s",
                "identity.role",
                Direction::Supports,
                "behavior",
                None,
            ));
        }

        let mut previous = 0.0;
        for k in 1..=events.len() {
            let confidence = reconcile(&events[..k])["identity.role"].confidence;
            prop_assert!(confidence + 1e-9 >= previous);
            previous = confidence;
        }
        prop_assert!(previous > 0.2);
    }

    /// Stability: a single contradiction barely dents a high-mass claim.
    #[test]
    fn high_mass_resists_single_contradiction(supports in 8usize..40) {
        let mut events =
            vec![Event::claim_created("s", "craft.style", json!("v"), ValueType::Narrative)];
        for _ in 0..supports {
            events.push(Event::signal(
                "s",
                "craft.style",
                Direction::Supports,
                "behavior",
                None,
            ));
        }
        let before = reconcile(&events)["craft.style"].confidence;

        events.push(Event::signal(
            "s",
            "craft.style",
            Direction::Contradicts,
            "behavior",
            None,
        ));
        let after = reconcile(&events)["craft.style"].confidence;

        prop_assert!(after < before);
        prop_assert!(before - after < 0.12);
    }

    /// Honesty: volatile claims erode toward hypothesis as time passes.
    #[test]
    fn decay_erodes_stale_volatile_claims(days in 200i64..3000) {
        let events = vec![
            Event::claim_created("s", "state.goal", json!("v"), ValueType::Narrative),
            Event::decay_applied(Utc::now() + Duration::days(days)),
        ];
        let claim = reconcile(&events)["state.goal"].clone();
        prop_assert_eq!(claim.status, Status::Hypothesis);
        prop_assert!(claim.confidence < 0.2);
    }

    /// Auditability: replay is deterministic and the store mirrors the engine.
    #[test]
    fn store_projection_matches_pure_engine(ops in prop::collection::vec(op_strategy(), 0..25)) {
        let events = build_events(&ops);
        prop_assert_eq!(reconcile(&events), reconcile(&events));

        let engine: Vec<_> = reconcile(&events).into_values().collect();
        let store = Store::open_in_memory().unwrap();
        for event in &events {
            store.append(event).unwrap();
        }
        store.rebuild().unwrap();
        let stored = store.read_facets(None).unwrap();

        prop_assert_eq!(stored, engine);
    }
}
