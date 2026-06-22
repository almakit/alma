//! Canonical dimension registry (Alma schema v1).

use crate::layer::{layer_of, layer_spec, read_scope, Sensitivity, CANONICAL_LAYERS};
use crate::onboarding::{OnboardingPrompt, OnboardingTrack};
use serde::{Deserialize, Serialize};

/// Shape of a facet value for validation and UX hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ValueKind {
    /// Single prose or short text.
    Text,
    /// List of text lines or tags.
    TextList,
    /// Calendar date (ISO 8601).
    Date,
    /// Time of day.
    Time,
    /// Named place with optional coordinates.
    Place,
    /// Closed vocabulary value.
    Enum,
    /// Structured JSON object.
    Object,
}

/// Metadata for one canonical dimension (`layer.key`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionSpec {
    /// Full dimension key (`person.display_name`).
    pub key: &'static str,
    /// Layer namespace segment.
    pub layer: &'static str,
    /// Human-readable description.
    pub description: &'static str,
    /// Expected value shape.
    pub value_kind: ValueKind,
    /// Sensitivity class for consent UX.
    pub sensitivity: Sensitivity,
    /// Whether the default local grant exposes this dimension.
    pub default_grant: bool,
    /// Optional onboarding prompt metadata.
    pub onboarding: Option<OnboardingPrompt>,
}

/// Read scope for a dimension (derived from its layer).
#[must_use]
pub fn dimension_read_scope(dimension: &str) -> String {
    read_scope(layer_of(dimension))
}

/// All registered dimension specs.
#[must_use]
pub fn all_dimensions() -> &'static [DimensionSpec] {
    DIMENSIONS
}

/// Lookup a dimension by full key.
#[must_use]
pub fn dimension_spec(key: &str) -> Option<&'static DimensionSpec> {
    DIMENSIONS.iter().find(|spec| spec.key == key)
}

/// Whether `key` is a registered canonical dimension.
#[must_use]
pub fn is_known_dimension(key: &str) -> bool {
    dimension_spec(key).is_some()
}

/// Strictly validates a canonical write target: well-formed `layer.key` **and**
/// a registered dimension. Used on write paths so agents cannot mint arbitrary
/// off-registry keys. Lens-native `{lens_id}.*` keys flow through the lens path
/// (`add_lens`/`read_lens`) and are not validated here.
pub fn validate_known_dimension(dimension: &str) -> Result<(), String> {
    validate_dimension(dimension)?;
    if !is_known_dimension(dimension.trim()) {
        return Err(format!(
            "unknown dimension '{}' — not in the canonical registry",
            dimension.trim()
        ));
    }
    Ok(())
}

