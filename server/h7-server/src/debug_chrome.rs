//! `h7 debug chrome FILE [--out OUT]`: a recording as a Chrome trace (the
//! Trace Event Format), to open in Perfetto (ui.perfetto.dev) or
//! `chrome://tracing`. Each request is a span from when the client sent
//! it to its reply (an async span, so requests in flight together never
//! nest wrongly); everything else is a mark in time on its track: what
//! the server sent, clients coming and going, log lines, Claude's lines
//! (a track per `claude` process) and plugin entries (a slice per entry,
//! a track per plugin).
//!
//! Only names, ids and error codes go in, and only when they look like
//! names (`session.send`, `s3-1`, `not_found`): no message text and no
//! log text, so a trace of a private chat shows its shape, not its words.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use h7_protocol::debug::{TapFilter, TapKind, TapRecord};
use serde_json::{Value, json};

/// The Perfetto "process" of each kind of track.
const SERVER: u64 = 1;
const CLAUDE: u64 = 2;
const PLUGINS: u64 = 3;

/// Track ids: Perfetto takes track 0 for its process's own, so the
/// server's track is 1 and a connection's is its number past [`CONNS`].
const SERVER_TRACK: u64 = 1;
const CONNS: u64 = 100;

/// The longest name kept.
const NAME: usize = 64;

/// A request waiting for its reply.
struct Open {
    name: String,
    ts: u64,
    session: Option<String>,
    /// Whether the filter kept it: one it left out still pairs, so a
    /// reused id pairs the right reply.
    kept: bool,
}

#[derive(Default)]
pub struct Chrome {
    /// With times in µs since the epoch; [`Chrome::finish`] makes them
    /// relative to the earliest.
    events: Vec<Value>,
    /// (conn, id) to requests sent, oldest first.
    open: HashMap<(u64, u64), VecDeque<Open>>,
    /// (process, track) to its name.
    tracks: BTreeMap<(u64, u64), String>,
    /// Plugin names to their tracks.
    plugins: BTreeMap<String, u64>,
    /// For async span ids.
    spans: u64,
}

/// `text` if it looks like a name or id (letters, digits, `.`, `_`, `-`,
/// `/`, `:`, `*`), cut to [`NAME`]; else `None`.
fn name_like(text: &str) -> Option<String> {
    let ok = !text.is_empty()
        && text.len() <= NAME
        && (text.chars()).all(|c| c.is_ascii_alphanumeric() || "._-/:*".contains(c));
    ok.then(|| text.to_string())
}

fn name_of(body: &Value, key: &str) -> Option<String> {
    body.get(key).and_then(Value::as_str).and_then(name_like)
}

fn conn_track(conn: u64) -> u64 {
    CONNS + conn
}

impl Chrome {
    /// Adds `record`, which the filter kept or not: one left out still
    /// pairs requests with replies, and nothing else.
    pub fn add(&mut self, record: &TapRecord, kept: bool) {
        let body = &record.body;
        let kind = name_of(body, "type").unwrap_or_else(|| "?".into());
        let reply =
            record.kind == TapKind::WireOut && matches!(kind.as_str(), "ok" | "error" | "hello_ok");
        let request = record.kind == TapKind::WireIn && body.get("id").is_some_and(Value::is_u64);
        if !kept && !reply && !request {
            return;
        }
        let ts = record.ts_us;
        let conn = record.conn.unwrap_or(0);
        if kept && let Some(c) = record.conn {
            let client = record.client_kind.map_or("?", |k| k.as_str());
            self.tracks
                .insert((SERVER, conn_track(c)), format!("conn {c} {client}"));
        }
        match record.kind {
            TapKind::WireIn if request => {
                let id = body.get("id").and_then(Value::as_u64).unwrap_or(0);
                let open = Open {
                    name: kind,
                    ts,
                    session: record.session.as_deref().and_then(name_like),
                    kept,
                };
                self.open.entry((conn, id)).or_default().push_back(open);
            }
            TapKind::WireIn => {
                self.mark(
                    SERVER,
                    conn_track(conn),
                    ts,
                    &format!("-> {kind}"),
                    json!({}),
                );
            }
            TapKind::WireOut if reply => self.reply(record, &kind, kept),
            TapKind::WireOut => {
                let name = match body.pointer("/event/kind").and_then(Value::as_str) {
                    Some(event) => format!("event {}", name_like(event).unwrap_or("?".into())),
                    None => format!("<- {kind}"),
                };
                let session = record.session.as_deref().and_then(name_like);
                self.mark(
                    SERVER,
                    conn_track(conn),
                    ts,
                    &name,
                    json!({ "session": session }),
                );
            }
            TapKind::Life => {
                let event = name_of(body, "event").unwrap_or_else(|| "life".into());
                self.mark(SERVER, conn_track(conn), ts, &event, json!({}));
            }
            // A log line's text can hold anything: only that there was one.
            TapKind::Log => self.server_mark(ts, "log"),
            TapKind::Lost => {
                let lost = body.get("lost").and_then(Value::as_u64).unwrap_or(0);
                self.server_mark(ts, &format!("lost {lost} records"));
            }
            TapKind::ClaudeIn | TapKind::ClaudeOut | TapKind::ClaudeErr => {
                let pid = body.get("pid").and_then(Value::as_u64).unwrap_or(0).max(1);
                self.tracks.insert((CLAUDE, pid), format!("claude {pid}"));
                let name = match record.kind {
                    TapKind::ClaudeIn => format!("in {kind}"),
                    TapKind::ClaudeOut => format!("out {kind}"),
                    _ => "stderr".into(),
                };
                self.mark(CLAUDE, pid, ts, &name, json!({}));
            }
            // A plugin entry (`plugin.event`, with `ms`) or another kind
            // this build has no track for.
            _ => match name_of(body, "plugin") {
                Some(plugin) => self.plugin(&plugin, &kind, ts, body),
                None => self.server_mark(ts, &format!("{} {kind}", record.kind.as_str())),
            },
        }
    }

