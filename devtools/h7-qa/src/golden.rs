//! Golden captures: what v1 shows for a scenario, kept so a refactor can
//! be checked against it (spec §22.2).
//!
//! ```text
//! h7-qa golden [DIR] [--check] [--server BIN] [--filter TEXT]
//! ```
//!
//! DIR (default `qa/golden`) holds `scenarios/<area>/<name>.toml`. Each
//! scenario runs as `h7-qa run` runs it, and what every client got is
//! written to `v1/<area>/<name>.jsonl`, client by client: the events
//! and transcripts in the order they came, then the UI pieces by plugin
//! (see [`arrange`]), with paths, ids and times made stable. `v1/<area>/<name>.txt` is a text render of the same lines.
//! `--check` writes nothing: it captures again and exits 1 when a file
//! differs from the one on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::runner::{self, Options};
use crate::scenario;
use crate::spawn::Bins;

const USAGE: &str = "usage: h7-qa golden [DIR] [--check] [--server BIN] [--filter TEXT]";

/// What a capture keeps of a server message: events, UI pieces and
/// transcripts, and the transcript a `session.open` reply carries.
pub fn captured(message: &Value) -> Option<Value> {
    match message["type"].as_str() {
        Some("event" | "ui" | "transcript") => Some(message.clone()),
        Some("ok") => {
            let result = &message["result"];
            let events = result["transcript"].as_array()?;
            Some(json!({
                "type": "transcript",
                "session_id": result["session"]["session_id"],
                "events": events,
                "last": true,
            }))
        }
        _ => None,
    }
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

/// `message` with the sandbox's paths, ids and times made stable.
/// `paths` are a placeholder and the path it stands for.
pub fn normalize(message: &Value, paths: &[(&str, String)], names: &mut Names) -> Value {
    let mut out = stable(message, None, paths, names);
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
    out
}

fn stable(value: &Value, key: Option<&str>, paths: &[(&str, String)], names: &mut Names) -> Value {
    match value {
        Value::String(text) => Value::String(ids(&with_placeholders(text, paths), names)),
        Value::Number(_) if key.is_some_and(is_time) => Value::from(0),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| stable(v, None, paths, names))
                .collect(),
        ),
        Value::Object(object) => {
            let mut out = Map::new();
            for (k, v) in object {
                let k = ids(&with_placeholders(k, paths), names);
                let v = stable(v, Some(&k), paths, names);
                out.insert(k, v);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// A key whose number is a clock reading or a measured time.
fn is_time(key: &str) -> bool {
    matches!(key, "at" | "ts" | "time" | "elapsed" | "since" | "started")
        || key.ends_with("_ms")
        || key.ends_with("_at")
        || key.ends_with("_secs")
}

/// `text` with each sandbox path, in any case and with either slash, as
/// its placeholder, and `/` between the names after it.
fn with_placeholders(text: &str, paths: &[(&str, String)]) -> String {
    let mut text = text.replace("\\\\?\\", "");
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
            let tail_end =
                (text[after..].find(char::is_whitespace)).map_or(text.len(), |n| after + n);
            let tail = text[after..tail_end].replace('\\', "/");
            text = format!("{}{placeholder}{tail}{}", &text[..at], &text[tail_end..]);
        }
    }
    text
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

/// One client's lines in a stable order: its events and transcripts as
/// they came; then each thread's last snapshot (`session_updated`); then
/// the pieces with no `key` (notices, actions), in order;
/// then, for each thread and plugin file `key`, the last piece it showed.
/// Whether a piece or an event comes first, and which states a plugin
/// shows on the way, depend on timing; where it settles does not.
pub fn arrange(lines: Vec<Value>) -> Vec<Value> {
    let (pieces, events): (Vec<Value>, Vec<Value>) =
        lines.into_iter().partition(|l| l["type"] == "ui");
    let mut snapshots: BTreeMap<String, Value> = BTreeMap::new();
    let mut out = Vec::new();
    for line in events {
        if line["event"]["kind"] == "session_updated" {
            let session = line["session_id"].as_str().unwrap_or_default();
            snapshots.insert(session.to_string(), line);
        } else {
            out.push(line);
        }
    }
    out.extend(snapshots.into_values());
    let mut keyed: BTreeMap<(String, String), Value> = BTreeMap::new();
    let mut loose = Vec::new();
    for piece in pieces {
        match piece["piece"]["key"].as_str() {
            Some(key) => {
                let session = piece["session_id"].as_str().unwrap_or_default();
                keyed.insert((key.to_string(), session.to_string()), piece);
            }
            None => loose.push(piece),
        }
    }
    for (n, mut piece) in loose.into_iter().chain(keyed.into_values()).enumerate() {
        piece["ui_id"] = Value::from(format!("<ui {}>", n + 1));
        out.push(piece);
    }
    out
}

/// One line of the text render per captured line (one per event for a
/// transcript).
pub fn render(lines: &[Value]) -> String {
    let mut out = String::new();
    for line in lines {
        let client = line["client"].as_str().unwrap_or("?");
        let session = line["session_id"].as_str().unwrap_or("-");
        match line["type"].as_str() {
            Some("event") => {
                let at = format!("{session} #{}", line["seq"]);
                out.push_str(&row(client, &at, &line["event"]));
            }
            Some("ui") => {
                let at = format!("ui {}", line["ui_id"].as_str().unwrap_or("?"));
                out.push_str(&row(client, &at, &line["piece"]));
            }
            Some("transcript") => {
                let at = format!("{session} transcript");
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
        _ => Value::Object(rest).to_string(),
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

struct Args {
    dir: PathBuf,
    check: bool,
    server: Option<PathBuf>,
    filter: Option<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        dir: PathBuf::from("qa/golden"),
        check: false,
        server: None,
        filter: None,
    };
    let mut dir = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = |name: &str| (rest.next().cloned()).ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--check" => parsed.check = true,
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
    for file in files {
        let relative = file
            .strip_prefix(&scenarios)
            .unwrap_or(&file)
            .with_extension("");
        let shown = relative.to_string_lossy().replace('\\', "/");
        if (args.filter.as_ref()).is_some_and(|f| !shown.contains(f.as_str())) {
            continue;
        }
        ran += 1;
        let out = args.dir.join("v1").join(&relative);
        match capture_one(&file, &out, &bins, args.check).await {
            Ok(()) if args.check => println!("same  {shown}"),
            Ok(()) => println!("wrote {shown}"),
            Err(why) => {
                bad += 1;
                println!("FAIL  {shown}: {why}");
            }
        }
    }
    println!("{ran} capture(s), {bad} failed");
    if bad > 0 || ran == 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Runs one scenario and writes (or checks) `out.jsonl` and `out.txt`.
async fn capture_one(file: &Path, out: &Path, bins: &Bins, check: bool) -> Result<(), String> {
    // Late pieces and events (a title, a plugin's last state) come in.
    let options = Options {
        keep: false,
        settle: Duration::from_millis(1500),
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
    let mut lines = Vec::new();
    for (client, seen) in &capture.clients {
        let mine = (seen.iter().filter_map(captured))
            .map(|m| normalize(&m, &paths, &mut names))
            .collect();
        for mut line in arrange(mine) {
            if let Some(object) = line.as_object_mut() {
                object.insert("client".into(), Value::from(client.as_str()));
            }
            lines.push(line);
        }
    }
    let jsonl: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let text = render(&lines);
    for (extension, now) in [("jsonl", &jsonl), ("txt", &text)] {
        let path = out.with_extension(extension);
        if check {
            let was = std::fs::read_to_string(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?
                .replace("\r\n", "\n");
            if let Some(why) = first_difference(&was, now) {
                return Err(format!("{} differs at {why}", path.display()));
            }
        } else {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, now).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn events_pieces_and_transcripts_are_kept() {
        for message in [
            json!({"type":"event","session_id":"s","seq":1,"event":{"kind":"text"}}),
            json!({"type":"ui","ui_id":"u","piece":{"kind":"notice"}}),
            json!({"type":"transcript","id":1,"session_id":"s","events":[],"last":true}),
        ] {
            assert_eq!(captured(&message), Some(message.clone()));
        }
        // A thread opened with its transcript in the reply.
        let opened = json!({"type":"ok","id":1001,"result":{"session":{"session_id":"s1-1"},
            "transcript":[{"kind":"user","text":"earlier question"}]}});
        assert_eq!(
            captured(&opened),
            Some(json!({"type":"transcript","session_id":"s1-1",
                "events":[{"kind":"user","text":"earlier question"}],"last":true}))
        );
        for other in [
            "hello_ok",
            "ok",
            "error",
            "sessions_changed",
            "chats_changed",
            "tap",
        ] {
            assert_eq!(captured(&json!({ "type": other })), None, "{other}");
        }
    }

    #[test]
    fn paths_ids_and_times_are_made_stable() {
        let paths = [("$WORK", "C:\\tmp\\h7-qa-1\\work".to_string())];
        let mut names = Names::default();
        let first = normalize(
            &json!({"type":"event","session_id":"96eca617-4572-4af3-8deb-2a2fec6e5c6b","seq":3,
                "event":{"kind":"tool_call","input":{"file_path":"C:/tmp/h7-qa-1/work/a.txt"},
                "at_ms":1766100000000_u64,"elapsed_ms":12}}),
            &paths,
            &mut names,
        );
        assert_eq!(
            first,
            json!({"type":"event","session_id":"<id 1>","seq":3,
                "event":{"kind":"tool_call","input":{"file_path":"$WORK/a.txt"},"at_ms":0,"elapsed_ms":0}})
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
    fn pieces_follow_the_events_and_a_keyed_piece_keeps_its_last_state() {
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
        assert_eq!(
            arrange(lines),
            vec![
                event(1),
                event(2),
                notice("<ui 1>", "one"),
                notice("<ui 2>", "two"),
                piece("<ui 3>", "agents/init.luau", "a"),
                piece("<ui 4>", "status/init.luau", "y"),
            ]
        );
    }

    #[test]
    fn a_thread_keeps_its_last_snapshot_after_its_events() {
        let snapshot = |seq: u64, title: &str| json!({"type":"event","session_id":"s1-1","seq":seq,"event":{"kind":"session_updated","session":{"title":title}}});
        let event = |seq: u64| json!({"type":"event","session_id":"s1-1","seq":seq,"event":{"kind":"text"}});
        let lines = vec![
            snapshot(1, "ping"),
            event(2),
            snapshot(3, "Fake answer"),
            event(4),
        ];
        assert_eq!(
            arrange(lines),
            vec![event(2), event(4), snapshot(3, "Fake answer")]
        );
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
}
