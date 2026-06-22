//! Deterministic intent routing from a question to canonical dimensions.
//!
//! The MCP surface needs to answer "what dimension does this question mean?"
//! without an LLM and without leaking dimensions a grant does not allow. The
//! ranking here is pure schema metadata (keys, layer, description, onboarding
//! prompt) plus an English synonym table that maps query words onto the English
//! theme tokens that already appear in the registry. It is consumed both by the
//! `list_dimensions` tool and by Reading focus ranking, so the two stay
//! consistent.
//!
//! All vocabulary is English and lowercase, matching the rest of the schema:
//! callers translate a user's question into English intent before querying, just
//! as the free-text craft vocabulary in `alma_core::craft` is English-only.

use std::collections::{BTreeMap, BTreeSet};

use crate::dimensions::{all_dimensions, dimension_spec, DimensionSpec};

/// Shortest token kept from a query or a dimension's metadata.
const MIN_TOKEN_LEN: usize = 3;
/// Weight for a match on the dimension's leaf key (`display_name`).
const LEAF_WEIGHT: u32 = 3;
/// Weight for a match on the dimension's description.
const DESCRIPTION_WEIGHT: u32 = 2;
/// Weight for a match on the layer segment or onboarding question.
const CONTEXT_WEIGHT: u32 = 1;

/// A canonical dimension scored against a query, strongest first.
#[derive(Debug, Clone, Copy)]
pub struct ScoredDimension {
    /// The matched dimension spec.
    pub spec: &'static DimensionSpec,
    /// Relevance score; higher is more relevant.
    pub score: u32,
}

/// Ranks every canonical dimension by how strongly its metadata matches the
/// query. Only dimensions with a positive score are returned, ordered by score
/// (then default-grant visibility, then key) so the output is deterministic.
#[must_use]
pub fn rank_dimensions(query: &str) -> Vec<ScoredDimension> {
    let terms = query_terms(query);
    if terms.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<ScoredDimension> = all_dimensions()
        .iter()
        .map(|spec| ScoredDimension {
            spec,
            score: score_spec(spec, &terms),
        })
        .filter(|scored| scored.score > 0)
        .collect();
    scored.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.spec.default_grant.cmp(&a.spec.default_grant))
            .then(a.spec.key.cmp(b.spec.key))
    });
    scored
}

/// Returns up to `limit` canonical dimensions most relevant to `query`. Used to
/// suggest valid keys when an agent asks for an off-registry dimension.
#[must_use]
pub fn suggest_dimensions(query: &str, limit: usize) -> Vec<&'static DimensionSpec> {
    rank_dimensions(query)
        .into_iter()
        .take(limit)
        .map(|scored| scored.spec)
        .collect()
}

/// Scores a single dimension key against a query. Falls back to key-only
/// scoring for keys outside the canonical registry (e.g. dynamically created
/// psychological dimensions), so Reading focus can still rank them.
#[must_use]
pub fn dimension_match_score(key: &str, query: &str) -> u32 {
    let terms = query_terms(query);
    if terms.is_empty() {
        return 0;
    }
    match dimension_spec(key) {
        Some(spec) => score_spec(spec, &terms),
        None => score_weights(&key_only_weights(key), &terms),
    }
}

fn score_spec(spec: &DimensionSpec, terms: &BTreeSet<String>) -> u32 {
    score_weights(&dimension_weights(spec), terms)
}

fn score_weights(weights: &BTreeMap<String, u32>, terms: &BTreeSet<String>) -> u32 {
    terms
        .iter()
        .filter_map(|term| weights.get(term))
        .copied()
        .sum()
}

/// Builds the weighted token map for a registered dimension.
fn dimension_weights(spec: &DimensionSpec) -> BTreeMap<String, u32> {
    let mut weights = key_only_weights(spec.key);
    for token in base_tokens(spec.description) {
        upsert(&mut weights, token, DESCRIPTION_WEIGHT);
    }
    if let Some(prompt) = spec.onboarding {
        for token in base_tokens(prompt.question) {
            upsert(&mut weights, token, CONTEXT_WEIGHT);
        }
    }
    weights
}