    fn reply(&mut self, record: &TapRecord, kind: &str, kept: bool) {
        let body = &record.body;
        let conn = record.conn.unwrap_or(0);
        let id = body.get("id").and_then(Value::as_u64);
        let open = id.and_then(|id| {
            let waiting = self.open.get_mut(&(conn, id))?;
            let open = waiting.pop_front();
            if waiting.is_empty() {
                self.open.remove(&(conn, id));
            }
            open
        });
        let code =
            (kind == "error").then(|| name_of(body, "code").unwrap_or_else(|| "error".into()));
        let Some(open) = open else {
            // A reply to no request in the recording.
            if kept {
                let name = match &code {
                    Some(code) => format!("<- error {code}"),
                    None => format!("<- {kind}"),
                };
                self.mark(
                    SERVER,
                    conn_track(conn),
                    record.ts_us,
                    &name,
                    json!({ "id": id }),
                );
            }
            return;
        };
        if !open.kept {
            return;
        }
        let mut args = json!({ "id": id });
        if let Some(session) = open.session {
            args["session"] = json!(session);
        }
        if let Some(code) = code {
            args["error"] = json!(code);
        }
        self.spans += 1;
        let span = format!("{conn}-{}", self.spans);
        let tid = conn_track(conn);
        self.events.push(json!({
            "name": open.name, "cat": "request", "ph": "b", "id": span,
            "ts": open.ts, "pid": SERVER, "tid": tid, "args": args,
        }));
        self.events.push(json!({
            "name": open.name, "cat": "request", "ph": "e", "id": span,
            "ts": record.ts_us.max(open.ts), "pid": SERVER, "tid": tid,
        }));
    }

    fn plugin(&mut self, plugin: &str, kind: &str, ts: u64, body: &Value) {
        let next = self.plugins.len() as u64 + 1;
        let tid = *self.plugins.entry(plugin.to_string()).or_insert(next);
        self.tracks.insert((PLUGINS, tid), plugin.to_string());
        let what = kind.strip_prefix("plugin.").unwrap_or(kind);
        // At most a minute: a bad value never makes a slice from before
        // the recording.
        match body
            .get("ms")
            .and_then(Value::as_f64)
            .filter(|ms| ms.is_finite())
        {
            // The record comes when the entry ended.
            Some(ms) => {
                let dur = (ms * 1000.0).clamp(0.0, 60_000_000.0) as u64;
                self.events.push(json!({
                    "name": what, "cat": "plugin", "ph": "X",
                    "ts": ts.saturating_sub(dur), "dur": dur, "pid": PLUGINS, "tid": tid,
                }));
            }
            None => self.mark(PLUGINS, tid, ts, what, json!({})),
        }
    }

    fn server_mark(&mut self, ts: u64, name: &str) {
        self.tracks.insert((SERVER, SERVER_TRACK), "server".into());
        self.mark(SERVER, SERVER_TRACK, ts, name, json!({}));
    }

    fn mark(&mut self, pid: u64, tid: u64, ts: u64, name: &str, args: Value) {
        let mut event =
            json!({ "name": name, "ph": "i", "s": "t", "ts": ts, "pid": pid, "tid": tid });
        if args
            .as_object()
            .is_some_and(|a| a.values().any(|v| !v.is_null()))
        {
            event["args"] = args;
        }
        self.events.push(event);
    }

