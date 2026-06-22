//! Append-only event log access.

use anyhow::Result;
use rusqlite::params;
use serde_json::Value;

use super::Store;
use crate::model::Event;
use crate::sql::Json;

const INSERT_EVENT: &str = "INSERT INTO events
    (event_id, subject_id, type, dimension, value, value_type, source, payload, direction, at)
 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";

const SELECT_EVENTS: &str = "SELECT
    event_id, subject_id, type, dimension, value, value_type, source, payload, direction, at
 FROM events ORDER BY id ASC";

impl Store {
    /// Appends an event. The log is immutable: rows are never updated or deleted.
    pub fn append(&self, event: &Event) -> Result<()> {
        self.conn.execute(
            INSERT_EVENT,
            params![
                event.event_id,
                event.subject_id,
                event.r#type,
                event.dimension,
                event.value.as_ref().map(Json),
                event.value_type,
                event.source,
                event.payload.as_ref().map(Json),
                event.direction,
                event.at,
            ],
        )?;
        Ok(())
    }

    /// Returns every event in insertion order (i.e. replay order).
    pub fn list_ordered(&self) -> Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(SELECT_EVENTS)?;
        let events = stmt
            .query_map([], |row| {
                Ok(Event {
                    event_id: row.get(0)?,
                    subject_id: row.get(1)?,
                    r#type: row.get(2)?,
                    dimension: row.get(3)?,
                    value: row.get::<_, Option<Json<Value>>>(4)?.map(|j| j.0),
                    value_type: row.get(5)?,
                    source: row.get(6)?,
                    payload: row.get::<_, Option<Json<Value>>>(7)?.map(|j| j.0),
                    direction: row.get(8)?,
                    at: row.get(9)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(events)
    }

    /// Number of events in the log.
    pub fn count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Direction, EventType, ValueType};
    use serde_json::json;

    #[test]
    fn append_then_list_preserves_order_and_fields() {
        let store = Store::open_in_memory().unwrap();
        store
            .append(&Event::claim_created(
                "s",
                "a",
                json!("first"),
                ValueType::Narrative,
            ))
            .unwrap();
        store
            .append(&Event::claim_created(
                "s",
                "b",
                json!(["x", "y"]),
                ValueType::Categorical,
            ))
            .unwrap();

        let events = store.list_ordered().unwrap();
        assert_eq!(store.count().unwrap(), 2);
        assert_eq!(events[0].dimension.as_deref(), Some("a"));
        assert_eq!(events[1].value, Some(json!(["x", "y"])));
        assert_eq!(events[1].value_type, Some(ValueType::Categorical));
    }

    #[test]
    fn round_trips_events_with_null_columns() {
        let store = Store::open_in_memory().unwrap();
        let event = Event {
            event_id: "evt_null".to_string(),
            subject_id: "s".to_string(),
            r#type: EventType::Signal,
            dimension: None,
            value: None,
            value_type: None,
            source: None,
            payload: Some(json!({"k": 1})),
            direction: None,
            at: "2026-01-01T00:00:00Z".to_string(),
        };
        store.append(&event).unwrap();

        let stored = store.list_ordered().unwrap();
        assert_eq!(stored, vec![event]);
    }

    #[test]
    fn round_trips_signal_direction() {
        let store = Store::open_in_memory().unwrap();
        let event = Event::signal("s", "prefs.tone", Direction::Contradicts, "behavior", None);
        store.append(&event).unwrap();

        let stored = store.list_ordered().unwrap();
        assert_eq!(stored[0].direction, Some(Direction::Contradicts));
        assert_eq!(stored[0].r#type, EventType::Signal);
    }
}
