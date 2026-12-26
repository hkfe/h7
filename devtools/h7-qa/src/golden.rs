//! Golden captures: what v1 shows for a scenario, kept so a refactor can
//! be checked against it (spec §22.2).
//!
//! ```text
//! h7-qa golden [DIR] [--check [--out DIR]] [--repeat N] [--server BIN] [--filter TEXT]
//! ```
//!
//! DIR (default `qa/golden`) holds `scenarios/<area>/<name>.toml`. Each
//! scenario runs as `h7-qa run` runs it, but waits for the clients to be
//! quiet before each step that sends and after the last. What every client
//! got is written to `v1/<area>/<name>.jsonl`, client by client and step
//! by step (see [`client_lines`]), with paths, ids and clock readings made
//! stable; `v1/<area>/<name>.txt` is a text render of the same lines. The
//! TUI's render of a scenario is `v1/<area>/<name>.snap`, written by
//! `clients/tui/snap/golden.ts`.
//!
//! `--check` writes nothing: it captures again and exits 1 when a file
//! differs from the one on disk, or (with no `--filter`) when a capture
//! in `v1/` has no scenario. `--repeat N` captures each scenario N times
//! and fails when two differ (capturing again, it then writes nothing).
//! With `--check`, `--out DIR` keeps what the
//! check captured there, as `v1/` would have it (a capture that differed
//! from the first as `<name>.run<N>.jsonl`), to see or commit; it may not
//! be `v1/` or in `scenarios/`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::runner::{self, Got, Options};
use crate::scenario;
use crate::spawn::Bins;

const USAGE: &str =
    "usage: h7-qa golden [DIR] [--check [--out DIR]] [--repeat N] [--server BIN] [--filter TEXT]";

/// What a capture keeps of what a client got, each with the index of the
/// message it stands at: events, UI pieces (a `ui.load` reply's too, as
/// the TUI shows them), and transcripts (a `session.open` reply's, and a
/// `session.agent` reply's with its `agent`; their pages put together as
/// the TUI does: after a reply with `more`, the `transcript` messages
/// with its id carry the earlier events).
pub fn kept(messages: &[Value]) -> Vec<(usize, Value)> {
    let mut out: Vec<(usize, Value)> = Vec::new();
    // A reply with `more`, by request id: its line in `out`, and the
    // earlier events so far.
    let mut paged: BTreeMap<String, (usize, Vec<Value>)> = BTreeMap::new();
    for (i, message) in messages.iter().enumerate() {
        match message["type"].as_str() {
            Some("event" | "ui") => out.push((i, message.clone())),
            Some("transcript") => {
                let id = message["id"].to_string();
                let Some((line, earlier)) = paged.get_mut(&id) else {
                    out.push((i, message.clone()));
                    continue;
                };
                earlier.extend(message["events"].as_array().cloned().unwrap_or_default());
                if message["last"] == true {
                    let line = *line;
                    let mut events = std::mem::take(earlier);
                    paged.remove(&id);
                    let reply = &mut out[line].1;
                    events.extend(reply["events"].as_array().cloned().unwrap_or_default());
                    reply["events"] = Value::Array(events);
                    reply["last"] = Value::Bool(true);
                }
            }
            Some("ok") => {
                let result = &message["result"];
                for item in result["pieces"].as_array().into_iter().flatten() {
                    let piece =
                        json!({"type": "ui", "ui_id": item["ui_id"], "piece": item["piece"]});
                    out.push((i, piece));
                }
                let mut line = if let Some(events) = result["transcript"].as_array() {
                    json!({
                        "type": "transcript",
                        "session_id": result["session"]["session_id"],
                        "events": events,
                    })
                } else if let (Some(agent), Some(events)) =
                    (result.get("agent"), result["events"].as_array())
                {
                    json!({"type": "transcript", "agent": agent, "events": events})
                } else {
                    continue;
                };
                let more = result["more"] == true;
                if more {
                    paged.insert(message["id"].to_string(), (out.len(), Vec::new()));
                }
                line["last"] = Value::Bool(!more);
                out.push((i, line));
            }
            _ => {}
        }
    }
    out
}

/// Stable names for strings that change from run to run.
#[derive(Default)]
pub struct Names {
    seen: BTreeMap<String, String>,
}

impl Names {
    fn of(&mut self, id: &str) -> String {
        let next = self.seen.len() + 1;
        (self.seen.entry(id.to_string()))
            .or_insert_with(|| format!("<id {next}>"))
            .clone()
    }
}

/// Stable names for UI ids (`<ui n>`), in the order they are written: one
/// piece sent again (a replay) keeps its name, as the TUI knows it again.
#[derive(Default)]
pub struct UiNames {
    seen: BTreeMap<String, String>,
}

impl UiNames {
    fn of(&mut self, id: &Value) -> Value {
        let next = self.seen.len() + 1;
        let id = id.as_str().map_or_else(|| id.to_string(), str::to_string);
        Value::from(
            (self.seen.entry(id))
                .or_insert_with(|| format!("<ui {next}>"))
                .clone(),
        )
    }
}

/// `message` with the sandbox's paths, ids and clock readings made stable.
/// `paths` are a placeholder and the path it stands for.
pub fn normalize(message: &Value, paths: &[(&str, String)], names: &mut Names) -> Value {
    let mut out = stable(message, paths, names);
    // A snapshot of the thread: whether it is busy at that moment, and
    // how many changes came before it, race with the turn and the
    // plugins (the `status` events say busy in order).
    if out["event"]["kind"] == "session_updated"
        && let Some(session) = out["event"]["session"].as_object_mut()
    {
        session.remove("busy");
        session.remove("rev");
    }
    // A request's id says nothing about what was shown.
    if let Some(object) = out.as_object_mut()
        && message["type"] == "transcript"
    {
        object.remove("id");
    }
    // Sorted again: with `preserve_order` a removal moves the last key.
    sorted(&out)
}

fn stable(value: &Value, paths: &[(&str, String)], names: &mut Names) -> Value {
    match value {
        Value::String(text) => Value::String(ids(&with_placeholders(text, paths), names)),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| stable(v, paths, names)).collect())
        }
        Value::Object(object) => {
            let kind = object.get("kind").and_then(Value::as_str);
            // Keys in sorted order, both ways: serde_json keeps insertion
            // order when any crate in the build turns on its
            // `preserve_order` feature (the `anthropic` SDK does), and the
            // golden text and the `<id N>` numbering must not depend on
            // which packages a build has.
            let mut entries: Vec<(&String, &Value)> = object.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let mut out = BTreeMap::new();
            for (k, v) in entries {
                let v = if v.is_number() && is_clock(k, kind) {
                    Value::from(0)
                } else {
                    stable(v, paths, names)
                };
                out.insert(ids(&with_placeholders(k, paths), names), v);
            }
            Value::Object(out.into_iter().collect::<Map<String, Value>>())
        }
        other => other.clone(),
    }
}

/// A key whose number, in an object of `kind`, is a clock reading or a
/// time the server measured. Other times (a turn's `duration_ms`, from
/// the fixture; an animation's `delay_ms`) stay: a change there is real.
fn is_clock(key: &str, kind: Option<&str>) -> bool {
    matches!(key, "since_ms" | "started_at" | "ended_at" | "updated_at")
        || (key == "duration_ms" && kind == Some("thinking"))
}

/// `text` with each sandbox path, in any case and with either slash, as
/// its placeholder, and `/` between the names after it (to [`path_end`]).
/// Windows' long-path prefixes (`\\?\`, `\\?\UNC\`) go first.
fn with_placeholders(text: &str, paths: &[(&str, String)]) -> String {
    let mut text = text.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "");
    let mut paths: Vec<&(&str, String)> = paths.iter().filter(|(_, p)| !p.is_empty()).collect();
    paths.sort_by_key(|(_, p)| std::cmp::Reverse(p.len()));
    for (placeholder, path) in paths {
        let want = path.replace('\\', "/").to_ascii_lowercase();
        loop {
            let folded = text.replace('\\', "/").to_ascii_lowercase();
            let Some(at) = folded.find(&want) else {
                break;
            };
            let after = at + want.len();
            let tail_end = path_end(&text, after);
            let tail = text[after..tail_end].replace('\\', "/");
            text = format!("{}{placeholder}{tail}{}", &text[..at], &text[tail_end..]);
        }
    }
    text
}

/// Where a path that goes on at `from` ends: at a quote, a bracket or
/// other white space, or at a space unless one of the next few words has a
/// `\` (a folder with spaces in its name: `My Nice Folder\a.txt`). A word
/// that starts a path of its own (`C:\x`, `\x`) ends the look.
fn path_end(text: &str, from: usize) -> usize {
    /// The most words a folder name with spaces may have after its first.
    const WORDS: usize = 4;
    let stop = |c: char| c.is_whitespace() || "\"'`<>|()[]{}".contains(c);
    let word = |at: usize| text[at..].find(stop).map_or(text.len(), |n| at + n);
    let starts_path = |w: &str| {
        let b = w.as_bytes();
        w.starts_with(['\\', '/']) || (b.len() > 2 && b[1] == b':' && b[0].is_ascii_alphabetic())
    };
    let mut end = word(from);
    'more: loop {
        let mut at = end;
        for _ in 0..WORDS {
            if !text[at..].starts_with(' ') {
                break 'more;
            }
            let next = word(at + 1);
            let w = &text[at + 1..next];
            if w.is_empty() || starts_path(w) {
                break 'more;
            }
            at = next;
            if w.contains('\\') {
                end = at;
                continue 'more;
            }
        }
        break;
    }
    end
}

