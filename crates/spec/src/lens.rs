//! Generic validation for Lens plugin manifests and native keys.
//!
//! Registered Lens manifests (personality tests, work-style assessments, etc.) live outside the Alma
//! core schema. The spec enforces a versioned manifest shape and canonical mapped
//! targets while native facets remain in each plugin's `{lens_id}.*` namespace.

use serde::{Deserialize, Serialize};

use crate::dimensions::{validate_dimension, ValueKind};
use crate::WIRE_VERSION;

/// Entitlement tier advertised by a Lens plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LensTier {
    /// Installs without an entitlement.
    Free,
    /// Requires an entitlement before installation.
    Paid,
}

/// Native facet key declared by a Lens plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LensNativeSpec {
    /// Key segment after the Lens id (`openness` for `big_five.openness`).
    pub key: String,
    /// Expected value shape.
    pub value_kind: ValueKind,
    /// Human-readable description.
    pub description: String,
}

/// Mapping from a native Lens key to a canonical Alma dimension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LensMappedSpec {
    /// Native key this mapping derives from.
    pub from: String,
    /// Canonical Alma dimension receiving the prior.
    pub to: String,
}

/// Versioned, implementation-neutral manifest for an Alma Lens plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LensManifest {
    /// Wire schema version this manifest targets.
    pub schema: String,
    /// Stable Lens id and namespace prefix.
    pub lens_id: String,
    /// Human-readable Lens name.
    pub name: String,
    /// Plugin version.
    pub version: String,
    /// Entitlement tier (free or paid).
    pub tier: LensTier,
    /// Native keys this plugin may install under `{lens_id}.*`.
    #[serde(default)]
    pub native: Vec<LensNativeSpec>,
    /// Mappings from native keys to canonical Alma dimensions.
    #[serde(default)]
    pub mapped: Vec<LensMappedSpec>,
}

/// Validates a native facet key for any installed Lens (`openness` under `big_five`).
pub fn validate_lens_key(lens_id: &str, key: &str) -> Result<(), String> {
    validate_lens_id(lens_id)?;
    validate_native_key(key)
}

/// Validates a native key against a manifest when one is available.
pub fn validate_lens_key_with_manifest(
    manifest: Option<&LensManifest>,
    lens_id: &str,
    key: &str,
) -> Result<(), String> {
    validate_lens_key(lens_id, key)?;
    let Some(manifest) = manifest else {
        return Ok(());
    };
    validate_manifest(manifest)?;
    if manifest.lens_id != lens_id {
        return Err(format!(
            "manifest lens_id '{}' does not match '{lens_id}'",
            manifest.lens_id
        ));
    }
    if manifest.native.iter().any(|native| native.key == key) {
        return Ok(());
    }
    Err(format!(
        "unknown native key '{key}' for lens '{lens_id}' — declared keys: {}",
        declared_keys(manifest)
    ))
}

/// Validates a versioned Lens manifest.
pub fn validate_manifest(manifest: &LensManifest) -> Result<(), String> {
    if manifest.schema != WIRE_VERSION {
        return Err(format!(
            "unsupported lens schema '{}'; expected {WIRE_VERSION}",
            manifest.schema
        ));
    }
    validate_lens_id(&manifest.lens_id)?;
    validate_required_text("name", &manifest.name)?;
    validate_required_text("version", &manifest.version)?;
    for native in &manifest.native {
        validate_native_key(&native.key)?;
        validate_required_text("native.description", &native.description)?;
    }
    for mapped in &manifest.mapped {
        validate_native_key(&mapped.from)?;
        validate_dimension(&mapped.to)?;
        if !manifest
            .native
            .iter()
            .any(|native| native.key == mapped.from)
        {
            return Err(format!(
                "mapped key '{}' is not declared in native keys",
                mapped.from
            ));
        }
    }
    Ok(())
}

fn validate_lens_id(lens_id: &str) -> Result<(), String> {
    if lens_id.trim().is_empty() {
        return Err("lens_id must not be empty".to_string());
    }
    if lens_id.contains('.') {
        return Err("lens_id must be a single namespace segment (no dots)".to_string());
    }
    Ok(())
}

fn validate_native_key(key: &str) -> Result<(), String> {
    if key.trim().is_empty() {
        return Err("native key must not be empty".to_string());
    }
    if key.contains('.') {
        return Err("native key must be a single segment (no dots)".to_string());
    }
    Ok(())
}

fn validate_required_text(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    Ok(())
}

fn declared_keys(manifest: &LensManifest) -> String {
    manifest
        .native
        .iter()
        .map(|native| native.key.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> LensManifest {
        LensManifest {
            schema: WIRE_VERSION.to_string(),
            lens_id: "big_five".to_string(),
            name: "Big Five (OCEAN)".to_string(),
            version: "0.1.0".to_string(),
            tier: LensTier::Paid,
            native: vec![LensNativeSpec {
                key: "openness".to_string(),
                value_kind: ValueKind::Enum,
                description: "openness trait".to_string(),
            }],
            mapped: vec![LensMappedSpec {
                from: "openness".to_string(),
                to: "style.communication".to_string(),
            }],
        }
    }

    #[test]
    fn validate_lens_key_accepts_any_single_segment() {
        assert!(validate_lens_key("disc", "dominance").is_ok());
        assert!(validate_lens_key("test_lens", "native_key").is_ok());
        assert!(validate_lens_key("big_five", "openness").is_ok());
    }

    #[test]
    fn validate_lens_key_rejects_empty_or_dotted_keys() {
        assert!(validate_lens_key("big_five", "").is_err());
        assert!(validate_lens_key("big_five", "trait.group").is_err());
    }

    #[test]
    fn validate_manifest_accepts_valid_plugin_manifest() {
        assert!(validate_manifest(&manifest()).is_ok());
    }

    #[test]
    fn validate_manifest_rejects_bad_schema_or_mapped_target() {
        let mut wrong_schema = manifest();
        wrong_schema.schema = "2025-01".to_string();
        assert!(validate_manifest(&wrong_schema).is_err());

        let mut bad_target = manifest();
        bad_target.mapped[0].to = "big_five.openness".to_string();
        assert!(validate_manifest(&bad_target).is_err());
    }

    #[test]
    fn validate_lens_key_with_manifest_rejects_undeclared_keys() {
        assert!(validate_lens_key_with_manifest(Some(&manifest()), "big_five", "openness").is_ok());
        assert!(
            validate_lens_key_with_manifest(Some(&manifest()), "big_five", "unlisted").is_err()
        );
    }
}
