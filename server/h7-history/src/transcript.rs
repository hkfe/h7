//! A chat's jsonl file turned into entries to display.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::chats::is_chat_id;

/// One displayable thing in a stored chat.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    /// A message the user typed (a slash command as `/name args`).
    User(String),
    /// A block of assistant text.
    Text(String),
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
    /// The conversation was compacted here.
    Compacted,
    /// A background task ended: Claude Code's `<task-notification>`. The
    /// file can hold one task's more than once (as it was queued, and as
    /// Claude read it).
    TaskEnded {
        task_id: String,
        /// The tool call that started it, if the note says.
        tool_use_id: Option<String>,
        /// `completed`, `failed` or another word of the CLI's.
        status: String,
        summary: String,
    },
}

/// Loads a chat's entries. Lines it does not know are skipped. Only the
/// branch Claude resumes is shown: turns left behind by a rewind or an
/// edited prompt stay in the file but are not part of the chat.
pub fn load_transcript(path: &Path) -> io::Result<Vec<Entry>> {
    Ok(load_timed_transcript(path)?
        .into_iter()
        .map(|(_, entry)| entry)
        .collect())
}

/// [`load_transcript`], each entry with the time of its line (its
/// `timestamp`, Unix milliseconds), if the line has one.
pub fn load_timed_transcript(path: &Path) -> io::Result<Vec<(Option<u64>, Entry)>> {
    Ok(load_marked_transcript(path)?
        .into_iter()
        .map(|(at, _, entry)| (at, entry))
        .collect())
}

/// An entry with its line's time (Unix milliseconds) and `uuid`.
pub type MarkedEntry = (Option<u64>, Option<String>, Entry);

/// [`load_timed_transcript`], each entry also with its line's `uuid`, if
/// the line has one: the message id `claude --resume-session-at` takes.
pub fn load_marked_transcript(path: &Path) -> io::Result<Vec<MarkedEntry>> {
    let mut lines = Vec::new();
    each_line(BufReader::new(File::open(path)?), |text| {
        lines.extend(parse_line(text));
    })?;
    let mut live = live_lines(&lines);
    let calls: HashSet<&str> = (lines.iter().zip(&live))
        .filter(|(value, live)| **live && value["type"] == "assistant")
        .flat_map(|(value, _)| blocks(value).filter(|b| b["type"] == "tool_use"))
        .filter_map(|call| call["id"].as_str())
        .collect();
    // Of calls made together only the last one's answer is on the live
    // branch: the others' are of the chat too.
    for (value, live) in lines.iter().zip(&mut live) {
        *live |= value["type"] == "user"
            && blocks(value).any(|b| {
                b["type"] == "tool_result"
                    && b["tool_use_id"]
                        .as_str()
                        .is_some_and(|id| calls.contains(id))
            });
    }
    let mut entries = Vec::new();
    let mut launched = Vec::new();
    for (value, _) in lines.iter().zip(live).filter(|(_, live)| *live) {
        let at = value["timestamp"].as_str().and_then(rfc3339_ms);
        let id = uuid(value).map(str::to_string);
        launched.extend(Launched::read(value));
        entries.extend(line_entries(value).into_iter().map(|e| (at, id.clone(), e)));
    }
    end_silent(&mut entries, &launched, &path.with_extension(""));
    Ok(entries)
}

/// A subagent or workflow started in the background.
struct Launched {
    /// The tool call that started it.
    call: String,
    at: u64,
    /// Where it writes, in the chat's `subagents` folder. A workflow that
    /// is resumed writes where it did before.
    place: String,
}

impl Launched {
    /// The one that the `user` line `value` tells of.
    fn read(value: &Value) -> Option<Launched> {
        let result = &value["toolUseResult"];
        if value["type"] != "user" || result["status"] != "async_launched" {
            return None;
        }
        let at = rfc3339_ms(value["timestamp"].as_str()?)?;
        let items = value["message"]["content"].as_array()?;
        let call = items.iter().find_map(|i| i["tool_use_id"].as_str())?;
        let place = match (result["runId"].as_str(), result["agentId"].as_str()) {
            (Some(run), _) if is_chat_id(run) => format!("workflows/{run}"),
            (None, Some(agent)) if is_chat_id(agent) => format!("agent-{agent}.jsonl"),
            _ => return None,
        };
        Some(Launched {
            call: call.to_string(),
            at,
            place,
        })
    }

    /// When it last wrote (Unix milliseconds).
    fn last_write(&self, chat: &Path) -> Option<u64> {
        let place = chat.join("subagents").join(&self.place);
        let written = |path: &Path| {
            let time = fs::metadata(path).ok()?.modified().ok()?;
            u64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
        };
        match fs::read_dir(&place) {
            Ok(files) => (files.flatten())
                .filter_map(|file| written(&file.path()))
                .max(),
            Err(_) => written(&place),
        }
    }
}

