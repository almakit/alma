//! Integration tests for event-log replay and projection rebuilding.

use std::path::PathBuf;

use alma_core::model::{Direction, Event, ValueType};
use alma_core::Store;
use serde_json::json;

fn sample_events() -> Vec<Event> {
    vec![
        Event::claim_created(
            "subj",
            "identity.role",
            json!("builder"),
            ValueType::Narrative,
        ),
        Event::claim_created("subj", "prefs.tone", json!("direct"), ValueType::Narrative),
        Event::signal(
            "subj",
            "identity.role",
            Direction::Supports,
            "behavior",
            None,
        ),
    ]
}

fn seeded_in_memory() -> Store {
    let store = Store::open_in_memory().unwrap();
    for event in sample_events() {
        store.append(&event).unwrap();
    }
    store.rebuild().unwrap();
    store
}

fn temp_db_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name)
}

#[test]
fn replay_is_deterministic() {
    let store = seeded_in_memory();
    let first = store.read_facets(None).unwrap();
    store.rebuild().unwrap();
    let second = store.read_facets(None).unwrap();
    assert_eq!(first, second);
}

#[test]
fn rebuild_does_not_touch_the_log() {
    let store = seeded_in_memory();
    let before = store.count().unwrap();
    store.rebuild().unwrap();
    assert_eq!(store.count().unwrap(), before);
}

#[test]
fn data_persists_across_reopen() {
    let path = temp_db_path("persist.db");
    let _ = std::fs::remove_file(&path);

    {
        let store = Store::open(&path).unwrap();
        for event in sample_events() {
            store.append(&event).unwrap();
        }
        store.rebuild().unwrap();
    }

    let reopened = Store::open(&path).unwrap();
    assert_eq!(reopened.count().unwrap(), 3);
    reopened.rebuild().unwrap();
    let claims = reopened.read_facets(None).unwrap();
    assert_eq!(claims.len(), 2);

    let _ = std::fs::remove_file(&path);
}