    /// The trace: requests still open end as marks (`<type> (no reply)`),
    /// each process and track is named, and times start at 0.
    pub fn finish(mut self) -> Value {
        let mut open: Vec<((u64, u64), Open)> = (self.open.drain())
            .flat_map(|(key, waiting)| waiting.into_iter().map(move |o| (key, o)))
            .filter(|(_, o)| o.kept)
            .collect();
        open.sort_by_key(|(_, o)| o.ts);
        for ((conn, id), o) in open {
            let name = format!("{} (no reply)", o.name);
            let args = json!({ "id": id, "session": o.session });
            self.mark(SERVER, conn_track(conn), o.ts, &name, args);
        }
        let start = (self.events.iter())
            .filter_map(|e| e["ts"].as_u64())
            .min()
            .unwrap_or(0);
        for event in &mut self.events {
            if let Some(ts) = event["ts"].as_u64() {
                event["ts"] = json!(ts - start);
            }
        }
        let mut events = Vec::new();
        for (pid, name) in [
            (SERVER, "h7-server"),
            (CLAUDE, "claude"),
            (PLUGINS, "plugins"),
        ] {
            if self.tracks.keys().any(|(p, _)| *p == pid) {
                events.push(
                    json!({"name": "process_name", "ph": "M", "pid": pid, "args": {"name": name}}),
                );
            }
        }
        for ((pid, tid), name) in &self.tracks {
            events.push(json!({"name": "thread_name", "ph": "M", "pid": pid, "tid": tid, "args": {"name": name}}));
        }
        events.append(&mut self.events);
        json!({ "traceEvents": events, "displayTimeUnit": "ms" })
    }
}

