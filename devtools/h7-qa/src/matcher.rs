//! Whether a message matches what a scenario expects.
//!
//! The expected value is a JSON subset of the message:
//!
//! - an object matches an object that has each of its keys, each matching;
//! - an array matches an array that starts with its elements, in order;
//!   `{"$all": [...]}` matches an array holding each element somewhere;
//! - `"*"` matches anything that is there;
//! - `"~text"` matches a string that contains `text`; `"~^text"` one that
//!   starts with it, `"~text$"` one that ends with it, `"~^text$"` only
//!   `text`;
//! - anything else must be equal (numbers by value: `1` matches `1.0`).
//!
//! Saved values (`$name`) are put in before matching (see [`substitute`]).

use std::collections::BTreeMap;

use serde_json::Value;

/// Why `actual` does not match `expected`, or `None` if it does: the
/// dotted path where they differ, and how.
pub fn mismatch(expected: &Value, actual: &Value) -> Option<String> {
    at(expected, actual, "")
}

/// Whether `actual` matches `expected`.
pub fn matches(expected: &Value, actual: &Value) -> bool {
    mismatch(expected, actual).is_none()
}

fn at(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    let here = || {
        if path.is_empty() {
            "the message".to_string()
        } else {
            path.to_string()
        }
    };
    match expected {
        Value::String(s) if s == "*" => None,
        Value::String(s) if s.starts_with('~') => {
            let want = s.strip_prefix('~').unwrap_or(s);
            let text = match actual {
                Value::String(a) => a.clone(),
                other => other.to_string(),
            };
            (!pattern(want, &text)).then(|| format!("{}: {text:?} is not {s:?}", here()))
        }
        Value::Object(want) if want.len() == 1 && want.contains_key("$all") => {
            let Some(items) = actual.as_array() else {
                return Some(format!("{}: {actual} is not an array", here()));
            };
            let Some(all) = want["$all"].as_array() else {
                return Some(format!("{}: $all takes an array", here()));
            };
            for (i, one) in all.iter().enumerate() {
                if !items.iter().any(|item| matches(one, item)) {
                    return Some(format!("{}: no element matches $all[{i}] {one}", here()));
                }
            }
            None
        }
        Value::Object(want) => {
            let Some(have) = actual.as_object() else {
                return Some(format!("{}: {actual} is not an object", here()));
            };
            for (key, value) in want {
                let path = join(path, key);
                match have.get(key) {
                    Some(got) => {
                        if let Some(why) = at(value, got, &path) {
                            return Some(why);
                        }
                    }
                    None => return Some(format!("{path}: missing")),
                }
            }
            None
        }
        Value::Array(want) => {
            let Some(have) = actual.as_array() else {
                return Some(format!("{}: {actual} is not an array", here()));
            };
            if have.len() < want.len() {
                return Some(format!(
                    "{}: {} element(s), {} expected",
                    here(),
                    have.len(),
                    want.len()
                ));
            }
            for (i, (value, got)) in want.iter().zip(have).enumerate() {
                if let Some(why) = at(value, got, &join(path, &i.to_string())) {
                    return Some(why);
                }
            }
            None
        }
        Value::Number(n) => {
            // Integers exactly; only when either is not one, as floats.
            let same = match (actual.as_i64(), n.as_i64(), actual.as_u64(), n.as_u64()) {
                (Some(a), Some(b), _, _) => a == b,
                (_, _, Some(a), Some(b)) => a == b,
                _ if n.is_f64() || actual.is_f64() => n.as_f64() == actual.as_f64(),
                _ => false,
            };
            (!same).then(|| format!("{}: {actual} is not {expected}", here()))
        }
        _ => (expected != actual).then(|| format!("{}: {actual} is not {expected}", here())),
    }
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

/// `~` patterns: contains, with `^` and `$` anchors.
fn pattern(pattern: &str, text: &str) -> bool {
    let (start, rest) = match pattern.strip_prefix('^') {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    let (end, core) = match rest.strip_suffix('$') {
        Some(core) => (true, core),
        None => (false, rest),
    };
    match (start, end) {
        (true, true) => text == core,
        (true, false) => text.starts_with(core),
        (false, true) => text.ends_with(core),
        (false, false) => text.contains(core),
    }
}

/// The value at dotted `path` (`result.session.session_id`, `events.0`).
pub fn get<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(value);
    }
    path.split('.').try_fold(value, |value, key| match value {
        Value::Object(map) => map.get(key),
        Value::Array(items) => key.parse::<usize>().ok().and_then(|i| items.get(i)),
        _ => None,
    })
}

/// `value` with saved values put in: a string that is exactly `$name` is
/// that value (of any JSON type); `${name}` inside a longer string is its
/// text. A name nobody saved is an error.
pub fn substitute(value: &Value, saved: &BTreeMap<String, Value>) -> Result<Value, String> {
    substitute_with(value, saved, false)
}

/// In the REPL, a whole `${name}` also keeps its JSON type and `$WORK`
/// can appear inside a string.
pub fn substitute_line(value: &Value, saved: &BTreeMap<String, Value>) -> Result<Value, String> {
    substitute_with(value, saved, true)
}

