//! JSON Schema generation for Alma wire artifacts.

use std::fs;
use std::path::{Path, PathBuf};

use alma_core::grants::Grant;
use alma_core::lens::LensInput;
use alma_core::model::Event;
use alma_core::portability::ExportBundle;
use alma_spec::{LensManifest, WIRE_VERSION};
use anyhow::{Context, Result};
use schemars::{schema_for, JsonSchema, Schema};
use serde::Serialize;
use serde_json::json;

use crate::view::Reading;

type SchemaBuilder = fn() -> Schema;
type SchemaFile = (&'static str, SchemaBuilder);

const SCHEMA_FILES: &[SchemaFile] = &[
    ("grant.schema.json", schema::<Grant>),
    ("reading.schema.json", schema::<Reading>),
    ("event.schema.json", schema::<Event>),
    ("export-bundle.schema.json", schema::<ExportBundle>),
    ("lens-input.schema.json", schema::<LensInput>),
    ("lens-manifest.schema.json", schema::<LensManifest>),
];

/// Returns the default schema output directory (`alma/schemas/{WIRE_VERSION}`).
#[must_use]
pub fn default_schema_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("schemas")
        .join(WIRE_VERSION)
}

/// Generates all committed schema artifacts under `out_dir`.
pub fn generate_schemas(out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir).with_context(|| format!("create {}", out_dir.display()))?;
    for (file_name, build_schema) in SCHEMA_FILES {
        write_json(&out_dir.join(file_name), &build_schema())?;
    }
    write_examples(&out_dir.join("examples"))
}

fn schema<T>() -> Schema
where
    T: JsonSchema,
{
    schema_for!(T)
}

fn write_json<T>(path: &Path, value: &T) -> Result<()>
where
    T: Serialize,
{
    let bytes = serde_json::to_vec_pretty(value)?;
    fs::write(path, [bytes, b"\n".to_vec()].concat())
        .with_context(|| format!("write {}", path.display()))
}

fn write_examples(out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir).with_context(|| format!("create {}", out_dir.display()))?;
    write_json(
        &out_dir.join("grant.json"),
        &json!({
            "grant_id": "grt_example",
            "scopes": ["alma.person.read", "alma.observe"],
            "purpose": "example",
            "ttl": null,
            "include_hypotheses": false,
            "exclude_dimensions": [],
            "issued_at": "2026-06-16T00:00:00Z"
        }),
    )?;
    write_json(
        &out_dir.join("event.json"),
        &json!({
            "event_id": "evt_example",
            "subject_id": "sub_example",
            "type": "alma_report",
            "dimension": "person.display_name",
            "value": "Alma",
            "value_type": "narrative",
            "source": "alma_report",
            "payload": null,
            "direction": null,
            "at": "2026-06-16T00:00:00Z"
        }),
    )?;
    write_json(
        &out_dir.join("reading.json"),
        &json!({
            "reading": "general",
            "issued_for": "example",
            "grant_id": "grt_example",
            "facets": {
                "person.display_name": {
                    "summary": "Alma",
                    "confidence": 0.8
                }
            },
            "ttl": "2026-06-16T01:00:00Z",
            "do_not_store": true
        }),
    )?;
    write_json(
        &out_dir.join("export-bundle.json"),
        &json!({
            "meta": {
                "schema_version": 1,
                "subject_id": "sub_example",
                "exported_at": "2026-06-16T00:00:00Z"
            },
            "events": []
        }),
    )?;
    write_json(
        &out_dir.join("lens-input.json"),
        &json!({
            "lens_id": "big_five",
            "native": [{ "key": "openness", "value": "high" }],
            "mapped": [{ "dimension": "style.communication", "value": "direct" }]
        }),
    )?;
    write_json(
        &out_dir.join("lens-manifest.json"),
        &json!({
            "schema": WIRE_VERSION,
            "lens_id": "big_five",
            "name": "Big Five (OCEAN)",
            "version": "0.1.0",
            "tier": "paid",
            "native": [{
                "key": "openness",
                "value_kind": "enum",
                "description": "openness trait"
            }],
            "mapped": [{ "from": "openness", "to": "style.communication" }]
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alma_spec::validate_manifest;

    #[test]
    fn schemas_are_up_to_date() {
        let temp = std::env::temp_dir().join(format!(
            "alma-schema-drift-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        generate_schemas(&temp).unwrap();
        assert_dirs_match(&temp, &default_schema_dir());
        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn lens_manifest_example_is_valid() {
        let example = json!({
            "schema": WIRE_VERSION,
            "lens_id": "big_five",
            "name": "Big Five (OCEAN)",
            "version": "0.1.0",
            "tier": "paid",
            "native": [{
                "key": "openness",
                "value_kind": "enum",
                "description": "openness trait"
            }],
            "mapped": [{ "from": "openness", "to": "style.communication" }]
        });
        let manifest: LensManifest = serde_json::from_value(example).unwrap();
        validate_manifest(&manifest).unwrap();
    }

    fn assert_dirs_match(generated: &Path, committed: &Path) {
        for relative in schema_paths() {
            let generated_content = fs::read_to_string(generated.join(&relative)).unwrap();
            let committed_content =
                fs::read_to_string(committed.join(&relative)).unwrap_or_else(|_| {
                    panic!(
                        "missing generated schema file {}",
                        committed.join(&relative).display()
                    )
                });
            assert_eq!(generated_content, committed_content, "{relative}");
        }
    }

    fn schema_paths() -> Vec<String> {
        let mut paths: Vec<String> = SCHEMA_FILES
            .iter()
            .map(|(file_name, _)| (*file_name).to_string())
            .collect();
        for file_name in [
            "grant.json",
            "event.json",
            "reading.json",
            "export-bundle.json",
            "lens-input.json",
            "lens-manifest.json",
        ] {
            paths.push(format!("examples/{file_name}"));
        }
        paths
    }
}