/// Weighted tokens derived only from a `layer.key` string (leaf at high weight,
/// layer at context weight). Works for keys outside the registry too.
fn key_only_weights(key: &str) -> BTreeMap<String, u32> {
    let mut weights = BTreeMap::new();
    let (layer, leaf) = key.split_once('.').unwrap_or((key, key));
    for token in base_tokens(leaf) {
        upsert(&mut weights, token, LEAF_WEIGHT);
    }
    for token in base_tokens(layer) {
        upsert(&mut weights, token, CONTEXT_WEIGHT);
    }
    weights
}

fn upsert(weights: &mut BTreeMap<String, u32>, token: String, weight: u32) {
    weights
        .entry(token)
        .and_modify(|current| *current = (*current).max(weight))
        .or_insert(weight);
}

/// The query as a set of canonical theme tokens: each base token plus its
/// synonym expansion.
fn query_terms(query: &str) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    for token in base_tokens(query) {
        for alias in expand(&token) {
            terms.insert((*alias).to_string());
        }
        terms.insert(token);
    }
    terms
}

/// Lowercased, alphanumeric tokens of at least [`MIN_TOKEN_LEN`] characters,
/// with English stop words removed.
fn base_tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| token.len() >= MIN_TOKEN_LEN && !is_stop_word(token))
        .map(str::to_string)
        .collect()
}

/// Common English words that carry no routing signal. Filtered from both
/// queries and dimension metadata so they never produce spurious matches.
fn is_stop_word(token: &str) -> bool {
    matches!(
        token,
        "the"
            | "this"
            | "that"
            | "these"
            | "those"
            | "and"
            | "for"
            | "with"
            | "your"
            | "you"
            | "are"
            | "was"
            | "were"
            | "has"
            | "have"
            | "had"
            | "about"
            | "tell"
            | "show"
            | "give"
            | "does"
            | "did"
            | "how"
            | "what"
            | "when"
            | "where"
            | "who"
            | "why"
            | "which"
            | "can"
            | "could"
            | "should"
            | "would"
            | "will"
            | "its"
            | "his"
            | "her"
            | "she"
            | "they"
            | "them"
            | "their"
            | "there"
            | "here"
            | "just"
            | "also"
            | "than"
            | "then"
            | "from"
            | "into"
            | "over"
            | "time"
            | "person"
            | "people"
            | "someone"
            | "something"
    )
}

