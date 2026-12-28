//! The three comparisons: (a) the two mappers on every `session/update`,
//! (b) the pure helpers on every JSON value of an input, (c) the whole
//! stream through `Lines<AcpParser>` against the 0.5 model.

use h7_acp::map as map05;
use h7_backend_acp::AcpParser;
use h7_backend_acp::map as map06;
use h7_backend_contract::lenient::lenient;
use h7_backend_contract::rpc::{RpcId, RpcResponse};
use h7_backend_contract::{BackendEvent, LineBuffer, Lines, StreamParser};
use serde_json::{Value, json};

use super::canon::{self, Out};
use super::reference::{self, Ref05, response_value};

pub const TURN: &str = include_str!("../fixtures/acp-v1/turn.jsonl");
pub const FROM_05: &str = include_str!("../fixtures/acp-v1/from-05.jsonl");

/// Both fixtures, by name.
pub fn fixtures() -> [(&'static str, &'static str); 2] {
    [("turn.jsonl", TURN), ("from-05.jsonl", FROM_05)]
}

/// The lines of a fixture (its own line endings gone).
pub fn lines(fixture: &str) -> Vec<String> {
    fixture
        .lines()
        .map(|l| l.trim_end_matches('\r').to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

pub fn join(lines: &[String], ending: &str) -> Vec<u8> {
    let mut out = String::new();
    for line in lines {
        out.push_str(line);
        out.push_str(ending);
    }
    out.into_bytes()
}

/// A line as JSON, the way 0.6 reads it, if it is JSON.
pub fn json_of(line: &str) -> Option<Value> {
    serde_json::from_str(&lenient(line.trim())).ok()
}

/// What 0.6 gave for a stream.
pub struct Run06 {
    pub events: Vec<BackendEvent>,
    pub replies: Vec<Value>,
    pub responses: Vec<Value>,
}

fn response06(response: RpcResponse) -> Value {
    let id = serde_json::to_value(&response.id).expect("ids serialize");
    let result = response.result.map_err(|e| (e.code, e.message, e.data));
    response_value(id, &result)
}

fn take(parser: &mut Lines<AcpParser>, run: &mut Run06) {
    for reply in parser.take_replies() {
        run.replies
            .push(serde_json::from_str(&reply).expect("replies are JSON"));
    }
    run.responses
        .extend(parser.take_responses().into_iter().map(response06));
}

/// One step of a scripted run: a chunk of bytes, or H7 sending a prompt.
#[derive(Debug, Clone)]
pub enum Step {
    Bytes(Vec<u8>),
    Prompt(i64),
}

pub fn run06(steps: &[Step], session: Option<&str>, max: usize) -> Run06 {
    let mut parser = Lines::with_max(AcpParser::new(session.map(String::from)), max);
    let mut run = Run06 {
        events: Vec::new(),
        replies: Vec::new(),
        responses: Vec::new(),
    };
    for step in steps {
        match step {
            Step::Bytes(bytes) => {
                let events = parser.feed(bytes);
                run.events.extend(events);
            }
            Step::Prompt(id) => parser.handler_mut().prompt_sent(RpcId::Num(*id)),
        }
        take(&mut parser, &mut run);
    }
    let events = parser.finish();
    run.events.extend(events);
    take(&mut parser, &mut run);
    run
}

/// The model through the same steps; a prompt step falls between lines
/// (a scripted run feeds whole lines).
pub fn run05(steps: &[Step], session: Option<&str>, max: usize) -> Ref05 {
    let mut model = Ref05::new(session);
    let mut pending = Vec::new();
    for step in steps {
        match step {
            Step::Bytes(bytes) => pending.extend_from_slice(bytes),
            Step::Prompt(id) => {
                flush_whole_lines(&mut model, &mut pending, max);
                model.prompt_sent(*id);
            }
        }
    }
    for line in reference::frame(&pending, max) {
        model.framed(line);
    }
    model.end();
    model
}

fn flush_whole_lines(model: &mut Ref05, pending: &mut Vec<u8>, max: usize) {
    if let Some(at) = pending.iter().rposition(|b| *b == b'\n') {
        let whole: Vec<u8> = pending.drain(..=at).collect();
        for line in reference::frame(&whole, max) {
            model.framed(line);
        }
    }
}

/// `bytes` cut into pieces of the given sizes (cycling), as steps.
pub fn chunked(bytes: &[u8], sizes: &[usize]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut at = 0;
    let mut i = 0;
    while at < bytes.len() {
        let size = sizes
            .get(i % sizes.len().max(1))
            .copied()
            .unwrap_or(bytes.len())
            .max(1);
        let end = (at + size).min(bytes.len());
        steps.push(Step::Bytes(bytes[at..end].to_vec()));
        at = end;
        i += 1;
    }
    steps
}

fn first_difference(a: &[Value], b: &[Value]) -> String {
    let at = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    format!(
        "first difference at {at}:\n  0.5: {}\n  0.6: {}\n0.5 all: {}\n0.6 all: {}",
        a.get(at).map_or("(end)".into(), Value::to_string),
        b.get(at).map_or("(end)".into(), Value::to_string),
        Value::Array(a.to_vec()),
        Value::Array(b.to_vec()),
    )
}

/// (c): the steps through 0.6 and the model give the same events, the
/// same answers to the agent and the same replies handed over.
pub fn stream_diff(steps: &[Step], session: Option<&str>, max: usize) -> Result<Ref05, String> {
    let model = run05(steps, session, max);
    let run = run06(steps, session, max);
    let want: Vec<Value> = model.out.iter().map(canon::out05).collect();
    let got = canon::events06(&run.events, true)?;
    if want != got {
        return Err(format!("events differ: {}", first_difference(&want, &got)));
    }
    if model.replies != run.replies {
        return Err(format!(
            "answers to the agent differ: {}",
            first_difference(&model.replies, &run.replies)
        ));
    }
    if model.responses != run.responses {
        return Err(format!(
            "replies handed over differ: {}",
            first_difference(&model.responses, &run.responses)
        ));
    }
    Ok(model)
}

/// (c) on `bytes` in one piece and in `sizes` pieces.
pub fn bytes_diff(bytes: &[u8], session: Option<&str>, sizes: &[usize]) -> Result<Ref05, String> {
    let max = LineBuffer::DEFAULT_MAX;
    let model = stream_diff(&[Step::Bytes(bytes.to_vec())], session, max)
        .map_err(|e| format!("one piece: {e}"))?;
    stream_diff(&chunked(bytes, sizes), session, max)
        .map_err(|e| format!("pieces of {sizes:?}: {e}"))?;
    Ok(model)
}

fn canon05(events: Vec<h7_backend::Event>) -> Vec<Value> {
    events.iter().map(canon::event05).collect()
}

fn canon06(events: Vec<h7_backend_contract::EventBody>) -> Vec<Value> {
    events.iter().filter_map(canon::body06).collect()
}

/// Every value in `value`, itself included.
pub fn nodes(value: &Value) -> Vec<&Value> {
    let mut out = vec![value];
    let mut at = 0;
    while at < out.len() {
        match out[at] {
            Value::Object(map) => out.extend(map.values()),
            Value::Array(items) => out.extend(items.iter()),
            _ => {}
        }
        at += 1;
    }
    out
}

/// (a): the lines' updates through both mappers, a turn's end at each
/// prompt reply and a flush at the end; at every line the stateful
/// `permission_tool` of both on every value of the line too.
pub fn mapper_diff(lines: &[String]) -> Result<(), String> {
    let mut m05 = map05::Mapper::new();
    let mut m06 = map06::Mapper::new();
    for (at, line) in lines.iter().enumerate() {
        let Some(value) = json_of(line) else {
            continue;
        };
        let (a, b) = if value["method"] == "session/update" {
            let update = &value["params"]["update"];
            let mut a = canon05(m05.update(update));
            if canon::options_missing(update) {
                a.insert(0, canon::out05(&Out::BadLine));
            }
            (a, canon06(m06.update(update)))
        } else if let Some(reason) = value["result"]["stopReason"].as_str() {
            (canon05(m05.end_turn(reason)), canon06(m06.end_turn(reason)))
        } else {
            (Vec::new(), Vec::new())
        };
        if a != b {
            return Err(format!(
                "line {at}: mappers differ: {}",
                first_difference(&a, &b)
            ));
        }
        for node in nodes(&value) {
            let (a, b) = (m05.permission_tool(node), m06.permission_tool(node));
            if a != b {
                return Err(format!(
                    "line {at}: permission_tool({node}) differs: {a:?} vs {b:?}"
                ));
            }
        }
    }
    let (a, b) = (canon05(m05.flush()), canon06(m06.flush()));
    if a != b {
        return Err(format!("flush differs: {}", first_difference(&a, &b)));
    }
    Ok(())
}

/// The kinds `canonical` names, and some it does not.
const KINDS: &[&str] = &[
    "execute",
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "fetch",
    "think",
    "switch_mode",
    "other",
    "",
    "EXECUTE",
];

/// (b): the pure helpers on every value of `value`.
pub fn helpers_diff(value: &Value) -> Result<(), String> {
    let mut titles = vec![String::new()];
    for node in nodes(value) {
        let options05 = reference::options05(node);
        let options06: Vec<(String, String)> = map06::permission_options(node)
            .into_iter()
            .map(|o| (o.id, o.kind))
            .collect();
        if options05 != options06 {
            return Err(format!(
                "permission_options({node}): {options05:?} vs {options06:?}"
            ));
        }
        let picked05 = map05::permission_options(node);
        let picked06 = map06::permission_options(node);
        for allow in [true, false] {
            let (a, b) = (
                map05::pick_option(&picked05, allow),
                map06::pick_option(&picked06, allow),
            );
            if a != b {
                return Err(format!("pick_option({node}, {allow}): {a:?} vs {b:?}"));
            }
        }
        let (a, b) = (map05::content_text(node), map06::content_text(node));
        if a != b {
            return Err(format!("content_text({node}): {a:?} vs {b:?}"));
        }
        let kind = node["kind"].as_str().unwrap_or_default();
        let title = node["title"].as_str().unwrap_or_default();
        let (a, b) = (map05::canonical(kind, title), map06::canonical(kind, title));
        if a != b {
            return Err(format!("canonical({kind:?}, {title:?}): {a:?} vs {b:?}"));
        }
        if let Some(s) = node.as_str() {
            titles.push(s.to_owned());
        }
    }
    for kind in KINDS {
        for title in &titles {
            let (a, b) = (map05::canonical(kind, title), map06::canonical(kind, title));
            if a != b {
                return Err(format!("canonical({kind:?}, {title:?}): {a:?} vs {b:?}"));
            }
        }
    }
    Ok(())
}

/// All three on the lines of one stream (joined with `\n`).
pub fn all_diffs(
    lines: &[String],
    session: Option<&str>,
    sizes: &[usize],
) -> Result<Ref05, String> {
    mapper_diff(lines)?;
    for line in lines {
        if let Some(value) = json_of(line) {
            helpers_diff(&value)?;
        }
    }
    bytes_diff(&join(lines, "\n"), session, sizes)
}

/// The out of a model, for asserting what a fixture exercises.
pub fn out_types(model: &Ref05) -> Vec<String> {
    model
        .out
        .iter()
        .map(|o| match o {
            Out::BadLine => "bad_line".to_owned(),
            other => canon::out05(other)["type"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        })
        .collect()
}

/// `{"jsonrpc":"2.0","method":"session/update",..}` of `update` in `session`.
pub fn update_line(session: &str, update: Value) -> String {
    json!({"jsonrpc": "2.0", "method": "session/update",
           "params": {"sessionId": session, "update": update}})
    .to_string()
}