/// `text` with each UUID in it as its stable name.
fn ids(text: &str, names: &mut Names) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(id) = text.get(i..i + 36).filter(|s| is_uuid(s)) {
            out.push_str(&names.of(id));
            i += 36;
        } else {
            let c = text[i..].chars().next().unwrap_or_default();
            out.push(c);
            i += c.len_utf8().max(1);
        }
    }
    out
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && (s.bytes().enumerate()).all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// The thread list a client was told of (`sessions_changed`), folded as
/// the TUI folds it (`sessionsChanged` in `clients/tui/src/state/app.ts`):
/// a `full` message starts it again; each thread keeps the record with
/// the highest `rev`; then the `removed` ids go, and a later record of
/// one is refused.
#[derive(Default)]
struct Threads {
    records: BTreeMap<String, Value>,
    gone: BTreeSet<String>,
}

impl Threads {
    fn fold(&mut self, message: &Value) {
        if message["full"] == true {
            self.records.clear();
            self.gone.clear();
        }
        for record in message["sessions"].as_array().into_iter().flatten() {
            let id = record["session_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let rev = |r: &Value| r["rev"].as_u64().unwrap_or_default();
            if !self.gone.contains(&id)
                && (self.records.get(&id)).is_none_or(|old| rev(old) <= rev(record))
            {
                self.records.insert(id, record.clone());
            }
        }
        for id in message["removed"].as_array().into_iter().flatten() {
            let id = id.as_str().unwrap_or_default();
            self.records.remove(id);
            self.gone.insert(id.to_string());
        }
    }

    /// The list as a `threads` line, by session id; a record's `rev`
    /// (how many changes came before it) is left out.
    fn line(&self) -> Value {
        let sessions: Vec<Value> = (self.records.values())
            .map(|record| {
                let mut record = record.clone();
                if let Some(object) = record.as_object_mut() {
                    object.remove("rev");
                }
                record
            })
            .collect();
        json!({"type": "threads", "sessions": sessions})
    }
}

/// One client's lines, step by step. What it got before a step that sent
/// (the runner waits for quiet clients there) belongs to the steps before,
/// so each step's lines follow a `step` line, in order (see [`arrange`]).
/// A step ends with the thread list the client was told of, when it
/// changed in that step (a `threads` line).
pub fn client_lines(got: &Got, paths: &[(&str, String)], names: &mut Names) -> Vec<Value> {
    let lines = kept(&got.messages);
    let mut starts = vec![(0, 0)];
    starts.extend(got.marks.iter().copied());
    let mut out = Vec::new();
    let mut ui = UiNames::default();
    let mut shown = Shown::new();
    let mut threads = Threads::default();
    let mut told = Value::Null;
    // One set of names for every list compared: a chat id that changed
    // is a change.
    let mut compared = Names::default();
    for (k, &(step, start)) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(usize::MAX, |&(_, end)| end);
        let mine = (lines.iter())
            .filter(|(i, _)| (start..end).contains(i))
            .map(|(_, line)| line.clone())
            .collect();
        for message in (got.messages.iter().enumerate())
            .filter(|(i, _)| (start..end).contains(i))
            .map(|(_, m)| m)
            .filter(|m| m["type"] == "sessions_changed")
        {
            threads.fold(message);
        }
        // Arranged first: an id only in a state left out takes no name.
        let mut arranged = arrange(mine, &mut ui, &mut shown);
        // Compared with its clock readings zeroed: only a reading changed
        // is no change.
        let list = threads.line();
        let seen = stable(&list, &[], &mut compared);
        if seen != told && !(told.is_null() && threads.records.is_empty()) {
            told = seen;
            arranged.push(list);
        }
        if arranged.is_empty() {
            continue;
        }
        if step > 0 {
            out.push(json!({"type": "step", "step": step}));
        }
        out.extend(arranged.iter().map(|line| normalize(line, paths, names)));
    }
    for line in &mut out {
        if let Some(object) = line.as_object_mut() {
            object.insert("client".into(), Value::from(got.name.as_str()));
        }
    }
    out
}

/// Where each piece that lasts stands among the others, in the order the
/// TUI shows them (see [`order_shown`]): by thread and place, then within
/// a place in the order each key came, where one cleared and then shown
/// again goes last, except status segments, which the TUI sorts by key.
/// It runs on from step to step.
pub type Shown = Vec<(Lasting, bool)>;

/// A piece that lasts: its thread, its place and its key (see [`lasting`]).
pub type Lasting = (String, String, String);

/// One step's lines in a stable order: its events, transcripts and the
/// pieces that do not last (notices, actions, screens) where they came,
/// each thread's snapshot (`session_updated`) only where its last one
/// came; then, for each thread and piece that lasts (see [`lasting`]), the
/// last state it showed, in the order the TUI shows them (see [`Shown`]).
/// Which states a plugin shows on the way to its last, and when, depend on
/// timing; where it settles by the next step does not. When pieces of one
/// thread and place shown before and after the step now stand in another
/// order (one cleared and shown again in it goes last), an `order` line
/// says that place's new one. UI ids
/// take their names from `ui` (an `answered` piece's reference too), and
/// `shown` is what the steps before showed.
pub fn arrange(lines: Vec<Value>, ui: &mut UiNames, shown: &mut Shown) -> Vec<Value> {
    let snapshot_of = |line: &Value| {
        (line["type"] == "event" && line["event"]["kind"] == "session_updated")
            .then(|| line["session_id"].as_str().unwrap_or_default().to_string())
    };
    let lasting_of = |line: &Value| {
        let (place, key) = lasting(&line["piece"]).filter(|_| line["type"] == "ui")?;
        let session = line["session_id"].as_str().unwrap_or_default().to_string();
        Some((session, place, key))
    };
    let mut last_snapshot: BTreeMap<String, usize> = BTreeMap::new();
    for (i, line) in lines.iter().enumerate() {
        if let Some(session) = snapshot_of(line) {
            last_snapshot.insert(session, i);
        }
    }
    let visible = |shown: &Shown| -> Vec<Lasting> {
        (shown.iter())
            .filter(|(_, gone)| !gone)
            .map(|(key, _)| key.clone())
            .collect()
    };
    let before = visible(shown);
    let mut keyed: BTreeMap<Lasting, Value> = BTreeMap::new();
    let mut out = Vec::new();
    for (i, mut line) in lines.into_iter().enumerate() {
        if let Some(key) = lasting_of(&line) {
            let gone = cleared(&line["piece"]);
            match shown.iter().position(|(k, _)| *k == key) {
                Some(at) if shown[at].1 => {
                    shown.remove(at);
                    shown.push((key.clone(), gone));
                }
                Some(at) => shown[at].1 = gone,
                None => shown.push((key.clone(), gone)),
            }
            keyed.insert(key, line);
            continue;
        }
        if snapshot_of(&line).is_some_and(|session| last_snapshot[&session] != i) {
            continue;
        }
        if line["type"] == "ui" {
            line["ui_id"] = ui.of(&line["ui_id"]);
            if line["piece"]["kind"] == "answered" {
                line["piece"]["ui_id"] = ui.of(&line["piece"]["ui_id"]);
            }
        }
        out.push(line);
    }
    order_shown(shown);
    let after = visible(shown);
    let both = |list: &[Lasting], other: &[Lasting]| -> Vec<Lasting> {
        (list.iter())
            .filter(|key| other.contains(key))
            .cloned()
            .collect()
    };
    // Each place is drawn on its own: an order line says one place's.
    let mut places: Vec<(&str, &str)> = Vec::new();
    for (session, place, _) in &after {
        if !places.contains(&(session.as_str(), place.as_str())) {
            places.push((session.as_str(), place.as_str()));
        }
    }
    for (session, place) in places {
        let of = |list: &[Lasting]| -> Vec<Lasting> {
            (list.iter())
                .filter(|(s, p, _)| s == session && p == place)
                .cloned()
                .collect()
        };
        let (was, now) = (of(&before), of(&after));
        if both(&was, &now) != both(&now, &was) {
            let order: Vec<Value> = (now.iter())
                .map(|(session, place, key)| json!([session, place, key]))
                .collect();
            out.push(json!({"type": "order", "shown": order}));
        }
    }
    for (key, _) in shown.iter() {
        if let Some(mut piece) = keyed.remove(key) {
            piece["ui_id"] = ui.of(&piece["ui_id"]);
            out.push(piece);
        }
    }
    out
}

/// Pieces that last in the order the TUI draws them: each thread's (in
/// the order each first came) top segments, status segments, panels and
/// labels, each place a region of its own, so which place's piece came
/// first changes nothing. Top and status segments go by key (`topLine`
/// and `statusLine` in `clients/tui/src/ui/chrome.ts`); panels and labels
/// keep the order they came in.
fn order_shown(shown: &mut Shown) {
    let mut threads: Vec<String> = Vec::new();
    for ((session, _, _), _) in shown.iter() {
        if !threads.contains(session) {
            threads.push(session.clone());
        }
    }
    let places = ["top", "status", "panel", "label"];
    // A stable sort: panels and labels keep their order.
    shown.sort_by_key(|((session, place, key), _)| {
        let by_key = (place == "top" || place == "status").then(|| key.clone());
        (
            threads.iter().position(|t| t == session),
            places.iter().position(|p| p == place),
            by_key,
        )
    });
}