fn substitute_with(
    value: &Value,
    saved: &BTreeMap<String, Value>,
    repl: bool,
) -> Result<Value, String> {
    Ok(match value {
        Value::String(s) => {
            if repl
                && let Some(name) = s.strip_prefix("${").and_then(|s| s.strip_suffix('}'))
                && let Some(value) = saved.get(name)
            {
                return Ok(value.clone());
            }
            if repl && s.contains("$WORK") {
                return interpolate(&s.replace("$WORK", "${WORK}"), saved).map(Value::String);
            }
            if let Some(name) = s.strip_prefix('$')
                && !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                return (saved.get(name).cloned())
                    .ok_or_else(|| format!("${name} was never saved"));
            }
            Value::String(interpolate(s, saved)?)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| substitute_with(v, saved, repl))
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| Ok((k.clone(), substitute_with(v, saved, repl)?)))
                .collect::<Result<_, String>>()?,
        ),
        other => other.clone(),
    })
}

fn interpolate(text: &str, saved: &BTreeMap<String, Value>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            return Err(format!("unclosed ${{ in {text:?}"));
        };
        let name = &after[..end];
        let value = (saved.get(name)).ok_or_else(|| format!("${{{name}}} was never saved"))?;
        match value {
            Value::String(s) => out.push_str(s),
            other => out.push_str(&other.to_string()),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn a_subset_matches_and_a_missing_key_does_not() {
        let actual = json!({"type":"ok","id":3,"result":{"handled":true,"extra":1}});
        assert!(matches(
            &json!({"type":"ok","result":{"handled":true}}),
            &actual
        ));
        let why = mismatch(&json!({"result":{"missing":1}}), &actual).unwrap();
        assert_eq!(why, "result.missing: missing");
        assert!(!matches(&json!({"result":{"handled":false}}), &actual));
    }

    #[test]
    fn star_matches_anything_that_is_there() {
        let actual = json!({"a":null,"b":[1]});
        assert!(matches(&json!({"a":"*","b":"*"}), &actual));
        assert!(!matches(&json!({"c":"*"}), &actual));
    }

    #[test]
    fn tilde_matches_text_with_anchors() {
        let actual = json!({"m":"h7-server speaks protocol 6"});
        assert!(matches(&json!({"m":"~speaks protocol"}), &actual));
        assert!(matches(&json!({"m":"~^h7-server"}), &actual));
        assert!(matches(&json!({"m":"~protocol 6$"}), &actual));
        assert!(!matches(&json!({"m":"~^speaks"}), &actual));
        assert!(matches(&json!({"n":"~^4"}), &json!({"n":42})));
    }

    #[test]
    fn a_malformed_all_and_close_big_integers_do_not_match() {
        assert!(!matches(&json!({"k":{"$all":"x"}}), &json!({"k":[1]})));
        let big = json!(9_007_199_254_740_993_u64);
        assert!(!matches(&json!(9_007_199_254_740_992_u64), &big));
        assert!(matches(&json!(9_007_199_254_740_993_u64), &big));
        assert!(matches(&json!(1.5), &json!(1.5)));
    }

    #[test]
    fn arrays_match_by_prefix_unless_all() {
        let actual = json!({"k":["a","b","c"]});
        assert!(matches(&json!({"k":["a","b"]}), &actual));
        assert!(!matches(&json!({"k":["b"]}), &actual));
        assert!(matches(&json!({"k":{"$all":["c","a"]}}), &actual));
        assert!(!matches(&json!({"k":{"$all":["d"]}}), &actual));
    }

    #[test]
    fn numbers_match_by_value() {
        assert!(matches(&json!({"n":1}), &json!({"n":1.0})));
        assert!(!matches(&json!({"n":1}), &json!({"n":"1"})));
    }

    #[test]
    fn saved_values_go_in_whole_or_as_text() {
        let mut saved = BTreeMap::new();
        saved.insert("sid".to_string(), json!("s1-2"));
        saved.insert("n".to_string(), json!(7));
        let sent = json!({"session_id":"$sid","count":"$n","text":"in ${sid} at ${n}","x":"$"});
        let got = substitute(&sent, &saved).unwrap();
        assert_eq!(
            got,
            json!({"session_id":"s1-2","count":7,"text":"in s1-2 at 7","x":"$"})
        );
        assert!(substitute(&json!("$nope"), &saved).is_err());
        saved.insert("WORK".into(), json!(r"C:\work"));
        assert_eq!(
            substitute_line(&json!(["${n}", "in $WORK at ${n}"]), &saved).unwrap(),
            json!([7, r"in C:\work at 7"])
        );
    }

    #[test]
    fn dotted_paths_reach_into_objects_and_arrays() {
        let value = json!({"result":{"sessions":[{"id":"a"}]}});
        assert_eq!(get(&value, "result.sessions.0.id"), Some(&json!("a")));
        assert_eq!(get(&value, "result.nope"), None);
        assert_eq!(get(&value, ""), Some(&value));
    }
}
