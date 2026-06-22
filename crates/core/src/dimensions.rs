//! Canonical dimension validation and preference-save suggestion helpers.
//!
//! Shared by the MCP server and Companion so both surfaces enforce the same
//! `layer.key` rules and produce consistent save proposals.

use alma_spec::layer_of;
use alma_spec::validate_dimension as spec_validate_dimension;

use crate::craft::{
    AUTOMATION_TERMS, CODE_STYLE_TERMS, COMMUNICATION_TERMS, DECISION_TERMS, METHODS_TERMS,
    STANDARDS_TERMS, TESTING_TERMS,
};

/// Stable preference language that signals a durable personal/work pattern.
///
/// Markers are multi-word intent phrases on purpose: a single ordinary sentence
/// should not accidentally trip the two-marker `High` threshold.
const PREFERENCE_MARKERS: &[&str] = &[
    "i prefer",
    "i like",
    "i love",
    "i hate",
    "i dislike",
    "i can't stand",
    "i avoid",
    "i always",
    "i never",
    "i tend to",
    "i usually",
    "i typically",
    "i'd rather",
    "i would rather",
    "for me",
    "my style",
    "my preference",
    "remember that",
    "remember this",
    "save this",
    "please always",
    "please don't",
    "don't ever",
    "make sure to",
    "going forward",
    "from now on",
    "my rule",
    "i value",
    "i care about",
    "i expect",
    "i want you to",
];

/// Tone/voice language that maps free text to `prefs.tone`.
const TONE_TERMS: &[&str] = &[
    "tone",
    "warm tone",
    "friendly tone",
    "casual tone",
    "formal tone",
    "professional tone",
    "blunt",
    "polite",
    "encouraging",
    "conversational",
    "no fluff",
    "dry humor",
    "snarky",
];

/// Answer-shape language that maps free text to `prefs.answer_structure`.
const ANSWER_STRUCTURE_TERMS: &[&str] = &[
    "summary first",
    "overview first",
    "tldr",
    "tl;dr",
    "step by step",
    "step-by-step",
    "numbered steps",
    "lead with the answer",
    "bottom line up front",
    "bluf",
    "short summary then",
    "structure your answer",
    "examples first",
];

/// Rendering/format language that maps free text to `prefs.format`.
const FORMAT_TERMS: &[&str] = &[
    "markdown",
    "code block",
    "code blocks",
    "as a table",
    "tables",
    "table format",
    "headings",
    "bullet",
    "bullets",
    "bullet list",
    "plain text",
    "no markdown",
    "syntax highlighting",
    "diagram",
];

/// Aversion language that maps free text to `prefs.avoid`.
const AVOID_TERMS: &[&str] = &[
    "avoid",
    "no jargon",
    "no fluff",
    "stop doing",
    "pet peeve",
    "pet peeves",
    "i hate when",
    "drives me crazy",
    "jargon",
    "filler",
    "boilerplate apology",
];

/// Working-relationship language that maps free text to `prefs.interaction`.
const INTERACTION_TERMS: &[&str] = &[
    "check in with me",
    "check with me",
    "ask before",
    "confirm before",
    "keep me posted",
    "across sessions",
    "remember context",
    "be proactive",
    "hand-holding",
    "just do it",
    "don't ask",
];

/// Named-value language that maps free text to `values.named`.
const VALUES_TERMS: &[&str] = &[
    "values",
    "honesty",
    "integrity",
    "curiosity",
    "kindness",
    "transparency",
    "autonomy",
    "craftsmanship",
    "excellence",
    "empathy",
    "fairness",
    "freedom",
    "non-negotiable",
    "core value",
];

/// Guiding-principle language that maps free text to `principles.work`.
const PRINCIPLES_TERMS: &[&str] = &[
    "principle",
    "principles",
    "i believe",
    "my philosophy",
    "rule i live by",
    "ship small",
    "bias to action",
    "first principles",
    "guiding principle",
    "work ethic",
];

/// Role/occupation language that maps free text to `identity.role`.
const ROLE_TERMS: &[&str] = &[
    "my role",
    "i work as",
    "my job is",
    "my title",
    "profession",
    "software engineer",
    "developer",
    "designer",
    "founder",
    "product manager",
    "my craft is",
];

/// Current-context language that maps free text to `life.current_context`.
const LIFE_CONTEXT_TERMS: &[&str] = &[
    "currently working on",
    "these days",
    "right now i'm",
    "at the moment",
    "my current project",
    "this quarter",
    "building a",
    "side project",
    "new job",
    "between jobs",
];

