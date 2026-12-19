//! `h7 debug chrome FILE [--out OUT]`: a recording as a Chrome trace (the
//! Trace Event Format), to open in Perfetto (ui.perfetto.dev) or
//! `chrome://tracing`. Each request is a slice on its connection's track,
//! from when the client sent it to its reply; everything else is a mark
//! in time: what the server sent, clients coming and going, `server.log`
//! lines, Claude's lines (a track per `claude` process) and plugin
//! entries (a slice per entry, a track per plugin).
//!
//! Only names, ids, thread ids and error codes go in: no message text,
//! so a trace of a private chat shows its shape, not its words.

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

/// The longest name a mark gets.
const NAME: usize = 80;

/// A request waiting for its reply.
struct Open {
    name: String,
    ts: u64,
    session: Option<String>,
}

#[derive(Default)]
pub struct Chrome {
    events: Vec<Value>,
    /// (conn, id) to requests sent, oldest first.
    open: HashMap<(u64, u64), VecDeque<Open>>,
    /// (process, track) to its name.
    tracks: BTreeMap<(u64, u64), String>,
    /// Plugin names to their tracks.
    plugins: BTreeMap<String, u64>,
    first: Option<u64>,
}

fn text(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(|s| s.chars().filter(|c| !c.is_control()).take(NAME).collect())
}

impl Chrome {
    /// Adds `record`. One the filter left out (`kept` false) still ends a
    /// request that was kept.
    pub fn add(&mut self, record: &TapRecord, kept: bool) {
        let body = &record.body;
        let kind = text(body, "type").unwrap_or_default();
        let reply =
            record.kind == TapKind::WireOut && matches!(kind.as_str(), "ok" | "error" | "hello_ok");
        if !kept {
            if reply {
                self.reply(record, &kind);
            }
            return;
        }
        let first = *self.first.get_or_insert(record.ts_us);
        let ts = record.ts_us.saturating_sub(first);
        let conn = record.conn.unwrap_or(0);
        if let Some(c) = record.conn {
            let client = record.client_kind.map_or("?", |k| k.as_str());
            self.tracks
                .insert((SERVER, c), format!("conn {c} {client}"));
        }
        match record.kind {
            TapKind::WireIn => match body.get("id").and_then(Value::as_u64) {
                Some(id) if !kind.is_empty() => {
                    let open = Open {
                        name: kind,
                        ts,
                        session: record.session.clone(),
                    };
                    self.open.entry((conn, id)).or_default().push_back(open);
                }
                _ => self.mark(SERVER, conn, ts, &format!("-> {kind}"), json!({})),
            },
            TapKind::WireOut if reply => self.reply(record, &kind),
            TapKind::WireOut => {
                let name = match body.pointer("/event/kind").and_then(Value::as_str) {
                    Some(event) => format!("event {event}"),
                    None => format!("<- {kind}"),
                };
                self.mark(
                    SERVER,
                    conn,
                    ts,
                    &name,
                    json!({ "session": record.session }),
                );
            }
            TapKind::Life => {
                let event = text(body, "event").unwrap_or_else(|| "life".into());
                self.mark(SERVER, conn, ts, &event, json!({}));
            }
            TapKind::Log => {
                self.tracks.insert((SERVER, 0), "server".into());
                let msg = text(body, "msg").unwrap_or_default();
                self.mark(SERVER, 0, ts, &msg, json!({}));
            }
            TapKind::Lost => {
                self.tracks.insert((SERVER, 0), "server".into());
                let lost = body.get("lost").and_then(Value::as_u64).unwrap_or(0);
                self.mark(SERVER, 0, ts, &format!("lost {lost} records"), json!({}));
            }
            TapKind::ClaudeIn | TapKind::ClaudeOut | TapKind::ClaudeErr => {
                let pid = body.get("pid").and_then(Value::as_u64).unwrap_or(0);
                self.tracks.insert((CLAUDE, pid), format!("claude {pid}"));
                let name = match record.kind {
                    TapKind::ClaudeIn => format!("in {kind}"),
                    TapKind::ClaudeOut => format!("out {kind}"),
                    _ => "stderr".into(),
                };
                self.mark(CLAUDE, pid, ts, name.trim_end(), json!({}));
            }
            // A plugin entry (`plugin.event`, with `ms`) or another kind
            // this build has no track for.
            _ => match text(body, "plugin") {
                Some(plugin) => self.plugin(&plugin, &kind, ts, body),
                None => {
                    self.tracks.insert((SERVER, 0), "server".into());
                    let name = format!("{} {kind}", record.kind.as_str());
                    self.mark(SERVER, 0, ts, name.trim_end(), json!({}));
                }
            },
        }
    }

    fn reply(&mut self, record: &TapRecord, kind: &str) {
        let Some(first) = self.first else {
            return;
        };
        let ts = record.ts_us.saturating_sub(first);
        let body = &record.body;
        let (Some(conn), Some(id)) = (record.conn, body.get("id").and_then(Value::as_u64)) else {
            return;
        };
        let Some(waiting) = self.open.get_mut(&(conn, id)) else {
            return;
        };
        let Some(open) = waiting.pop_front() else {
            return;
        };
        if waiting.is_empty() {
            self.open.remove(&(conn, id));
        }
        let mut args = json!({ "id": id });
        if let Some(session) = open.session {
            args["session"] = json!(session);
        }
        if kind == "error" {
            args["error"] = json!(text(body, "code").unwrap_or_else(|| "error".into()));
        }
        self.events.push(json!({
            "name": open.name,
            "cat": "request",
            "ph": "X",
            "ts": open.ts,
            "dur": ts.saturating_sub(open.ts),
            "pid": SERVER,
            "tid": conn,
            "args": args,
        }));
    }

