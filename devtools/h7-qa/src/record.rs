//! `h7-qa record TRACE --conn N`: what one client did in a recording
//! (`h7 debug --out TRACE`) becomes a scenario that does it again.
//!
//! Each request the client sent is a `send` step, in order, with the ids
//! h7-qa gives. The folder of its first `session.open` becomes `$WORK`,
//! and thread ids the server gave in replies are saved (`$s1`, `$s2`) and
//! used where later requests named them. A request that failed expects
//! the same error code, and a request after which the thread's turn
//! ended waits for that `turn_ended` before going on.
//!
//! The recording must be whole: no lost records, no `--redact`, and a
//! reply to every request. What a person typed is in the scenario, so
//! without `--reviewed` it goes to `qa/private/` (never committed) for a
//! person to read first; `--reviewed --out FILE` writes it anywhere.
//!
//! Not yet: ids that came in events (approvals, questions), and Claude's
//! own replies (the scenario replays the default fixture).

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use h7_protocol::debug::{TapKind, TapRecord};
use serde_json::{Value, json};

pub const USAGE: &str =
    "usage: h7-qa record TRACE [--conn N] [--name NAME] [--reviewed --out FILE]";

#[derive(Debug, PartialEq)]
pub struct Args {
    pub trace: PathBuf,
    pub conn: Option<u64>,
    pub name: Option<String>,
    pub reviewed: bool,
    pub out: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        trace: PathBuf::new(),
        conn: None,
        name: None,
        reviewed: false,
        out: None,
    };
    let mut trace = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = |name: &str| {
            (rest.next().filter(|v| !v.starts_with("--")).cloned())
                .ok_or(format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--conn" => {
                let n = value("--conn")?;
                parsed.conn = Some(n.parse().map_err(|_| format!("not a connection: {n}"))?);
            }
            "--name" => parsed.name = Some(value("--name")?),
            "--out" => parsed.out = Some(PathBuf::from(value("--out")?)),
            "--reviewed" => parsed.reviewed = true,
            flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}\n{USAGE}")),
            path if trace.is_none() => trace = Some(PathBuf::from(path)),
            other => return Err(format!("one trace only: {other}\n{USAGE}")),
        }
    }
    parsed.trace = trace.ok_or(USAGE)?;
    if parsed.reviewed != parsed.out.is_some() {
        return Err("--out goes with --reviewed: an unreviewed scenario goes to qa/private".into());
    }
    if let Some(name) = &parsed.name
        && !crate::scenario::plain_name(name)
    {
        return Err(format!("--name {name:?} is not a plain name"));
    }
    Ok(parsed)
}

/// One request and what it got.
struct Exchange {
    send: Value,
    reply: Option<Value>,
    /// Thread ids whose turn ended after the reply, before the next request.
    ended: Vec<String>,
}

/// The recording's records.
pub fn read(path: &Path) -> Result<Vec<TapRecord>, String> {
    let file = File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut records = Vec::new();
    for (n, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: TapRecord = serde_json::from_str(&line)
            .map_err(|e| format!("{}:{}: not a tap record: {e}", path.display(), n + 1))?;
        records.push(record);
    }
    Ok(records)
}

/// The connection to record: `conn`, or the only one that sent requests.
fn pick(records: &[TapRecord], conn: Option<u64>) -> Result<u64, String> {
    if let Some(conn) = conn {
        return Ok(conn);
    }
    let mut senders: Vec<u64> = (records.iter())
        .filter(|r| r.kind == TapKind::WireIn && is_request(&r.body))
        .filter_map(|r| r.conn)
        .collect();
    senders.sort_unstable();
    senders.dedup();
    match senders.as_slice() {
        [one] => Ok(*one),
        [] => Err("the recording has no requests".into()),
        many => Err(format!(
            "the recording has requests from connections {many:?}: pick one with --conn"
        )),
    }
}

fn kind(body: &Value) -> &str {
    body.get("type").and_then(Value::as_str).unwrap_or("")
}

/// A request a scenario should send again: not the hello (h7-qa says its
/// own) and not the tap's own.
fn is_request(body: &Value) -> bool {
    let kind = kind(body);
    body.get("id").is_some_and(Value::is_u64)
        && !kind.is_empty()
        && kind != "hello"
        && !kind.starts_with("debug.")
}

