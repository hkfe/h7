//! A plugin view's JSON tree as Plan 8's `tree.Value`, and the encoded
//! `tree.ViewSetEvent` / `tree.ViewRemovedEvent` payloads the plugin actor
//! appends to its log (spec 9.3: plugin UI is a replicated view node).
//!
//! `ValueMap.entries` is a `BTreeMap` (the generator sets `btree_map`), so
//! the encoded bytes are key-sorted whatever order serde_json keeps. View
//! payloads go into a hash-chained log; they must be deterministic.

use h7_services_api::pb::tree::{Value, ValueList, ValueMap, ViewRemovedEvent, ViewSetEvent};
use prost::Message;

/// The deepest `tree.view_set` payload a reader can decode. prost refuses a
/// message nested past 100 levels (`RECURSION_LIMIT`), counting each nested
/// message and each map entry as one; 96 leaves a margin. Task 14 must refuse
/// a render whose [`nesting`] is above this with a coded error
/// (`h7/bad_argument`, counted by the fault book) and never append it: bytes
/// in the hash-chained log are permanent, and an undecodable view would fail
/// the `tree.view_set` deriver on every redraw.
pub const MAX_NESTING: u32 = 96;

/// The largest encoded `tree.view_set` payload Task 14 may append (checked
/// on `view_set`'s output). Every redraw is a log entry; this keeps one far
/// below the store's 16 MiB frame limit.
pub const MAX_VIEW_BYTES: usize = 256 * 1024;

/// How deep `view_set(.., tree)` nests, in prost's decode units: the body
/// wrapper costs 4 (body `Value`, its `ValueMap`, the `tree` entry, the tree
/// `Value`), each JSON object level 3 (`ValueMap`, entry, `Value`), each array
/// level 2 (`ValueList`, `Value`), a scalar 0. The payload decodes when this
/// is at most [`MAX_NESTING`].
pub fn nesting(tree: &serde_json::Value) -> u32 {
    4 + depth(tree)
}

fn depth(v: &serde_json::Value) -> u32 {
    match v {
        serde_json::Value::Array(items) => 2 + items.iter().map(depth).max().unwrap_or(0),
        serde_json::Value::Object(m) => 3 + m.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// JSON to `tree.Value`. Null is the empty value; a number is `int` when it
/// fits an `i64`, `uint` when only a `u64` holds it, else `real`.
pub fn to_pb(v: &serde_json::Value) -> Value {
    let mut out = Value::default();
    match v {
        serde_json::Value::Null => {}
        serde_json::Value::Bool(b) => out.flag = Some(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.int = Some(i);
            } else if let Some(u) = n.as_u64() {
                out.uint = Some(u);
            } else {
                out.real = n.as_f64();
            }
        }
        serde_json::Value::String(s) => out.text = Some(s.clone()),
        serde_json::Value::Array(items) => {
            out.items = Some(ValueList {
                items: items.iter().map(to_pb).collect(),
            });
        }
        serde_json::Value::Object(m) => {
            out.dict = Some(ValueMap {
                entries: m.iter().map(|(k, v)| (k.clone(), to_pb(v))).collect(),
            });
        }
    }
    out
}

/// A view node's body: a dict `{place: text, order: real, tree}`.
pub fn body(place: &str, order: f64, tree: &serde_json::Value) -> Value {
    let entries = [
        (
            "place".to_string(),
            Value {
                text: Some(place.to_string()),
                ..Value::default()
            },
        ),
        (
            "order".to_string(),
            Value {
                real: Some(order),
                ..Value::default()
            },
        ),
        ("tree".to_string(), to_pb(tree)),
    ];
    Value {
        dict: Some(ValueMap {
            entries: entries.into_iter().collect(),
        }),
        ..Value::default()
    }
}

/// The encoded `tree.ViewSetEvent` for one surface.
pub fn view_set(
    surface: &str,
    title: &str,
    place: &str,
    order: f64,
    tree: &serde_json::Value,
) -> Vec<u8> {
    ViewSetEvent {
        surface: surface.into(),
        title: title.into(),
        body: Some(body(place, order, tree)),
    }
    .encode_to_vec()
}

/// The encoded `tree.ViewRemovedEvent` for one surface.
pub fn view_removed(surface: &str) -> Vec<u8> {
    ViewRemovedEvent {
        surface: surface.into(),
    }
    .encode_to_vec()
}