/// Validates `layer.key` format and known layer namespace.
pub fn validate_dimension(dimension: &str) -> Result<(), String> {
    let trimmed = dimension.trim();
    if trimmed.is_empty() {
        return Err("dimension is required".to_string());
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() < 2 || parts.iter().any(|part| part.is_empty()) {
        return Err("use layer.key format (e.g. person.display_name)".to_string());
    }
    let layer = parts[0];
    if !CANONICAL_LAYERS.contains(&layer) {
        return Err(format!(
            "unknown layer '{layer}' — use one of: {}",
            CANONICAL_LAYERS.join(", ")
        ));
    }
    Ok(())
}

/// Whether a dimension is included in the default local grant.
#[must_use]
pub fn default_grant_for(dimension: &str) -> bool {
    if let Some(spec) = dimension_spec(dimension) {
        return spec.default_grant;
    }
    // A bare layer name (no `.key`) resolves to the layer's default-grant flag so
    // whole-layer reads still work. An *unregistered* `layer.key`, however, does
    // not fall back to the layer default, so off-registry keys are never silently
    // auto-exposed under the default grant.
    if dimension.contains('.') {
        return false;
    }
    layer_spec(dimension).is_some_and(|layer| layer.default_grant)
}

macro_rules! dim {
    ($key:expr, $layer:expr, $desc:expr, $kind:expr, $sens:expr, $grant:expr) => {
        DimensionSpec {
            key: $key,
            layer: $layer,
            description: $desc,
            value_kind: $kind,
            sensitivity: $sens,
            default_grant: $grant,
            onboarding: None,
        }
    };
    ($key:expr, $layer:expr, $desc:expr, $kind:expr, $sens:expr, $grant:expr, $onboard:expr) => {
        DimensionSpec {
            key: $key,
            layer: $layer,
            description: $desc,
            value_kind: $kind,
            sensitivity: $sens,
            default_grant: $grant,
            onboarding: Some($onboard),
        }
    };
}

use OnboardingTrack::{Fast, Full};
use Sensitivity::{Intimate, Low, Personal, Sensitive};
use ValueKind::{Date, Enum, Place, Text, TextList, Time};

const DIMENSIONS: &[DimensionSpec] = &[
    dim!(
        "person.legal_name",
        "person",
        "legal name on official documents",
        Text,
        Sensitive,
        false
    ),
    dim!(
        "person.chosen_name",
        "person",
        "name the person prefers to be called",
        Text,
        Personal,
        false
    ),
    dim!(
        "person.display_name",
        "person",
        "short name shown in UI and agent greetings",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Fast,
            question: "What name should agents use when addressing you?",
        }
    ),
    dim!(
        "person.pronouns",
        "person",
        "pronouns for respectful address",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Fast,
            question: "What pronouns should agents use?",
        }
    ),
    dim!(
        "person.birth_date",
        "person",
        "date of birth",
        Date,
        Sensitive,
        false
    ),
    dim!(
        "person.birth_time",
        "person",
        "time of birth (for symbolic lenses)",
        Time,
        Sensitive,
        false
    ),
    dim!(
        "person.birth_place",
        "person",
        "place of birth",
        Place,
        Sensitive,
        false
    ),
    dim!(
        "person.sex_at_birth",
        "person",
        "sex assigned at birth",
        Enum,
        Intimate,
        false
    ),
    dim!(
        "person.gender_identity",
        "person",
        "gender identity",
        Text,
        Intimate,
        false
    ),
    dim!(
        "person.locale",
        "person",
        "primary locale (BCP 47)",
        Text,
        Low,
        true
    ),
    dim!(
        "person.languages",
        "person",
        "languages spoken or preferred",
        TextList,
        Personal,
        false
    ),
    dim!(
        "identity.role",
        "identity",
        "main role or craft in one sentence",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "In one sentence, what is your main role or craft?",
        }
    ),
    dim!(
        "identity.domains",
        "identity",
        "areas of expertise or interest",
        TextList,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "Which areas of expertise or interest define your work?",
        }
    ),
    dim!(
        "identity.self_description",
        "identity",
        "how the person describes themselves",
        Text,
        Personal,
        true
    ),
    dim!(
        "identity.memberships",
        "identity",
        "groups, communities, or affiliations",
        TextList,
        Personal,
        true
    ),
    dim!(
        "identity.labels",
        "identity",
        "self-applied identity labels",
        TextList,
        Personal,
        true
    ),
    dim!(
        "life.current_context",
        "life",
        "current career or project context",
        Text,
        Personal,
        true,
        OnboardingPrompt {
            track: Full,
            question: "Where are you right now in your career or projects?",
        }
    ),
    dim!(
        "life.phase",
        "life",
        "life phase or season",
        Text,
        Personal,
        true
    ),
    dim!(
        "life.location",
        "life",
        "current location or timezone context",
        Text,
        Personal,
        true
    ),
    dim!(
        "life.relationships",
        "life",
        "important relationships (non-identifying summary)",
        Text,
        Sensitive,
        true
    ),
    dim!(
        "life.family",
        "life",
        "family context the person chooses to share",
        Text,
        Sensitive,
        true
    ),
    dim!(
        "principles.work",
        "principles",
        "principles that guide work",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "Which principles guide how you work?",
        }
    ),
    dim!(
        "principles.life",
        "principles",
        "principles that guide life",
        Text,
        Personal,
        true
    ),
    dim!(
        "values.named",
        "values",
        "non-negotiable named values",
        TextList,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "Which values are non-negotiable for you? (one per line)",
        }
    ),
    dim!(
        "craft.methods",
        "craft",
        "how the person solves problems in their craft",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "How do you usually solve problems in your craft?",
        }
    ),
    dim!(
        "craft.standards",
        "craft",
        "quality or coding standards adopted or avoided",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "Which quality or coding standards do you adopt or avoid?",
        }
    ),
    dim!(
        "craft.testing",
        "craft",
        "testing approach (unit tests, coverage, TDD)",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Fast,
            question: "How do you approach testing (unit tests, coverage, TDD)?",
        }
    ),
    dim!(
        "craft.automation",
        "craft",
        "preferred automation stack and architecture",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "How do you prefer to build automations (languages, architecture)?",
        }
    ),
    dim!(
        "craft.code_style",
        "craft",
        "code style preferences",
        Text,
        Low,
        true
    ),
    dim!(
        "craft.decision_making",
        "craft",
        "how technical or work decisions are made",
        Text,
        Low,
        true
    ),
    dim!(
        "craft.technical_context",
        "craft",
        "technical domains and stacks",
        TextList,
        Low,
        true
    ),
    dim!(
        "craft.communication",
        "craft",
        "professional communication style",
        Text,
        Low,
        true
    ),
    dim!(
        "prefs.form_of_address",
        "prefs",
        "how agents should address the person",
        Text,
        Low,
        true
    ),
    dim!(
        "prefs.answer_structure",
        "prefs",
        "preferred answer structure",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Fast,
            question: "How do you like answers structured (overview first, steps, examples)?",
        }
    ),
    dim!(
        "prefs.avoid",
        "prefs",
        "what agents should avoid",
        TextList,
        Low,
        true,
        OnboardingPrompt {
            track: Fast,
            question: "What should agents avoid when working with you? (one per line)",
        }
    ),
    dim!(
        "prefs.tone",
        "prefs",
        "preferred tone in responses",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Fast,
            question: "What tone do you prefer in responses?",
        }
    ),
    dim!(
        "prefs.interaction",
        "prefs",
        "how the person expects agents to behave over time",
        Text,
        Low,
        true,
        OnboardingPrompt {
            track: Full,
            question: "How do you expect the AI to treat you over time?",
        }
    ),
    dim!(
        "prefs.format",
        "prefs",
        "formatting preferences for answers",
        Text,
        Low,
        true
    ),
    dim!(
        "spirituality.beliefs",
        "spirituality",
        "spiritual or philosophical beliefs",
        Text,
        Sensitive,
        false
    ),
    dim!(
        "spirituality.practices",
        "spirituality",
        "spiritual or contemplative practices",
        TextList,
        Sensitive,
        false
    ),
    dim!(
        "spirituality.traditions",
        "spirituality",
        "traditions or lineages the person identifies with",
        TextList,
        Sensitive,
        false
    ),
    dim!(
        "spirituality.boundaries",
        "spirituality",
        "topics or framings to avoid in spiritual context",
        TextList,
        Sensitive,
        false
    ),
    dim!(
        "spirituality.language",
        "spirituality",
        "language for spiritual topics",
        Text,
        Sensitive,
        false
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::all_layers;

    #[test]
    fn every_dimension_has_valid_layer_and_scope() {
        for spec in all_dimensions() {
            assert_eq!(layer_of(spec.key), spec.layer);
            assert!(layer_spec(spec.layer).is_some());
            assert!(dimension_read_scope(spec.key).starts_with("alma."));
        }
    }

    #[test]
    fn validate_dimension_accepts_core_namespaces() {
        assert!(validate_dimension("person.display_name").is_ok());
        assert!(validate_dimension("spirituality.beliefs").is_ok());
    }

    #[test]
    fn validate_dimension_rejects_lens_native_namespaces() {
        assert!(validate_dimension("big_five.openness").is_err());
        assert!(validate_dimension("disc.dominance").is_err());
        assert!(validate_dimension("test_lens.native_key").is_err());
    }

    #[test]
    fn validate_known_dimension_rejects_off_registry_keys() {
        assert!(validate_known_dimension("craft.testing").is_ok());
        assert!(
            validate_known_dimension("craft.nonexistent").is_err(),
            "a well-formed but unregistered key must be rejected on write paths"
        );
        assert!(validate_known_dimension("prefs.style").is_err());
    }

    #[test]
    fn unregistered_key_is_not_auto_granted_but_bare_layer_is() {
        assert!(
            !default_grant_for("craft.nonexistent"),
            "an unregistered layer.key must not fall back to the layer default"
        );
        assert!(
            default_grant_for("craft"),
            "a bare default-grant layer name must still resolve for whole-layer reads"
        );
    }

    #[test]
    fn sensitive_dimensions_not_in_default_grant() {
        assert!(!default_grant_for("person.birth_date"));
        assert!(!default_grant_for("spirituality.beliefs"));
        assert!(default_grant_for("person.display_name"));
        assert!(default_grant_for("prefs.tone"));
    }

    #[test]
    fn core_layers_exclude_plugin_namespaces() {
        for layer in ["big_five", "disc", "test_lens"] {
            assert!(!all_layers().iter().any(|spec| spec.id == layer));
        }
    }
}