/// Where a piece that lasts stands, as the server keeps it (`remember` in
/// `hub.rs`): a status segment by its slot (`top` or the status line) and
/// key, a panel by its key, a label by its target. `None` for any other
/// piece (a screen and its close with one key stay in order).
fn lasting(piece: &Value) -> Option<(String, String)> {
    let text = |field: &str| piece[field].as_str().map(str::to_string);
    match piece["kind"].as_str()? {
        "status" if piece["slot"] == "top" => Some(("top".into(), text("key")?)),
        "status" => Some(("status".into(), text("key")?)),
        "panel" => Some(("panel".into(), text("key")?)),
        "label" => Some(("label".into(), text("target")?)),
        _ => None,
    }
}

/// Whether a piece that lasts takes its place away (the TUI deletes its
/// key): a status segment with no text, a panel with no lines, a label
/// with no text.
fn cleared(piece: &Value) -> bool {
    let empty = |field: &str| match &piece[field] {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    };
    match piece["kind"].as_str() {
        Some("status") => empty("spans") && empty("text"),
        Some("panel") => empty("lines"),
        Some("label") => empty("text"),
        _ => false,
    }
}

/// What H7 answered fake-claude's permission requests (the
/// `control_response`s with a `behavior` in its `fake-claude.log`), in
/// order, as `answer` lines of the client `claude`: the request answered
/// and the decision the thread's events do not carry. `logs` are by folder (see
/// `runner::Capture::claude_logs`).
pub fn answers(
    logs: &[(String, String)],
    paths: &[(&str, String)],
    names: &mut Names,
) -> Vec<Value> {
    let mut out = Vec::new();
    for (at, log) in logs {
        for line in log.lines() {
            let Ok(message) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let answer = &message["response"]["response"];
            if message["type"] == "control_response" && answer.get("behavior").is_some() {
                let request = &message["response"]["request_id"];
                let line = json!({"client": "claude", "type": "answer", "at": at,
                    "request_id": request, "answer": answer});
                out.push(stable(&line, paths, names));
            }
        }
    }
    out
}

/// An answer in `logs` to a request fake-claude never sent: the
/// `request_id` of each `control_response` with a `behavior` must be one
/// of the `control_request`s in the same folder's fixture (`fixtures`, by
/// folder as `logs`). A request id that appears only in the answer gets a
/// fresh `<id N>`, so the capture alone would not see a wrong one.
pub fn unasked(logs: &[(String, String)], fixtures: &[(String, String)]) -> Option<String> {
    let parsed = |text: &str| -> Vec<Value> {
        (text.lines())
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    };
    for (at, log) in logs {
        let fixture = (fixtures.iter())
            .find(|(folder, _)| folder == at)
            .map_or("", |(_, text)| text.as_str());
        let asked: BTreeSet<String> = (parsed(fixture).into_iter())
            .filter(|m| m["type"] == "control_request")
            .map(|m| m["request_id"].to_string())
            .collect();
        for message in parsed(log) {
            let request = &message["response"]["request_id"];
            if message["type"] == "control_response"
                && message["response"]["response"].get("behavior").is_some()
                && !asked.contains(&request.to_string())
            {
                return Some(format!(
                    "H7 answered request {request} in {at}, which fake-claude never sent"
                ));
            }
        }
    }
    None
}

/// `value` with every object's keys in sorted order, whatever serde_json's
/// map order is in this build (see [`stable`]).
fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        Value::Object(object) => {
            let keys: BTreeMap<&String, &Value> = object.iter().collect();
            Value::Object(
                keys.into_iter()
                    .map(|(k, v)| (k.clone(), sorted(v)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// One line of the text render per captured line (one per event for a
/// transcript).
pub fn render(lines: &[Value]) -> String {
    let mut out = String::new();
    for line in lines {
        let line = &sorted(line);
        let client = line["client"].as_str().unwrap_or("?");
        let session = line["session_id"].as_str().unwrap_or("-");
        match line["type"].as_str() {
            Some("step") => out.push_str(&format!("{client}  step {}\n", line["step"])),
            Some("event") => {
                let at = format!("{session} #{}", line["seq"]);
                out.push_str(&row(client, &at, &line["event"]));
            }
            Some("ui") => {
                let at = format!("ui {}", line["ui_id"].as_str().unwrap_or("?"));
                out.push_str(&row(client, &at, &line["piece"]));
            }
            Some("answer") => {
                // `behavior` (allow, deny) as the kind.
                let mut answer = line["answer"].clone();
                if let Some(object) = answer.as_object_mut()
                    && let Some(behavior) = object.remove("behavior")
                {
                    object.insert("kind".into(), behavior);
                }
                let at = format!(
                    "answer {} {}",
                    line["at"].as_str().unwrap_or("?"),
                    line["request_id"].as_str().unwrap_or("?")
                );
                out.push_str(&row(client, &at, &answer));
            }
            Some("threads") => {
                let sessions = line["sessions"].as_array().cloned().unwrap_or_default();
                if sessions.is_empty() {
                    out.push_str(&format!("{client}  threads  (none)\n"));
                }
                for mut record in sessions {
                    let id = record["session_id"].as_str().unwrap_or("?").to_string();
                    if let Some(object) = record.as_object_mut() {
                        object.remove("session_id");
                    }
                    let record = sorted(&record);
                    out.push_str(&format!("{client}  threads  {id}  {record}\n"));
                }
            }
            Some("order") => out.push_str(&format!("{client}  order  {}\n", line["shown"])),
            Some("transcript") => {
                let at = match line["agent"]["id"].as_str() {
                    Some(agent) => format!("agent {agent} transcript"),
                    None => format!("{session} transcript"),
                };
                for event in line["events"].as_array().into_iter().flatten() {
                    out.push_str(&row(client, &at, event));
                }
            }
            _ => out.push_str(&format!("{client}  {line}\n")),
        }
    }
    out
}

/// `client  at  kind  rest`: the rest is the text alone when that is all
/// there is.
fn row(client: &str, at: &str, item: &Value) -> String {
    let kind = item["kind"].as_str().unwrap_or("?");
    let mut rest = item.as_object().cloned().unwrap_or_default();
    rest.remove("kind");
    let rest = match (rest.len(), rest.get("text")) {
        (0, _) => String::new(),
        (1, Some(text)) => text.to_string(),
        _ => sorted(&Value::Object(rest)).to_string(),
    };
    format!("{client}  {at}  {kind}  {rest}")
        .trim_end()
        .to_string()
        + "\n"
}

/// The first line where `got` differs from `want`, or `None`.
pub fn first_difference(want: &str, got: &str) -> Option<String> {
    let (want, got): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    let n = want.len().max(got.len());
    (0..n).find_map(|i| {
        let (a, b) = (want.get(i), got.get(i));
        (a != b).then(|| {
            let show = |l: Option<&&str>| l.map_or("(no line)".to_string(), |l| l.to_string());
            format!("line {}: was {}\n      now {}", i + 1, show(a), show(b))
        })
    })
}

/// A scenario's name under `scenarios/`: `<area>/<name>`, with `/` and
/// without `.toml` (a dot in the name stays: `foo.allow`).
fn scenario_name(scenarios: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(scenarios).unwrap_or(file);
    let shown = relative.to_string_lossy().replace('\\', "/");
    shown.strip_suffix(".toml").unwrap_or(&shown).to_string()
}

/// Whether a scenario's name is `<area>/<name>`, one folder deep: the
/// TUI's golden scenes (`clients/tui/snap/golden.ts`) look nowhere else.
fn in_an_area(name: &str) -> bool {
    name.split('/').count() == 2
}

/// The capture of scenario `name` in `v1`, as a `.jsonl` or `.txt` file.
fn output(v1: &Path, name: &str, extension: &str) -> PathBuf {
    v1.join(format!("{name}.{extension}"))
}

/// The captures (`.jsonl`, `.txt`) under `v1` that no scenario in `names`
/// writes, by path under `v1`.
fn orphans(v1: &Path, names: &BTreeSet<String>) -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = vec![v1.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let shown = (path.strip_prefix(v1).unwrap_or(&path))
                .to_string_lossy()
                .replace('\\', "/");
            let name = (shown.strip_suffix(".jsonl")).or_else(|| shown.strip_suffix(".txt"));
            if name.is_some_and(|name| !names.contains(name)) {
                found.push(shown);
            }
        }
    }
    found.sort();
    found
}

#[derive(Debug)]
struct Args {
    dir: PathBuf,
    check: bool,
    out: Option<PathBuf>,
    repeat: usize,
    server: Option<PathBuf>,
    filter: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        dir: PathBuf::from("qa/golden"),
        check: false,
        out: None,
        repeat: 1,
        server: None,
        filter: None,
    };
    let mut dir = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = |name: &str| (rest.next().cloned()).ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--check" => parsed.check = true,
            "--out" => parsed.out = Some(PathBuf::from(value("--out")?)),
            "--repeat" => {
                parsed.repeat = (value("--repeat")?.parse().ok())
                    .filter(|n| (1..=10).contains(n))
                    .ok_or("--repeat takes 1 to 10")?;
            }
            "--server" => parsed.server = Some(PathBuf::from(value("--server")?)),
            "--filter" => parsed.filter = Some(value("--filter")?),
            flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}\n{USAGE}")),
            path if dir.is_none() => dir = Some(PathBuf::from(path)),
            _ => return Err(USAGE.into()),
        }
    }
    if let Some(dir) = dir {
        parsed.dir = dir;
    }
    if parsed.out.is_some() && !parsed.check {
        return Err(format!("--out goes with --check\n{USAGE}"));
    }
    Ok(parsed)
}

