//! Database handle and schema.
//!
//! `events` is the append-only source of truth; `claims` is the materialized
//! projection, always reconstructible from the log.
//!
//! There is no schema migration path: the local store is disposable during
//! development. When the schema changes, delete the store and its WAL/SHM
//! sidecars (`{ALMA_DB}`, `{ALMA_DB}-wal`, `{ALMA_DB}-shm`) and let the next boot
//! recreate it. `CREATE TABLE IF NOT EXISTS` keeps opening an existing,
//! current-schema store idempotent.

pub mod access;
pub mod events;
pub mod projection;

use std::path::Path;

use anyhow::Result;
use rusqlite::Connection;

const SCHEMA: &str = r"
CREATE TABLE IF NOT EXISTS events (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  event_id    TEXT NOT NULL UNIQUE,
  subject_id  TEXT NOT NULL,
  type        TEXT NOT NULL,
  dimension   TEXT,
  value       TEXT,
  value_type  TEXT,
  source      TEXT,
  payload     TEXT,
  direction   TEXT,
  at          TEXT NOT NULL
);

-- The `claims` table holds the projected `Facet` rows. The legacy table name is
-- kept deliberately; the domain type and APIs use `facet`.
CREATE TABLE IF NOT EXISTS claims (
  dimension      TEXT PRIMARY KEY,
  subject_id     TEXT NOT NULL,
  value          TEXT NOT NULL,
  value_type     TEXT NOT NULL,
  confidence     REAL NOT NULL,
  status         TEXT NOT NULL,
  evidence_mass  REAL NOT NULL DEFAULT 0,
  updated_at     TEXT NOT NULL,
  alt_value      TEXT,
  alt_confidence REAL
);
";

/// Owns a single `SQLite` connection to the local store.
pub struct Store {
    pub(crate) conn: Connection,
}

impl Store {
    /// Opens (creating the file and parent directory if needed) and migrates.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        Self::from_connection(conn)
    }

    /// In-memory store, used by tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        init_schema(&conn)?;
        Ok(Self { conn })
    }
}

/// Creates the current schema if it does not already exist. There is no
/// migration path: a store from an older schema must be deleted and recreated.
fn init_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column_names(store: &Store, table: &str) -> Vec<String> {
        let mut stmt = store
            .conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn schema_creates_tables_with_current_columns() {
        let store = Store::open_in_memory().unwrap();
        let events = column_names(&store, "events");
        assert!(events.contains(&"direction".to_string()));
        assert!(!events.contains(&"confidence".to_string()));
        let claims = column_names(&store, "claims");
        assert!(claims.contains(&"alt_value".to_string()));
        assert!(claims.contains(&"alt_confidence".to_string()));
    }

    #[test]
    fn reopening_a_current_schema_store_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("alma_schema_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("alma.db");

        {
            let store = Store::open(&path).unwrap();
            store
                .append(&crate::model::Event::claim_created(
                    "s",
                    "identity.role",
                    serde_json::json!("builder"),
                    crate::model::ValueType::Narrative,
                ))
                .unwrap();
        }

        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.count().unwrap(), 1);
        assert!(!column_names(&reopened, "events").contains(&"confidence".to_string()));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn init_schema_is_idempotent() {
        let store = Store::open_in_memory().unwrap();
        init_schema(&store.conn).unwrap();
        assert_eq!(store.count().unwrap(), 0);
    }
}
