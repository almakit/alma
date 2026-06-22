//! Canonical Alma schema (v1).
//!
//! Executable source of truth for dimension vocabulary, layer scopes, sensitivity,
//! onboarding prompts, and generic Lens key rules. The event-sourced engine in
//! `alma-core` consumes this crate; it does not own storage or reconciliation.
//! Installed Lens manifests (personality tests, work-style assessments, and so on) are plugins, not core schema.

mod dimensions;
mod intent;
mod layer;
mod lens;
mod onboarding;

/// Calendar identifier for Alma's external wire contract (scopes + artifacts).
pub const WIRE_VERSION: &str = "2026-06";

pub use dimensions::{
    all_dimensions, default_grant_for, dimension_read_scope, dimension_spec, is_known_dimension,
    validate_dimension, validate_known_dimension, DimensionSpec, ValueKind,
};
pub use intent::{dimension_match_score, rank_dimensions, suggest_dimensions, ScoredDimension};
pub use layer::{
    all_layers, default_grant_layers, default_scopes, is_canonical_layer, is_known_scope, layer_of,
    layer_spec, read_scope, LayerSpec, Sensitivity, BEHAVIOR_SCOPE, CANONICAL_LAYERS,
    DEFAULT_GRANT_LAYERS, OBSERVE_SCOPE, PROPOSE_SCOPE, READ_SUFFIX, REPORT_SCOPE, SCOPE_PREFIX,
};
pub use lens::{
    validate_lens_key, validate_lens_key_with_manifest, validate_manifest, LensManifest,
    LensMappedSpec, LensNativeSpec, LensTier,
};
pub use onboarding::{
    dimensions_for_onboarding, interview, interview_for, profile_template, OnboardingPrompt,
    OnboardingTrack, Prompt,
};
