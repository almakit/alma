//! One-time import of a JSON seed into the event log.
//!
//! Runs only while the log is empty; afterwards the log itself is the source of
//! truth and the seed file is ignored.

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::model::{Event, ValueType};
use crate::store::Store;

const DEFAULT_SUBJECT: &str = "self_local";

#[derive(Deserialize)]
struct SeedFile {
    #[serde(default = "default_subject")]
    subject_id: String,
    claims: Vec<SeedClaim>,
}

fn default_subject() -> String {
    DEFAULT_SUBJECT.to_string()
}

/// A seed claim is a plain self-report. It carries no confidence: any value
/// declared in the seed is ignored, because confidence is derived by the
/// reconciliation engine, never asserted by the source.
#[derive(Deserialize)]
struct SeedClaim {
    dimension: String,
    value: Value,
}

/// Imports `json` as events when the store is empty. Returns `true` if it seeded.
pub fn seed_from_json(store: &Store, json: &str) -> Result<bool> {
    if store.count()? > 0 {
        return Ok(false);
    }

    let parsed: SeedFile = serde_json::from_str(json)?;
    for claim in parsed.claims {
        let event = Event::claim_created(
            &parsed.subject_id,
            &claim.dimension,
            claim.value.clone(),
            value_type_for(&claim.value),
        );
        store.append(&event)?;
    }
    store.rebuild()?;
    Ok(true)
}

fn value_type_for(value: &Value) -> ValueType {
    if value.is_array() {
        ValueType::Categorical
    } else {
        ValueType::Narrative
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SEED: &str = r#"{
        "subject_id": "alice",
        "claims": [
            {"dimension": "identity.role", "value": "builder"},
            {"dimension": "values.named", "value": ["clarity", "autonomy"]}
        ]
    }"#;

    #[test]
    fn seeds_an_empty_store() {
        let store = Store::open_in_memory().unwrap();
        assert!(seed_from_json(&store, SEED).unwrap());

        let claims = store.read_facets(None).unwrap();
        assert_eq!(claims.len(), 2);
        assert!(claims.iter().all(|c| c.subject_id == "alice"));
    }

    #[test]
    fn is_a_no_op_when_already_seeded() {
        let store = Store::open_in_memory().unwrap();
        assert!(seed_from_json(&store, SEED).unwrap());
        assert!(!seed_from_json(&store, SEED).unwrap());
        assert_eq!(store.count().unwrap(), 2);
    }

    #[test]
    fn applies_default_subject_and_derives_confidence() {
        let store = Store::open_in_memory().unwrap();
        let seed = json!({
            "claims": [{"dimension": "prefs.tone", "value": "direct"}]
        })
        .to_string();
        assert!(seed_from_json(&store, &seed).unwrap());

        let claims = store.read_facets(None).unwrap();
        assert_eq!(claims[0].subject_id, DEFAULT_SUBJECT);
        assert!(claims[0].confidence > 0.2 && claims[0].confidence < 0.6);
    }

    #[test]
    fn a_confidence_declared_in_the_seed_is_ignored() {
        let store = Store::open_in_memory().unwrap();
        let with_confidence = json!({
            "claims": [{"dimension": "prefs.tone", "value": "direct", "confidence": 0.95}]
        })
        .to_string();
        assert!(seed_from_json(&store, &with_confidence).unwrap());

        let other = Store::open_in_memory().unwrap();
        let without_confidence = json!({
            "claims": [{"dimension": "prefs.tone", "value": "direct"}]
        })
        .to_string();
        assert!(seed_from_json(&other, &without_confidence).unwrap());

        let seeded = store.read_facets(None).unwrap();
        let baseline = other.read_facets(None).unwrap();
        assert_eq!(seeded[0].confidence, baseline[0].confidence);
        assert!(seeded[0].confidence < 0.95);
    }

    #[test]
    fn detects_categorical_values() {
        assert_eq!(value_type_for(&json!(["a", "b"])), ValueType::Categorical);
        assert_eq!(value_type_for(&json!("a")), ValueType::Narrative);
    }

    #[test]
    fn rejects_malformed_json() {
        let store = Store::open_in_memory().unwrap();
        assert!(seed_from_json(&store, "{not json").is_err());
    }
}
