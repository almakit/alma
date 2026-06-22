//! CLI command implementations shared by the `alma` binary.

pub mod connect;
pub mod doctor;
pub mod profile;
pub mod setup;

use std::path::PathBuf;

pub use alma_support::db_path::{db_path, ensure_db_parent};

/// Best-effort path to the sibling `alma-server` binary.
#[must_use]
pub fn server_command_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("alma-server")))
        .unwrap_or_else(|| PathBuf::from("alma-server"))
}

/// Reads a trimmed line from stdin (empty string on EOF).
pub fn read_line(prompt: &str) -> anyhow::Result<String> {
    use std::io::{self, Write};
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// Parses yes/no answers; `default` applies when input is empty.
#[must_use]
pub fn parse_yes_no(input: &str, default: bool) -> bool {
    match input.to_ascii_lowercase().as_str() {
        "" => default,
        "y" | "yes" => true,
        "n" | "no" => false,
        _ => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn parse_yes_no_variants() {
        assert!(parse_yes_no("yes", false));
        assert!(!parse_yes_no("no", true));
        assert!(parse_yes_no("", true));
    }

    #[test]
    fn ensure_db_parent_creates_nested_dir() {
        let base = std::env::temp_dir().join(format!("alma-cli-parent-{}", Uuid::new_v4()));
        let db = base.join("nested").join("alma.db");
        ensure_db_parent(&db).unwrap();
        assert!(base.join("nested").is_dir());
        std::fs::remove_dir_all(base).ok();
    }
}
