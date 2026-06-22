//! `alma profile`: edit the Markdown profile template.

use std::path::{Path, PathBuf};
use std::process::Command;

use alma_core::onboarding::profile_template;
use anyhow::Result;

use super::db_path;

/// Path to the profile template next to the env-resolved store.
#[must_use]
pub fn profile_template_path() -> PathBuf {
    profile_template_path_for(&db_path())
}

/// Path to the profile template next to an explicit store path, avoiding reliance on
/// the global `ALMA_DB` environment variable (used directly by tests).
#[must_use]
pub fn profile_template_path_for(db: &Path) -> PathBuf {
    let dir = db
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("alma-profile-template.md")
}

/// Writes or refreshes `alma-profile-template.md` next to the store and opens it.
pub fn edit() -> Result<()> {
    let path = profile_template_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, profile_template())?;
    println!("Profile template: {}", path.display());
    println!("Fill in each ## section, then import with Companion ('i') or MCP import_profile.");

    if try_open_editor(&path) {
        println!("Opened in your editor.");
    } else {
        println!("Open the file in your editor, then import when ready.");
    }
    Ok(())
}

fn try_open_editor(path: &std::path::Path) -> bool {
    let editor = std::env::var("EDITOR").or_else(|_| std::env::var("VISUAL"));
    if let Ok(editor) = editor {
        return Command::new(&editor)
            .arg(path)
            .status()
            .is_ok_and(|s| s.success());
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_template_path_is_next_to_db() {
        let dir = std::env::temp_dir().join(format!("alma-prof-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("alma.db");
        let path = profile_template_path_for(&db);
        assert_eq!(path, dir.join("alma-profile-template.md"));
        std::fs::remove_dir(&dir).ok();
    }

    #[test]
    fn edit_writes_template_next_to_db() {
        let dir = std::env::temp_dir().join(format!("alma-profile-edit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("alma.db");
        let path = profile_template_path_for(&db);
        std::fs::write(&path, profile_template()).unwrap();
        assert!(path.exists());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("# About me"));
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir(&dir).ok();
    }
}
