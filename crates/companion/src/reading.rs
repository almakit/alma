//! Renders a human-readable Reading block from projected facets, for pasting
//! into an agent (Cursor, Claude, etc.).
//!
//! This is the local, file-first counterpart to the MCP `alma_get_reading` Reading. It
//! keeps the same anti-leak posture: hypotheses and lens-namespaced dimensions are
//! dropped, and raw confidence numbers are never printed (a contested facet is
//! flagged qualitatively instead).

use alma_core::model::{Facet, Status};
use alma_spec::{is_canonical_layer, layer_of};
use serde_json::Value;

/// Display order for canonical layers; canonical layers absent here are grouped
/// under "Other". Lens-namespaced dimensions are filtered out before grouping.
const LAYER_ORDER: [(&str, &str); 8] = [
    ("person", "Person"),
    ("identity", "Identity"),
    ("life", "Life"),
    ("principles", "Principles"),
    ("values", "Values"),
    ("craft", "Craft"),
    ("prefs", "Preferences"),
    ("spirituality", "Spirituality"),
];

/// Builds the Reading block. `facets` is the full projection; this function
/// applies the leak guards and grouping. An empty model yields a short notice
/// rather than an empty document.
#[must_use]
pub fn render(facets: &[Facet]) -> String {
    let shareable: Vec<&Facet> = facets.iter().filter(|f| is_shareable(f)).collect();
    if shareable.is_empty() {
        return "# Reading\n\n_No shareable facets yet. Add a few to your self model first._\n"
            .to_string();
    }

    let mut out = String::from("# Reading\n\n");
    out.push_str("> A snapshot of who I am, for you to use this session. Treat it as context, not as a script. Do not store it.\n");

    for (layer, title) in LAYER_ORDER {
        push_section(&mut out, title, &shareable, |f| {
            layer_of(&f.dimension) == layer
        });
    }
    push_section(&mut out, "Other", &shareable, |f| {
        !LAYER_ORDER
            .iter()
            .any(|(layer, _)| layer_of(&f.dimension) == *layer)
    });

    out
}

fn push_section(out: &mut String, title: &str, facets: &[&Facet], keep: impl Fn(&Facet) -> bool) {
    let matching: Vec<&&Facet> = facets.iter().filter(|f| keep(f)).collect();
    if matching.is_empty() {
        return;
    }
    out.push_str(&format!("\n## {title}\n"));
    for facet in matching {
        for line in facet_lines(facet) {
            out.push_str(&format!("- {line}\n"));
        }
    }
}

/// One or more bullet strings for a facet: arrays expand to one bullet each,
/// scalars to a single bullet. Contested facets carry a qualitative flag.
fn facet_lines(facet: &Facet) -> Vec<String> {
    let label = leaf(&facet.dimension);
    let contested = matches!(facet.status, Status::Contested) || facet.alternative.is_some();
    match &facet.value {
        Value::Array(items) => {
            let values: Vec<String> = items.iter().filter_map(scalar_text).collect();
            if values.is_empty() {
                return Vec::new();
            }
            vec![flag(format!("{label}: {}", values.join(", ")), contested)]
        }
        other => scalar_text(other)
            .map(|text| vec![flag(format!("{label}: {text}"), contested)])
            .unwrap_or_default(),
    }
}

fn flag(line: String, contested: bool) -> String {
    if contested {
        format!("{line} (still settling)")
    } else {
        line
    }
}

/// Confirmed, canonical, non-lens facets only. Hypotheses are excluded (not yet
/// confirmed) and lens-namespaced dimensions never leak into a Reading.
fn is_shareable(facet: &Facet) -> bool {
    if facet.status == Status::Hypothesis {
        return false;
    }
    !is_lens_dimension(&facet.dimension)
}

/// A lens-namespaced dimension is any whose first segment is not an Alma core
/// layer. This covers both native lens facets (`big_five.openness`) and mapped
/// priors (`big_five.identity.role`), so neither leaks into a Reading.
fn is_lens_dimension(dimension: &str) -> bool {
    !is_canonical_layer(layer_of(dimension))
}

fn leaf(dimension: &str) -> String {
    dimension
        .rsplit('.')
        .next()
        .unwrap_or(dimension)
        .replace('_', " ")
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alma_core::model::{Alternative, ValueType};
    use serde_json::json;

    fn facet(dimension: &str, value: Value, status: Status) -> Facet {
        Facet {
            dimension: dimension.to_string(),
            subject_id: "s".to_string(),
            value,
            value_type: ValueType::Narrative,
            confidence: 0.8,
            status,
            evidence_mass: 0.8,
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            alternative: None,
        }
    }

    #[test]
    fn empty_model_renders_a_notice() {
        let block = render(&[]);
        assert!(block.contains("No shareable facets yet"));
    }

    #[test]
    fn groups_facets_by_layer_and_omits_confidence_numbers() {
        let block = render(&[
            facet("identity.role", json!("builder"), Status::Active),
            facet("prefs.tone", json!("direct"), Status::Active),
        ]);
        assert!(block.contains("## Identity"));
        assert!(block.contains("role: builder"));
        assert!(block.contains("## Preferences"));
        assert!(block.contains("tone: direct"));
        assert!(!block.contains("0.8"));
    }

    #[test]
    fn hypotheses_are_excluded() {
        let block = render(&[facet("state.goal", json!("ship"), Status::Hypothesis)]);
        assert!(block.contains("No shareable facets yet"));
    }

    #[test]
    fn lens_dimensions_never_leak() {
        let block = render(&[facet(
            "big_five.identity.role",
            json!("builder"),
            Status::Active,
        )]);
        assert!(block.contains("No shareable facets yet"));
    }

    #[test]
    fn native_lens_facets_never_leak() {
        let block = render(&[facet("big_five.openness", json!("high"), Status::Active)]);
        assert!(block.contains("No shareable facets yet"));
    }

    #[test]
    fn canonical_layers_beyond_the_legacy_five_are_shareable() {
        let block = render(&[
            facet("person.display_name", json!("Alex"), Status::Active),
            facet(
                "life.current_context",
                json!("shipping a side project"),
                Status::Active,
            ),
            facet(
                "spirituality.practices",
                json!("daily reflection"),
                Status::Active,
            ),
        ]);
        assert!(block.contains("## Person"));
        assert!(block.contains("display name: Alex"));
        assert!(block.contains("## Life"));
        assert!(block.contains("## Spirituality"));
        assert!(!block.contains("No shareable facets yet"));
    }

    #[test]
    fn phase_b_canonical_layer_falls_into_other() {
        let block = render(&[facet(
            "core.decision_style",
            json!("deliberate"),
            Status::Active,
        )]);
        assert!(block.contains("## Other"));
        assert!(block.contains("decision style: deliberate"));
    }

    #[test]
    fn arrays_expand_into_a_single_joined_bullet() {
        let block = render(&[facet(
            "values.named",
            json!(["honesty", "craft"]),
            Status::Active,
        )]);
        assert!(block.contains("named: honesty, craft"));
    }

    #[test]
    fn contested_facets_are_flagged_qualitatively() {
        let mut f = facet("identity.role", json!("builder"), Status::Contested);
        f.alternative = Some(Alternative {
            value: json!("leader"),
            confidence: 0.6,
        });
        let block = render(&[f]);
        assert!(block.contains("still settling"));
        assert!(!block.contains("0.6"));
    }
}