    fn plugin(&mut self, plugin: &str, kind: &str, ts: u64, body: &Value) {
        let next = self.plugins.len() as u64 + 1;
        let tid = *self.plugins.entry(plugin.to_string()).or_insert(next);
        self.tracks.insert((PLUGINS, tid), plugin.to_string());
        let what = kind.strip_prefix("plugin.").unwrap_or(kind);
        match body.get("ms").and_then(Value::as_f64) {
            // The record comes when the entry ended.
            Some(ms) => {
                let dur = (ms * 1000.0).max(0.0) as u64;
                self.events.push(json!({
                    "name": what,
                    "cat": "plugin",
                    "ph": "X",
                    "ts": ts.saturating_sub(dur),
                    "dur": dur,
                    "pid": PLUGINS,
                    "tid": tid,
                }));
            }
            None => self.mark(PLUGINS, tid, ts, what, json!({})),
        }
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
    /// and each process and track is named.
    pub fn finish(mut self) -> Value {
        let mut open: Vec<((u64, u64), Open)> = (self.open.drain())
            .flat_map(|(key, waiting)| waiting.into_iter().map(move |o| (key, o)))
            .collect();
        open.sort_by_key(|(_, o)| o.ts);
        for ((conn, id), o) in open {
            let name = format!("{} (no reply)", o.name);
            self.mark(
                SERVER,
                conn,
                o.ts,
                &name,
                json!({ "id": id, "session": o.session }),
            );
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
        let kept = filter.matches(&record, None);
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
    fn a_request_is_one_complete_event_from_in_to_reply() {
        let mut chrome = Chrome::default();
        let send =
            json!({"type": "session.send", "id": 4, "session_id": "s1-1", "text": "secret words"});
        chrome.add(&record(1_000, TapKind::WireIn, Some(7), send), true);
        let event = json!({"type": "event", "session_id": "s1-1", "event": {"kind": "text", "text": "more words"}});
        chrome.add(&record(1_500, TapKind::WireOut, Some(7), event), true);
        let ok = json!({"type": "ok", "id": 4, "result": {}});
        chrome.add(&record(3_500, TapKind::WireOut, Some(7), ok), true);
        let trace = chrome.finish();
        let slices = named(&trace, "session.send");
        assert_eq!(slices.len(), 1, "{trace}");
        let slice = slices[0];
        assert_eq!(slice["ph"], "X");
        assert_eq!(slice["ts"], 0);
        assert_eq!(slice["dur"], 2_500);
        assert_eq!(slice["tid"], 7);
        assert_eq!(slice["args"], json!({"id": 4, "session": "s1-1"}));
        assert_eq!(named(&trace, "event text")[0]["ts"], 500);
        let track = named(&trace, "thread_name");
        assert_eq!(track[0]["args"]["name"], "conn 7 tui");
        // No words of the chat.
        let text = trace.to_string();
        assert!(
            !text.contains("secret") && !text.contains("more words"),
            "{text}"
        );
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
        let trace = chrome.finish();
        assert_eq!(
            named(&trace, "session.open")[0]["args"]["error"],
            "not_found"
        );
        let lost = named(&trace, "sessions.list (no reply)");
        assert_eq!(lost.len(), 1, "{trace}");
        assert_eq!(lost[0]["ph"], "i");
        assert_eq!(lost[0]["args"]["id"], 2);
    }

    #[test]
    fn a_filtered_out_reply_still_ends_its_request() {
        let mut chrome = Chrome::default();
        let send = json!({"type": "sessions.list", "id": 9});
        chrome.add(&record(0, TapKind::WireIn, Some(1), send), true);
        let ok = json!({"type": "ok", "id": 9});
        chrome.add(&record(40, TapKind::WireOut, Some(1), ok), false);
        let trace = chrome.finish();
        assert_eq!(named(&trace, "sessions.list")[0]["dur"], 40);
    }

    #[test]
    fn plugin_entries_and_claude_lines_get_their_own_tracks() {
        let mut chrome = Chrome::default();
        let log = json!({"msg": "h7-server listening"});
        chrome.add(&record(100, TapKind::Log, None, log), true);
        let entry = json!({"type": "plugin.event", "plugin": "motion", "ms": 0.03});
        chrome.add(&record(200, TapKind::Other, None, entry), true);
        let out =
            json!({"pid": 42, "type": "result", "line": {"type": "result", "result": "words"}});
        chrome.add(&record(300, TapKind::ClaudeOut, None, out), true);
        let trace = chrome.finish();
        let slice = named(&trace, "event")[0];
        assert_eq!(
            (slice["ph"].as_str(), slice["pid"].as_u64()),
            (Some("X"), Some(PLUGINS))
        );
        assert_eq!(
            (slice["ts"].as_u64(), slice["dur"].as_u64()),
            (Some(70), Some(30))
        );
        assert_eq!(named(&trace, "out result")[0]["tid"], 42);
        let names: Vec<&Value> = named(&trace, "thread_name")
            .iter()
            .map(|e| &e["args"]["name"])
            .collect();
        assert_eq!(
            names,
            [&json!("server"), &json!("claude 42"), &json!("motion")]
        );
        assert!(!trace.to_string().contains("words"));
    }
}