/// `h7-qa golden`: captures every scenario under `DIR/scenarios`, or
/// checks the captures on disk.
pub async fn run(args: &[String]) -> ExitCode {
    let args = match parse(args) {
        Ok(args) => args,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let scenarios = args.dir.join("scenarios");
    let v1 = args.dir.join("v1");
    if (args.out.as_deref()).is_some_and(|out| inside(out, &v1)) {
        eprintln!(
            "h7-qa golden: --out is v1 or inside it; the check would write among what it compares"
        );
        return ExitCode::from(2);
    }
    if (args.out.as_deref()).is_some_and(|out| inside(out, &scenarios)) {
        eprintln!(
            "h7-qa golden: --out is in the scenarios folder; the check would write over their fixtures"
        );
        return ExitCode::from(2);
    }
    let setup = scenario::files(std::slice::from_ref(&scenarios))
        .and_then(|files| Ok((files, Bins::find(args.server.clone())?)));
    let (files, bins) = match setup {
        Ok(setup) => setup,
        Err(why) => {
            eprintln!("h7-qa golden: {why}");
            return ExitCode::from(2);
        }
    };
    let mut bad = 0;
    let mut ran = 0;
    let mut names = BTreeSet::new();
    for file in files {
        let name = scenario_name(&scenarios, &file);
        names.insert(name.clone());
        if !in_an_area(&name) {
            bad += 1;
            println!(
                "FAIL  {name}: a golden scenario is scenarios/<area>/<name>.toml (where the TUI's scenes look)"
            );
            continue;
        }
        if (args.filter.as_ref()).is_some_and(|f| !name.contains(f.as_str())) {
            continue;
        }
        ran += 1;
        match capture_one(&file, &v1, &name, &bins, &args).await {
            Ok(()) if args.check => println!("same  {name}"),
            Ok(()) => println!("wrote {name}"),
            Err(why) => {
                bad += 1;
                println!("FAIL  {name}: {why}");
            }
        }
    }
    if args.check && args.filter.is_none() {
        for orphan in orphans(&v1, &names) {
            bad += 1;
            println!(
                "FAIL  v1/{orphan}: no scenario writes it (remove it, or its scenario is gone)"
            );
        }
    }
    println!("{ran} capture(s), {bad} failed");
    if bad > 0 || ran == 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Whether `a` is `b` or inside it, however they are spelled
/// (`qa/golden/V1` is `qa/golden/v1` on Windows and macOS), there or not
/// yet: each is resolved from the deepest folder above it that is there,
/// and the two are compared in any case (one that differs from the other
/// only in case is refused on every system).
fn inside(a: &Path, b: &Path) -> bool {
    let fold = |p: &Path| {
        let text = resolved(p)
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase();
        format!("{}/", text.trim_end_matches('/'))
    };
    let (a, b) = (fold(a), fold(b));
    a.starts_with(&b)
}

/// `path` made absolute, through the deepest folder above it that is
/// there (its real path), with the rest of it put on by name.
fn resolved(path: &Path) -> PathBuf {
    use std::path::Component;
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let parts: Vec<Component> = path.components().collect();
    for there in (0..=parts.len()).rev() {
        let Ok(mut out) = std::fs::canonicalize(parts[..there].iter().collect::<PathBuf>()) else {
            continue;
        };
        for part in &parts[there..] {
            match part {
                Component::ParentDir => {
                    out.pop();
                }
                Component::Normal(name) => out.push(name),
                _ => {}
            }
        }
        return out;
    }
    path
}

/// Runs one scenario (`--repeat` times) and writes, or checks, its
/// `.jsonl` and `.txt` in `v1`.
async fn capture_one(
    file: &Path,
    v1: &Path,
    name: &str,
    bins: &Bins,
    args: &Args,
) -> Result<(), String> {
    let mut runs: Vec<(String, String)> = Vec::new();
    for _ in 0..args.repeat {
        let now = capture(file, bins).await?;
        let differs = runs.first().is_some_and(|first| first.0 != now.0);
        runs.push(now);
        if differs {
            break;
        }
    }
    if !args.check {
        return record(v1, name, &runs);
    }
    check(v1, args.out.as_deref(), name, &runs)
}

/// Writes the first of `runs` as the capture in `v1`, unless a later run
/// differed from it: a baseline that does not repeat is not kept.
fn record(v1: &Path, name: &str, runs: &[(String, String)]) -> Result<(), String> {
    let Some(first) = runs.first() else {
        return Err("no capture".into());
    };
    let other = (runs.iter().enumerate().skip(1)).find(|(_, run)| run.0 != first.0);
    if let Some((i, run)) = other {
        let why = first_difference(&first.0, &run.0).unwrap_or_default();
        return Err(format!(
            "capture {} differs from capture 1 at {why}; nothing written",
            i + 1
        ));
    }
    write_capture(v1, name, first)
}

/// Compares the first of `runs` with its capture in `v1`, and only then
/// keeps the runs in `out` (the first as `name`, a later one that differed
/// from it as `<name>.run<N>`): whatever `out` is, what was compared was
/// read before anything was written.
fn check(
    v1: &Path,
    out: Option<&Path>,
    name: &str,
    runs: &[(String, String)],
) -> Result<(), String> {
    let Some(first) = runs.first() else {
        return Err("no capture".into());
    };
    let mut verdict = Ok(());
    for (extension, now) in [("jsonl", &first.0), ("txt", &first.1)] {
        let path = output(v1, name, extension);
        let was = match std::fs::read_to_string(&path) {
            Ok(was) => was.replace("\r\n", "\n"),
            Err(e) => {
                verdict = Err(format!("{}: {e}", path.display()));
                break;
            }
        };
        if let Some(why) = first_difference(&was, now) {
            verdict = Err(format!("{} differs at {why}", path.display()));
            break;
        }
    }
    let other = (runs.iter().enumerate().skip(1)).find(|(_, run)| run.0 != first.0);
    if let Some((i, run)) = other {
        let why = first_difference(&first.0, &run.0).unwrap_or_default();
        verdict = Err(format!("capture {} differs from capture 1 at {why}", i + 1));
    }
    if let Some(out) = out {
        write_capture(out, name, first)?;
        if let Some((i, run)) = other {
            write_capture(out, &format!("{name}.run{}", i + 1), run)?;
        }
    }
    verdict
}

/// Writes a capture's `.jsonl` and `.txt` as `name` under `dir`.
fn write_capture(dir: &Path, name: &str, (jsonl, text): &(String, String)) -> Result<(), String> {
    for (extension, now) in [("jsonl", jsonl), ("txt", text)] {
        let path = output(dir, name, extension);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, now).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// One run of the scenario in `file`: its `.jsonl` and `.txt` text.
async fn capture(file: &Path, bins: &Bins) -> Result<(String, String), String> {
    let options = Options {
        keep: false,
        settle: Duration::ZERO,
        checkpoints: true,
        reduced_motion: true,
        as_tui: true,
    };
    let capture = runner::capture(file, bins, &options).await;
    if let Some(failure) = &capture.outcome.failure {
        let log = failure.log_last.join("\n      ");
        return Err(format!(
            "the scenario failed at step {}: {}\n      {log}",
            failure.step, failure.why
        ));
    }
    let paths: Vec<(&str, String)> = capture.paths.clone();
    let mut names = Names::default();
    let mut lines: Vec<Value> = (capture.clients.iter())
        .flat_map(|got| client_lines(got, &paths, &mut names))
        .collect();
    if let Some(why) = unasked(&capture.claude_logs, &capture.claude_fixtures) {
        return Err(why);
    }
    lines.extend(answers(&capture.claude_logs, &paths, &mut names));
    let jsonl: String = lines.iter().map(|l| format!("{}\n", sorted(l))).collect();
    let text = render(&lines);
    Ok((jsonl, text))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    /// One step, with none before it.
    fn arrange(lines: Vec<Value>, ui: &mut UiNames) -> Vec<Value> {
        super::arrange(lines, ui, &mut Shown::new())
    }

    fn only(lines: Vec<(usize, Value)>) -> Vec<Value> {
        lines.into_iter().map(|(_, line)| line).collect()
    }

    #[test]
    fn events_pieces_and_transcripts_are_kept() {
        let kept_as_is = [
            json!({"type":"event","session_id":"s","seq":1,"event":{"kind":"text"}}),
            json!({"type":"ui","ui_id":"u","piece":{"kind":"notice"}}),
            json!({"type":"transcript","id":1,"session_id":"s","events":[],"last":true}),
        ];
        assert_eq!(only(kept(&kept_as_is)), kept_as_is.to_vec());
        // A thread opened with its transcript in the reply.
        let opened = json!({"type":"ok","id":1001,"result":{"session":{"session_id":"s1-1"},
            "transcript":[{"kind":"user","text":"earlier question"}]}});
        assert_eq!(
            only(kept(&[opened])),
            vec![json!({"type":"transcript","session_id":"s1-1",
                "events":[{"kind":"user","text":"earlier question"}],"last":true})]
        );
        let others = [
            "hello_ok",
            "ok",
            "error",
            "sessions_changed",
            "chats_changed",
            "tap",
        ]
        .map(|other| json!({ "type": other }));
        assert_eq!(kept(&others), vec![]);
    }

    #[test]
    fn a_ui_load_reply_is_its_pieces() {
        let loaded = json!({"type":"ok","id":1001,"result":{"pieces":[
            {"ui_id":"theme","piece":{"kind":"theme","name":"ember"}},
            {"ui_id":"keys","piece":{"kind":"keys","keys":[]}}]}});
        assert_eq!(
            kept(&[json!({"type":"hello_ok"}), loaded]),
            vec![
                (
                    1,
                    json!({"type":"ui","ui_id":"theme","piece":{"kind":"theme","name":"ember"}})
                ),
                (
                    1,
                    json!({"type":"ui","ui_id":"keys","piece":{"kind":"keys","keys":[]}})
                ),
            ]
        );
    }

    #[test]
    fn a_paged_transcript_is_put_together_where_its_reply_came() {
        let event = |text: &str| json!({"kind":"text","text":text});
        let messages = [
            json!({"type":"ok","id":1002,"result":{"session":{"session_id":"s1-1"},
                "transcript":[event("4")],"more":true}}),
            json!({"type":"event","session_id":"s1-1","seq":1,"event":event("live")}),
            json!({"type":"transcript","id":1002,"session_id":"s1-1","events":[event("1"),event("2")],"last":false}),
            json!({"type":"transcript","id":1002,"session_id":"s1-1","events":[event("3")],"last":true}),
        ];
        assert_eq!(
            kept(&messages),
            vec![
                (
                    0,
                    json!({"type":"transcript","session_id":"s1-1",
                        "events":[event("1"),event("2"),event("3"),event("4")],"last":true})
                ),
                (1, messages[1].clone()),
            ]
        );
        // One whose pages never all came says so.
        let cut = kept(&messages[..3]);
        assert_eq!(cut[0].1["last"], json!(false));
        assert_eq!(cut[0].1["events"], json!([event("4")]));
    }

    #[test]
    fn paths_ids_and_clock_readings_are_made_stable() {
        let paths = [("$WORK", "C:\\tmp\\h7-qa-1\\work".to_string())];
        let mut names = Names::default();
        let first = normalize(
            &json!({"type":"event","session_id":"96eca617-4572-4af3-8deb-2a2fec6e5c6b","seq":3,
                "event":{"kind":"tool_call","input":{"file_path":"C:/tmp/h7-qa-1/work/a.txt"},
                "session":{"since_ms":1766100000000_u64,"started_at":17661_u64}}}),
            &paths,
            &mut names,
        );
        assert_eq!(
            first,
            json!({"type":"event","session_id":"<id 1>","seq":3,
                "event":{"kind":"tool_call","input":{"file_path":"$WORK/a.txt"},
                "session":{"since_ms":0,"started_at":0}}})
        );
        let second = normalize(
            &json!({"type":"transcript","id":1001,"session_id":"96eca617-4572-4af3-8deb-2a2fec6e5c6b-fork",
                "events":[{"kind":"text","text":"in C:\\tmp\\h7-qa-1\\work\\b"}],"last":true}),
            &paths,
            &mut names,
        );
        assert_eq!(
            second,
            json!({"type":"transcript","session_id":"<id 1>-fork",
                "events":[{"kind":"text","text":"in $WORK/b"}],"last":true})
        );
    }

    #[test]
    fn only_clock_readings_and_measured_times_are_zeroed() {
        let line = normalize(
            &json!({"event":{"kind":"turn_ended","duration_ms":4625},
                "piece":{"anim":{"delay_ms":120},"after_ms":300000},
                "thinking":{"kind":"thinking","duration_ms":659},
                "agent":{"updated_at":5,"ended_at":6}}),
            &[],
            &mut Names::default(),
        );
        assert_eq!(
            line,
            json!({"event":{"kind":"turn_ended","duration_ms":4625},
                "piece":{"anim":{"delay_ms":120},"after_ms":300000},
                "thinking":{"kind":"thinking","duration_ms":0},
                "agent":{"updated_at":0,"ended_at":0}})
        );
    }

    #[test]
    fn the_text_and_id_numbers_do_not_depend_on_key_order() {
        // `json!` keeps this order when serde_json's `preserve_order` is
        // on (a workspace build with the `anthropic` SDK turns it on);
        // dropping a transcript's `id` must not move `z` either.
        let line = normalize(
            &json!({"type":"transcript","id":7,"title":"x",
                "z":"96eca617-4572-4af3-8deb-2a2fec6e5c6b",
                "a":"11111111-2222-4333-8444-555555555555","since_ms":5}),
            &[],
            &mut Names::default(),
        );
        assert_eq!(
            line.to_string(),
            r#"{"a":"<id 1>","since_ms":0,"title":"x","type":"transcript","z":"<id 2>"}"#
        );
    }

    #[test]
    fn a_path_with_spaces_and_a_long_path_prefix_are_made_stable() {
        let paths = [("$WORK", "C:\\tmp\\work".to_string())];
        let stable = |text: &str| with_placeholders(text, &paths);
        assert_eq!(
            stable("wrote C:\\tmp\\work\\My Folder\\a.txt and more"),
            "wrote $WORK/My Folder/a.txt and more"
        );
        assert_eq!(
            stable("in C:\\tmp\\work\\My Nice Folder\\a.txt"),
            "in $WORK/My Nice Folder/a.txt"
        );
        assert_eq!(
            stable("C:\\tmp\\work\\b and then the rest"),
            "$WORK/b and then the rest"
        );
        assert_eq!(stable("C:\\tmp\\work\\b and C:\\x"), "$WORK/b and C:\\x");
        assert_eq!(stable("C:\\tmp\\work\\b and \\x\\y"), "$WORK/b and \\x\\y");
        assert_eq!(stable("\"\\\\?\\C:\\tmp\\work\\c.txt\""), "\"$WORK/c.txt\"");
        let unc = [("$WORK", "\\\\srv\\share\\work".to_string())];
        assert_eq!(
            with_placeholders("at \\\\?\\UNC\\srv\\share\\work\\d", &unc),
            "at $WORK/d"
        );
    }

    #[test]
    fn notices_stay_among_the_events_and_a_keyed_piece_keeps_its_last_state() {
        let piece = |id: &str, key: &str, text: &str| json!({"type":"ui","ui_id":id,"session_id":"s1-1","piece":{"kind":"status","key":key,"text":text}});
        let notice = |id: &str, text: &str| json!({"type":"ui","ui_id":id,"piece":{"kind":"notice","text":text}});
        let event = |seq: u64| json!({"type":"event","session_id":"s1-1","seq":seq,"event":{"kind":"text"}});
        let lines = vec![
            piece("u1", "status/init.luau", "x"),
            event(1),
            notice("u2", "one"),
            piece("u3", "agents/init.luau", "a"),
            event(2),
            piece("u4", "status/init.luau", "y"),
            notice("u5", "two"),
        ];
        let mut ui = UiNames::default();
        assert_eq!(
            arrange(lines, &mut ui),
            vec![
                event(1),
                notice("<ui 1>", "one"),
                event(2),
                notice("<ui 2>", "two"),
                // By key, as the TUI draws status segments.
                piece("<ui 3>", "agents/init.luau", "a"),
                piece("<ui 4>", "status/init.luau", "y"),
            ]
        );
        assert_eq!(ui.seen.len(), 4);
    }

    #[test]
    fn a_plugins_top_and_bottom_segments_and_its_labels_are_kept_apart() {
        let status = |id: &str, slot: Option<&str>, text: &str| {
            let mut piece = json!({"kind":"status","key":"git/init.luau","text":text});
            if let Some(slot) = slot {
                piece["slot"] = json!(slot);
            }
            json!({"type":"ui","ui_id":id,"session_id":"s1-1","piece":piece})
        };
        let label = |id: &str, target: &str, text: &str| {
            json!({"type":"ui","ui_id":id,"session_id":"s1-1",
            "piece":{"kind":"label","target":target,"text":text}})
        };
        let panel = |id: &str, text: &str| {
            json!({"type":"ui","ui_id":id,"session_id":"s1-1",
            "piece":{"kind":"panel","key":"git/init.luau","lines":[text]}})
        };
        let lines = vec![
            status("u1", Some("top"), "main"),
            status("u2", None, "1 file"),
            label("u3", "a", "x"),
            label("u4", "b", "y"),
            panel("u5", "p"),
            status("u6", Some("top"), "fix/login"),
            label("u7", "a", "z"),
        ];
        let kept = arrange(lines, &mut UiNames::default());
        let texts: Vec<String> = (kept.iter())
            .map(|l| format!("{}={}", l["piece"]["kind"], l["piece"]["text"]))
            .collect();
        assert_eq!(
            texts,
            // Each place as the TUI draws it: top, status, panels, labels.
            [
                "\"status\"=\"fix/login\"",
                "\"status\"=\"1 file\"",
                "\"panel\"=null",
                "\"label\"=\"z\"",
                "\"label\"=\"y\"",
            ]
        );
    }

    #[test]
    fn pieces_that_last_keep_the_order_the_tui_shows_them_in() {
        let panel = |key: &str, text: &str| {
            let lines = if text.is_empty() {
                json!([])
            } else {
                json!([[{"text": text}]])
            };
            json!({"type":"ui","ui_id":"u","session_id":"s1-1",
                "piece":{"kind":"panel","key":key,"lines":lines}})
        };
        let keys = |lines: &[Value]| -> Vec<String> {
            (lines.iter())
                .map(|l| l["piece"]["key"].as_str().unwrap().to_string())
                .collect()
        };
        // Two panels that came the other way round are another capture.
        let one = arrange(
            vec![panel("b", "x"), panel("a", "y")],
            &mut UiNames::default(),
        );
        let other = arrange(
            vec![panel("a", "y"), panel("b", "x")],
            &mut UiNames::default(),
        );
        assert_eq!(
            (keys(&one), keys(&other)),
            (vec!["b".into(), "a".into()], vec!["a".into(), "b".into()])
        );
        // A new state keeps its place; one cleared and shown again goes
        // last, in a later step too.
        let mut shown = Shown::new();
        let step = |lines: Vec<Value>, shown: &mut Shown| {
            keys(&super::arrange(lines, &mut UiNames::default(), shown))
        };
        assert_eq!(
            step(vec![panel("a", "1"), panel("b", "1")], &mut shown),
            ["a", "b"]
        );
        assert_eq!(
            step(vec![panel("b", "2"), panel("a", "2")], &mut shown),
            ["a", "b"]
        );
        assert_eq!(step(vec![panel("a", "")], &mut shown), ["a"]);
        assert_eq!(
            step(vec![panel("a", "3"), panel("b", "3")], &mut shown),
            ["b", "a"]
        );
    }

    #[test]
    fn each_step_ends_with_the_thread_list_when_it_changed() {
        let changed = |sessions: Value, full: bool, removed: Value| json!({"type":"sessions_changed","sessions":sessions,"full":full,"removed":removed});
        let record = |id: &str, rev: u64, title: &str| json!({"session_id":id,"rev":rev,"title":title,"since_ms":rev});
        let event = json!({"type":"event","session_id":"s1-1","seq":1,"event":{"kind":"text"}});
        let got = Got {
            name: "a".into(),
            messages: vec![
                changed(json!([record("s1-2", 1, "other")]), true, json!([])),
                event.clone(),
                // Step 2: an older record comes late, and one thread more.
                changed(
                    json!([record("s1-2", 3, "renamed"), record("s1-1", 1, "mine")]),
                    false,
                    json!([]),
                ),
                changed(json!([record("s1-2", 2, "stale")]), false, json!([])),
                // Step 3: only a clock reading changes.
                changed(
                    json!([{"session_id":"s1-1","rev":1,"title":"mine","since_ms":99}]),
                    false,
                    json!([]),
                ),
                // Step 4: a thread goes.
                changed(json!([]), false, json!(["s1-2"])),
            ],
            marks: vec![(2, 2), (3, 4), (4, 5)],
        };
        let lines = client_lines(&got, &[], &mut Names::default());
        let text = render(&lines);
        assert_eq!(
            text,
            "a  s1-1 #1  text\n\
             a  threads  s1-2  {\"since_ms\":0,\"title\":\"other\"}\n\
             a  step 2\n\
             a  threads  s1-1  {\"since_ms\":0,\"title\":\"mine\"}\n\
             a  threads  s1-2  {\"since_ms\":0,\"title\":\"renamed\"}\n\
             a  step 4\n\
             a  threads  s1-1  {\"since_ms\":0,\"title\":\"mine\"}\n"
        );
    }

    #[test]
    fn a_screen_and_its_close_stay_in_order() {
        let piece = |id: &str, kind: &str| json!({"type":"ui","ui_id":id,"piece":{"kind":kind,"key":"saver"}});
        let kinds = |lines: Vec<Value>| -> Vec<Value> {
            (arrange(lines, &mut UiNames::default()).iter())
                .map(|l| l["piece"]["kind"].clone())
                .collect()
        };
        assert_eq!(
            kinds(vec![piece("u1", "screen"), piece("u2", "close")]),
            [json!("screen"), json!("close")]
        );
        assert_eq!(
            kinds(vec![piece("u1", "close"), piece("u2", "screen")]),
            [json!("close"), json!("screen")]
        );
    }

    #[test]
    fn swapping_an_action_and_an_event_changes_the_capture() {
        let action = json!({"type":"ui","ui_id":"u1","piece":{"kind":"action","name":"open_session","arg":"s1-2"}});
        let event = json!({"type":"event","session_id":"s1-1","seq":1,"event":{"kind":"text"}});
        let one = arrange(vec![action.clone(), event.clone()], &mut UiNames::default());
        let other = arrange(vec![event, action], &mut UiNames::default());
        assert_ne!(one, other);
        assert_eq!(one[0]["type"], "ui");
        assert_eq!(other[0]["type"], "event");
    }

    #[test]
    fn a_thread_keeps_its_last_snapshot_where_it_came() {
        let snapshot = |seq: u64, title: &str| json!({"type":"event","session_id":"s1-1","seq":seq,"event":{"kind":"session_updated","session":{"title":title}}});
        let event = |seq: u64| json!({"type":"event","session_id":"s1-1","seq":seq,"event":{"kind":"text"}});
        let lines = vec![
            snapshot(1, "ping"),
            event(2),
            snapshot(3, "Fake answer"),
            event(4),
        ];
        assert_eq!(
            arrange(lines, &mut UiNames::default()),
            vec![event(2), snapshot(3, "Fake answer"), event(4)]
        );
    }

    #[test]
    fn each_step_keeps_its_own_lines_in_order() {
        // `/fork`: the action that opens the new thread, then (a later
        // step) the new thread's transcript.
        let action = json!({"type":"ui","ui_id":"u9","piece":{"kind":"action","name":"open_session","arg":"s1-2"}});
        let opened = json!({"type":"ok","id":1003,"result":{"session":{"session_id":"s1-2"},
            "transcript":[{"kind":"user","text":"earlier question"}]}});
        let status = |text: &str| json!({"type":"ui","ui_id":"st","session_id":"s1-2","piece":{"kind":"status","key":"status/init.luau","text":text}});
        let got = Got {
            name: "a".into(),
            messages: vec![
                json!({"type":"hello_ok"}),
                action,
                json!({"type":"ok","id":1002,"result":{"handled":true}}),
                opened,
                status("x"),
            ],
            // Step 2 sent after the hello, step 4 after the action.
            marks: vec![(2, 1), (4, 3)],
        };
        let lines = client_lines(&got, &[], &mut Names::default());
        assert_eq!(
            lines,
            vec![
                json!({"client":"a","type":"step","step":2}),
                json!({"client":"a","type":"ui","ui_id":"<ui 1>",
                    "piece":{"kind":"action","name":"open_session","arg":"s1-2"}}),
                json!({"client":"a","type":"step","step":4}),
                json!({"client":"a","type":"transcript","session_id":"s1-2",
                    "events":[{"kind":"user","text":"earlier question"}],"last":true}),
                json!({"client":"a","type":"ui","ui_id":"<ui 2>","session_id":"s1-2",
                    "piece":{"kind":"status","key":"status/init.luau","text":"x"}}),
            ]
        );
        assert_eq!(
            render(&lines[..2]),
            "a  step 2\na  ui <ui 1>  action  {\"arg\":\"s1-2\",\"name\":\"open_session\"}\n"
        );
    }

    #[test]
    fn an_id_only_in_a_state_left_out_takes_no_name() {
        let status = |text: &str| {
            json!({"type":"ui","ui_id":"st","session_id":"s1-1",
            "piece":{"kind":"status","key":"status/init.luau","text":text}})
        };
        let got = |messages: Vec<Value>| Got {
            name: "a".into(),
            messages,
            marks: vec![],
        };
        let event = json!({"type":"event","session_id":"s1-1","seq":1,
            "event":{"kind":"text","text":"96eca617-4572-4af3-8deb-2a2fec6e5c6b"}});
        let passing = status("agent 14ff1a9f-3ad8-4db9-ba46-b7bc9b5e7bdd");
        let with = got(vec![passing, status("done"), event.clone()]);
        let without = got(vec![status("done"), event]);
        let lines = |g: &Got| client_lines(g, &[], &mut Names::default());
        assert_eq!(lines(&with), lines(&without));
        assert_eq!(lines(&with)[0]["event"]["text"], "<id 1>");
    }

    #[test]
    fn a_session_snapshot_leaves_out_busy_and_its_rev() {
        let mut names = Names::default();
        let line = normalize(
            &json!({"type":"event","session_id":"s1-1","seq":2,"event":{"kind":"session_updated",
                "session":{"busy":true,"rev":2,"title":"ping"}}}),
            &[],
            &mut names,
        );
        assert_eq!(line["event"]["session"], json!({"title":"ping"}));
    }

    #[test]
    fn what_h7_answered_fake_claude_is_kept() {
        let log = [
            r#"{"type":"user","message":{"role":"user","content":"write it"}}"#,
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1"}}"#,
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"ab290d7b-95b7-4d0c-8b12-cdc18fa956f8","response":{"behavior":"deny","message":"no"}}}"#,
            "not json",
        ]
        .join("\n");
        let lines = answers(&[(".".into(), log)], &[], &mut Names::default());
        assert_eq!(
            lines,
            vec![
                json!({"client":"claude","type":"answer","at":".","request_id":"<id 1>",
                "answer":{"behavior":"deny","message":"no"}})
            ]
        );
        assert_eq!(
            render(&lines),
            "claude  answer . <id 1>  deny  {\"message\":\"no\"}\n"
        );
    }

    #[test]
    fn an_answer_to_a_request_never_sent_fails() {
        let fixture = r#"{"type":"control_request","request_id":"ab290d7b-95b7-4d0c-8b12-cdc18fa956f8","request":{"subtype":"can_use_tool"}}"#;
        let answer = |id: &str| {
            json!({"type":"control_response","response":{"subtype":"success","request_id":id,
                "response":{"behavior":"deny","message":"no"}}})
            .to_string()
        };
        let fixtures = [(".".to_string(), fixture.to_string())];
        let logs = |id: &str| [(".".to_string(), answer(id))];
        assert_eq!(
            unasked(&logs("ab290d7b-95b7-4d0c-8b12-cdc18fa956f8"), &fixtures),
            None
        );
        // Another UUID would be `<id N>` all the same in the capture.
        let wrong = unasked(&logs("0b290d7b-95b7-4d0c-8b12-cdc18fa956f8"), &fixtures);
        assert!(wrong.unwrap().contains("never sent"));
        // A folder's answer is checked against that folder's fixture.
        let elsewhere = [(
            "alpha".to_string(),
            answer("ab290d7b-95b7-4d0c-8b12-cdc18fa956f8"),
        )];
        assert!(unasked(&elsewhere, &fixtures).is_some());
        // A control response with no decision (a model or mode) is no answer.
        let control =
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1"}}"#;
        assert_eq!(unasked(&[(".".into(), control.into())], &fixtures), None);
    }

    #[test]
    fn the_render_has_a_line_per_capture_line() {
        let lines = [
            json!({"client":"a","type":"event","session_id":"<id 1>","seq":1,"event":{"kind":"text","text":"pong"}}),
            json!({"client":"b","type":"ui","ui_id":"status","piece":{"kind":"status","text":"x","level":"info"}}),
            json!({"client":"a","type":"transcript","session_id":"<id 1>","events":[{"kind":"user","text":"hi"}],"last":true}),
        ];
        assert_eq!(
            render(&lines),
            "a  <id 1> #1  text  \"pong\"\n\
             b  ui status  status  {\"level\":\"info\",\"text\":\"x\"}\n\
             a  <id 1> transcript  user  \"hi\"\n"
        );
    }

    #[test]
    fn a_difference_names_its_line() {
        assert_eq!(first_difference("a\nb\n", "a\nb\n"), None);
        let why = first_difference("a\nb\n", "a\nc\n").unwrap();
        assert!(
            why.contains("line 2") && why.contains('b') && why.contains('c'),
            "{why}"
        );
        assert!(
            first_difference("a\n", "a\nb\n")
                .unwrap()
                .contains("line 2")
        );
    }

    #[test]
    fn a_dotted_scenario_name_keeps_its_dots() {
        let scenarios = Path::new("qa/golden/scenarios");
        let allow = scenario_name(scenarios, &scenarios.join("approvals/foo.allow.toml"));
        let deny = scenario_name(scenarios, &scenarios.join("approvals/foo.deny.toml"));
        assert_eq!(
            (allow.as_str(), deny.as_str()),
            ("approvals/foo.allow", "approvals/foo.deny")
        );
        let v1 = Path::new("v1");
        assert_ne!(output(v1, &allow, "jsonl"), output(v1, &deny, "jsonl"));
        assert_eq!(
            output(v1, &allow, "txt"),
            v1.join("approvals/foo.allow.txt")
        );
    }

    #[test]
    fn out_goes_with_check() {
        let args = |list: &[&str]| parse(&list.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let parsed = args(&["--check", "--out", "kept", "--repeat", "2"]).unwrap();
        assert_eq!(parsed.out, Some(PathBuf::from("kept")));
        assert_eq!(parsed.repeat, 2);
        assert!(
            args(&["--out", "kept"])
                .unwrap_err()
                .contains("--out goes with --check")
        );
        assert!(args(&["--repeat", "11"]).is_err());
    }

    #[test]
    fn out_is_v1_or_in_it_however_it_is_spelled() {
        let dir = std::env::temp_dir().join(format!("h7-qa-golden-same-{}", std::process::id()));
        let v1 = dir.join("v1");
        // Before v1 is there, and once it is.
        std::fs::create_dir_all(&dir).unwrap();
        for _ in 0..2 {
            let spelled = dir.join("v1").join("..").join("v1");
            assert!(inside(&spelled, &v1));
            assert!(inside(&dir.join("V1"), &v1));
            assert!(inside(&dir.join(".").join("v1"), &v1));
            assert!(!inside(&dir.join("kept"), &v1));
            assert!(!inside(&dir.join("v1-kept"), &v1));
            // The check walks all of v1 for captures with no scenario.
            assert!(inside(&dir.join("v1").join("kept"), &v1));
            assert!(inside(&dir.join("V1").join("kept"), &v1));
            std::fs::create_dir_all(&v1).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capturing_again_keeps_no_run_that_did_not_repeat() {
        let v1 = std::env::temp_dir().join(format!("h7-qa-golden-record-{}", std::process::id()));
        let baseline = ("{\"was\":1}\n".to_string(), "was\n".to_string());
        write_capture(&v1, "a/b", &baseline).unwrap();
        let one = ("{\"one\":1}\n".to_string(), "one\n".to_string());
        let two = ("{\"two\":1}\n".to_string(), "two\n".to_string());
        let why = record(&v1, "a/b", &[one.clone(), two]).unwrap_err();
        let kept = std::fs::read_to_string(v1.join("a/b.jsonl")).unwrap();
        let written = record(&v1, "a/b", &[one.clone(), one.clone()]);
        let now = std::fs::read_to_string(v1.join("a/b.jsonl")).unwrap();
        let _ = std::fs::remove_dir_all(&v1);
        assert!(why.contains("capture 2 differs"), "{why}");
        assert_eq!(kept, baseline.0);
        assert!(written.is_ok(), "{written:?}");
        assert_eq!(now, one.0);
    }

    #[test]
    fn a_golden_scenario_is_in_an_area() {
        assert!(in_an_area("approvals/denied"));
        assert!(!in_an_area("denied"));
        assert!(!in_an_area("approvals/old/denied"));
    }

    #[test]
    fn a_check_reads_its_baseline_before_it_keeps_what_it_captured() {
        let v1 = std::env::temp_dir().join(format!("h7-qa-golden-check-{}", std::process::id()));
        let baseline = ("{\"was\":1}\n".to_string(), "was\n".to_string());
        write_capture(&v1, "a/b", &baseline).unwrap();
        let now = ("{\"now\":1}\n".to_string(), "now\n".to_string());
        // `--out` is v1 itself: the check still fails, on what was there.
        let why = check(&v1, Some(&v1), "a/b", std::slice::from_ref(&now)).unwrap_err();
        assert!(why.contains("differs at line 1"), "{why}");
        // The same capture passes, and a second run that differed fails.
        let same = check(&v1, None, "a/b", std::slice::from_ref(&now));
        let twice = check(&v1, None, "a/b", &[now.clone(), baseline.clone()]);
        let _ = std::fs::remove_dir_all(&v1);
        assert!(same.is_ok(), "{same:?}");
        assert!(twice.unwrap_err().contains("capture 2 differs"));
    }

    #[test]
    fn a_capture_is_written_as_v1_has_it() {
        let dir = std::env::temp_dir().join(format!("h7-qa-golden-out-{}", std::process::id()));
        let capture = ("{}\n".to_string(), "a  step 1\n".to_string());
        write_capture(&dir, "agents/subagents.run2", &capture).unwrap();
        let jsonl = std::fs::read_to_string(dir.join("agents/subagents.run2.jsonl"));
        let text = std::fs::read_to_string(dir.join("agents/subagents.run2.txt"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((jsonl.unwrap(), text.unwrap()), capture);
    }

    #[test]
    fn a_capture_with_no_scenario_is_found() {
        let v1 = std::env::temp_dir().join(format!("h7-qa-golden-{}", std::process::id()));
        for file in [
            "chats/fork.jsonl",
            "chats/fork.txt",
            "chats/fork.snap",
            "old/gone.txt",
        ] {
            let path = v1.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
        }
        let names = BTreeSet::from(["chats/fork".to_string()]);
        let found = orphans(&v1, &names);
        let _ = std::fs::remove_dir_all(&v1);
        assert_eq!(found, vec!["old/gone.txt".to_string()]);
    }

    #[test]
    fn every_golden_capture_has_its_scenario() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/golden");
        let scenarios = dir.join("scenarios");
        let files = scenario::files(std::slice::from_ref(&scenarios)).unwrap();
        let names: BTreeSet<String> = (files.iter())
            .map(|f| scenario_name(&scenarios, f))
            .collect();
        assert_eq!(orphans(&dir.join("v1"), &names), Vec::<String>::new());
        for name in &names {
            assert!(in_an_area(name), "{name} is not <area>/<name>");
            for extension in ["jsonl", "txt"] {
                let path = output(&dir.join("v1"), name, extension);
                assert!(path.is_file(), "{} has no capture", path.display());
            }
        }
    }

    #[test]
    fn every_golden_thread_has_its_window_attached() {
        // The TUI's thread counts its window; a capture's must too.
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/golden/v1");
        let mut dirs = vec![dir];
        let mut seen = 0;
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                for line in std::fs::read_to_string(&path).unwrap().lines() {
                    let line: Value = serde_json::from_str(line).unwrap();
                    let attached = &line["event"]["session"]["attached_clients"];
                    if line["event"]["kind"] == "session_updated" && !attached.is_null() {
                        seen += 1;
                        assert!(attached.as_u64() >= Some(1), "{}: {line}", path.display());
                    }
                }
            }
        }
        assert!(seen > 0);
    }

    #[test]
    fn a_chat_id_that_changes_is_a_change_of_the_thread_list() {
        let changed = |chat: &str| {
            json!({"type":"sessions_changed","full":false,"removed":[],
            "sessions":[{"session_id":"s1-1","rev":1,"chat_id":chat}]})
        };
        let got = Got {
            name: "a".into(),
            messages: vec![
                changed("96eca617-4572-4af3-8deb-2a2fec6e5c6b"),
                changed("14ff1a9f-3ad8-4db9-ba46-b7bc9b5e7bdd"),
            ],
            marks: vec![(2, 1)],
        };
        let text = render(&client_lines(&got, &[], &mut Names::default()));
        assert_eq!(
            text,
            "a  threads  s1-1  {\"chat_id\":\"<id 1>\"}\n\
             a  step 2\n\
             a  threads  s1-1  {\"chat_id\":\"<id 2>\"}\n"
        );
    }

    #[test]
    fn a_thread_that_went_takes_no_later_record() {
        let changed = |sessions: Value, removed: Value| json!({"type":"sessions_changed","full":false,"sessions":sessions,"removed":removed});
        let record = |id: &str, rev: u64| json!({"session_id":id,"rev":rev});
        let mut threads = Threads::default();
        threads.fold(&changed(json!([record("a", 1), record("b", 1)]), json!([])));
        // A record and the thread's removal in one message: it goes.
        threads.fold(&changed(json!([record("a", 2)]), json!(["a"])));
        // A late record of a thread that went is refused.
        threads.fold(&changed(json!([record("a", 3)]), json!([])));
        assert_eq!(threads.records.keys().collect::<Vec<_>>(), ["b"]);
        // A full list starts again.
        threads.fold(&json!({"type":"sessions_changed","full":true,"sessions":[record("a", 4)]}));
        assert_eq!(threads.records.keys().collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn a_panel_cleared_and_shown_again_in_one_step_says_the_new_order() {
        let panel = |key: &str, text: &str| {
            let lines = if text.is_empty() {
                json!([])
            } else {
                json!([[{"text": text}]])
            };
            json!({"type":"ui","ui_id":"u","session_id":"s1-1",
                "piece":{"kind":"panel","key":key,"lines":lines}})
        };
        let after = |second: Vec<Value>| {
            let mut shown = Shown::new();
            let mut ui = UiNames::default();
            super::arrange(vec![panel("a", "1"), panel("b", "1")], &mut ui, &mut shown);
            super::arrange(second, &mut ui, &mut shown)
        };
        let updated = after(vec![panel("a", "2")]);
        let moved = after(vec![panel("a", ""), panel("a", "2")]);
        assert_ne!(updated, moved);
        assert_eq!(updated.len(), 1);
        assert_eq!(
            moved[0],
            json!({"type":"order","shown":[["s1-1","panel","b"],["s1-1","panel","a"]]})
        );
        assert_eq!(moved[1]["piece"]["key"], "a");
        assert_eq!(
            render(&moved[..1]),
            "?  order  [[\"s1-1\",\"panel\",\"b\"],[\"s1-1\",\"panel\",\"a\"]]\n"
        );
        // A new panel after the others is no new order.
        let mut shown = Shown::new();
        let mut ui = UiNames::default();
        super::arrange(vec![panel("a", "1")], &mut ui, &mut shown);
        let added = super::arrange(vec![panel("b", "1")], &mut ui, &mut shown);
        assert_eq!(added.len(), 1);
    }

    #[test]
    fn status_segments_go_by_key_and_one_shown_again_is_no_new_order() {
        let status = |key: &str, text: &str| {
            json!({"type":"ui","ui_id":"u","session_id":"s1-1",
                "piece":{"kind":"status","key":key,"text":text}})
        };
        let keys = |lines: &[Value]| -> Vec<String> {
            (lines.iter())
                .map(|l| l["piece"]["key"].as_str().unwrap_or_default().to_string())
                .collect()
        };
        let mut shown = Shown::new();
        let mut ui = UiNames::default();
        let first = super::arrange(
            vec![status("b", "1"), status("a", "1")],
            &mut ui,
            &mut shown,
        );
        assert_eq!(keys(&first), ["a", "b"]);
        // Cleared and shown again: the TUI still draws it by its key.
        let again = super::arrange(vec![status("a", ""), status("a", "2")], &mut ui, &mut shown);
        assert_eq!(keys(&again), ["a"]);
        assert!(again.iter().all(|l| l["type"] != "order"), "{again:?}");
    }

    #[test]
    fn places_go_in_the_tuis_order_whichever_came_first() {
        let piece = |kind: &str, slot: &str, key: &str, text: &str| match kind {
            "status" => json!({"type":"ui","ui_id":"u","session_id":"s1-1",
                "piece":{"kind":"status","slot":slot,"key":key,"text":text}}),
            _ => json!({"type":"ui","ui_id":"u","session_id":"s1-1",
                "piece":{"kind":"panel","key":key,"lines":[[{"text": text}]]}}),
        };
        let top = |text: &str| piece("status", "top", "t", text);
        let status = |text: &str| piece("status", "", "s", text);
        let panel = |text: &str| piece("panel", "", "p", text);
        let one = arrange(
            vec![top("1"), status("1"), panel("1")],
            &mut UiNames::default(),
        );
        let other = arrange(
            vec![panel("1"), status("1"), top("1")],
            &mut UiNames::default(),
        );
        assert_eq!(one, other);
        // The top segment cleared and shown again: still first, and no
        // other place moved.
        let mut shown = Shown::new();
        let mut ui = UiNames::default();
        super::arrange(vec![status("1"), panel("1"), top("1")], &mut ui, &mut shown);
        let again = super::arrange(vec![top(""), top("2")], &mut ui, &mut shown);
        assert!(again.iter().all(|l| l["type"] != "order"), "{again:?}");
        let places: Vec<(Value, Value)> = (shown.iter())
            .map(|((_, place, key), _)| (json!(place), json!(key)))
            .collect();
        assert_eq!(
            places,
            [
                (json!("top"), json!("t")),
                (json!("status"), json!("s")),
                (json!("panel"), json!("p"))
            ]
        );
    }

    #[test]
    fn a_label_cleared_and_shown_again_in_one_step_says_the_new_order() {
        // As `remember` in hub.rs: a label with no text is gone.
        let label = |target: &str, text: &str| {
            json!({"type":"ui","ui_id":"u","session_id":"s1-1",
                "piece":{"kind":"label","target":target,"text":text}})
        };
        let mut shown = Shown::new();
        let mut ui = UiNames::default();
        super::arrange(vec![label("a", "1"), label("b", "1")], &mut ui, &mut shown);
        let moved = super::arrange(vec![label("a", ""), label("a", "2")], &mut ui, &mut shown);
        assert_eq!(
            moved[0],
            json!({"type":"order","shown":[["s1-1","label","b"],["s1-1","label","a"]]})
        );
    }

    #[test]
    fn a_piece_sent_again_keeps_its_ui_name() {
        let pick = |id: &str| json!({"type":"ui","ui_id":id,"piece":{"kind":"pick","title":"t","options":[]}});
        let answered =
            |id: &str| json!({"type":"ui","ui_id":"u9","piece":{"kind":"answered","ui_id":id}});
        let ids = |lines: Vec<Value>| -> Vec<(Value, Value)> {
            (arrange(lines, &mut UiNames::default()).iter())
                .map(|l| (l["ui_id"].clone(), l["piece"]["ui_id"].clone()))
                .collect()
        };
        let replay = ids(vec![pick("u1"), pick("u1"), answered("u1")]);
        let two = ids(vec![pick("u1"), pick("u2"), answered("u1")]);
        assert_ne!(replay, two);
        assert_eq!(
            replay,
            [
                (json!("<ui 1>"), Value::Null),
                (json!("<ui 1>"), Value::Null),
                (json!("<ui 2>"), json!("<ui 1>")),
            ]
        );
    }

    #[test]
    fn a_subagents_paged_transcript_is_kept_with_the_agent() {
        let event = |text: &str| json!({"kind":"text","text":text});
        let messages = [
            json!({"type":"ok","id":1004,"result":{"agent":{"id":"toolu_1","name":"audit"},
                "events":[event("2")],"more":true,"next":3}}),
            json!({"type":"transcript","id":1004,"session_id":"s1-1","events":[event("1")],"last":true}),
        ];
        let lines = only(kept(&messages));
        assert_eq!(
            lines,
            vec![
                json!({"type":"transcript","agent":{"id":"toolu_1","name":"audit"},
                "events":[event("1"),event("2")],"last":true})
            ]
        );
        assert_eq!(
            render(&lines),
            "?  agent toolu_1 transcript  text  \"1\"\n?  agent toolu_1 transcript  text  \"2\"\n"
        );
    }

    #[test]
    fn out_may_not_be_in_the_scenarios() {
        let dir = std::env::temp_dir().join(format!("h7-qa-golden-over-{}", std::process::id()));
        let scenarios = dir.join("scenarios");
        std::fs::create_dir_all(&scenarios).unwrap();
        let over = [
            inside(&scenarios, &scenarios),
            inside(&dir.join("Scenarios").join("transcript"), &scenarios),
            inside(&dir, &scenarios),
            inside(&dir.join("kept"), &scenarios),
            inside(&dir.join("scenarios-kept"), &scenarios),
        ];
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(over, [true, true, false, false, false]);
    }
}