/// Expands a base token into the English theme tokens it should match. Targets
/// are words that appear in dimension keys or descriptions, so a synonym in the
/// query reaches the same dimensions the canonical word would.
fn expand(token: &str) -> &'static [&'static str] {
    match token {
        "name" | "names" | "display" | "nickname" => &["name", "display"],
        "pronoun" | "pronouns" => &["pronouns"],
        "role" | "roles" | "profession" | "professional" | "job" | "title" | "craft" => {
            &["role", "craft"]
        }
        "work" | "working" | "career" => &["work", "role"],
        "value" | "values" => &["values", "named"],
        "principle" | "principles" | "guideline" | "guidelines" | "rule" | "rules" => {
            &["principles"]
        }
        "answer" | "answers" | "reply" | "replies" | "response" | "responses" => {
            &["answer", "response", "structure"]
        }
        "tone" => &["tone"],
        "structure" | "format" | "formatting" => &["structure", "format", "answer"],
        "avoid" | "avoids" | "avoidance" => &["avoid"],
        "preference" | "preferences" | "prefer" => &["preferred", "preferences"],
        "test" | "tests" | "testing" | "tdd" | "coverage" => {
            &["testing", "tests", "coverage", "test"]
        }
        "code" | "coding" | "program" | "programming" => &["code", "coding"],
        "automation" | "automate" | "script" | "scripts" => &["automation"],
        "architecture" | "design" => &["architecture", "automation"],
        "review" | "reviews" => &["standards", "communication"],
        "standard" | "standards" | "lint" | "linter" | "linting" | "quality" => &["standards"],
        "method" | "methods" | "approach" => &["methods", "approach"],
        "decision" | "decisions" | "decide" | "deciding" => &["decision", "making", "methods"],
        "communication" | "communicate" => &["communication"],
        "current" | "now" => &["current", "context"],
        "context" | "situation" => &["context", "current"],
        "project" | "projects" => &["project", "career", "current", "context"],
        "phase" | "season" | "stage" => &["phase"],
        "personality" | "trait" | "traits" | "psychological" => {
            &["traits", "psychological", "personality"]
        }
        "goal" | "goals" | "objective" | "objectives" | "target" => &["goals"],
        "mood" => &["mood"],
        "story" | "narrative" | "memory" | "memories" => &["story", "memories", "narrative"],
        "belief" | "beliefs" | "faith" | "religion" | "religious" => &["beliefs", "spiritual"],
        "spiritual" | "spirituality" => &["spiritual", "beliefs"],
        "practice" | "practices" | "ritual" | "rituals" => &["practices"],
        "language" | "languages" => &["languages", "language"],
        "location" | "timezone" | "place" => &["location"],
        "family" => &["family"],
        "relationship" | "relationships" => &["relationships"],
        "birth" | "birthday" | "birthdate" => &["birth"],
        "gender" | "sex" => &["gender", "sex"],
        "membership" | "memberships" | "group" | "groups" | "community" | "communities"
        | "affiliation" => &["memberships", "groups"],
        "interaction" | "behavior" | "behaviour" => &["interaction"],
        "label" | "labels" => &["labels"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top_key(query: &str) -> &'static str {
        rank_dimensions(query)
            .first()
            .expect("at least one ranked dimension")
            .spec
            .key
    }

    fn ranked_keys(query: &str) -> Vec<&'static str> {
        rank_dimensions(query)
            .into_iter()
            .map(|scored| scored.spec.key)
            .collect()
    }

    #[test]
    fn name_question_ranks_display_name_first() {
        assert_eq!(top_key("what is my name?"), "person.display_name");
    }

    #[test]
    fn answer_question_ranks_answer_structure() {
        assert!(ranked_keys("how should I answer?").contains(&"prefs.answer_structure"));
    }

    #[test]
    fn values_question_ranks_named_values() {
        assert_eq!(top_key("what are my values?"), "values.named");
    }

    #[test]
    fn testing_question_ranks_craft_testing() {
        assert_eq!(top_key("how do I test my code?"), "craft.testing");
    }

    #[test]
    fn avoid_question_ranks_prefs_avoid() {
        assert_eq!(top_key("what should I avoid?"), "prefs.avoid");
    }

    #[test]
    fn beliefs_question_ranks_spirituality() {
        assert!(ranked_keys("what are my beliefs?").contains(&"spirituality.beliefs"));
    }

    #[test]
    fn suggestions_for_off_registry_name_key_include_display_name() {
        let suggestions: Vec<&str> = suggest_dimensions("identity.name", 5)
            .iter()
            .map(|spec| spec.key)
            .collect();
        assert!(suggestions.contains(&"person.display_name"));
    }

    #[test]
    fn unrelated_query_returns_no_matches() {
        assert!(rank_dimensions("xyzzy qwerty").is_empty());
    }

    #[test]
    fn match_score_handles_off_registry_psychological_keys() {
        assert!(dimension_match_score("core.decision_style", "how are decisions made?") > 0);
    }

    #[test]
    fn ranking_is_deterministic() {
        assert_eq!(
            ranked_keys("what is my name?"),
            ranked_keys("what is my name?")
        );
    }
}
