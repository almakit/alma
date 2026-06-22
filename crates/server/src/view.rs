//! Builds the JSON payload (a Reading) returned by the `alma_get_reading` tool.

use std::collections::{BTreeMap, BTreeSet};

use alma_core::craft;
use alma_core::model::{Facet, Status};
use chrono::{Duration, Utc};
use serde::Serialize;
use serde_json::Value;

const READING_TTL_HOURS: i64 = 1;
const READING_LABEL: &str = "general";
/// Shortest token kept when matching a question/purpose against facets.
const MIN_TOKEN_LEN: usize = 3;
/// How many dimensions the relevance ranking surfaces at most.
const FOCUS_LIMIT: usize = 5;
/// Minimum confidence for a principle to count as a motivator.
const MOTIVATOR_CONFIDENCE: f64 = 0.5;

/// Competing value exposed for a contested Facet in a Reading.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AlternativeEntry {
    summary: Value,
    confidence: f64,
}

/// Public wire representation of one visible Facet in a Reading.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct FacetView {
    summary: Value,
    confidence: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    contested: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    alternative: Option<AlternativeEntry>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    hypothesis: bool,
}

/// Consent-filtered projection served by `alma_get_reading`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct Reading {
    reading: String,
    issued_for: String,
    grant_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    focus: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    motivators: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    watch_outs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    contested: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    excluded_dimensions: Vec<String>,
    facets: BTreeMap<String, FacetView>,
    ttl: String,
    do_not_store: bool,
}

/// Projects the (already scoped and filtered) facets into the response payload.
///
/// `question` and `purpose` shape a deterministic `focus` ranking: the
/// dimensions whose text overlaps the most with what the caller asked for,
/// most relevant first. The full `facets` map is always returned; `focus` is a
/// hint, not a filter, and stays empty when nothing relevant matches.
///
/// Derived psychological sections (`motivators`, `watch_outs`, `contested`) are
/// computed deterministically from the visible facets; `excluded_dimensions`
/// echoes the grant's exclusions so the caller sees what was withheld. All are
/// omitted when empty.
#[must_use]
pub fn build_reading(
    question: Option<String>,
    facets: Vec<Facet>,
    purpose: &str,
    grant_id: &str,
    excluded_dimensions: Vec<String>,
) -> Reading {
    let focus = focus_dimensions(&facets, question.as_deref(), purpose);
    let motivators = motivators(&facets);
    let watch_outs = watch_outs(&facets);
    let contested = contested_dimensions(&facets);
    let facet_views = facets.into_iter().map(facet_view).collect();
    Reading {
        reading: READING_LABEL.to_string(),
        issued_for: purpose.to_string(),
        grant_id: grant_id.to_string(),
        focus,
        motivators,
        watch_outs,
        contested,
        excluded_dimensions,
        facets: facet_views,
        ttl: (Utc::now() + Duration::hours(READING_TTL_HOURS)).to_rfc3339(),
        do_not_store: true,
    }
}

/// What drives the person: their named values plus high-confidence work principles.
fn motivators(facets: &[Facet]) -> Vec<String> {
    facets
        .iter()
        .filter(|facet| is_motivator(facet))
        .flat_map(|facet| string_items(&facet.value))
        .collect()
}

fn is_motivator(facet: &Facet) -> bool {
    // A motivator must be a grounded, settled claim: cold-start hypotheses and
    // weak signals must not present as what drives the person.
    if facet.status != Status::Active {
        return false;
    }
    if facet.dimension == "values.named" {
        return true;
    }
    facet.dimension.starts_with("principles.") && facet.confidence >= MOTIVATOR_CONFIDENCE
}

/// What to be careful about: stated aversions plus anything currently contested.
fn watch_outs(facets: &[Facet]) -> Vec<String> {
    let mut out: Vec<String> = facets
        .iter()
        .filter(|facet| facet.dimension == "prefs.avoid")
        .flat_map(|facet| string_items(&facet.value))
        .collect();
    out.extend(
        facets
            .iter()
            .filter(|facet| facet.status == Status::Contested)
            .map(|facet| format!("{} is contested", facet.dimension)),
    );
    out
}

fn contested_dimensions(facets: &[Facet]) -> Vec<String> {
    facets
        .iter()
        .filter(|facet| facet.status == Status::Contested)
        .map(|facet| facet.dimension.clone())
        .collect()
}

/// Flattens a facet value into human-readable strings (arrays become items).
fn string_items(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        other => vec![other.to_string()],
    }
}