/// Ends each background task whose end the chat does not tell (it was
/// stopped, or its `claude` was) where it last wrote: it would seem to
/// have run for as long as the chat goes on. `chat` is the chat's folder.
fn end_silent(entries: &mut Vec<MarkedEntry>, launched: &[Launched], chat: &Path) {
    for (i, task) in launched.iter().enumerate() {
        let told = entries.iter().any(|(_, _, entry)| {
            matches!(entry, Entry::TaskEnded { tool_use_id: Some(id), .. } if *id == task.call)
        });
        if told {
            continue;
        }
        let Some(wrote) = task.last_write(chat) else {
            continue;
        };
        let resumed = launched[i + 1..].iter().find(|l| l.place == task.place);
        let end = resumed
            .map_or(wrote, |next| wrote.min(next.at))
            .max(task.at);
        // One that wrote after the chat's last line may still work.
        let Some(place) = (entries.iter()).position(|(at, ..)| at.is_some_and(|at| at > end))
        else {
            continue;
        };
        let ended = Entry::TaskEnded {
            task_id: String::new(),
            tool_use_id: Some(task.call.clone()),
            status: "stopped".into(),
            summary: String::new(),
        };
        entries.insert(place, (Some(end), None, ended));
    }
}

/// An RFC 3339 time (`2026-12-17T10:04:05.123Z`, or with an offset such as
/// `+02:00`) as Unix milliseconds; `None` if it is not one.
pub fn rfc3339_ms(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let digits = text.get(from..from + len)?;
        digits
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    if second > 60 {
        return None;
    }
    let mut at = 19;
    let mut millis = 0;
    if b[at] == b'.' {
        at += 1;
        let start = at;
        while at < b.len() && b[at].is_ascii_digit() {
            at += 1;
        }
        let digits = &text[start..at];
        if digits.is_empty() {
            return None;
        }
        // Milliseconds: the first three digits, padded.
        let three: String = digits.chars().chain("000".chars()).take(3).collect();
        millis = three.parse::<i64>().ok()?;
    }
    let offset = match &text[at..] {
        "Z" | "z" => 0,
        zone if zone.len() == 6 && matches!(zone.as_bytes()[0], b'+' | b'-') => {
            if zone.as_bytes()[3] != b':' {
                return None;
            }
            let (h, m) = (num(at + 1, 2)?, num(at + 4, 2)?);
            let minutes = h * 60 + m;
            if zone.starts_with('-') {
                -minutes
            } else {
                minutes
            }
        }
        _ => return None,
    };
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second - offset * 60;
    u64::try_from(secs * 1_000 + millis).ok()
}

/// Which lines belong to the conversation Claude resumes. The file is a
/// tree: each message names its parent, and a rewind appends a new branch
/// from an earlier message. Claude goes on from the newest message, so the
/// live chat is that message and its ancestors. A compact boundary has no
/// parent but names the message before it. Lines without a uuid are kept;
/// a file with none is read in order.
fn live_lines(lines: &[Value]) -> Vec<bool> {
    let leaf = lines.iter().rposition(|v| {
        uuid(v).is_some()
            && v["isSidechain"] != true
            && matches!(v["type"].as_str(), Some("user" | "assistant" | "system"))
    });
    let Some(mut at) = leaf else {
        return vec![true; lines.len()];
    };
    let by_uuid: HashMap<&str, usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, v)| Some((uuid(v)?, i)))
        .collect();
    let mut live: Vec<bool> = lines.iter().map(|v| uuid(v).is_none()).collect();
    loop {
        live[at] = true;
        let line = &lines[at];
        let Some(parent) = line["parentUuid"]
            .as_str()
            .or_else(|| line["logicalParentUuid"].as_str())
        else {
            break;
        };
        match by_uuid.get(parent) {
            Some(&p) if !live[p] => at = p,
            Some(_) => break,
            // The parent is not in the file: keep everything before
            // rather than lose the start of the chat.
            None => {
                live[..at].iter_mut().for_each(|l| *l = true);
                break;
            }
        }
    }
    live
}

/// A jsonl line as JSON. A string that holds half of a UTF-16 pair (an
/// emoji cut where Claude Code cut a long text) is written as a lone
/// `\u` escape, which serde_json refuses; such an escape is read as
/// U+FFFD instead of losing the line.
pub(crate) fn parse_line(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text)
        .or_else(|_| serde_json::from_str::<Value>(&replace_lone_surrogates(text)))
        .ok()
}

