//! Filesystem custody of the Ed25519 signing identity, shared by the CLI, MCP
//! server, and Companion.
//!
//! The cryptography itself lives pure and in-memory in `alma_core::portability`;
//! this module is the only place that touches disk, keeping key handling in one
//! auditable spot. The private seed is stored next to the database under
//! `keys/ed25519` (mode 0600) so every export shares one verifiable identity.

use std::path::{Path, PathBuf};

use alma_core::{SelfKey, Store};
use anyhow::{anyhow, Result};
use chrono::Utc;

/// Unix permission bits for the private key file (`0600`).
#[cfg_attr(not(unix), allow(dead_code))]
pub const KEY_FILE_MODE: u32 = 0o600;
const DEFAULT_SUBJECT: &str = "self_local";

/// Restricts the key file to owner-only access on Unix. On platforms without
/// Unix permission semantics this is a no-op: the file still lives under the
/// user's data directory, but OS-level mode bits are not applied. This keeps the
/// crate compiling and usable cross-platform while documenting the weaker
/// guarantee on non-Unix platforms.
#[cfg(unix)]
fn restrict_key_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(KEY_FILE_MODE))?;
    Ok(())
}

#[cfg(not(unix))]
fn restrict_key_permissions(_path: &Path) -> Result<()> {
    Ok(())
}

/// Path to the signing key, kept beside the store so it travels with the data
/// directory rather than the working directory.
pub fn key_path(db_path: &Path) -> PathBuf {
    db_path.parent().map_or_else(
        || PathBuf::from("keys").join("ed25519"),
        |dir| dir.join("keys").join("ed25519"),
    )
}

/// Loads the Ed25519 signing key, creating and persisting one (mode 0600) on
/// first use so subsequent exports share the same verifiable identity.
pub fn load_or_create_key(path: &Path) -> Result<SelfKey> {
    if path.exists() {
        let seed = std::fs::read(path)?;
        let seed: [u8; 32] = seed
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!("key file is corrupt (expected 32 bytes)"))?;
        return Ok(SelfKey::from_bytes(&seed));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let key = SelfKey::generate()?;
    std::fs::write(path, key.to_bytes())?;
    restrict_key_permissions(path)?;
    Ok(key)
}

/// Rotates the signing key: archives the current one (if present) to
/// `keys/ed25519.<rfc3339>.bak` (mode 0600) and writes a fresh key. Returns the
/// new key. Exports signed by the old key still verify via their embedded public
/// key, so rotation never invalidates a previously exported self.
pub fn rotate_key(path: &Path) -> Result<SelfKey> {
    if path.exists() {
        let base = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("ed25519");
        let archive = path.with_file_name(format!("{base}.{}.bak", Utc::now().to_rfc3339()));
        std::fs::rename(path, &archive)?;
        restrict_key_permissions(&archive)?;
    }
    load_or_create_key(path)
}

/// Fingerprint of the current signing key, creating one if it does not exist yet.
pub fn key_show(path: &Path) -> Result<String> {
    let key = load_or_create_key(path)?;
    Ok(key_fingerprint(&key.public_bytes()))
}

/// Derives the subject id from the store's facets, falling back to a stable
/// default when the model is still empty.
pub fn subject_id(store: &Store) -> Result<String> {
    Ok(store.read_facets(None)?.first().map_or_else(
        || DEFAULT_SUBJECT.to_string(),
        |facet| facet.subject_id.clone(),
    ))
}

/// Short, human-friendly fingerprint of a public key for log lines.
pub fn key_fingerprint(public_key: &[u8; 32]) -> String {
    public_key
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("alma_keystore_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn key_path_lives_beside_db() {
        let path = key_path(Path::new("/data/alma/alma.db"));
        assert_eq!(path, Path::new("/data/alma/keys/ed25519"));
    }

    #[test]
    fn load_or_create_key_persists_same_identity() {
        let dir = temp_dir();
        let path = dir.join("keys").join("ed25519");

        let created = load_or_create_key(&path).unwrap();
        assert!(path.exists());

        let reloaded = load_or_create_key(&path).unwrap();
        assert_eq!(created.public_bytes(), reloaded.public_bytes());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_or_create_key_rejects_corrupt_file() {
        let dir = temp_dir();
        let path = dir.join("ed25519");
        fs::write(&path, b"too-short").unwrap();

        let err = match load_or_create_key(&path) {
            Ok(_) => panic!("expected corrupt key file to error"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("corrupt"));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rotate_key_archives_old_and_writes_new() {
        let dir = temp_dir();
        let path = dir.join("ed25519");

        let original = load_or_create_key(&path).unwrap();
        let rotated = rotate_key(&path).unwrap();

        assert_ne!(original.public_bytes(), rotated.public_bytes());
        assert!(path.exists());

        let archived = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".bak"));
        assert!(archived, "expected a .bak archive of the previous key");

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn key_show_creates_and_fingerprints() {
        let dir = temp_dir();
        let path = dir.join("ed25519");

        let fingerprint = key_show(&path).unwrap();
        assert_eq!(fingerprint.len(), 8);
        assert!(fingerprint.chars().all(|c| c.is_ascii_hexdigit()));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn key_fingerprint_formats_first_four_bytes() {
        let mut public_key = [0u8; 32];
        public_key[0] = 0xde;
        public_key[1] = 0xad;
        public_key[2] = 0xbe;
        public_key[3] = 0xef;
        assert_eq!(key_fingerprint(&public_key), "deadbeef");
    }

    #[test]
    fn subject_id_defaults_when_store_empty() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(subject_id(&store).unwrap(), DEFAULT_SUBJECT);
    }

    #[test]
    fn subject_id_reads_first_facet_subject() {
        let store = Store::open_in_memory().unwrap();
        store
            .record_facet("identity.role", json!("builder"))
            .unwrap();

        let expected = store.read_facets(None).unwrap()[0].subject_id.clone();
        assert_eq!(subject_id(&store).unwrap(), expected);
    }
}