/// Ranks dimensions by how strongly their text matches the question and
/// purpose. Ordering is deterministic: higher token overlap first, ties broken
/// by dimension name. Returns the top [`FOCUS_LIMIT`], or nothing when the
/// caller gave no usable signal (e.g. the default local purpose).
///
/// On top of matching the facet's own text, each facet is also scored against
/// the canonical dimension registry via [`alma_spec::dimension_match_score`], so
/// a question about a theme (e.g. the person's name) surfaces the right
/// dimension even when the stored value shares no words with the question.
fn focus_dimensions(facets: &[Facet], question: Option<&str>, purpose: &str) -> Vec<String> {
    let mut query = tokenize(purpose);
    if let Some(question) = question {
        query.extend(tokenize(question));
    }
    query.extend(expand_craft_aliases(&query));
    let query: BTreeSet<String> = query.into_iter().collect();
    if query.is_empty() {
        return Vec::new();
    }
    let intent_query = match question {
        Some(question) => format!("{purpose} {question}"),
        None => purpose.to_string(),
    };

    let mut scored: Vec<FocusCandidate<'_>> = facets
        .iter()
        .filter_map(|facet| {
            let mut tokens: BTreeSet<String> = tokenize(&facet_text(facet)).into_iter().collect();
            tokens.extend(expand_craft_aliases(
                &tokens.iter().cloned().collect::<Vec<_>>(),
            ));
            let score = query.intersection(&tokens).count();
            let layer_boost = craft_layer_boost(&query, &facet.dimension);
            let intent_score =
                alma_spec::dimension_match_score(&facet.dimension, &intent_query) as usize;
            let total = score + layer_boost + intent_score;
            (total > 0).then_some(FocusCandidate {
                overlap: total,
                status_rank: status_rank(facet.status),
                confidence_key: (facet.confidence * 1000.0) as i64,
                dimension: facet.dimension.as_str(),
            })
        })
        .collect();

    // Strongest relevance first, then settled claims over hypotheses, then higher
    // confidence, with the dimension name as a stable final tie-break.
    scored.sort_by(|a, b| {
        b.overlap
            .cmp(&a.overlap)
            .then_with(|| a.status_rank.cmp(&b.status_rank))
            .then_with(|| b.confidence_key.cmp(&a.confidence_key))
            .then_with(|| a.dimension.cmp(b.dimension))
    });
    scored
        .into_iter()
        .take(FOCUS_LIMIT)
        .map(|candidate| candidate.dimension.to_string())
        .collect()
}

/// One ranked focus candidate with deterministic ordering keys.
struct FocusCandidate<'a> {
    overlap: usize,
    status_rank: u8,
    confidence_key: i64,
    dimension: &'a str,
}

/// Orders facet statuses for focus ranking: settled claims before hypotheses.
fn status_rank(status: Status) -> u8 {
    match status {
        Status::Active => 0,
        Status::Contested => 1,
        Status::Hypothesis => 2,
    }
}

/// Expands coding/work query tokens with deterministic aliases.
fn expand_craft_aliases(tokens: &[String]) -> Vec<String> {
    tokens
        .iter()
        .flat_map(|token| craft::query_aliases(token))
        .map(|alias| (*alias).to_string())
        .collect()
}

/// Boosts craft-layer dimensions when the query clearly asks about work style.
fn craft_layer_boost(query: &BTreeSet<String>, dimension: &str) -> usize {
    if !dimension.starts_with("craft.") && !dimension.starts_with("prefs.") {
        return 0;
    }
    if query
        .iter()
        .any(|token| craft::WORK_QUERY_TERMS.contains(&token.as_str()))
    {
        return 1;
    }
    0
}

/// The searchable text of a facet: its dimension plus the value's words.
fn facet_text(facet: &Facet) -> String {
    let value = match &facet.value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        other => other.to_string(),
    };
    format!("{} {value}", facet.dimension)
}

/// Lowercased alphanumeric tokens of at least [`MIN_TOKEN_LEN`] characters.
fn tokenize(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.len() >= MIN_TOKEN_LEN)
        .map(str::to_string)
        .collect()
}