fn exchanges(records: &[TapRecord], conn: u64) -> Result<Vec<Exchange>, String> {
    let mut out: Vec<Exchange> = Vec::new();
    let mut by_id: HashMap<u64, usize> = HashMap::new();
    for record in records {
        if record.kind == TapKind::Lost {
            let lost = record.body.get("lost").and_then(Value::as_u64).unwrap_or(0);
            return Err(format!(
                "the recording lost {lost} records: record again (h7 debug --conn {conn} --out FILE reads less)"
            ));
        }
        if record.conn != Some(conn) {
            continue;
        }
        let body = &record.body;
        if record.kind == TapKind::WireIn && body.get("redacted").is_some() {
            return Err("a --redact recording has no bodies to send again".into());
        }
        match record.kind {
            TapKind::WireIn if is_request(body) => {
                let id = body.get("id").and_then(Value::as_u64).unwrap_or(0);
                by_id.insert(id, out.len());
                let mut send = body.clone();
                if let Some(map) = send.as_object_mut() {
                    map.remove("id");
                }
                out.push(Exchange {
                    send,
                    reply: None,
                    ended: Vec::new(),
                });
            }
            TapKind::WireOut if matches!(kind(body), "ok" | "error") => {
                let id = body.get("id").and_then(Value::as_u64);
                if let Some(at) = id.and_then(|id| by_id.remove(&id)) {
                    out[at].reply = Some(body.clone());
                }
            }
            TapKind::WireOut
                if body.pointer("/event/kind").and_then(Value::as_str) == Some("turn_ended") =>
            {
                if let (Some(last), Some(thread)) = (out.last_mut(), record.session.clone())
                    && last.reply.is_some()
                {
                    last.ended.push(thread);
                }
            }
            _ => {}
        }
    }
    if let Some(open) = out.iter().find(|e| e.reply.is_none()) {
        return Err(format!(
            "{} has no reply in the recording: record until it answers",
            kind(&open.send)
        ));
    }
    Ok(out)
}

/// What later requests name, replaced: the work folder and saved ids.
#[derive(Default)]
struct Names {
    work: Option<String>,
    /// Thread id to the name it is saved as.
    threads: BTreeMap<String, String>,
}

impl Names {
    fn rewrite(&self, value: &Value) -> Result<Value, String> {
        Ok(match value {
            Value::String(text) => {
                if let Some(name) = self.threads.get(text) {
                    return Ok(json!(format!("${name}")));
                }
                if let Some(work) = &self.work
                    && let Some(rest) = text.strip_prefix(work.as_str())
                {
                    return Ok(json!(if rest.is_empty() {
                        "$WORK".to_string()
                    } else {
                        format!("${{WORK}}{rest}")
                    }));
                }
                if text.contains("${") || (text.starts_with('$') && text.len() > 1) {
                    return Err(format!(
                        "a request holds {text:?}, which a scenario would read as a saved value"
                    ));
                }
                value.clone()
            }
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|v| self.rewrite(v))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| Ok((k.clone(), self.rewrite(v)?)))
                    .collect::<Result<_, String>>()?,
            ),
            other => other.clone(),
        })
    }
}

/// The scenario, as TOML: a comment saying where it came from, then the
/// steps.
pub fn scenario(
    records: &[TapRecord],
    conn: Option<u64>,
    name: &str,
    from: &str,
) -> Result<String, String> {
    let conn = pick(records, conn)?;
    let exchanges = exchanges(records, conn)?;
    if exchanges.is_empty() {
        return Err(format!("connection {conn} sent no requests"));
    }
    let mut names = Names::default();
    let mut steps: Vec<Value> = Vec::new();
    for exchange in &exchanges {
        if names.work.is_none()
            && kind(&exchange.send) == "session.open"
            && let Some(cwd) = exchange.send.get("cwd").and_then(Value::as_str)
            && !cwd.is_empty()
        {
            names.work = Some(cwd.to_string());
        }
        let send = names.rewrite(&exchange.send)?;
        if let Some(cwd) = send.get("cwd").and_then(Value::as_str)
            && !cwd.is_empty()
            && !cwd.starts_with("$WORK")
            && !cwd.starts_with("${WORK}")
        {
            return Err(format!(
                "{} works in {cwd}, outside the first chat's folder: a scenario has one",
                kind(&exchange.send)
            ));
        }
        let mut step = json!({ "send": send });
        let reply = exchange.reply.as_ref().unwrap_or(&Value::Null);
        if kind(reply) == "error" {
            let code = reply.get("code").and_then(Value::as_str).unwrap_or("error");
            step["expect"] = json!({ "type": "error", "code": code });
        }
        if let Some(thread) = reply
            .pointer("/result/session/session_id")
            .and_then(Value::as_str)
            && !names.threads.contains_key(thread)
        {
            let saved = format!("s{}", names.threads.len() + 1);
            let mut save = serde_json::Map::new();
            save.insert(saved.clone(), json!("result.session.session_id"));
            step["save"] = Value::Object(save);
            names.threads.insert(thread.to_string(), saved);
        }
        steps.push(step);
        for thread in &exchange.ended {
            let mut expect = json!({ "type": "event", "event": { "kind": "turn_ended" } });
            // `session_id` sits beside `event` in an event message.
            if let Some(saved) = names.threads.get(thread) {
                expect["session_id"] = json!(format!("${saved}"));
            }
            steps.push(json!({ "expect": expect, "within_ms": 30_000 }));
        }
    }
    let doc = json!({ "name": name, "step": steps });
    let table = to_toml(&doc).ok_or("the recording does not fit in TOML")?;
    let text = toml::to_string(&table).map_err(|e| format!("cannot write TOML: {e}"))?;
    // It must load as a scenario before anyone runs it.
    crate::scenario::Scenario::parse(&text)
        .map_err(|e| format!("the scenario does not load: {e}"))?;
    Ok(format!(
        "# Recorded by h7-qa record from {from} (connection {conn}).\n\
         # It holds what was typed: read it before you share or commit it.\n\
         # Claude's replies come from the default fixture (text.jsonl).\n\n{text}"
    ))
}

