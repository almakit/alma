//! Cold-start: bootstrap a self model from a generic list of candidate facets.
//!
//! Candidates are ingested as `prior:*` signals, so the reconciliation engine
//! treats them as ungrounded hypotheses until the subject confirms them.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::model::{Direction, Event};

const PRIOR_PREFIX: &str = "prior:";
const DEFAULT_PRIOR_SOURCE: &str = "prior:import";

/// A proposed value for a dimension, not yet confirmed by the subject.
#[derive(Debug, Clone, Deserialize)]
pub struct CandidateFacet {
    /// Dimension the candidate targets.
    pub dimension: String,
    /// Proposed value.
    pub value: Value,
    /// Optional source label, normalized into the `prior:` namespace.
    #[serde(default)]
    pub source: Option<String>,
}

impl CandidateFacet {
    /// Source label, normalized into the `prior:` namespace.
    fn source_label(&self) -> String {
        match &self.source {
            Some(source) if source.starts_with(PRIOR_PREFIX) => source.clone(),
            Some(source) => format!("{PRIOR_PREFIX}{source}"),
            None => DEFAULT_PRIOR_SOURCE.to_string(),
        }
    }

    /// Builds the `prior:*` supporting signal that introduces this candidate.
    #[must_use]
    pub fn to_event(&self, subject_id: &str) -> Event {
        Event::signal(
            subject_id,
            &self.dimension,
            Direction::Supports,
            &self.source_label(),
            Some(self.value.clone()),
        )
    }
}

/// Parses candidates from a bare JSON array or a `{ "claims": [...] }` object
/// (`"candidates"` is accepted as an alias).
pub fn parse_candidates(json: &str) -> Result<Vec<CandidateFacet>> {
    let value: Value =
        serde_json::from_str(json).context("cold-start payload is not valid JSON")?;
    let array = candidate_array(value)?;
    array
        .into_iter()
        .map(|item| serde_json::from_value(item).context("invalid candidate facet"))
        .collect()
}

fn candidate_array(value: Value) -> Result<Vec<Value>> {
    match value {
        Value::Array(items) => Ok(items),
        Value::Object(map) => map
            .get("claims")
            .or_else(|| map.get("candidates"))
            .and_then(Value::as_array)
            .cloned()
            .context("cold-start object must contain a 'claims' array"),
        _ => bail!("cold-start payload must be a JSON array or object"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::EventType;
    use serde_json::json;

    #[test]
    fn parses_bare_array() {
        let candidates =
            parse_candidates(r#"[{"dimension":"prefs.tone","value":"direct"}]"#).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].dimension, "prefs.tone");
    }

    #[test]
    fn parses_object_with_claims_key() {
        let candidates = parse_candidates(
            r#"{"claims":[{"dimension":"a","value":1},{"dimension":"b","value":2}]}"#,
        )
        .unwrap();
        assert_eq!(candidates.len(), 2);
    }

    #[test]
    fn parses_object_with_candidates_alias() {
        let candidates =
            parse_candidates(r#"{"candidates":[{"dimension":"a","value":1}]}"#).unwrap();
        assert_eq!(candidates.len(), 1);
    }

    #[test]
    fn rejects_invalid_json() {
        assert!(parse_candidates("not json").is_err());
    }

    #[test]
    fn rejects_object_without_claims() {
        assert!(parse_candidates(r#"{"foo":1}"#).is_err());
    }

    #[test]
    fn rejects_scalar_payload() {
        assert!(parse_candidates("42").is_err());
    }

    #[test]
    fn rejects_malformed_candidate() {
        assert!(parse_candidates(r#"[{"value":"missing dimension"}]"#).is_err());
    }

    #[test]
    fn to_event_is_a_prior_supporting_signal() {
        let candidate = CandidateFacet {
            dimension: "prefs.tone".to_string(),
            value: json!("direct"),
            source: None,
        };
        let event = candidate.to_event("s");
        assert_eq!(event.r#type, EventType::Signal);
        assert_eq!(event.direction, Some(Direction::Supports));
        assert_eq!(event.source.as_deref(), Some("prior:import"));
        assert_eq!(event.value, Some(json!("direct")));
    }

    #[test]
    fn source_label_keeps_or_adds_prior_prefix() {
        let already = CandidateFacet {
            dimension: "d".to_string(),
            value: json!(1),
            source: Some("prior:resume".to_string()),
        };
        assert_eq!(
            already.to_event("s").source.as_deref(),
            Some("prior:resume")
        );

        let bare = CandidateFacet {
            dimension: "d".to_string(),
            value: json!(1),
            source: Some("resume".to_string()),
        };
        assert_eq!(bare.to_event("s").source.as_deref(), Some("prior:resume"));
    }
}
