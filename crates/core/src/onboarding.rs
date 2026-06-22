//! Source-agnostic onboarding re-exported from `alma-spec`.
//!
//! Both the short interview and the fill-in profile template are built from the
//! same canonical dimensions, so the bootstrap path stays person-centric and
//! never couples to a specific tool (Cursor rules, a CV, etc.). Answers flow
//! through the existing `import_profile`/`cold_start` -> `pending_hypotheses` ->
//! `confirm` pipeline; nothing here writes to the store.

pub use alma_spec::{
    dimensions_for_onboarding, interview, interview_for, profile_template, OnboardingPrompt,
    OnboardingTrack, Prompt,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grants::{layer_of, CANONICAL_LAYERS};
    use crate::profile::parse_profile;

    #[test]
    fn every_prompt_targets_a_canonical_layer() {
        assert!(!interview().is_empty());
        for prompt in interview() {
            assert!(
                CANONICAL_LAYERS.contains(&layer_of(prompt.dimension)),
                "prompt `{}` is outside the canonical layers",
                prompt.dimension
            );
        }
    }

    #[test]
    fn fast_track_includes_person_dimensions() {
        let fast = interview_for(OnboardingTrack::Fast);
        assert!(fast.len() >= 5);
        let dimensions: Vec<&str> = fast.iter().map(|p| p.dimension).collect();
        assert!(dimensions.contains(&"person.display_name"));
        assert!(dimensions.contains(&"craft.testing"));
    }

    #[test]
    fn interview_includes_professional_craft_dimensions() {
        let dimensions: Vec<&str> = interview().iter().map(|p| p.dimension).collect();
        assert!(dimensions.contains(&"craft.testing"));
        assert!(dimensions.contains(&"craft.automation"));
        assert!(dimensions.contains(&"craft.standards"));
        assert!(dimensions.contains(&"prefs.avoid"));
        assert!(dimensions.contains(&"life.current_context"));
    }

    #[test]
    fn unfilled_template_is_rejected_on_import() {
        assert!(parse_profile(&profile_template()).is_err());
    }

    #[test]
    fn filled_template_parses_into_one_candidate_per_prompt() {
        let filled = profile_template()
            .lines()
            .map(|line| {
                if line.starts_with("<!--") {
                    "an answer"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n");

        let candidates = parse_profile(&filled).unwrap();
        assert_eq!(candidates.len(), interview().len());
    }
}
