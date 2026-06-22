//! Local lifecycle teardown: delete the on-disk Alma so the person can start
//! over from a blank self.
//!
//! Deletion is a filesystem operation, never an event-log mutation: the
//! append-only log in `alma-core` is the very data being destroyed, so there is
//! no `self_deleted` event. After a delete the next `Store::open` + bootstrap
//! creates a fresh store and default grant, so Alma works normally again.
//!
//! This helper is the single source of truth for *what* a delete removes, shared
//! by the CLI and Companion. It is deliberately not reachable from the MCP
//! surface (agent or admin): irreversible erasure stays a trusted-human action.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::keystore::key_path;

/// Profile template written by `alma profile edit`, beside the store.
const PROFILE_TEMPLATE_FILE: &str = "alma-profile-template.md";
/// Reading export written by the Companion, beside the store.
const READING_FILE: &str = "alma-reading.md";

/// Controls what a delete removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteOptions {
    /// Also delete the signing identity (`keys/`, including rotation archives).
    /// On by default so "start over" yields a genuinely fresh identity.
    pub delete_key: bool,
}

impl Default for DeleteOptions {
    fn default() -> Self {
        Self { delete_key: true }
    }
}

/// What a delete removed, so callers can report it back to the person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteOutcome {
    /// Paths that existed and were removed.
    pub removed: Vec<PathBuf>,
    /// Paths that were already absent (nothing to do).
    pub missing: Vec<PathBuf>,
}

/// Deletes the local Alma rooted at `db_path`: the SQLite store and its WAL/SHM
/// sidecars, the signing keys (unless [`DeleteOptions::delete_key`] is false),
/// and the store-adjacent profile/reading sidecar files.
///
/// Idempotent: paths that are already gone are recorded in
/// [`DeleteOutcome::missing`] rather than treated as errors, so a repeated delete
/// (or a partially-cleaned directory) still succeeds.
pub fn delete_self(db_path: &Path, options: DeleteOptions) -> Result<DeleteOutcome> {
    let mut outcome = DeleteOutcome::default();

    remove_file(db_path, &mut outcome)?;
    remove_file(&with_suffix(db_path, "-wal"), &mut outcome)?;
    remove_file(&with_suffix(db_path, "-shm"), &mut outcome)?;

    if options.delete_key {
        if let Some(key_dir) = key_path(db_path).parent() {
            remove_dir(key_dir, &mut outcome)?;
        }
    }

    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            remove_file(&parent.join(PROFILE_TEMPLATE_FILE), &mut outcome)?;
            remove_file(&parent.join(READING_FILE), &mut outcome)?;
        }
    }

    Ok(outcome)
}

/// Appends a literal suffix to a path's filename (e.g. `alma.db` -> `alma.db-wal`).
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn remove_file(path: &Path, outcome: &mut DeleteOutcome) -> Result<()> {
    if !path.exists() {
        outcome.missing.push(path.to_path_buf());
        return Ok(());
    }
    std::fs::remove_file(path)?;
    outcome.removed.push(path.to_path_buf());
    Ok(())
}

fn remove_dir(path: &Path, outcome: &mut DeleteOutcome) -> Result<()> {
    if !path.exists() {
        outcome.missing.push(path.to_path_buf());
        return Ok(());
    }
    std::fs::remove_dir_all(path)?;
    outcome.removed.push(path.to_path_buf());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_db() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("alma_reset_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("alma.db")
    }

    fn seed_store_files(db_path: &Path) {
        fs::write(db_path, b"db").unwrap();
        fs::write(with_suffix(db_path, "-wal"), b"wal").unwrap();
        fs::write(with_suffix(db_path, "-shm"), b"shm").unwrap();
        let key = key_path(db_path);
        fs::create_dir_all(key.parent().unwrap()).unwrap();
        fs::write(&key, b"x".repeat(32)).unwrap();
        fs::write(key.with_file_name("ed25519.2026.bak"), b"old").unwrap();
        let parent = db_path.parent().unwrap();
        fs::write(parent.join(PROFILE_TEMPLATE_FILE), b"tmpl").unwrap();
        fs::write(parent.join(READING_FILE), b"reading").unwrap();
    }

    #[test]
    fn deletes_store_sidecars_and_keys_by_default() {
        let db = temp_db();
        seed_store_files(&db);

        let outcome = delete_self(&db, DeleteOptions::default()).unwrap();

        assert!(!db.exists());
        assert!(!with_suffix(&db, "-wal").exists());
        assert!(!with_suffix(&db, "-shm").exists());
        assert!(!key_path(&db).parent().unwrap().exists());
        let parent = db.parent().unwrap();
        assert!(!parent.join(PROFILE_TEMPLATE_FILE).exists());
        assert!(!parent.join(READING_FILE).exists());
        assert!(outcome.removed.contains(&db));

        fs::remove_dir_all(db.parent().unwrap()).ok();
    }

    #[test]
    fn keep_key_preserves_the_signing_identity() {
        let db = temp_db();
        seed_store_files(&db);

        delete_self(&db, DeleteOptions { delete_key: false }).unwrap();

        assert!(!db.exists());
        assert!(
            key_path(&db).exists(),
            "the signing key must survive a keep-key delete"
        );

        fs::remove_dir_all(db.parent().unwrap()).ok();
    }

    #[test]
    fn is_idempotent_when_files_are_already_gone() {
        let db = temp_db();

        let outcome = delete_self(&db, DeleteOptions::default()).unwrap();

        assert!(outcome.removed.is_empty());
        assert!(outcome.missing.contains(&db));

        fs::remove_dir_all(db.parent().unwrap()).ok();
    }
}
