//! Parser for a person-authored profile document, mapping it to cold-start
//! candidates.
//!
//! The format is source-agnostic and person-centric (it is *our* schema, not a
//! third-party tool's): a level-2 heading names the dimension and its body is
//! the value. Bullet bodies become arrays, prose bodies become a single string.

use anyhow::{bail, Result};
use serde_json::Value;

use crate::cold_start::CandidateFacet;

const PROFILE_SOURCE: &str = "profile";

/// Parses a Markdown profile into candidate claims.
///
/// Grammar (deterministic):
/// - `## dimension.key` opens a candidate; the heading text is the dimension.
/// - A body whose every line is `- item` becomes a JSON array value.
/// - Any other non-empty body becomes a single string value (lines joined).
/// - A level-1 title, deeper headings, `<!-- comments -->` and blank lines are
///   ignored. Ignoring comments lets the onboarding template carry guidance
///   that is dropped on import, so an unfilled section simply has no value.
pub fn parse_profile(markdown: &str) -> Result<Vec<CandidateFacet>> {
    let mut candidates = Vec::new();
    let mut current: Option<Section> = None;

    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            if let Some(dimension) = heading_dimension(trimmed) {
                flush(current.take(), &mut candidates)?;
                current = Some(Section::new(dimension));
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with("<!--") {
            continue;
        }
        if let Some(section) = current.as_mut() {
            section.body.push(trimmed.to_string());
        }
    }
    flush(current.take(), &mut candidates)?;

    if candidates.is_empty() {
        bail!("profile has no '## dimension' sections");
    }
    Ok(candidates)
}

struct Section {
    dimension: String,
    body: Vec<String>,
}

impl Section {
    fn new(dimension: String) -> Self {
        Self {
            dimension,
            body: Vec::new(),
        }
    }
}

fn flush(section: Option<Section>, out: &mut Vec<CandidateFacet>) -> Result<()> {
    let Some(section) = section else {
        return Ok(());
    };
    if section.body.is_empty() {
        bail!("dimension '{}' has no value", section.dimension);
    }
    out.push(CandidateFacet {
        dimension: section.dimension,
        value: body_to_value(&section.body),
        source: Some(PROFILE_SOURCE.to_string()),
    });
    Ok(())
}

fn heading_dimension(line: &str) -> Option<String> {
    let rest = line.strip_prefix("## ")?;
    if rest.starts_with('#') {
        return None;
    }
    let dimension = rest.trim();
    (!dimension.is_empty()).then(|| dimension.to_string())
}

fn body_to_value(body: &[String]) -> Value {
    let bullets: Option<Vec<Value>> = body
        .iter()
        .map(|line| {
            line.strip_prefix("- ")
                .map(|item| Value::String(item.trim().to_string()))
        })
        .collect();
    match bullets {
        Some(items) => Value::Array(items),
        None => Value::String(body.join(" ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE: &str = r"# About me

## identity.role
technology professional who solves problems

## values.named
- autonomy
- integrity

## prefs.tone
direct and without frills
";

    #[test]
    fn parses_headings_into_candidates() {
        let candidates = parse_profile(SAMPLE).unwrap();
        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0].dimension, "identity.role");
    }

    #[test]
    fn bullet_body_becomes_array() {
        let candidates = parse_profile(SAMPLE).unwrap();
        let values = &candidates[1];
        assert_eq!(values.dimension, "values.named");
        assert_eq!(values.value, json!(["autonomy", "integrity"]));
    }

    #[test]
    fn prose_body_becomes_string() {
        let candidates = parse_profile(SAMPLE).unwrap();
        assert_eq!(candidates[2].value, json!("direct and without frills"));
    }

    #[test]
    fn multiline_prose_is_joined() {
        let candidates = parse_profile("## a\none line\nanother line").unwrap();
        assert_eq!(candidates[0].value, json!("one line another line"));
    }

    #[test]
    fn source_is_normalized_to_prior_profile() {
        let candidates = parse_profile("## a\nb").unwrap();
        let event = candidates[0].to_event("s");
        assert_eq!(event.source.as_deref(), Some("prior:profile"));
    }

    #[test]
    fn deeper_headings_are_ignored() {
        let candidates = parse_profile("## a\nb\n### not a dimension\nc").unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].value, json!("b c"));
    }

    #[test]
    fn rejects_document_without_sections() {
        assert!(parse_profile("# just a title\nsome text").is_err());
    }

    #[test]
    fn rejects_section_without_value() {
        assert!(parse_profile("## identity.role\n\n## prefs.tone\ndirect").is_err());
    }

    #[test]
    fn html_comments_are_ignored_as_guidance() {
        let candidates =
            parse_profile("## prefs.tone\n<!-- What tone do you prefer? -->\ndirect").unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].value, json!("direct"));
    }

    #[test]
    fn an_unfilled_template_section_has_no_value() {
        assert!(parse_profile("## prefs.tone\n<!-- fill in here -->").is_err());
    }
}
