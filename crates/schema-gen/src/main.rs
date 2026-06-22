//! Generates committed JSON Schemas for Alma wire artifacts.

use std::path::PathBuf;

use alma_server::schema_gen::{default_schema_dir, generate_schemas};

fn main() -> anyhow::Result<()> {
    let out_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(default_schema_dir);
    generate_schemas(&out_dir)?;
    println!("wrote schemas to {}", out_dir.display());
    Ok(())
}
