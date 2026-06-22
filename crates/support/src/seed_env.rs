//! Seed resolution for tests and local development.
//!
//! A new self starts empty: nothing is seeded unless explicitly requested. One
//! override supports tests, CI, and local experiments that need a pre-populated
//! starting point:
//!
//! - `ALMA_SEED=/path/to/seed.json`: seed an empty store from that file.
//!
//! `ALMA_NO_SEED` is accepted for backward compatibility, but it is now
//! redundant: skipping the seed is the default.

use std::path::Path;

use anyhow::{Context, Result};

/// When set (any value), boot skips seeding an empty store. Redundant now that
/// no seed is applied by default; kept for backward compatibility.
pub const NO_SEED_ENV: &str = "ALMA_NO_SEED";
/// Path to a JSON seed file used to populate an empty store.
pub const SEED_ENV: &str = "ALMA_SEED";

/// Returns whether seeding should be skipped.
#[must_use]
pub fn no_seed_from_env() -> bool {
    std::env::var(NO_SEED_ENV).is_ok()
}

/// Returns the custom seed path from the environment, if any.
#[must_use]
pub fn seed_path_from_env() -> Option<String> {
    std::env::var(SEED_ENV).ok()
}

/// Resolves the JSON payload to seed an empty store, if any.
///
/// A seed is applied only when `seed_path` is set and `no_seed` is not. With no
/// override the store stays empty, so a fresh self is blank.
pub fn resolve_seed(no_seed: bool, seed_path: Option<String>) -> Result<Option<String>> {
    if no_seed {
        return Ok(None);
    }
    if let Some(path) = seed_path {
        let content = std::fs::read_to_string(Path::new(&path))
            .with_context(|| format!("failed to read seed file {path}"))?;
        return Ok(Some(content));
    }
    Ok(None)
}

/// Reads `ALMA_NO_SEED` / `ALMA_SEED` and resolves the seed payload.
pub fn resolve_seed_from_env() -> Result<Option<String>> {
    resolve_seed(no_seed_from_env(), seed_path_from_env())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_seed(contents: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("alma_seed_test_{}", uuid::Uuid::new_v4()));
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn no_seed_skips_seeding() {
        let out = resolve_seed(true, Some("/any/path.json".to_string())).unwrap();
        assert_eq!(out, None);
    }

    #[test]
    fn seed_path_reads_file() {
        let path = temp_seed(r#"{"subject_id":"p","claims":[]}"#);
        let out = resolve_seed(false, Some(path.to_string_lossy().to_string())).unwrap();
        assert_eq!(out.as_deref(), Some(r#"{"subject_id":"p","claims":[]}"#));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn no_seed_when_no_overrides() {
        let out = resolve_seed(false, None).unwrap();
        assert_eq!(out, None);
    }

    #[test]
    fn missing_seed_file_is_an_error() {
        let err = resolve_seed(false, Some("/no/such/seed.json".to_string())).unwrap_err();
        assert!(err.to_string().contains("failed to read seed file"));
    }
}
