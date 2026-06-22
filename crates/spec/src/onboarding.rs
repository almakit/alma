//! Onboarding prompts derived from dimension specs.

use serde::Serialize;

use crate::dimensions::{all_dimensions, DimensionSpec};

/// One interview step: canonical dimension and the question that elicits it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prompt {
    /// Canonical dimension this step elicits.
    pub dimension: &'static str,
    /// Question shown to the person.
    pub question: &'static str,
}

/// Metadata attached to a dimension for onboarding flows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnboardingPrompt {
    /// Which track includes this prompt.
    pub track: OnboardingTrack,
    /// Question shown to the person.
    pub question: &'static str,
}

/// Onboarding depth: a short fast path or the full canonical interview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardingTrack {
    /// High-signal questions for a quick first self.
    Fast,
    /// All canonical prompts with onboarding metadata.
    Full,
}

/// Ordered prompts for the full interview (all dimensions with onboarding metadata).
#[must_use]
pub fn interview() -> Vec<Prompt> {
    dimensions_for_onboarding(OnboardingTrack::Full)
}

/// Prompts for the chosen onboarding track.
#[must_use]
pub fn interview_for(track: OnboardingTrack) -> Vec<Prompt> {
    dimensions_for_onboarding(track)
}

/// Dimensions with onboarding metadata for a track, in registry order.
#[must_use]
pub fn dimensions_for_onboarding(track: OnboardingTrack) -> Vec<Prompt> {
    all_dimensions()
        .iter()
        .filter_map(|spec| prompt_for_track(spec, track))
        .collect()
}

fn prompt_for_track(spec: &DimensionSpec, track: OnboardingTrack) -> Option<Prompt> {
    let onboarding = spec.onboarding?;
    let include = match track {
        OnboardingTrack::Full => true,
        OnboardingTrack::Fast => onboarding.track == OnboardingTrack::Fast,
    };
    if !include {
        return None;
    }
    Some(Prompt {
        dimension: spec.key,
        question: onboarding.question,
    })
}

/// Markdown profile template for `import_profile`.
#[must_use]
pub fn profile_template() -> String {
    let mut template = String::from("# About me\n");
    for prompt in interview() {
        template.push_str(&format!(
            "\n## {}\n<!-- {} -->\n",
            prompt.dimension, prompt.question
        ));
    }
    template
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{layer_of, CANONICAL_LAYERS};

    #[test]
    fn fast_track_includes_person_and_prefs() {
        let dims: Vec<&str> = dimensions_for_onboarding(OnboardingTrack::Fast)
            .iter()
            .map(|p| p.dimension)
            .collect();
        assert!(dims.contains(&"person.display_name"));
        assert!(dims.contains(&"craft.testing"));
        assert!(dims.contains(&"prefs.tone"));
    }

    #[test]
    fn full_track_targets_canonical_layers() {
        let prompts = interview();
        assert!(!prompts.is_empty());
        for prompt in &prompts {
            assert!(
                CANONICAL_LAYERS.contains(&layer_of(prompt.dimension)),
                "prompt `{}` is outside canonical layers",
                prompt.dimension
            );
        }
    }
}