/// JSON as TOML; nulls are left out (TOML has none).
fn to_toml(value: &Value) -> Option<toml::Value> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => toml::Value::Boolean(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => toml::Value::Float(n.as_f64()?),
        },
        Value::String(s) => toml::Value::String(s.clone()),
        Value::Array(items) => toml::Value::Array(items.iter().filter_map(to_toml).collect()),
        Value::Object(map) => toml::Value::Table(
            map.iter()
                .filter_map(|(k, v)| Some((k.clone(), to_toml(v)?)))
                .collect(),
        ),
    })
}

/// Runs `h7-qa record`; the path it wrote.
pub fn run(args: &[String]) -> Result<PathBuf, String> {
    let args = parse(args)?;
    let records = read(&args.trace)?;
    let stem = (args.trace.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = args.name.clone().unwrap_or_else(|| {
        let plain: String = (stem.chars())
            .map(|c| {
                if c.is_ascii_alphanumeric() || "._-".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        if crate::scenario::plain_name(&plain) {
            plain
        } else {
            "recorded".into()
        }
    });
    let text = scenario(
        &records,
        args.conn,
        &name,
        &args.trace.display().to_string(),
    )?;
    let out = match (&args.out, args.reviewed) {
        (Some(out), true) => out.clone(),
        _ => Path::new("qa").join("private").join(format!("{name}.toml")),
    };
    if out.exists() {
        return Err(format!(
            "{} is there already: pick another --name",
            out.display()
        ));
    }
    if let Some(dir) = out.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    }
    std::fs::write(&out, text).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn record(kind: TapKind, conn: u64, body: Value) -> TapRecord {
        TapRecord {
            ts_us: 1,
            kind,
            conn: Some(conn),
            client_kind: None,
            session: body
                .get("session_id")
                .and_then(Value::as_str)
                .map(String::from),
            bytes: None,
            sensitive: true,
            body,
        }
    }

    fn chat() -> Vec<TapRecord> {
        vec![
            record(
                TapKind::WireIn,
                3,
                json!({"type": "hello", "id": 1, "protocol": 7}),
            ),
            record(TapKind::WireOut, 3, json!({"type": "hello_ok", "id": 1})),
            record(
                TapKind::WireIn,
                3,
                json!({"type": "session.open", "id": 2, "cwd": "/home/me/proj"}),
            ),
            record(
                TapKind::WireOut,
                3,
                json!({"type": "ok", "id": 2, "result": {"session": {"session_id": "s9-1", "cwd": "/home/me/proj"}}}),
            ),
            // Another window, left out.
            record(
                TapKind::WireIn,
                4,
                json!({"type": "sessions.list", "id": 2}),
            ),
            record(
                TapKind::WireIn,
                3,
                json!({"type": "session.send", "id": 3, "session_id": "s9-1", "text": "read /home/me/proj/a.txt"}),
            ),
            record(TapKind::WireOut, 3, json!({"type": "ok", "id": 3})),
            record(
                TapKind::WireOut,
                3,
                json!({"type": "event", "session_id": "s9-1", "event": {"kind": "turn_ended"}}),
            ),
            record(
                TapKind::WireIn,
                3,
                json!({"type": "session.close", "id": 4, "session_id": "nope"}),
            ),
            record(
                TapKind::WireOut,
                3,
                json!({"type": "error", "id": 4, "code": "not_found"}),
            ),
        ]
    }

    #[test]
    fn paths_and_ids_are_remapped_and_it_loads() {
        let text = scenario(&chat(), Some(3), "chat", "t.jsonl").unwrap();
        let body = text.split_once("\n\n").unwrap().1;
        let parsed = crate::scenario::Scenario::parse(body).unwrap();
        let steps = &parsed.steps;
        assert_eq!(steps.len(), 4, "{text}");
        assert_eq!(steps[0].send.as_ref().unwrap()["cwd"], "$WORK");
        assert_eq!(
            steps[0].save.get("s1").map(String::as_str),
            Some("result.session.session_id")
        );
        let send = steps[1].send.as_ref().unwrap();
        assert_eq!(send["session_id"], "$s1");
        // Only a string that is a path in the folder becomes one in $WORK.
        assert_eq!(send["text"], "read /home/me/proj/a.txt");
        assert!(send.get("id").is_none());
        assert_eq!(steps[2].expect.as_ref().unwrap()["session_id"], "$s1");
        assert_eq!(steps[2].within_ms, Some(30_000));
        assert_eq!(
            steps[3].expect.as_ref().unwrap(),
            &json!({"type": "error", "code": "not_found"})
        );
        assert!(text.starts_with("# Recorded by h7-qa record from t.jsonl (connection 3)"));
    }

    #[test]
    fn the_only_sender_is_picked_and_two_need_a_choice() {
        let mut records = chat();
        records.retain(|r| r.conn == Some(3));
        assert!(scenario(&records, None, "x", "t").is_ok());
        let err = scenario(&chat(), None, "x", "t").unwrap_err();
        assert!(err.contains("--conn"), "{err}");
    }

    #[test]
    fn an_incomplete_trace_is_refused() {
        let mut lost = chat();
        lost.push(TapRecord {
            conn: None,
            ..record(TapKind::Lost, 0, json!({"lost": 5}))
        });
        assert!(
            scenario(&lost, Some(3), "x", "t")
                .unwrap_err()
                .contains("lost 5")
        );
        let mut open = chat();
        open.pop();
        assert!(
            scenario(&open, Some(3), "x", "t")
                .unwrap_err()
                .contains("session.close has no reply")
        );
        let redacted = vec![record(
            TapKind::WireIn,
            3,
            json!({"type": "session.send", "id": 1, "redacted": true}),
        )];
        assert!(
            scenario(&redacted, Some(3), "x", "t")
                .unwrap_err()
                .contains("--redact")
        );
        let elsewhere = vec![
            record(
                TapKind::WireIn,
                3,
                json!({"type": "session.open", "id": 1, "cwd": "/a"}),
            ),
            record(TapKind::WireOut, 3, json!({"type": "ok", "id": 1})),
            record(
                TapKind::WireIn,
                3,
                json!({"type": "session.open", "id": 2, "cwd": "/b"}),
            ),
            record(TapKind::WireOut, 3, json!({"type": "ok", "id": 2})),
        ];
        assert!(
            scenario(&elsewhere, Some(3), "x", "t")
                .unwrap_err()
                .contains("outside")
        );
        let dollar = vec![
            record(
                TapKind::WireIn,
                3,
                json!({"type": "session.send", "id": 1, "text": "${HOME}"}),
            ),
            record(TapKind::WireOut, 3, json!({"type": "ok", "id": 1})),
        ];
        assert!(
            scenario(&dollar, Some(3), "x", "t")
                .unwrap_err()
                .contains("saved value")
        );
    }

    #[test]
    fn without_reviewed_it_writes_to_qa_private() {
        let args = |line: &str| {
            line.split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            parse(&args("t.jsonl --conn 3")).unwrap(),
            Args {
                trace: "t.jsonl".into(),
                conn: Some(3),
                name: None,
                reviewed: false,
                out: None
            }
        );
        assert!(parse(&args("t.jsonl --out x.toml")).is_err());
        assert!(parse(&args("t.jsonl --reviewed")).is_err());
        assert!(parse(&args("t.jsonl --reviewed --out x.toml")).is_ok());
        assert!(parse(&args("t.jsonl --name ../x")).is_err());
        assert!(parse(&args("")).is_err());
    }
}