/// Converts the recording at `path` (filtered) to a trace in `out`, or on
/// stdout without one.
pub fn convert(path: &Path, filter: &TapFilter, out: Option<&Path>) -> Result<(), String> {
    if let Some(out) = out
        && let (Ok(a), Ok(b)) = (std::fs::canonicalize(out), std::fs::canonicalize(path))
        && a == b
    {
        return Err(format!(
            "--out would write over the recording it reads ({})",
            path.display()
        ));
    }
    let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut chrome = Chrome::default();
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: TapRecord = serde_json::from_str(&line)
            .map_err(|e| format!("{}:{}: not a tap record: {e}", path.display(), n + 1))?;
        let kept = crate::debug_stats::keeps(filter, &record);
        chrome.add(&record, kept);
    }
    let trace = chrome.finish();
    let text = serde_json::to_string(&trace).map_err(|e| e.to_string())?;
    match out {
        Some(out) => {
            std::fs::write(out, text)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            eprintln!(
                "wrote {} (open it in ui.perfetto.dev or chrome://tracing)",
                out.display()
            );
        }
        None => {
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{text}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use h7_protocol::ClientKind;

    use super::*;

    fn record(ts_us: u64, kind: TapKind, conn: Option<u64>, body: Value) -> TapRecord {
        TapRecord {
            ts_us,
            kind,
            conn,
            client_kind: conn.map(|_| ClientKind::Tui),
            session: body
                .get("session_id")
                .and_then(Value::as_str)
                .map(String::from),
            bytes: None,
            sensitive: true,
            body,
        }
    }

    fn named<'a>(trace: &'a Value, name: &str) -> Vec<&'a Value> {
        (trace["traceEvents"].as_array().unwrap().iter())
            .filter(|e| e["name"] == name)
            .collect()
    }

    #[test]
    fn a_request_is_one_span_from_in_to_reply() {
        let mut chrome = Chrome::default();
        let send =
            json!({"type": "session.send", "id": 4, "session_id": "s1-1", "text": "secret words"});
        chrome.add(&record(1_000, TapKind::WireIn, Some(7), send), true);
        let event = json!({"type": "event", "session_id": "s1-1", "event": {"kind": "text", "text": "more words"}});
        chrome.add(&record(1_500, TapKind::WireOut, Some(7), event), true);
        let ok = json!({"type": "ok", "id": 4, "result": {}});
        chrome.add(&record(3_500, TapKind::WireOut, Some(7), ok), true);
        let log = json!({"msg": "a log line with private words"});
        chrome.add(&record(4_000, TapKind::Log, None, log), true);
        let trace = chrome.finish();
        let span = named(&trace, "session.send");
        assert_eq!(span.len(), 2, "{trace}");
        assert_eq!(
            (span[0]["ph"].as_str(), span[1]["ph"].as_str()),
            (Some("b"), Some("e"))
        );
        assert_eq!(span[0]["id"], span[1]["id"]);
        assert_eq!(
            (span[0]["ts"].as_u64(), span[1]["ts"].as_u64()),
            (Some(0), Some(2_500))
        );
        assert_eq!(span[0]["tid"], conn_track(7));
        assert_eq!(span[0]["args"], json!({"id": 4, "session": "s1-1"}));
        assert_eq!(named(&trace, "event text")[0]["ts"], 500);
        assert_eq!(named(&trace, "log")[0]["tid"], SERVER_TRACK);
        let tracks: Vec<&Value> = (named(&trace, "thread_name").iter())
            .map(|e| &e["args"]["name"])
            .collect();
        assert_eq!(tracks, [&json!("server"), &json!("conn 7 tui")]);
        // No words of the chat, nor of the log.
        let text = trace.to_string();
        assert!(!text.contains("words"), "{text}");
    }

    #[test]
    fn chrome_file_alone_keeps_opt_in_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let held = json!({"type": "lock.held", "lock": "hub.state", "site": "hub.rs:7",
                          "wait_ns": 0, "hold_ns": 10});
        let line = serde_json::to_string(&record(5, TapKind::Lock, None, held)).unwrap();
        std::fs::write(&path, line).unwrap();
        let out = dir.path().join("t.json");
        convert(&path, &TapFilter::default(), Some(&out)).unwrap();
        let trace: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(named(&trace, "lock lock.held").len(), 1, "{trace}");
        let logs = TapFilter {
            kinds: vec![TapKind::Log],
            ..TapFilter::default()
        };
        convert(&path, &logs, Some(&out)).unwrap();
        let trace: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert!(named(&trace, "lock lock.held").is_empty(), "{trace}");
    }

    #[test]
    fn errors_carry_their_code_and_the_unanswered_are_marked() {
        let mut chrome = Chrome::default();
        let open = json!({"type": "session.open", "id": 1});
        chrome.add(&record(10, TapKind::WireIn, Some(2), open), true);
        let list = json!({"type": "sessions.list", "id": 2});
        chrome.add(&record(20, TapKind::WireIn, Some(2), list), true);
        let failed = json!({"type": "error", "id": 1, "code": "not_found", "message": "x"});
        chrome.add(&record(50, TapKind::WireOut, Some(2), failed), true);
        let stray = json!({"type": "error", "id": 99, "code": "busy"});
        chrome.add(&record(60, TapKind::WireOut, Some(2), stray), true);
        let trace = chrome.finish();
        assert_eq!(
            named(&trace, "session.open")[0]["args"]["error"],
            "not_found"
        );
        let lost = named(&trace, "sessions.list (no reply)");
        assert_eq!(lost.len(), 1, "{trace}");
        assert_eq!(lost[0]["ph"], "i");
        assert_eq!(lost[0]["args"]["id"], 2);
        assert_eq!(named(&trace, "<- error busy")[0]["args"]["id"], 99);
    }

    #[test]
    fn filtered_records_still_pair_requests_and_replies() {
        let mut chrome = Chrome::default();
        // A reused id: the first request (left out) takes the first reply.
        let open = json!({"type": "session.open", "id": 9});
        chrome.add(&record(0, TapKind::WireIn, Some(1), open), false);
        let list = json!({"type": "sessions.list", "id": 9});
        chrome.add(&record(10, TapKind::WireIn, Some(1), list), true);
        let ok = json!({"type": "ok", "id": 9});
        chrome.add(&record(20, TapKind::WireOut, Some(1), ok.clone()), false);
        chrome.add(&record(90, TapKind::WireOut, Some(1), ok), false);
        let trace = chrome.finish();
        assert!(named(&trace, "session.open").is_empty(), "{trace}");
        let span = named(&trace, "sessions.list");
        assert_eq!(
            (span[0]["ts"].as_u64(), span[1]["ts"].as_u64()),
            (Some(0), Some(80))
        );
    }

    #[test]
    fn plugin_entries_and_claude_lines_get_their_own_tracks() {
        let mut chrome = Chrome::default();
        let entry = json!({"type": "plugin.event", "plugin": "motion", "ms": 0.03});
        chrome.add(&record(200, TapKind::Other, None, entry), true);
        let out =
            json!({"pid": 42, "type": "result", "line": {"type": "result", "result": "words"}});
        chrome.add(&record(300, TapKind::ClaudeOut, None, out), true);
        let odd = json!({"type": "a type with words"});
        chrome.add(&record(400, TapKind::WireIn, Some(3), odd), true);
        let trace = chrome.finish();
        // The slice that ended first starts the trace.
        let slice = named(&trace, "event")[0];
        assert_eq!(
            (slice["ph"].as_str(), slice["pid"].as_u64()),
            (Some("X"), Some(PLUGINS))
        );
        assert_eq!(
            (slice["ts"].as_u64(), slice["dur"].as_u64()),
            (Some(0), Some(30))
        );
        assert_eq!(named(&trace, "out result")[0]["tid"], 42);
        assert_eq!(named(&trace, "-> ?").len(), 1, "{trace}");
        let names: Vec<&Value> = (named(&trace, "thread_name").iter())
            .map(|e| &e["args"]["name"])
            .collect();
        assert_eq!(
            names,
            [&json!("conn 3 tui"), &json!("claude 42"), &json!("motion")]
        );
        assert!(!trace.to_string().contains("words"));
    }
}
