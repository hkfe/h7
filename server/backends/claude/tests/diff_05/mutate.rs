//! Mutations of recorded lines: what a newer, older or broken Claude Code
//! could write instead. Each is deterministic for a seed, so a failing
//! case shrinks and replays.

use serde_json::{Value, json};

/// A small seeded generator (splitmix64): mutations need many choices and
/// must replay from one `u64`.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `n` (`n` > 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i + 1);
            items.swap(i, j);
        }
    }
}

/// One step into a JSON value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Key(String),
    Index(usize),
}

/// Every path in `value` (the root excluded), parents before children.
pub fn paths(value: &Value) -> Vec<Vec<Step>> {
    fn walk(value: &Value, here: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    here.push(Step::Key(key.clone()));
                    out.push(here.clone());
                    walk(child, here, out);
                    here.pop();
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    here.push(Step::Index(i));
                    out.push(here.clone());
                    walk(child, here, out);
                    here.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &mut Vec::new(), &mut out);
    out
}

pub fn get<'a>(value: &'a Value, path: &[Step]) -> Option<&'a Value> {
    let mut here = value;
    for step in path {
        here = match step {
            Step::Key(key) => here.as_object()?.get(key)?,
            Step::Index(i) => here.as_array()?.get(*i)?,
        };
    }
    Some(here)
}

pub fn get_mut<'a>(value: &'a mut Value, path: &[Step]) -> Option<&'a mut Value> {
    let mut here = value;
    for step in path {
        here = match step {
            Step::Key(key) => here.as_object_mut()?.get_mut(key)?,
            Step::Index(i) => here.as_array_mut()?.get_mut(*i)?,
        };
    }
    Some(here)
}

/// `value` without what `path` names (an object key, or an array item).
pub fn drop_path(value: &mut Value, path: &[Step]) {
    let Some((last, parent)) = path.split_last() else {
        return;
    };
    let Some(parent) = get_mut(value, parent) else {
        return;
    };
    match (last, parent) {
        (Step::Key(key), Value::Object(map)) => {
            map.remove(key);
        }
        (Step::Index(i), Value::Array(items)) if *i < items.len() => {
            items.remove(*i);
        }
        _ => {}
    }
}

/// Values of every JSON type, odd ones included, to put where another
/// type was.
pub fn odd_values() -> Vec<Value> {
    vec![
        Value::Null,
        json!(true),
        json!(false),
        json!(0),
        json!(-1),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(1.5),
        json!(-0.0),
        json!(1e308),
        json!(""),
        json!(" "),
        json!("x"),
        json!("\u{0}\u{feff}\u{1F600}"),
        json!([]),
        json!([null]),
        json!({}),
        json!({"type": "text"}),
    ]
}