/// Ordered dimension -> term-list lookup driving free-text inference.
///
/// Order encodes precedence: the most specific or strongest signal comes first
/// and the first list with any matching term wins. `craft.testing` precedes
/// `craft.code_style` so "unit tests" classifies as testing, and `craft.methods`
/// sits last as an explicit echo of the fallback.
const DETECTION_TERMS: &[(&str, &[&str])] = &[
    ("craft.testing", TESTING_TERMS),
    ("craft.automation", AUTOMATION_TERMS),
    ("craft.standards", STANDARDS_TERMS),
    ("craft.code_style", CODE_STYLE_TERMS),
    ("craft.decision_making", DECISION_TERMS),
    ("craft.communication", COMMUNICATION_TERMS),
    ("prefs.tone", TONE_TERMS),
    ("prefs.answer_structure", ANSWER_STRUCTURE_TERMS),
    ("prefs.format", FORMAT_TERMS),
    ("prefs.avoid", AVOID_TERMS),
    ("prefs.interaction", INTERACTION_TERMS),
    ("values.named", VALUES_TERMS),
    ("principles.work", PRINCIPLES_TERMS),
    ("identity.role", ROLE_TERMS),
    ("life.current_context", LIFE_CONTEXT_TERMS),
    ("craft.methods", METHODS_TERMS),
];

/// How strongly a candidate looks like a portable preference worth asking about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionPriority {
    /// Weak signal; prefer `observe` or wait for more evidence.
    Low,
    /// Worth asking the person whether to save.
    Medium,
    /// Strong stable-preference language; ask before continuing.
    High,
}

/// A non-committing proposal to save a facet after human confirmation.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveProposal {
    /// Canonical dimension, e.g. `craft.testing`.
    pub dimension: String,
    /// Proposed facet value (prose or structured).
    pub value: String,
    /// Qualitative strength of the detection.
    pub priority: SuggestionPriority,
    /// Why the agent surfaced this candidate.
    pub reason: String,
    /// Question the agent should ask the person before calling `alma_record_facet`.
    pub confirmation_question: String,
}

/// Validates a canonical `layer.key` dimension for self-report input.
pub fn validate_dimension(dimension: &str) -> Result<(), String> {
    spec_validate_dimension(dimension)
}

/// Strictly validates a canonical write target (well-formed and registered).
pub fn validate_known_dimension(dimension: &str) -> Result<(), String> {
    alma_spec::validate_known_dimension(dimension)
}

/// Builds a save proposal from agent-detected candidate text. Does not write to the store.
pub fn propose_save(
    candidate_text: &str,
    dimension: Option<&str>,
    value: Option<&str>,
    reason: &str,
) -> Result<SaveProposal, String> {
    let text = candidate_text.trim();
    if text.is_empty() {
        return Err("candidate_text is required".to_string());
    }
    if reason.trim().is_empty() {
        return Err("reason is required".to_string());
    }

    let resolved_dimension = match dimension {
        Some(dim) => {
            validate_known_dimension(dim)?;
            dim.trim().to_string()
        }
        None => infer_dimension(text).ok_or_else(|| {
            "could not infer a canonical dimension from candidate_text; \
             pass an explicit `dimension` (e.g. craft.methods)"
                .to_string()
        })?,
    };

    let resolved_value = value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| text.to_string());

    let priority = score_priority(text);
    let confirmation_question = format!(
        "I noticed a {} preference worth remembering in your Alma: \"{}\". Save it to {}?",
        layer_label(&resolved_dimension),
        truncate(&resolved_value, 120),
        resolved_dimension
    );

    Ok(SaveProposal {
        dimension: resolved_dimension,
        value: resolved_value,
        priority,
        reason: reason.trim().to_string(),
        confirmation_question,
    })
}

/// Human-readable layer label for confirmation questions.
fn layer_label(dimension: &str) -> &'static str {
    match layer_of(dimension) {
        "craft" => "work/craft",
        "prefs" => "interaction",
        "principles" => "principle",
        "values" => "value",
        "identity" => "identity",
        "person" => "personal",
        "life" => "life",
        _ => "personal",
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let end: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{end}…")
}

