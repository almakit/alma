//! Facet projection, materialized from the event log.
//!
//! The projection itself is computed by the pure [`crate::reconcile`] engine;
//! this module only persists the result and serves reads. Replay is
//! deterministic: the same log always yields the same facets.

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::params;
use serde_json::Value;

use super::Store;
use crate::model::{Alternative, EventType, Facet};
use crate::reconcile::reconcile;
use crate::sql::Json;

const UPSERT_CLAIM: &str = "INSERT INTO claims
    (dimension, subject_id, value, value_type, confidence, status, evidence_mass, updated_at, alt_value, alt_confidence)
 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
 ON CONFLICT(dimension) DO UPDATE SET
    subject_id     = excluded.subject_id,
    value          = excluded.value,
    value_type     = excluded.value_type,
    confidence     = excluded.confidence,
    status         = excluded.status,
    evidence_mass  = excluded.evidence_mass,
    updated_at     = excluded.updated_at,
    alt_value      = excluded.alt_value,
    alt_confidence = excluded.alt_confidence";

const SELECT_CLAIMS: &str = "SELECT
    dimension, subject_id, value, value_type, confidence, status, evidence_mass, updated_at, alt_value, alt_confidence
 FROM claims ORDER BY dimension ASC";

impl Store {
    /// Rebuilds the whole `claims` projection from the event log.
    pub fn rebuild(&self) -> Result<()> {
        let events = self.list_ordered()?;
        let claims = reconcile(&events);
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM claims", [])?;
        for claim in claims.values() {
            self.upsert_facet(claim)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records a decay marker at `now` and re-projects, lowering confidence of
    /// stale claims. The marker is an event, so replay stays deterministic.
    pub fn apply_decay(&self, now: DateTime<Utc>) -> Result<()> {
        self.append(&crate::model::Event::decay_applied(now))?;
        self.rebuild()
    }

    /// Applies decay only if at least `min_interval` has elapsed since the last
    /// `decay_applied` marker (or none exists). Keeps the log from growing on
    /// every boot while still letting stale claims fade. Returns whether it ran.
    pub fn apply_decay_if_due(&self, min_interval: chrono::Duration) -> Result<bool> {
        let now = Utc::now();
        let due = match self.last_decay_at()? {
            Some(last) => now - last >= min_interval,
            None => true,
        };
        if due {
            self.apply_decay(now)?;
        }
        Ok(due)
    }

    fn last_decay_at(&self) -> Result<Option<DateTime<Utc>>> {
        Ok(self
            .list_ordered()?
            .into_iter()
            .rev()
            .find(|event| event.r#type == EventType::DecayApplied)
            .and_then(|event| DateTime::parse_from_rfc3339(&event.at).ok())
            .map(|dt| dt.with_timezone(&Utc)))
    }

    fn upsert_facet(&self, facet: &Facet) -> Result<()> {
        let alt_value = facet.alternative.as_ref().map(|alt| Json(&alt.value));
        let alt_confidence = facet.alternative.as_ref().map(|alt| alt.confidence);
        self.conn.execute(
            UPSERT_CLAIM,
            params![
                facet.dimension,
                facet.subject_id,
                Json(&facet.value),
                facet.value_type,
                facet.confidence,
                facet.status,
                facet.evidence_mass,
                facet.updated_at,
                alt_value,
                alt_confidence,
            ],
        )?;
        Ok(())
    }

    /// Reads projected facets, optionally filtered by exact dimension
    /// (`prefs.tone`) or by layer (`prefs`). `None` returns everything.
    pub fn read_facets(&self, filter: Option<&[String]>) -> Result<Vec<Facet>> {
        let mut stmt = self.conn.prepare(SELECT_CLAIMS)?;
        let claims = stmt
            .query_map([], |row| {
                let alt_value = row.get::<_, Option<Json<Value>>>(8)?.map(|j| j.0);
                let alt_confidence = row.get::<_, Option<f64>>(9)?;
                Ok(Facet {
                    dimension: row.get(0)?,
                    subject_id: row.get(1)?,
                    value: row.get::<_, Json<Value>>(2)?.0,
                    value_type: row.get(3)?,
                    confidence: row.get(4)?,
                    status: row.get(5)?,
                    evidence_mass: row.get(6)?,
                    updated_at: row.get(7)?,
                    alternative: alternative_from(alt_value, alt_confidence),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|claim| dimension_selected(&claim.dimension, filter))
            .collect();
        Ok(claims)
    }
}

fn alternative_from(value: Option<Value>, confidence: Option<f64>) -> Option<Alternative> {
    match (value, confidence) {
        (Some(value), Some(confidence)) => Some(Alternative { value, confidence }),
        _ => None,
    }
}

fn dimension_selected(dimension: &str, filter: Option<&[String]>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    let layer = alma_spec::layer_of(dimension);
    filter
        .iter()
        .any(|wanted| wanted == dimension || wanted == layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Direction, Event, Status, ValueType};
    use chrono::Duration;
    use serde_json::json;

    fn report(store: &Store, dimension: &str, value: Value) {
        store
            .append(&Event::claim_created(
                "s",
                dimension,
                value,
                ValueType::Narrative,
            ))
            .unwrap();
    }

    #[test]
    fn dimension_selected_matches_exact_layer_and_none() {
        let exact = ["prefs.tone".to_string()];
        let layer = ["prefs".to_string()];
        assert!(dimension_selected("prefs.tone", None));
        assert!(dimension_selected("prefs.tone", Some(&exact)));
        assert!(dimension_selected("prefs.tone", Some(&layer)));
        assert!(!dimension_selected("identity.role", Some(&layer)));
    }

    #[test]
    fn rebuild_reconciles_and_filters() {
        let store = Store::open_in_memory().unwrap();
        report(&store, "identity.role", json!("builder"));
        report(&store, "prefs.tone", json!("direct"));
        store
            .append(&Event::signal(
                "s",
                "identity.role",
                Direction::Supports,
                "behavior",
                None,
            ))
            .unwrap();
        store.rebuild().unwrap();

        let all = store.read_facets(None).unwrap();
        assert_eq!(all.len(), 2);
        let role = all.iter().find(|c| c.dimension == "identity.role").unwrap();
        let tone = all.iter().find(|c| c.dimension == "prefs.tone").unwrap();
        assert!(role.confidence > tone.confidence);

        let prefs = store.read_facets(Some(&["prefs".to_string()])).unwrap();
        assert_eq!(prefs.len(), 1);
        assert_eq!(prefs[0].dimension, "prefs.tone");
    }

    #[test]
    fn rebuild_persists_contested_alternative() {
        let store = Store::open_in_memory().unwrap();
        for _ in 0..4 {
            store
                .append(&Event::signal(
                    "s",
                    "identity.role",
                    Direction::Supports,
                    "behavior",
                    Some(json!("builder")),
                ))
                .unwrap();
            store
                .append(&Event::signal(
                    "s",
                    "identity.role",
                    Direction::Supports,
                    "behavior",
                    Some(json!("leader")),
                ))
                .unwrap();
        }
        store.rebuild().unwrap();

        let claim = &store.read_facets(None).unwrap()[0];
        assert_eq!(claim.status, Status::Contested);
        assert!(claim.alternative.is_some());
    }

    #[test]
    fn apply_decay_lowers_volatile_confidence() {
        let store = Store::open_in_memory().unwrap();
        report(&store, "state.goal", json!("ship-m2"));
        store.rebuild().unwrap();
        let before = store.read_facets(None).unwrap()[0].confidence;

        store.apply_decay(Utc::now() + Duration::days(400)).unwrap();
        let after = store.read_facets(None).unwrap()[0].confidence;
        assert!(after < before);
    }

    #[test]
    fn apply_decay_if_due_runs_once_within_the_window() {
        let store = Store::open_in_memory().unwrap();
        report(&store, "state.goal", json!("ship-m5"));
        store.rebuild().unwrap();

        assert!(store.apply_decay_if_due(Duration::days(1)).unwrap());
        assert!(!store.apply_decay_if_due(Duration::days(1)).unwrap());
    }

    #[test]
    fn apply_decay_if_due_runs_when_no_marker_exists() {
        let store = Store::open_in_memory().unwrap();
        report(&store, "state.goal", json!("ship-m5"));
        store.rebuild().unwrap();

        assert!(store.apply_decay_if_due(Duration::days(1)).unwrap());
    }

    #[test]
    fn projection_recovers_after_being_dropped() {
        let store = Store::open_in_memory().unwrap();
        report(&store, "identity.role", json!("builder"));
        store.rebuild().unwrap();
        let expected = store.read_facets(None).unwrap();

        store.conn.execute("DELETE FROM claims", []).unwrap();
        assert!(store.read_facets(None).unwrap().is_empty());

        store.rebuild().unwrap();
        assert_eq!(store.read_facets(None).unwrap(), expected);
    }
}