fn kind(value: &Value) -> u8 {
    match value {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}

/// The odd values of another type than `value`'s.
pub fn wrong_types(value: &Value) -> Vec<Value> {
    (odd_values().into_iter())
        .filter(|v| kind(v) != kind(value))
        .collect()
}

/// `value` as JSON text with each object's keys in an order `rng` picks.
pub fn shuffled_text(value: &Value, rng: &mut Rng) -> String {
    let mut out = String::new();
    write_shuffled(value, rng, &mut out);
    out
}

fn write_shuffled(value: &Value, rng: &mut Rng, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            rng.shuffle(&mut keys);
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                write_shuffled(&map[key], rng, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_shuffled(item, rng, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Type names: ones no Claude Code writes, and every real one (so a
/// mutation can put a real type in the wrong place). The known ones must
/// stay: `random_values_in_known_shapes_match` draws from this list.
pub const TYPE_NAMES: &[&str] = &[
    "",
    "unknown_kind",
    "Assistant",
    "assistant ",
    "system\u{0}",
    "stream_event",
    "result",
    "user",
    "assistant",
    "system",
    "control_request",
    "control_response",
    "control_cancel_request",
    "tool_progress",
    "rate_limit_event",
    "keep_alive",
    "\u{1F600}",
];

/// Subtype names, unknown and every real one (see [`TYPE_NAMES`]).
pub const SUBTYPE_NAMES: &[&str] = &[
    "",
    "init",
    "compact_boundary",
    "task_notification",
    "notification",
    "success",
    "error",
    "can_use_tool",
    "hook_callback",
    "initialize",
    "set_model",
    "error_max_turns",
    "brand_new_subtype",
];

/// Content blocks of kinds the parsers do not know (and odd known ones).
pub fn odd_blocks() -> Vec<Value> {
    vec![
        json!({"type": "server_tool_use", "id": "srv_1", "name": "web_search", "input": {"q": "x"}}),
        json!({"type": "web_search_tool_result", "tool_use_id": "srv_1", "content": []}),
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}}),
        json!({"type": "document", "source": {}}),
        json!({"type": "mcp_tool_use", "id": "m1", "name": "x", "server_name": "s", "input": {}}),
        json!({"type": "container_upload"}),
        json!({"type": "text"}),
        json!({"type": "tool_use"}),
        json!({"type": "tool_result"}),
        json!({"type": "thinking", "signature": "s"}),
        json!({"type": "redacted_thinking", "data": "x"}),
        json!({"text": "no type"}),
        json!("a bare string"),
        json!(null),
        json!(42),
    ]
}

/// Raw JSON string bodies (between the quotes) with escapes a JavaScript
/// writer can make: lone and paired surrogates, escaped backslashes.
pub const RAW_STRINGS: &[&str] = &[
    r"\ud83d",
    r"\udc00",
    r"\uD83D",
    r"\ud83d\ude00",
    r"\ude00\ud83d",
    r"\\ud83d",
    r"\\\ud83d",
    r"\ud83dx",
    r"\ud83d\u0041",
    r"\ud83d\ud83d",
    r"\u0000",
    r"\ud8",
    r"a\ud83d",
];

/// The mutations one line can get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    DropField,
    ReorderKeys,
    ReorderArray,
    Truncate,
    UnknownType,
    UnknownSubtype,
    UnknownBlock,
    ParentNull,
    ParentMissing,
    ParentOther,
    WrongType,
    RawString,
    Crlf,
    Bom,
    Whitespace,
}

pub const KINDS: [Kind; 15] = [
    Kind::DropField,
    Kind::ReorderKeys,
    Kind::ReorderArray,
    Kind::Truncate,
    Kind::UnknownType,
    Kind::UnknownSubtype,
    Kind::UnknownBlock,
    Kind::ParentNull,
    Kind::ParentMissing,
    Kind::ParentOther,
    Kind::WrongType,
    Kind::RawString,
    Kind::Crlf,
    Kind::Bom,
    Kind::Whitespace,
];

/// `line` with one `kind` mutation chosen by `rng`. A line that is not
/// JSON gets only the byte-level ones.
pub fn mutate(line: &str, kind: Kind, rng: &mut Rng) -> Vec<u8> {
    match kind {
        Kind::Truncate => {
            let bytes = line.as_bytes();
            return bytes[..rng.below(bytes.len() + 1)].to_vec();
        }
        Kind::Crlf => return format!("{line}\r").into_bytes(),
        Kind::Bom => return format!("\u{feff}{line}").into_bytes(),
        Kind::Whitespace => {
            let pad = *rng.pick(&[" ", "\t", "  \t ", "\u{a0}", "\u{2028}", "\u{b}"]);
            return format!("{pad}{line}{pad}").into_bytes();
        }
        _ => {}
    }
    let Ok(mut value) = serde_json::from_str::<Value>(line) else {
        return line.as_bytes().to_vec();
    };
    match kind {
        Kind::DropField => {
            let all = paths(&value);
            if !all.is_empty() {
                drop_path(&mut value, rng.pick(&all));
            }
        }
        Kind::ReorderKeys => return shuffled_text(&value, rng).into_bytes(),
        Kind::ReorderArray => {
            let arrays: Vec<Vec<Step>> = (paths(&value).into_iter())
                .filter(|p| get(&value, p).and_then(|v| v.as_array().map(Vec::len)) >= Some(2))
                .collect();
            if !arrays.is_empty() {
                let path = rng.pick(&arrays).clone();
                if let Some(Value::Array(items)) = get_mut(&mut value, &path) {
                    let mut moved = std::mem::take(items);
                    rng.shuffle(&mut moved);
                    *items = moved;
                }
            }
        }
        Kind::UnknownType | Kind::UnknownSubtype => {
            let key = if kind == Kind::UnknownType {
                "type"
            } else {
                "subtype"
            };
            let names = if kind == Kind::UnknownType {
                TYPE_NAMES
            } else {
                SUBTYPE_NAMES
            };
            let mut at: Vec<Vec<Step>> = (paths(&value).into_iter())
                .filter(|p| p.last() == Some(&Step::Key(key.into())))
                .collect();
            at.push(vec![Step::Key(key.into())]);
            let path = rng.pick(&at).clone();
            let name = Value::String((*rng.pick(names)).into());
            set(&mut value, &path, name);
        }
        Kind::UnknownBlock => {
            let block = rng.pick(&odd_blocks()).clone();
            let content = (value.get_mut("message"))
                .and_then(|m| m.get_mut("content"))
                .and_then(Value::as_array_mut);
            match content {
                Some(blocks) if !blocks.is_empty() && rng.below(2) == 0 => {
                    let at = rng.below(blocks.len());
                    if let Some(slot) = blocks[at].get_mut("type") {
                        *slot = json!(rng.pick(&["server_tool_use", "image", "brand_new", ""]));
                    } else {
                        blocks[at] = block;
                    }
                }
                Some(blocks) => {
                    let at = rng.below(blocks.len() + 1);
                    blocks.insert(at, block);
                }
                None => {
                    if let Some(message) = value.get_mut("message").and_then(Value::as_object_mut) {
                        message.insert("content".into(), json!([block]));
                    }
                }
            }
        }
        Kind::ParentNull => set(
            &mut value,
            &[Step::Key("parent_tool_use_id".into())],
            Value::Null,
        ),
        Kind::ParentMissing => {
            if let Some(map) = value.as_object_mut() {
                map.remove("parent_tool_use_id");
            }
        }
        Kind::ParentOther => {
            let parent = rng
                .pick(&[
                    json!("toolu_task1"),
                    json!("toolu_other"),
                    json!(""),
                    json!(7),
                    json!(true),
                    json!({}),
                    json!(["toolu_task1"]),
                ])
                .clone();
            set(
                &mut value,
                &[Step::Key("parent_tool_use_id".into())],
                parent,
            );
        }
        Kind::WrongType => {
            let all = paths(&value);
            if !all.is_empty() {
                let path = rng.pick(&all).clone();
                if let Some(slot) = get_mut(&mut value, &path) {
                    let options = wrong_types(slot);
                    *slot = rng.pick(&options).clone();
                }
            }
        }
        Kind::RawString => return raw_string(&value, rng).into_bytes(),
        Kind::Truncate | Kind::Crlf | Kind::Bom | Kind::Whitespace => {}
    }
    value.to_string().into_bytes()
}

/// Sets `path` in `value`, making the last object level if it is missing;
/// a path through a non-object changes nothing.
pub fn set(value: &mut Value, path: &[Step], new: Value) {
    let Some((last, parent)) = path.split_last() else {
        *value = new;
        return;
    };
    match (last, get_mut(value, parent)) {
        (Step::Key(key), Some(Value::Object(map))) => {
            map.insert(key.clone(), new);
        }
        (Step::Index(i), Some(Value::Array(items))) if *i < items.len() => items[*i] = new,
        _ => {}
    }
}

/// `value` as text with one string (a value or a key) written as one of
/// [`RAW_STRINGS`], spliced in at its start, middle or end.
fn raw_string(value: &Value, rng: &mut Rng) -> String {
    const MARK: &str = "\u{1}H7MARK\u{1}";
    let mut value = value.clone();
    let strings: Vec<Vec<Step>> = (paths(&value).into_iter())
        .filter(|p| get(&value, p).is_some_and(Value::is_string))
        .collect();
    let raw = *rng.pick(RAW_STRINGS);
    if strings.is_empty() {
        return value.to_string();
    }
    let path = rng.pick(&strings).clone();
    if let Some(Value::String(text)) = get_mut(&mut value, &path) {
        let at = match rng.below(3) {
            0 => 0,
            1 => text.len(),
            _ => (0..=text.len() / 2)
                .rev()
                .find(|&i| text.is_char_boundary(i))
                .unwrap_or(0),
        };
        text.insert_str(at, MARK);
    }
    let marked = Value::String(MARK.into()).to_string();
    let marked = &marked[1..marked.len() - 1];
    value.to_string().replacen(marked, raw, 1)
}
