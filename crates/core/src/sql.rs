//! `SQLite` (de)serialization helpers.
//!
//! [`Json`] persists any serde-compatible type in a `TEXT` column, and the macro
//! below maps string-valued enums to/from bare `TEXT` so the domain types stay
//! free of any persistence concern.

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::model::{Direction, EventType, Status, ValueType};

/// Newtype storing a serde value as JSON text.
pub(crate) struct Json<T>(pub(crate) T);

impl<T: Serialize> ToSql for Json<T> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        let text = serde_json::to_string(&self.0)
            .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
        Ok(ToSqlOutput::from(text))
    }
}

impl<T: DeserializeOwned> FromSql for Json<T> {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let text = value.as_str()?;
        serde_json::from_str(text)
            .map(Json)
            .map_err(|err| FromSqlError::Other(Box::new(err)))
    }
}

/// Maps `#[serde(rename_all = "snake_case")]` enums to a bare `TEXT` column.
macro_rules! impl_text_enum_sql {
    ($($enum:ty),+ $(,)?) => {$(
        impl ToSql for $enum {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                match serde_json::to_value(self) {
                    Ok(serde_json::Value::String(text)) => Ok(ToSqlOutput::from(text)),
                    _ => Err(rusqlite::Error::ToSqlConversionFailure(
                        "enum must serialize to a string".into(),
                    )),
                }
            }
        }

        impl FromSql for $enum {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                let text = value.as_str()?;
                serde_json::from_value(serde_json::Value::String(text.to_owned()))
                    .map_err(|err| FromSqlError::Other(Box::new(err)))
            }
        }
    )+};
}

impl_text_enum_sql!(ValueType, Status, EventType, Direction);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn enum_to_sql_emits_bare_text() {
        let out = EventType::ClaimCreated.to_sql().unwrap();
        assert_eq!(out, ToSqlOutput::from("claim_created".to_string()));
    }

    #[test]
    fn enum_from_sql_round_trips() {
        let parsed = <Status as FromSql>::column_result(ValueRef::Text(b"active")).unwrap();
        assert_eq!(parsed, Status::Active);
    }

    #[test]
    fn enum_from_sql_rejects_unknown_variant() {
        let parsed = <ValueType as FromSql>::column_result(ValueRef::Text(b"unknown"));
        assert!(parsed.is_err());
    }

    #[test]
    fn direction_round_trips() {
        let encoded = Direction::Contradicts.to_sql().unwrap();
        assert_eq!(encoded, ToSqlOutput::from("contradicts".to_string()));
        let decoded = <Direction as FromSql>::column_result(ValueRef::Text(b"supports")).unwrap();
        assert_eq!(decoded, Direction::Supports);
    }

    #[test]
    fn json_round_trips() {
        let wrapped = Json(json!({"a": [1, 2, 3]}));
        let encoded = wrapped.to_sql().unwrap();
        let ToSqlOutput::Owned(rusqlite::types::Value::Text(text)) = encoded else {
            panic!("expected owned text");
        };
        let decoded = <Json<Value> as FromSql>::column_result(ValueRef::Text(text.as_bytes()))
            .unwrap()
            .0;
        assert_eq!(decoded, json!({"a": [1, 2, 3]}));
    }

    #[test]
    fn json_from_sql_rejects_malformed_text() {
        let parsed = <Json<Value> as FromSql>::column_result(ValueRef::Text(b"{not json"));
        assert!(parsed.is_err());
    }
}
