//! A store's declared schema, checked on every write (`h7/store_schema`).
//! An empty table stands for an empty list where a list is expected.

use serde_json::Value as Json;

use crate::services::api::StoreType;

/// `value` checked against `ty`, as it is kept: an empty object where a
/// list is expected becomes `[]`. The error names the field.
pub fn check(ty: &StoreType, value: &Json) -> Result<Json, String> {
    check_at(ty, value, "")
}

fn check_at(ty: &StoreType, value: &Json, at: &str) -> Result<Json, String> {
    let fail = |what: &str| {
        let found = found(value);
        if at.is_empty() {
            Err(format!("expected {what}, found {found}"))
        } else {
            Err(format!("{at}: expected {what}, found {found}"))
        }
    };
    match ty {
        StoreType::Atom {
            base,
            list,
            optional,
        } => {
            if value.is_null() {
                return if *optional {
                    Ok(Json::Null)
                } else {
                    fail(&describe(base, *list))
                };
            }
            if !*list {
                return if base_ok(base, value) {
                    Ok(value.clone())
                } else {
                    fail(&describe(base, false))
                };
            }
            let items: &[Json] = match value {
                Json::Array(items) => items,
                Json::Object(map) if map.is_empty() => &[],
                _ => return fail(&describe(base, true)),
            };
            for (i, item) in items.iter().enumerate() {
                if !base_ok(base, item) {
                    return Err(format!(
                        "{}[{}]: expected {}, found {}",
                        at,
                        i + 1,
                        describe(base, false),
                        found(item)
                    ));
                }
            }
            Ok(Json::Array(items.to_vec()))
        }
        StoreType::Table(fields) => {
            let Json::Object(map) = value else {
                return fail("a table");
            };
            if let Some(extra) = map.keys().find(|k| !fields.contains_key(*k)) {
                let at = join(at, extra);
                return Err(format!("{at}: not in the store's schema"));
            }
            let mut out = serde_json::Map::new();
            for (name, field) in fields {
                let item = map.get(name).unwrap_or(&Json::Null);
                let checked = check_at(field, item, &join(at, name))?;
                if !checked.is_null() {
                    out.insert(name.clone(), checked);
                }
            }
            Ok(Json::Object(out))
        }
    }
}

fn join(at: &str, name: &str) -> String {
    if at.is_empty() {
        name.to_string()
    } else {
        format!("{at}.{name}")
    }
}

fn base_ok(base: &str, value: &Json) -> bool {
    match base {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        // "any", and a base M2.1's parser would have refused.
        _ => true,
    }
}

fn describe(base: &str, list: bool) -> String {
    let one = match base {
        "string" => "a string",
        "number" => "a number",
        "boolean" => "a boolean",
        _ => "a value",
    };
    if list {
        format!("a list of {}s", one.trim_start_matches("a "))
    } else {
        one.to_string()
    }
}

fn found(value: &Json) -> &'static str {
    match value {
        Json::Null => "nothing",
        Json::Bool(_) => "a boolean",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "a list",
        Json::Object(_) => "a table",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    fn atom(base: &str, list: bool, optional: bool) -> StoreType {
        StoreType::Atom {
            base: base.into(),
            list,
            optional,
        }
    }

    fn title_state() -> StoreType {
        StoreType::Table(BTreeMap::from([
            ("title".into(), atom("string", false, false)),
            ("at_ms".into(), atom("number", false, false)),
            ("off".into(), atom("boolean", false, true)),
            ("tags".into(), atom("string", true, true)),
        ]))
    }

    #[test]
    fn a_value_that_fits_is_kept() {
        let ok = check(&title_state(), &json!({"title": "x", "at_ms": 3})).unwrap();
        assert_eq!(ok, json!({"title": "x", "at_ms": 3}));
        let ok = check(
            &title_state(),
            &json!({"title": "x", "at_ms": 3, "tags": {}}),
        )
        .unwrap();
        assert_eq!(ok, json!({"title": "x", "at_ms": 3, "tags": []}));
        assert_eq!(
            check(&atom("any", false, false), &json!([1, "a"])).unwrap(),
            json!([1, "a"])
        );
        assert_eq!(
            check(&atom("number", false, true), &Json::Null).unwrap(),
            Json::Null
        );
    }

    #[test]
    fn a_value_that_does_not_fit_names_the_field() {
        let cases = [
            (
                json!({"title": 1, "at_ms": 3}),
                "title: expected a string, found a number",
            ),
            (
                json!({"title": "x"}),
                "at_ms: expected a number, found nothing",
            ),
            (
                json!({"title": "x", "at_ms": 1, "extra": 1}),
                "extra: not in the store's schema",
            ),
            (
                json!({"title": "x", "at_ms": 1, "tags": ["a", 2]}),
                "tags[2]: expected a string, found a number",
            ),
            (json!("x"), "expected a table, found a string"),
        ];
        for (value, want) in cases {
            assert_eq!(check(&title_state(), &value).unwrap_err(), want, "{value}");
        }
        assert_eq!(
            check(&atom("number", true, false), &json!("x")).unwrap_err(),
            "expected a list of numbers, found a string"
        );
    }
}