fn facet_view(facet: Facet) -> (String, FacetView) {
    let entry = FacetView {
        summary: facet.value,
        confidence: facet.confidence,
        contested: facet.status == Status::Contested,
        alternative: facet.alternative.map(|alt| AlternativeEntry {
            summary: alt.value,
            confidence: alt.confidence,
        }),
        hypothesis: facet.status == Status::Hypothesis,
    };
    (facet.dimension, entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alma_core::model::{Alternative, ValueType};
    use serde_json::json;

    fn facet(dimension: &str, value: Value, confidence: f64) -> Facet {
        Facet {
            dimension: dimension.to_string(),
            subject_id: "s".to_string(),
            value,
            value_type: ValueType::Narrative,
            confidence,
            status: Status::Active,
            evidence_mass: confidence,
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            alternative: None,
        }
    }

    #[test]
    fn maps_facets_into_facet_views() {
        let reading = build_reading(
            None,
            vec![
                facet("identity.role", json!("builder"), 0.9),
                facet("prefs.tone", json!("direct"), 0.8),
            ],
            "alma",
            "grt_alma",
            vec![],
        );

        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["reading"], "general");
        assert_eq!(json["issued_for"], "alma");
        assert_eq!(json["grant_id"], "grt_alma");
        assert_eq!(json["do_not_store"], true);
        assert_eq!(json["facets"]["identity.role"]["summary"], "builder");
        assert_eq!(json["facets"]["identity.role"]["confidence"], 0.9);
        assert_eq!(json["facets"].as_object().unwrap().len(), 2);
        assert!(json["facets"]["identity.role"].get("contested").is_none());
        assert!(json["facets"]["identity.role"].get("hypothesis").is_none());
    }

    #[test]
    fn contested_facet_exposes_flag_and_alternative() {
        let mut contested = facet("identity.role", json!("builder"), 0.7);
        contested.status = Status::Contested;
        contested.alternative = Some(Alternative {
            value: json!("leader"),
            confidence: 0.65,
        });

        let reading = build_reading(None, vec![contested], "self", "grt_alma", vec![]);
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["facets"]["identity.role"]["contested"], true);
        assert_eq!(json["contested"][0], "identity.role");
        assert_eq!(
            json["facets"]["identity.role"]["alternative"]["summary"],
            "leader"
        );
    }

    #[test]
    fn hypothesis_facet_is_flagged() {
        let mut hypothesis = facet("state.goal", json!("ship"), 0.3);
        hypothesis.status = Status::Hypothesis;
        let reading = build_reading(None, vec![hypothesis], "self", "grt_alma", vec![]);
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["facets"]["state.goal"]["hypothesis"], true);
    }

    #[test]
    fn empty_facets_yield_empty_map() {
        let reading = build_reading(
            Some("anything".to_string()),
            vec![],
            "alma",
            "grt_alma",
            vec![],
        );
        assert!(reading.facets.is_empty());
    }

    #[test]
    fn ttl_is_in_the_future_and_rfc3339() {
        let reading = build_reading(None, vec![], "self", "grt_alma", vec![]);
        let ttl = chrono::DateTime::parse_from_rfc3339(&reading.ttl).unwrap();
        assert!(ttl > Utc::now());
    }

    #[test]
    fn default_purpose_without_question_has_no_focus() {
        let reading = build_reading(
            None,
            vec![facet("prefs.tone", json!("direct and natural"), 0.9)],
            "alma",
            "grt_alma",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        assert!(
            json.get("focus").is_none(),
            "focus must be omitted when empty"
        );
    }

    #[test]
    fn question_ranks_relevant_dimensions_first() {
        let facets = vec![
            facet(
                "craft.decision_making",
                json!("decides by weighing risk, cost, long-term impact"),
                0.9,
            ),
            facet("prefs.tone", json!("direct, natural"), 0.9),
        ];
        let reading = build_reading(
            Some("how does he handle risk or cost?".to_string()),
            facets,
            "alma",
            "grt_alma",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["focus"][0], "craft.decision_making");
        assert_eq!(json["focus"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn purpose_alone_can_drive_focus() {
        let facets = vec![
            facet(
                "craft.leadership",
                json!("gives direction and protects the team"),
                0.9,
            ),
            facet("prefs.tone", json!("direct and natural"), 0.9),
        ];
        let reading = build_reading(
            None,
            facets,
            "team direction and leadership",
            "grt_99ab",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["focus"][0], "craft.leadership");
    }

    #[test]
    fn coding_question_surfaces_craft_and_testing_dimensions() {
        let facets = vec![
            facet(
                "craft.testing",
                json!("writes unit tests for every new function"),
                0.9,
            ),
            facet(
                "craft.code_style",
                json!("prefers short functions with early returns"),
                0.85,
            ),
            facet("prefs.tone", json!("direct"), 0.8),
        ];
        let reading = build_reading(
            Some("how should I write code and unit tests for this person?".to_string()),
            facets,
            "alma",
            "grt_alma",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        let focus = json["focus"].as_array().unwrap();
        assert!(focus.iter().any(|dim| dim == "craft.testing"));
        assert!(focus.iter().any(|dim| dim == "craft.code_style"));
    }

    #[test]
    fn tone_question_surfaces_tone_via_alias() {
        let facets = vec![
            facet("prefs.tone", json!("warm and direct"), 0.9),
            facet("identity.role", json!("builder"), 0.8),
        ];
        let reading = build_reading(
            Some("what tone should I use with this person?".to_string()),
            facets,
            "alma",
            "grt_alma",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        let focus = json["focus"].as_array().unwrap();
        assert!(focus.iter().any(|dim| dim == "prefs.tone"));
    }

    #[test]
    fn values_question_surfaces_named_values_via_alias() {
        let facets = vec![
            facet("values.named", json!(["honesty", "craft"]), 0.9),
            facet("identity.role", json!("builder"), 0.8),
        ];
        let reading = build_reading(
            Some("what values matter to this person?".to_string()),
            facets,
            "alma",
            "grt_alma",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        let focus = json["focus"].as_array().unwrap();
        assert!(focus.iter().any(|dim| dim == "values.named"));
    }

    #[test]
    fn motivators_combine_values_and_strong_principles() {
        let mut weak_principle = facet("principles.work", json!("ship small"), 0.3);
        weak_principle.status = Status::Hypothesis;
        let facets = vec![
            facet("values.named", json!(["honesty", "craft"]), 0.9),
            facet("principles.work", json!("bias to action"), 0.8),
            weak_principle,
        ];
        let reading = build_reading(None, facets, "self", "grt_alma", vec![]);
        let json = serde_json::to_value(&reading).unwrap();
        let motivators = json["motivators"].as_array().unwrap();
        assert!(motivators.iter().any(|item| item == "honesty"));
        assert!(motivators.iter().any(|item| item == "bias to action"));
        assert!(!motivators.iter().any(|item| item == "ship small"));
    }

    #[test]
    fn values_named_hypothesis_is_not_a_motivator() {
        let mut hypothesis = facet("values.named", json!(["curiosity"]), 0.3);
        hypothesis.status = Status::Hypothesis;
        let reading = build_reading(None, vec![hypothesis], "self", "grt_alma", vec![]);
        let json = serde_json::to_value(&reading).unwrap();
        assert!(
            json.get("motivators").is_none(),
            "an ungrounded values.named hypothesis must not present as a motivator"
        );
    }

    #[test]
    fn focus_prefers_active_over_hypothesis_on_a_tie() {
        let mut weak = facet("craft.testing", json!("writes unit tests sometimes"), 0.3);
        weak.status = Status::Hypothesis;
        let strong = facet(
            "craft.code_style",
            json!("writes small tested functions"),
            0.9,
        );
        let reading = build_reading(
            Some("how do they write and test code?".to_string()),
            vec![weak, strong],
            "alma",
            "grt_alma",
            vec![],
        );
        let json = serde_json::to_value(&reading).unwrap();
        let focus = json["focus"].as_array().unwrap();
        assert_eq!(
            focus[0], "craft.code_style",
            "a settled, higher-confidence facet should outrank a hypothesis on a tie"
        );
    }

    #[test]
    fn watch_outs_combine_aversions_and_contested() {
        let mut contested = facet("identity.role", json!("builder"), 0.7);
        contested.status = Status::Contested;
        let facets = vec![
            facet("prefs.avoid", json!(["micromanagement"]), 0.9),
            contested,
        ];
        let reading = build_reading(None, facets, "self", "grt_alma", vec![]);
        let json = serde_json::to_value(&reading).unwrap();
        let watch_outs = json["watch_outs"].as_array().unwrap();
        assert!(watch_outs.iter().any(|item| item == "micromanagement"));
        assert!(watch_outs
            .iter()
            .any(|item| item == "identity.role is contested"));
    }

    #[test]
    fn excluded_dimensions_are_echoed_back() {
        let reading = build_reading(
            None,
            vec![facet("prefs.tone", json!("direct"), 0.9)],
            "coaching",
            "grt_x",
            vec!["core".to_string()],
        );
        let json = serde_json::to_value(&reading).unwrap();
        assert_eq!(json["excluded_dimensions"][0], "core");
    }
}