/// The line with each `\u` escape of an unpaired UTF-16 surrogate
/// replaced by `\ufffd`.
fn replace_lone_surrogates(line: &str) -> String {
    fn escape_at(bytes: &[u8], at: usize) -> Option<u16> {
        let hex = bytes.get(at..at + 6)?;
        if hex[0] != b'\\' || hex[1] != b'u' {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(&hex[2..]).ok()?, 16).ok()
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        let Some(unit) = escape_at(bytes, i) else {
            // Some other escape, such as `\\\\`: skip both characters.
            i += 2;
            continue;
        };
        let paired = (0xD800..0xDC00).contains(&unit)
            && escape_at(bytes, i + 6).is_some_and(|low| (0xDC00..0xE000).contains(&low));
        if paired {
            i += 12;
        } else if (0xD800..0xE000).contains(&unit) {
            out.push_str(&line[start..i]);
            out.push_str("\\ufffd");
            i += 6;
            start = i;
        } else {
            i += 6;
        }
    }
    out.push_str(&line[start..]);
    out
}

/// How full the context was after the chat's last answer: the input
/// tokens of the main agent's last message, cached ones included. After a
/// compaction with no answer since, the size it left (`postTokens`), or
/// `None` if it does not say. `None` if no message says.
pub fn last_context(path: &Path) -> Option<u64> {
    let mut last = None;
    // A read error ends the reading: what was read so far counts.
    let _ = each_line(BufReader::new(File::open(path).ok()?), |line| {
        if line.contains("\"compact_boundary\"") {
            if let Some(value) = parse_line(line)
                && value["type"] == "system"
                && value["subtype"] == "compact_boundary"
                && value["isSidechain"] != true
            {
                let meta = &value["compactMetadata"];
                last = meta["postTokens"]
                    .as_u64()
                    .or_else(|| meta["post_tokens"].as_u64());
            }
            return;
        }
        if !line.contains("\"usage\"") {
            return;
        }
        let Some(value) = parse_line(line) else {
            return;
        };
        if value["type"] != "assistant" || value["isSidechain"] == true {
            return;
        }
        let usage = &value["message"]["usage"];
        let tokens: u64 = [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .filter_map(|k| usage[*k].as_u64())
        .sum();
        if tokens > 0 {
            last = Some(tokens);
        }
    });
    last
}

/// Calls `each` with every line of a chat file (without its line break).
/// A line that is not UTF-8, cut mid-character by a crash while Claude
/// wrote it, is skipped, not the rest of the file. A read error stops the
/// reading, and is returned: it would only come again.
pub(crate) fn each_line(mut reader: impl BufRead, mut each: impl FnMut(&str)) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if let Ok(text) = std::str::from_utf8(&line) {
            each(text.trim_end_matches(['\n', '\r']));
        }
    }
}

fn uuid(value: &Value) -> Option<&str> {
    value["uuid"].as_str()
}

fn line_entries(value: &Value) -> Vec<Entry> {
    if value["isSidechain"] == true {
        return Vec::new();
    }
    match value["type"].as_str().unwrap_or_default() {
        "user" => {
            let mut entries = message_text(value).map_or_else(Vec::new, |t| tasks_ended(&t));
            if let Some(text) = user_text(value) {
                entries.push(Entry::User(text));
            }
            if !entries.is_empty() {
                return entries;
            }
            blocks(value)
                .filter(|b| b["type"] == "tool_result")
                .map(|b| Entry::ToolResult {
                    id: string(&b["tool_use_id"]),
                    output: content_text(&b["content"]),
                    is_error: b["is_error"].as_bool().unwrap_or(false),
                })
                .collect()
        }
        "assistant" => blocks(value)
            .filter_map(|b| match b["type"].as_str()? {
                "text" => Some(Entry::Text(string(&b["text"]))),
                "tool_use" => Some(Entry::ToolCall {
                    id: string(&b["id"]),
                    name: string(&b["name"]),
                    input: b["input"].clone(),
                }),
                _ => None,
            })
            .collect(),
        "system" if value["subtype"] == "compact_boundary" => vec![Entry::Compacted],
        // Queued while Claude worked: this line has the time it ended.
        "queue-operation" => tasks_ended(value["content"].as_str().unwrap_or_default()),
        // Read by Claude in the middle of a turn.
        "attachment" if value["attachment"]["type"] == "queued_command" => {
            tasks_ended(value["attachment"]["prompt"].as_str().unwrap_or_default())
        }
        _ => Vec::new(),
    }
}

/// The text of a `user` line that is no tool result.
fn message_text(value: &Value) -> Option<String> {
    match &value["message"]["content"] {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) if items.iter().all(|i| i["type"] != "tool_result") => {
            Some(content_text(&value["message"]["content"]))
        }
        _ => None,
    }
}

