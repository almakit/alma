//! Shared first-run bootstrap for every Alma binary (CLI, MCP server, Companion).

use alma_core::{seed, Store};
use anyhow::Result;
use chrono::Duration;

use crate::seed_env;

/// What [`bootstrap_store`] did, for callers that report it to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootstrapOutcome {
    /// The event log was empty before bootstrap.
    pub was_empty: bool,
    /// A seed was applied during bootstrap.
    pub seeded: bool,
}

/// Brings a freshly opened store to a ready state: seed when explicitly
/// requested, rebuild the projection, optionally fold due decay, and ensure the
/// default local grant.
///
/// A fresh self is blank by default; seeding happens only when `ALMA_SEED`
/// points at a file (idempotent on an already seeded log). Pass `decay_window`
/// to apply due decay (the MCP server does; the CLI and Companion leave it to
/// explicit maintenance).
pub fn bootstrap_store(store: &Store, decay_window: Option<Duration>) -> Result<BootstrapOutcome> {
    let was_empty = store.count()? == 0;
    let seeded = match seed_env::resolve_seed_from_env()? {
        Some(json) => seed::seed_from_json(store, &json)?,
        None => false,
    };
    store.rebuild()?;
    if let Some(window) = decay_window {
        store.apply_decay_if_due(window)?;
    }
    store.ensure_default_grant()?;
    Ok(BootstrapOutcome { was_empty, seeded })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_starts_blank_rebuilds_and_grants() {
        let store = Store::open_in_memory().unwrap();
        let outcome = bootstrap_store(&store, None).unwrap();
        assert!(outcome.was_empty);
        assert!(!outcome.seeded);
        assert_eq!(store.active_grants().unwrap().len(), 1);
        assert!(store.read_facets(None).unwrap().is_empty());
    }
}
