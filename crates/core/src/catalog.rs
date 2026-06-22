//! Catalog of installable Lens plugins (pluggable profiles) and their entitlement tier.
//!
//! Entries here are **registered extensions**, not part of the Alma core schema in
//! `alma-spec`. Each plugin owns its `{lens_id}.*` namespace; native keys are
//! validated against a plugin manifest via [`alma_spec::validate_manifest`], or
//! generically by shape when no manifest is supplied.
//! Paid plugins require an entitlement before [`crate::store`] will install them;
//! free (and unlisted/custom) Lenses install directly. The catalog is intentionally
//! data-only and carries no price/currency; there is no billing in this repository.

use serde::Serialize;

pub use alma_spec::LensTier;

/// One installable Lens advertised in the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CatalogEntry {
    /// Stable identifier and namespace prefix.
    pub lens_id: &'static str,
    /// Human-readable name.
    pub name: &'static str,
    /// Short description of what the Lens contributes.
    pub description: &'static str,
    /// Entitlement tier (free or paid).
    pub tier: LensTier,
}

const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        lens_id: "big_five",
        name: "Big Five (OCEAN)",
        description: "Personality test results as priors over traits and style.",
        tier: LensTier::Paid,
    },
    CatalogEntry {
        lens_id: "disc",
        name: "DISC assessment",
        description: "Work-style assessment results as priors over communication and dynamics.",
        tier: LensTier::Free,
    },
];

/// The Lenses advertised as installable, in catalog order.
#[must_use]
pub fn catalog() -> &'static [CatalogEntry] {
    CATALOG
}

/// The catalog entry for a Lens id, if it is advertised.
#[must_use]
pub fn lookup(lens_id: &str) -> Option<&'static CatalogEntry> {
    CATALOG.iter().find(|entry| entry.lens_id == lens_id)
}

/// The tier of a Lens id. Unlisted (custom/dev) Lenses are treated as free so
/// they install without an entitlement, matching the default free behavior.
#[must_use]
pub fn tier_of(lens_id: &str) -> LensTier {
    lookup(lens_id).map_or(LensTier::Free, |entry| entry.tier)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_advertises_known_lenses() {
        let ids: Vec<&str> = catalog().iter().map(|entry| entry.lens_id).collect();
        assert!(ids.contains(&"big_five"));
        assert!(ids.contains(&"disc"));
    }

    #[test]
    fn paid_and_free_tiers_are_assigned() {
        assert_eq!(tier_of("big_five"), LensTier::Paid);
        assert_eq!(tier_of("disc"), LensTier::Free);
    }

    #[test]
    fn unlisted_lens_defaults_to_free() {
        assert!(lookup("custom_dev").is_none());
        assert_eq!(tier_of("custom_dev"), LensTier::Free);
    }

    #[test]
    fn tier_serializes_to_snake_case() {
        assert_eq!(
            serde_json::to_value(LensTier::Paid).unwrap(),
            serde_json::json!("paid")
        );
    }
}