fn score_priority(text: &str) -> SuggestionPriority {
    let lower = text.to_lowercase();
    let marker_hits = PREFERENCE_MARKERS
        .iter()
        .filter(|marker| lower.contains(*marker))
        .count();
    if marker_hits >= 2 {
        return SuggestionPriority::High;
    }
    if marker_hits == 1 {
        return SuggestionPriority::Medium;
    }
    if DETECTION_TERMS
        .iter()
        .any(|(_, terms)| contains_any(&lower, terms))
    {
        return SuggestionPriority::Medium;
    }
    SuggestionPriority::Low
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

/// Maps free candidate text to a canonical dimension by term match. Returns
/// `None` when nothing matches, so callers ask for an explicit dimension rather
/// than silently mis-routing arbitrary text into `craft.methods`.
fn infer_dimension(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    for &(dimension, terms) in DETECTION_TERMS {
        if contains_any(&lower, terms) {
            return Some(dimension.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_dimension_accepts_canonical_keys() {
        assert!(validate_dimension("craft.testing").is_ok());
        assert!(validate_dimension("prefs.tone").is_ok());
        assert!(validate_dimension("person.display_name").is_ok());
        assert!(validate_dimension("spirituality.beliefs").is_ok());
    }

    #[test]
    fn validate_dimension_rejects_bad_shapes() {
        assert!(validate_dimension("prefs").is_err());
        assert!(validate_dimension("unknown.role").is_err());
    }

    #[test]
    fn canonical_layers_reexported_from_spec() {
        use alma_spec::CANONICAL_LAYERS;
        assert!(CANONICAL_LAYERS.contains(&"person"));
        assert!(CANONICAL_LAYERS.contains(&"spirituality"));
    }

    #[test]
    fn strong_marker_language_scores_high() {
        let proposal = propose_save(
            "I prefer trunk-based development and I always squash commits",
            Some("craft.standards"),
            Some("trunk-based development, squash commits"),
            "stated as a standing rule",
        )
        .unwrap();
        assert_eq!(proposal.priority, SuggestionPriority::High);
    }

    #[test]
    fn confirmation_question_uses_alma_save_language() {
        let proposal =
            propose_save("I prefer a warm, casual tone", None, None, "stated in chat").unwrap();
        assert!(proposal
            .confirmation_question
            .contains("remembering in your Alma"));
        assert!(proposal.confirmation_question.contains("Save it"));
    }

    #[test]
    fn propose_save_infers_testing_dimension() {
        let proposal = propose_save(
            "I prefer short functions with unit tests for every change",
            None,
            None,
            "stable coding preference stated in session",
        )
        .unwrap();
        assert_eq!(proposal.dimension, "craft.testing");
        assert_eq!(proposal.priority, SuggestionPriority::Medium);
        assert!(proposal.confirmation_question.contains("craft.testing"));
    }

    #[test]
    fn propose_save_honors_explicit_dimension() {
        let proposal = propose_save(
            "automations in Rust with single responsibility",
            Some("craft.automation"),
            Some("Rust services with single responsibility"),
            "user described automation stack",
        )
        .unwrap();
        assert_eq!(proposal.dimension, "craft.automation");
        assert_eq!(proposal.value, "Rust services with single responsibility");
    }

    #[test]
    fn propose_save_requires_candidate_text() {
        assert!(propose_save("", None, None, "reason").is_err());
    }

    fn inferred(text: &str) -> String {
        propose_save(text, None, None, "stable pattern stated in session")
            .unwrap()
            .dimension
    }

    #[test]
    fn infers_tone_from_voice_language() {
        assert_eq!(inferred("I like a warm, casual tone"), "prefs.tone");
    }

    #[test]
    fn infers_values_from_named_value_language() {
        assert_eq!(
            inferred("honesty and integrity are non-negotiable for me"),
            "values.named"
        );
    }

    #[test]
    fn infers_avoid_from_aversion_language() {
        assert_eq!(inferred("please don't use jargon"), "prefs.avoid");
    }

    #[test]
    fn infers_answer_structure_from_shape_language() {
        assert_eq!(
            inferred("give me a short summary then the details"),
            "prefs.answer_structure"
        );
    }

    #[test]
    fn infers_role_from_occupation_language() {
        assert_eq!(inferred("my role is software engineer"), "identity.role");
    }

    #[test]
    fn unrelated_text_requires_an_explicit_dimension() {
        let result = propose_save(
            "the sky is blue and the birds are singing",
            None,
            None,
            "stable pattern stated in session",
        );
        assert!(
            result.is_err(),
            "unmatched text must not be silently routed into craft.methods"
        );
    }

    #[test]
    fn propose_save_rejects_an_unregistered_dimension() {
        let result = propose_save(
            "some note",
            Some("craft.nonexistent"),
            Some("value"),
            "reason",
        );
        assert!(result.is_err(), "off-registry dimensions must be rejected");
    }

    #[test]
    fn detection_vocabulary_is_ascii_only() {
        for &(dimension, terms) in DETECTION_TERMS {
            assert!(dimension.is_ascii(), "non-ASCII dimension: {dimension:?}");
            for term in terms {
                assert!(term.is_ascii(), "non-ASCII detection term: {term:?}");
            }
        }
        for marker in PREFERENCE_MARKERS {
            assert!(marker.is_ascii(), "non-ASCII marker: {marker:?}");
        }
    }
}
