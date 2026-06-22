//! Layer definitions, read scopes, and default-grant policy.

/// Prefix for Alma protocol read scopes.
pub const SCOPE_PREFIX: &str = "alma.";
/// Suffix for read scopes.
pub const READ_SUFFIX: &str = ".read";
/// Scope for agent observations.
pub const OBSERVE_SCOPE: &str = "alma.observe";
/// Scope for evidence-backed behaviors.
pub const BEHAVIOR_SCOPE: &str = "alma.behavior";
/// Scope for explicit person-approved facet records.
pub const REPORT_SCOPE: &str = "alma.report";
/// Scope for staging non-mutating save proposals an agent surfaces for approval.
pub const PROPOSE_SCOPE: &str = "alma.propose";

/// Phase A operational layers included in the default local grant.
pub const DEFAULT_GRANT_LAYERS: &[&str] = &[
    "person",
    "identity",
    "life",
    "principles",
    "values",
    "craft",
    "prefs",
];

/// All Alma core layer namespaces (Phase A + B). Lens/plugin namespaces are separate.
pub const CANONICAL_LAYERS: &[&str] = &[
    "person",
    "identity",
    "life",
    "principles",
    "values",
    "craft",
    "prefs",
    "spirituality",
    "core",
    "dynamics",
    "state",
    "style",
    "narrative",
];

/// Sensitivity class for consent and UX.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitivity {
    /// Low-risk, safe for broad agent use.
    Low,
    /// Personal but commonly shared with agents.
    Personal,
    /// Sensitive; should be opt-in or explicit consent.
    Sensitive,
    /// Intimate or high-risk (health, sexuality, trauma-adjacent).
    Intimate,
    /// Derived/symbolic (installed Lens priors).
    Derived,
}

impl Sensitivity {
    /// Stable lowercase label for serialization over the wire.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Sensitivity::Low => "low",
            Sensitivity::Personal => "personal",
            Sensitivity::Sensitive => "sensitive",
            Sensitivity::Intimate => "intimate",
            Sensitivity::Derived => "derived",
        }
    }
}

/// Metadata for a layer namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerSpec {
    /// Layer id (`person`, `craft`, and so on).
    pub id: &'static str,
    /// Human description.
    pub description: &'static str,
    /// Whether the default local grant includes `alma.{layer}.read`.
    pub default_grant: bool,
}

const LAYERS: &[LayerSpec] = &[
    LayerSpec {
        id: "person",
        description: "basic biographical data and form of address",
        default_grant: true,
    },
    LayerSpec {
        id: "identity",
        description: "self-image, roles, and declared identity",
        default_grant: true,
    },
    LayerSpec {
        id: "life",
        description: "life context, relationships, and current situation",
        default_grant: true,
    },
    LayerSpec {
        id: "principles",
        description: "life and work principles",
        default_grant: true,
    },
    LayerSpec {
        id: "values",
        description: "named values",
        default_grant: true,
    },
    LayerSpec {
        id: "craft",
        description: "professional craft and work patterns",
        default_grant: true,
    },
    LayerSpec {
        id: "prefs",
        description: "interaction preferences for agents",
        default_grant: true,
    },
    LayerSpec {
        id: "spirituality",
        description: "beliefs, practices, and spiritual boundaries",
        default_grant: false,
    },
    LayerSpec {
        id: "core",
        description: "stable psychological traits",
        default_grant: false,
    },
    LayerSpec {
        id: "dynamics",
        description: "relationship and motivation patterns",
        default_grant: false,
    },
    LayerSpec {
        id: "state",
        description: "current goals, mood, and pressures",
        default_grant: false,
    },
    LayerSpec {
        id: "style",
        description: "communication style and boundaries",
        default_grant: false,
    },
    LayerSpec {
        id: "narrative",
        description: "self-story and chosen memories",
        default_grant: false,
    },
];

/// Returns the layer segment of a dimension (`identity` for `identity.role`).
#[must_use]
pub fn layer_of(dimension: &str) -> &str {
    dimension.split('.').next().unwrap_or(dimension)
}

