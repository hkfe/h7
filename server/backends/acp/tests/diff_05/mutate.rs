//! Mutations of fixture lines: fields dropped, keys and arrays reordered,
//! values of the wrong type, unknown kinds and methods. Lines are written
//! by hand here, so key order never depends on serde_json's features.

use serde_json::{Value, json};

/// One step from a value to one of its children.
#[derive(Debug, Clone)]
pub enum Seg {
    Key(String),
    Index(usize),
}

/// The path to every value under `value` (not `value` itself).
pub fn paths(value: &Value) -> Vec<Vec<Seg>> {
    let mut out = Vec::new();
    walk(value, &mut Vec::new(), &mut out);
    out
}

fn walk(value: &Value, at: &mut Vec<Seg>, out: &mut Vec<Vec<Seg>>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                at.push(Seg::Key(key.clone()));
                out.push(at.clone());
                walk(child, at, out);
                at.pop();
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter().enumerate() {
                at.push(Seg::Index(i));
                out.push(at.clone());
                walk(child, at, out);
                at.pop();
            }
        }
        _ => {}
    }
}

fn parent_mut<'a>(value: &'a mut Value, path: &[Seg]) -> Option<&'a mut Value> {
    let mut here = value;
    for seg in path {
        here = match (seg, here) {
            (Seg::Key(k), Value::Object(map)) => map.get_mut(k)?,
            (Seg::Index(i), Value::Array(items)) => items.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(here)
}

/// `value` without the field or item at `path`.
pub fn drop_at(value: &Value, path: &[Seg]) -> Value {
    let mut out = value.clone();
    let Some((last, parent)) = path.split_last() else {
        return out;
    };
    match (last, parent_mut(&mut out, parent)) {
        (Seg::Key(k), Some(Value::Object(map))) => {
            map.remove(k);
        }
        (Seg::Index(i), Some(Value::Array(items))) if *i < items.len() => {
            items.remove(*i);
        }
        _ => {}
    }
    out
}

/// `value` with `new` at `path`.
pub fn set_at(value: &Value, path: &[Seg], new: Value) -> Value {
    let mut out = value.clone();
    if let Some(slot) = parent_mut(&mut out, path) {
        *slot = new;
    }
    out
}

/// Values of every JSON type, for the wrong-type mutation.
pub fn wrong_types() -> Vec<Value> {
    vec![
        Value::Null,
        json!(0),
        json!(-1),
        json!(1.5),
        json!(u64::MAX),
        json!(true),
        json!(""),
        json!("x"),
        json!([]),
        json!({}),
        json!([{"type": "text", "text": "t"}]),
    ]
}

/// How a line is written.
#[derive(Debug, Clone, Copy)]
pub struct Order {
    pub reverse_keys: bool,
    pub reverse_arrays: bool,
}

/// `value` as one line of JSON, keys and items in `order`.
pub fn write(value: &Value, order: Order) -> String {
    let mut out = String::new();
    write_into(value, order, &mut out);
    out
}

fn write_into(value: &Value, order: Order, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            if order.reverse_keys {
                keys.reverse();
            }
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*key).clone()).to_string());
                out.push(':');
                write_into(&map[*key], order, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            let mut items: Vec<&Value> = items.iter().collect();
            if order.reverse_arrays {
                items.reverse();
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_into(item, order, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// `sessionUpdate` kinds 0.5 maps to nothing, or that are wrongly spelled.
pub fn unknown_kinds() -> Vec<Value> {
    vec![
        json!("x_unknown_update"),
        json!(""),
        json!("AGENT_MESSAGE_CHUNK"),
        json!("agent_message_chunk "),
        json!("user_message_chunk"),
        json!("config_option_update"),
        json!(7),
        Value::Null,
    ]
}

/// Methods that are not ACP's, or are ACP's in the wrong place.
pub fn other_methods() -> Vec<Value> {
    vec![
        json!("x/unknown"),
        json!("session/update"),
        json!("session/request_permission"),
        json!("session/prompt"),
        json!("terminal/create"),
        json!(""),
        json!(5),
        Value::Null,
    ]
}

/// A line with the mutations of the "unknown" class: its
/// `params.update.sessionUpdate` and its `method` each replaced, and a
/// method given to a reply.
pub fn unknowns(value: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if value["params"]["update"].is_object() {
        let path = [
            Seg::Key("params".into()),
            Seg::Key("update".into()),
            Seg::Key("sessionUpdate".into()),
        ];
        out.extend(
            unknown_kinds()
                .into_iter()
                .map(|kind| set_at(value, &path, kind)),
        );
    }
    if value.is_object() {
        for method in other_methods() {
            let mut changed = value.clone();
            changed["method"] = method;
            out.push(changed);
        }
    }
    out
}
