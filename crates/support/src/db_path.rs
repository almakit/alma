//! Store path resolution shared by every Alma binary (CLI, MCP server, Companion)
//! so they all open the same self model.

use std::path::{Path, PathBuf};

/// Environment variable that overrides the store path.
pub const DB_ENV_VAR: &str = "ALMA_DB";
/// Default directory (under the home dir) holding the store.
pub const DEFAULT_DB_DIR: &str = ".alma";
/// Default SQLite store filename.
pub const DEFAULT_DB_FILE: &str = "alma.db";

/// The store path from the environment: `ALMA_DB` when set, otherwise
/// `~/.alma/alma.db` (falling back to the working directory when `HOME` is unset).
#[must_use]
pub fn db_path() -> PathBuf {
    resolve_db_path(std::env::var(DB_ENV_VAR).ok(), std::env::var("HOME").ok())
}

/// Pure resolver behind [`db_path`], split out so the precedence rules are
/// testable without touching the process environment.
#[must_use]
pub fn resolve_db_path(explicit: Option<String>, home: Option<String>) -> PathBuf {
    if let Some(path) = explicit {
        return PathBuf::from(path);
    }
    let base = home.unwrap_or_else(|| ".".to_string());
    PathBuf::from(base)
        .join(DEFAULT_DB_DIR)
        .join(DEFAULT_DB_FILE)
}

/// Ensures the parent directories of `db_path` exist.
pub fn ensure_db_parent(db_path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_path_wins() {
        let path = resolve_db_path(Some("/tmp/x.db".to_string()), Some("/home/u".to_string()));
        assert_eq!(path, PathBuf::from("/tmp/x.db"));
    }

    #[test]
    fn falls_back_to_home() {
        let path = resolve_db_path(None, Some("/home/u".to_string()));
        assert_eq!(path, PathBuf::from("/home/u/.alma/alma.db"));
    }

    #[test]
    fn falls_back_to_cwd_without_home() {
        let path = resolve_db_path(None, None);
        assert_eq!(path, PathBuf::from("./.alma/alma.db"));
    }
}