/// Builds `alma.{layer}.read`.
#[must_use]
pub fn read_scope(layer: &str) -> String {
    format!("{SCOPE_PREFIX}{layer}{READ_SUFFIX}")
}

/// All layer specs.
#[must_use]
pub fn all_layers() -> &'static [LayerSpec] {
    LAYERS
}

/// Lookup a layer by id.
#[must_use]
pub fn layer_spec(layer: &str) -> Option<&'static LayerSpec> {
    LAYERS.iter().find(|spec| spec.id == layer)
}

/// Layers included in the default local read grant.
#[must_use]
pub fn default_grant_layers() -> &'static [&'static str] {
    DEFAULT_GRANT_LAYERS
}

/// Default scopes for the least-privilege agent grant: read on default layers
/// plus weak observations (`alma.observe`) and the non-mutating save-proposal
/// primitive (`alma.propose`).
///
/// Strong write powers are intentionally excluded: `alma.behavior` and
/// `alma.report` are not granted by default, so an agent cannot record an
/// evidence-backed behavior or persist a durable facet without an explicit grant
/// or a human-approved proposal token.
#[must_use]
pub fn default_scopes() -> Vec<String> {
    let mut scopes: Vec<String> = DEFAULT_GRANT_LAYERS
        .iter()
        .map(|layer| read_scope(layer))
        .collect();
    scopes.push(OBSERVE_SCOPE.to_string());
    scopes.push(PROPOSE_SCOPE.to_string());
    scopes
}

/// Whether `layer` is part of the Alma core schema (not a plugin namespace).
#[must_use]
pub fn is_canonical_layer(layer: &str) -> bool {
    CANONICAL_LAYERS.contains(&layer)
}

/// Whether `scope` is a syntactically and semantically valid Alma scope.
///
/// Accepts the four action scopes (`alma.observe`, `alma.behavior`,
/// `alma.report`, `alma.propose`) and read scopes of the form
/// `alma.{segment}.read` where `{segment}` is a single non-empty token (a
/// canonical layer or a Lens namespace). Used to reject malformed or injected
/// scope strings before a grant is issued.
#[must_use]
pub fn is_known_scope(scope: &str) -> bool {
    if matches!(
        scope,
        OBSERVE_SCOPE | BEHAVIOR_SCOPE | REPORT_SCOPE | PROPOSE_SCOPE
    ) {
        return true;
    }
    let Some(rest) = scope.strip_prefix(SCOPE_PREFIX) else {
        return false;
    };
    let Some(segment) = rest.strip_suffix(READ_SUFFIX) else {
        return false;
    };
    !segment.is_empty()
        && !segment.contains('.')
        && segment
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_of_splits_dimension() {
        assert_eq!(layer_of("person.display_name"), "person");
        assert_eq!(layer_of("craft.testing"), "craft");
    }

    #[test]
    fn default_scopes_are_least_privilege() {
        let scopes = default_scopes();
        assert!(scopes.contains(&"alma.person.read".to_string()));
        assert!(scopes.contains(&OBSERVE_SCOPE.to_string()));
        assert!(scopes.contains(&PROPOSE_SCOPE.to_string()));
        assert!(
            !scopes.contains(&BEHAVIOR_SCOPE.to_string()),
            "behavior must not be granted by default"
        );
        assert!(
            !scopes.contains(&REPORT_SCOPE.to_string()),
            "report must not be granted by default"
        );
        assert!(!scopes.contains(&"alma.spirituality.read".to_string()));
    }

    #[test]
    fn is_known_scope_accepts_actions_and_read_scopes() {
        assert!(is_known_scope(OBSERVE_SCOPE));
        assert!(is_known_scope(PROPOSE_SCOPE));
        assert!(is_known_scope("alma.person.read"));
        assert!(is_known_scope("alma.big_five.read"));
    }

    #[test]
    fn is_known_scope_rejects_malformed_scopes() {
        assert!(!is_known_scope("alma.person"));
        assert!(!is_known_scope("person.read"));
        assert!(!is_known_scope("alma..read"));
        assert!(!is_known_scope("alma.a.b.read"));
        assert!(!is_known_scope("alma.person.write"));
        assert!(!is_known_scope("drop table"));
        assert!(!is_known_scope(""));
    }
}
