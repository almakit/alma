//! Lenses: pluggable profiles (personality tests, work-style assessments, etc.).
//!
//! A Lens contributes facets in two ways, both ingested as `prior:<lens_id>`
//! signals so the reconciliation engine treats them as ungrounded hypotheses
//! until the subject confirms them:
//! - **native** facets in the lens's own namespace (`big_five.openness`),
//!   queryable on their own;
//! - **mapped** priors on canonical dimensions (`core.decision_style`), which
//!   blend into the unified self while keeping their provenance.

use alma_spec::{validate_dimension, validate_lens_key};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{Direction, Event};

const PRIOR_PREFIX: &str = "prior:";

/// A native key/value within a lens's own namespace.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct NativeEntry {
    /// Key within the lens namespace (becomes `{lens_id}.{key}`).
    pub key: String,
    /// The native value.
    pub value: Value,
}

/// A prior contributed by a lens to a canonical dimension.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MappedEntry {
    /// Canonical dimension the prior targets.
    pub dimension: String,
    /// The proposed value.
    pub value: Value,
}

/// A pluggable profile and the facets it contributes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LensInput {
    /// Stable lens identifier and namespace prefix.
    pub lens_id: String,
    /// Facets in the lens's own namespace.
    #[serde(default)]
    pub native: Vec<NativeEntry>,
    /// Priors injected into canonical dimensions.
    #[serde(default)]
    pub mapped: Vec<MappedEntry>,
}

impl LensInput {
    /// Source label for this lens in the `prior:` namespace.
    fn source_label(&self) -> String {
        format!("{PRIOR_PREFIX}{}", self.lens_id)
    }

    /// Builds the supporting `prior:<lens_id>` signals: native facets land under
    /// `{lens_id}.{key}`, mapped priors target their canonical dimension. Both
    /// carry the same source so provenance survives into `explain`.
    #[must_use]
    pub fn to_events(&self, subject_id: &str) -> Vec<Event> {
        let source = self.source_label();
        let native = self.native.iter().map(|entry| {
            Event::signal(
                subject_id,
                &format!("{}.{}", self.lens_id, entry.key),
                Direction::Supports,
                &source,
                Some(entry.value.clone()),
            )
        });
        let mapped = self.mapped.iter().map(|entry| {
            Event::signal(
                subject_id,
                &entry.dimension,
                Direction::Supports,
                &source,
                Some(entry.value.clone()),
            )
        });
        native.chain(mapped).collect()
    }
}

/// Parses and validates a [`LensInput`] from JSON. The `lens_id` must be a
/// single namespace segment (non-empty, no dots), since native facets are keyed
/// under `{lens_id}.{key}`.
pub fn parse_lens(json: &str) -> Result<LensInput> {
    let input: LensInput = serde_json::from_str(json).context("lens payload is not valid JSON")?;
    ensure!(!input.lens_id.is_empty(), "lens_id must not be empty");
    ensure!(
        !input.lens_id.contains('.'),
        "lens_id must be a single namespace segment (no dots)"
    );
    for entry in &input.native {
        validate_lens_key(&input.lens_id, &entry.key).map_err(|reason| anyhow::anyhow!(reason))?;
    }
    for entry in &input.mapped {
        validate_dimension(&entry.dimension).map_err(|reason| anyhow::anyhow!(reason))?;
    }
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventType;
    use serde_json::json;

    const BIG_FIVE: &str = r#"{
        "lens_id": "big_five",
        "native": [{"key": "openness", "value": "high"}],
        "mapped": [{"dimension": "core.decision_style", "value": "impulsive"}]
    }"#;

    #[test]
    fn parses_native_and_mapped() {
        let lens = parse_lens(BIG_FIVE).unwrap();
        assert_eq!(lens.lens_id, "big_five");
        assert_eq!(lens.native.len(), 1);
        assert_eq!(lens.mapped.len(), 1);
    }

    #[test]
    fn native_and_mapped_default_to_empty() {
        let lens = parse_lens(r#"{"lens_id":"disc"}"#).unwrap();
        assert!(lens.native.is_empty());
        assert!(lens.mapped.is_empty());
    }

    #[test]
    fn to_events_namespaces_native_and_keeps_mapped_dimension() {
        let lens = parse_lens(BIG_FIVE).unwrap();
        let events = lens.to_events("s");
        assert_eq!(events.len(), 2);

        let native = &events[0];
        assert_eq!(native.r#type, EventType::Signal);
        assert_eq!(native.dimension.as_deref(), Some("big_five.openness"));
        assert_eq!(native.source.as_deref(), Some("prior:big_five"));
        assert_eq!(native.value, Some(json!("high")));

        let mapped = &events[1];
        assert_eq!(mapped.dimension.as_deref(), Some("core.decision_style"));
        assert_eq!(mapped.source.as_deref(), Some("prior:big_five"));
    }

    #[test]
    fn every_event_supports_with_the_lens_source() {
        let lens = parse_lens(BIG_FIVE).unwrap();
        for event in lens.to_events("s") {
            assert_eq!(event.direction, Some(Direction::Supports));
            assert_eq!(event.source.as_deref(), Some("prior:big_five"));
        }
    }

    #[test]
    fn rejects_invalid_json() {
        assert!(parse_lens("not json").is_err());
    }

    #[test]
    fn rejects_empty_lens_id() {
        assert!(parse_lens(r#"{"lens_id":""}"#).is_err());
    }

    #[test]
    fn rejects_lens_id_with_dots() {
        assert!(parse_lens(r#"{"lens_id":"work.style"}"#).is_err());
    }

    #[test]
    fn accepts_unregistered_native_keys() {
        let lens =
            parse_lens(r#"{"lens_id":"big_five","native":[{"key":"grit","value":"12"}]}"#).unwrap();
        assert_eq!(lens.native[0].key, "grit");
    }

    #[test]
    fn rejects_mapped_dimension_outside_core_schema() {
        let bad =
            r#"{"lens_id":"big_five","mapped":[{"dimension":"big_five.openness","value":"high"}]}"#;
        assert!(parse_lens(bad).is_err());
    }
}