/// The `<task-notification>`s `text` starts with. One further on is only
/// quoted, by the user or in an answer.
fn tasks_ended(text: &str) -> Vec<Entry> {
    const OPEN: &str = "<task-notification>";
    const CLOSE: &str = "</task-notification>";
    let mut entries = Vec::new();
    let mut rest = text.trim_start();
    while let Some(inner) = rest.strip_prefix(OPEN)
        && let Some(end) = inner.find(CLOSE)
    {
        let note = &inner[..end];
        rest = inner[end + CLOSE.len()..].trim_start();
        // A note with no status is on a task that goes on.
        let Some(status) = tag(note, "status") else {
            continue;
        };
        entries.push(Entry::TaskEnded {
            task_id: tag(note, "task-id").unwrap_or_default(),
            tool_use_id: tag(note, "tool-use-id").filter(|id| !id.is_empty()),
            status,
            summary: tag(note, "summary").unwrap_or_default(),
        });
    }
    entries
}

/// What the user typed in a `user` line, if it is a real user message:
/// not meta, not a compact summary, not a tool result, not the CLI's own
/// output. A slash command comes back as `/name args`. Blocks the CLI
/// wraps in a known tag (`<local-command-stdout>`, `<ide_opened_file>`, …)
/// are left out, the rest kept: a message that starts with `<` is still
/// the user's. A message of images only shows as `[image]`.
pub(crate) fn user_text(value: &Value) -> Option<String> {
    if value["type"] != "user" || value["isMeta"] == true || value["isCompactSummary"] == true {
        return None;
    }
    let content = &value["message"]["content"];
    let parts: Vec<&str> = match content {
        Value::String(s) => vec![s.as_str()],
        Value::Array(items) => {
            if items.iter().any(|i| i["type"] == "tool_result") {
                return None;
            }
            items.iter().filter_map(|i| i["text"].as_str()).collect()
        }
        _ => return None,
    };
    let raw = parts.join("\n");
    if is_command(&raw)
        && let Some(name) = tag(&raw, "command-name")
    {
        let args = tag(&raw, "command-args").unwrap_or_default();
        return Some(format!("{name} {args}").trim().to_string());
    }
    // Claude Code's mark of an interrupted turn, not something typed.
    if raw.trim_start().starts_with(INTERRUPTED) {
        return None;
    }
    let kept: Vec<&str> = parts
        .into_iter()
        .map(without_wrappers)
        .filter(|t| !t.is_empty())
        .collect();
    if kept.is_empty() {
        let image = blocks(value).any(|b| b["type"] == "image");
        return image.then(|| "[image]".to_string());
    }
    Some(kept.join("\n"))
}

/// How Claude Code's note of an interrupted turn starts (`[Request
/// interrupted by user]`, `... for tool use]`).
const INTERRUPTED: &str = "[Request interrupted by user";

/// Whether `text` is a slash command as Claude Code stores it: it starts
/// with its `<command-message>` or `<command-name>` tag and has nothing
/// but such tags. A message that only quotes the tags is the user's.
fn is_command(text: &str) -> bool {
    let text = text.trim_start();
    (text.starts_with("<command-message>") || text.starts_with("<command-name>"))
        && without_wrappers(text).is_empty()
}

/// Tags Claude Code wraps its own text in when it stores it as a user
/// message: command output, IDE context, reminders; and the one H7 puts the
/// earlier conversation of a thread that changed agent in. Only these are
/// hidden.
const WRAPPERS: &[&str] = &[
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "command-message",
    "command-name",
    "command-args",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "system-reminder",
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "user-prompt-submit-hook",
    "task-notification",
    "h7-handoff",
];

/// `text` trimmed, without the known wrapper elements it starts with.
fn without_wrappers(text: &str) -> &str {
    let mut rest = text.trim();
    'strip: loop {
        for name in WRAPPERS {
            let open = format!("<{name}>");
            let close = format!("</{name}>");
            if let Some(inner) = rest.strip_prefix(open.as_str())
                && let Some(end) = inner.find(&close)
            {
                rest = inner[end + close.len()..].trim_start();
                continue 'strip;
            }
        }
        return rest;
    }
}

/// The text inside `<name>…</name>`, trimmed.
fn tag(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].trim().to_string())
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| i["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The content blocks of a message, in order.
pub(crate) fn blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value["message"]["content"].as_array().into_iter().flatten()
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reader whose every read fails the same way, as a bad disk does.
    struct Failing;

    impl io::Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("bad sector"))
        }
    }

    // A read error that keeps coming used to be skipped and read again,
    // forever, holding the session's launch lock.
    #[test]
    fn a_read_error_stops_the_reading() {
        let mut calls = 0;
        assert!(each_line(BufReader::new(Failing), |_| calls += 1).is_err());
        assert_eq!(calls, 0);
    }

    #[test]
    fn a_line_that_is_not_utf8_is_skipped_and_the_rest_read() {
        let bytes: &[u8] = b"one\r\n\xe2\x82\ntwo";
        let mut lines = Vec::new();
        each_line(bytes, |l| lines.push(l.to_string())).unwrap();
        assert_eq!(lines, ["one", "two"]);
    }
}
