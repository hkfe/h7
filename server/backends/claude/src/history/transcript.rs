//! A chat's jsonl file turned into entries to display.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use serde_json::Value;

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
    marked_entries(BufReader::new(File::open(path)?))
}

/// [`load_marked_transcript`] of a chat file's bytes.
fn marked_entries(reader: impl BufRead) -> io::Result<Vec<MarkedEntry>> {
    let mut lines = Vec::new();
    each_line(reader, |text| {
        lines.extend(parse_line(text));
    })?;
    let live = live_lines(&lines);
    Ok(lines
        .iter()
        .zip(live)
        .filter(|(_, live)| *live)
        .flat_map(|(value, _)| {
            let at = value["timestamp"].as_str().and_then(rfc3339_ms);
            let id = uuid(value).map(str::to_string);
            line_entries(value)
                .into_iter()
                .map(move |entry| (at, id.clone(), entry))
        })
        .collect())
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
    if !(1..=12).contains(&month) || day < 1 || day > month_days(year, month) {
        return None;
    }
    if hour > 23 || minute > 59 {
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
            if h > 23 || m > 59 {
                return None;
            }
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

/// Days in `month` (1 to 12) of `year`, in the Gregorian calendar.
fn month_days(year: i64, month: i64) -> i64 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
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
    context_in(BufReader::new(File::open(path).ok()?))
}

/// [`last_context`] of a chat file's bytes.
fn context_in(reader: impl BufRead) -> Option<u64> {
    let mut last = None;
    // A read error ends the reading: what was read so far counts.
    let _ = each_line(reader, |line| {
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
        // The CLI's numbers: huge ones must not overflow.
        .fold(0, u64::saturating_add);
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

    // The token counts are the CLI's numbers: a context size whose parts
    // add up past u64::MAX is u64::MAX, never an overflow.
    #[test]
    fn overflowing_token_counts_saturate() {
        let max = u64::MAX;
        let line = format!(
            r#"{{"type":"assistant","message":{{"usage":{{"input_tokens":{max},"cache_creation_input_tokens":{max},"cache_read_input_tokens":1}}}}}}"#
        );
        assert_eq!(context_in(line.as_bytes()), Some(u64::MAX));
    }

    // RFC 3339 as Claude Code writes it, to Unix milliseconds: every field
    // weighed, fractions cut to milliseconds, offsets taken away, `t`, `z`
    // and a space allowed. Anything that is not a real time is `None`: a
    // field out of range, a day past its month's end, an offset past
    // 23:59, a time before 1970, a wrong separator, text that is not ASCII
    // (no panic).
    #[test]
    fn rfc3339_reads_only_valid_times() {
        let rows: &[(&str, Option<u64>)] = &[
            ("1970-01-01T00:00:00Z", Some(0)),
            ("1970-01-02T01:02:03Z", Some(90_123_000)),
            ("1970-01-01T23:59:59Z", Some(86_399_000)),
            ("1970-12-31T00:00:00Z", Some(31_449_600_000)),
            ("2026-12-03T10:00:00.123456Z", Some(1_796_292_000_123)),
            // Leap days, a leap second.
            ("2000-02-29T12:00:00.000Z", Some(951_825_600_000)),
            ("2000-02-29T00:00:00Z", Some(951_782_400_000)),
            ("2024-02-29T00:00:00Z", Some(1_709_164_800_000)),
            ("1970-01-01T00:00:60Z", Some(60_000)),
            // Lower case and a space.
            ("1970-01-01t00:00:01z", Some(1_000)),
            ("1970-01-01 00:00:01Z", Some(1_000)),
            // Fractions: the first three digits.
            ("1970-01-01T00:00:01.5Z", Some(1_500)),
            ("1970-01-01T00:00:00.1Z", Some(100)),
            ("1970-01-01T00:00:00.12Z", Some(120)),
            ("1970-01-01T00:00:00.1239Z", Some(123)),
            // Offsets.
            ("2026-12-03T12:00:00+02:00", Some(1_796_292_000_000)),
            ("2026-12-03T05:00:00-05:00", Some(1_796_292_000_000)),
            ("1970-01-01T05:30:00+05:30", Some(0)),
            ("1970-01-01T00:00:00-01:15", Some(4_500_000)),
            ("2026-12-17T10:04:05+23:59", Some(1_797_415_505_000)),
            // Not times.
            ("", None),
            ("2026-12-03", None),
            ("2026-12-03T10:00:00", None),
            ("2026-12-03T10:00:00.Z", None),
            ("1970-01-01T00:00:00.5", None),
            ("x026-12-03T10:00:00Z", None),
            ("1970-01-01T00:00:61Z", None),
            ("1970-01-01T24:00:00Z", None),
            ("1970-01-01T00:60:00Z", None),
            ("1970-00-01T00:00:00Z", None),
            ("2026-13-03T10:00:00Z", None),
            ("1970-01-00T00:00:00Z", None),
            ("1970-01-32T00:00:00Z", None),
            ("2026-02-29T00:00:00Z", None),
            ("2026-02-30T00:00:00Z", None),
            ("2026-04-31T00:00:00Z", None),
            ("1900-02-29T00:00:00Z", None),
            ("1969-12-31T23:59:59Z", None),
            ("2026-12-17T10:04:05+24:00", None),
            ("2026-12-17T10:04:05-00:60", None),
            ("1970-01-01T05:30:00+0530", None),
            ("1970-01-01T05:30:00+05-30", None),
            ("1970-01-01T05:30:00+05:30x", None),
            ("1970-01-01T05:30:00 05:30", None),
            ("1970-01-01T05:30:00+05:3x", None),
            ("1970/01-01T00:00:00Z", None),
            ("1970-01/01T00:00:00Z", None),
            ("1970-01-01X00:00:00Z", None),
            ("1970-01-01T00-00:00Z", None),
            ("1970-01-01T00:00-00Z", None),
            ("1970-01-01T00:00:0\u{20ac}Z", None),
            ("1970-01-01T00:00:00Z\u{e9}", None),
            ("1970-01-01T00:00:00+00\u{20ac}", None),
            ("\u{20ac}970-01-01T00:00:00Z", None),
        ];
        for (text, want) in rows {
            assert_eq!(rfc3339_ms(text), *want, "{text:?}");
        }
    }

    #[test]
    fn a_line_that_is_not_utf8_is_skipped_and_the_rest_read() {
        let bytes: &[u8] = b"one\r\n\xe2\x82\ntwo";
        let mut lines = Vec::new();
        each_line(bytes, |l| lines.push(l.to_string())).unwrap();
        assert_eq!(lines, ["one", "two"]);
    }
}

/// Randomized tests of the line reader, the time parser and the tree walk
/// (`PROPTEST_CASES` sets how many cases each runs).
#[cfg(test)]
mod props {
    use super::*;
    use crate::history::fuzz::{cases, line, text, value};
    use proptest::prelude::*;
    use serde_json::json;

    /// Days from 1970-01-01, counted another way than `rfc3339_ms` does.
    fn days_since_epoch(year: i64, month: i64, day: i64) -> i64 {
        let leaps = |y: i64| y / 4 - y / 100 + y / 400;
        let mut days = 365 * (year - 1970) + leaps(year - 1) - leaps(1969);
        for m in 1..month {
            days += month_days(year, m);
        }
        days + day - 1
    }

    /// A time as `rfc3339_ms` reads it, with its parts.
    fn valid_time() -> impl Strategy<Value = (String, Option<u64>)> {
        (1900i64..=9999, 1i64..=12, 0i64..24, 0i64..60, 0i64..60)
            .prop_flat_map(|(y, mo, h, mi, s)| {
                (
                    Just((y, mo, h, mi, s)),
                    1..=month_days(y, mo),
                    proptest::option::of("[0-9]{1,9}"),
                    prop_oneof![
                        Just(None),
                        (any::<bool>(), 0i64..24, 0i64..60).prop_map(Some)
                    ],
                    prop::sample::select(vec!['T', 't', ' ']),
                    any::<bool>(),
                )
            })
            .prop_map(|((y, mo, h, mi, s), d, frac, zone, sep, lower_z)| {
                let mut text = format!("{y:04}-{mo:02}-{d:02}{sep}{h:02}:{mi:02}:{s:02}");
                let mut millis = 0;
                if let Some(frac) = &frac {
                    text.push('.');
                    text.push_str(frac);
                    let three: String = frac.chars().chain("000".chars()).take(3).collect();
                    millis = three.parse::<i64>().unwrap();
                }
                let offset = match zone {
                    None => {
                        text.push(if lower_z { 'z' } else { 'Z' });
                        0
                    }
                    Some((minus, oh, om)) => {
                        let sign = if minus { '-' } else { '+' };
                        text.push_str(&format!("{sign}{oh:02}:{om:02}"));
                        let minutes = oh * 60 + om;
                        if minus { -minutes } else { minutes }
                    }
                };
                let secs =
                    days_since_epoch(y, mo, d) * 86_400 + h * 3_600 + mi * 60 + s - offset * 60;
                (text, u64::try_from(secs * 1_000 + millis).ok())
            })
    }

    /// A time-shaped string with one byte changed or cut.
    fn near_time() -> impl Strategy<Value = String> {
        (
            valid_time(),
            any::<prop::sample::Index>(),
            any::<u8>(),
            0u8..3,
        )
            .prop_map(|((text, _), at, byte, how)| {
                let mut bytes = text.into_bytes();
                let i = at.index(bytes.len());
                match how {
                    0 => bytes[i] = byte,
                    1 => bytes.truncate(i),
                    _ => bytes.insert(i, byte),
                }
                String::from_utf8_lossy(&bytes).into_owned()
            })
    }

    /// JSON text whose strings hold escapes of UTF-16 units, paired or not.
    fn surrogate_line() -> impl Strategy<Value = (String, String)> {
        let piece = prop_oneof![
            "[a-z\\\\\"{}]{0,4}".prop_map(|s| (serde_json::to_string(&s).unwrap(), s)),
            // A lone high half, kept from pairing with a low half after it.
            (0xD800u16..0xDC00).prop_map(|u| (format!("\"\\u{u:04x}x\""), "\u{fffd}x".into())),
            (0xDC00u16..0xE000).prop_map(|u| (format!("\"\\u{u:04X}\""), "\u{fffd}".into())),
            any::<char>().prop_map(|c| {
                let mut units = [0u16; 2];
                let escaped: String = c
                    .encode_utf16(&mut units)
                    .iter()
                    .map(|u| format!("\\u{u:04x}"))
                    .collect();
                (format!("\"{escaped}\""), c.to_string())
            }),
        ];
        prop::collection::vec(piece, 0..8).prop_map(|pieces| {
            let mut json = String::new();
            let mut want = String::new();
            for (literal, text) in pieces {
                // Each literal is `"..."`: join them inside one string.
                json.push_str(&literal[1..literal.len() - 1]);
                want.push_str(&text);
            }
            (format!("{{\"text\":\"{json}\"}}"), want)
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases(32)))]

        #[test]
        fn time_parsing_never_panics(s in prop_oneof![any::<String>(), near_time()]) {
            let _ = rfc3339_ms(&s);
        }

        #[test]
        fn a_valid_time_reads_as_its_unix_milliseconds((text, want) in valid_time()) {
            prop_assert_eq!(rfc3339_ms(&text), want, "{}", text);
        }

        #[test]
        fn a_line_serde_reads_reads_the_same(v in value()) {
            prop_assert_eq!(parse_line(&v.to_string()), Some(v));
        }

        #[test]
        fn lone_surrogates_read_as_replacement_characters((json, want) in surrogate_line()) {
            let value = parse_line(&json);
            prop_assert_eq!(value, Some(json!({"text": want})), "{}", json);
        }

        // Escape soup: backslashes, `u` and hex digits that make up
        // surrogate escapes, paired or not.
        #[test]
        fn line_parsing_never_panics(
            s in prop_oneof![
                any::<String>(),
                "(\\\\|u|[dD][89aAbBcCdDeEfF]|[0-9a-fA-F]{1,4}|\"|x|é){0,24}",
            ],
        ) {
            let _ = parse_line(&s);
            let fixed = replace_lone_surrogates(&s);
            prop_assert_eq!(fixed.len(), s.len(), "an escape is replaced by one as long");
            if !s.contains("\\u") {
                prop_assert_eq!(fixed, s);
            }
        }

        #[test]
        fn entries_of_any_line_never_panic(v in prop_oneof![line(), value()]) {
            let _ = line_entries(&v);
            if let Some(text) = user_text(&v) {
                prop_assert!(!text.trim().is_empty() || text.is_empty());
            }
        }

        #[test]
        fn wrappers_and_tags_never_panic(s in text()) {
            let _ = tasks_ended(&s);
            let rest = without_wrappers(&s);
            prop_assert!(s.contains(rest));
            let _ = is_command(&s);
            let _ = tag(&s, "status");
        }

        // The live branch: every line without a uuid, the newest message,
        // and each live message's parent (`parentUuid`, else
        // `logicalParentUuid`). Uuids are unique here; a parent missing
        // from the file keeps everything before it, so closure is checked
        // only when every named parent is in the file.
        #[test]
        fn the_live_branch_is_closed_under_parents(
            nodes in prop::collection::vec(
                (
                    prop::bool::weighted(0.85),
                    proptest::option::of((any::<prop::sample::Index>(), prop::bool::weighted(0.05))),
                    proptest::option::of((any::<prop::sample::Index>(), prop::bool::weighted(0.05))),
                    prop::sample::select(vec!["user", "assistant", "system", "summary"]),
                    any::<bool>(),
                ),
                0..24,
            ),
        ) {
            let ids: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].0).collect();
            let name = |(at, gone): &(prop::sample::Index, bool)| {
                if *gone || ids.is_empty() {
                    "gone".to_string()
                } else {
                    format!("u{}", ids[at.index(ids.len())])
                }
            };
            let lines: Vec<Value> = nodes
                .iter()
                .enumerate()
                .map(|(i, (has_id, parent, logical, kind, side))| {
                    let mut v = json!({"type": kind, "isSidechain": side});
                    if *has_id {
                        v["uuid"] = json!(format!("u{i}"));
                    }
                    if let Some(p) = parent {
                        v["parentUuid"] = json!(name(p));
                    }
                    if let Some(p) = logical {
                        v["logicalParentUuid"] = json!(name(p));
                    }
                    v
                })
                .collect();
            let live = live_lines(&lines);
            let at: HashMap<&str, usize> = lines
                .iter()
                .enumerate()
                .filter_map(|(i, v)| Some((uuid(v)?, i)))
                .collect();
            let parent = |v: &Value| {
                v["parentUuid"]
                    .as_str()
                    .or_else(|| v["logicalParentUuid"].as_str())
                    .map(str::to_owned)
            };
            let all_parents_here = lines
                .iter()
                .filter(|v| uuid(v).is_some())
                .filter_map(parent)
                .all(|p| at.contains_key(p.as_str()));
            if all_parents_here {
                for (v, &is_live) in lines.iter().zip(&live) {
                    if let (true, Some(_), Some(p)) = (is_live, uuid(v), parent(v)) {
                        prop_assert!(live[at[p.as_str()]], "{:?} is live, its parent {} is not", v, p);
                    }
                }
            }
            prop_assert_eq!(live.len(), lines.len());
            let leaf = lines.iter().rposition(|v| {
                uuid(v).is_some()
                    && v["isSidechain"] != true
                    && matches!(v["type"].as_str(), Some("user" | "assistant" | "system"))
            });
            if let Some(leaf) = leaf {
                prop_assert!(live[leaf]);
            }
            for (v, live) in lines.iter().zip(&live) {
                if uuid(v).is_none() {
                    prop_assert!(*live);
                }
            }
        }

        #[test]
        fn a_file_of_any_bytes_loads(
            chunks in prop::collection::vec(
                prop_oneof![
                    line().prop_map(|v| v.to_string().into_bytes()),
                    prop::collection::vec(any::<u8>(), 0..40),
                    Just(b"\n".to_vec()),
                    Just(b"\r\n".to_vec()),
                ],
                0..16,
            ),
        ) {
            let bytes: Vec<u8> = chunks.join(&b'\n');
            let _ = marked_entries(bytes.as_slice()).unwrap();
            let _ = context_in(bytes.as_slice());
            let mut lines = Vec::new();
            each_line(bytes.as_slice(), |l| lines.push(l.to_owned())).unwrap();
            let mut segments: Vec<&[u8]> = bytes.split(|&b| b == b'\n').collect();
            // Text after the last line break, if any, is a line; nothing is not.
            if segments.last().is_some_and(|l| l.is_empty()) {
                segments.pop();
            }
            let want: Vec<String> = segments
                .into_iter()
                .filter_map(|l| std::str::from_utf8(l).ok())
                .map(|l| l.trim_end_matches(['\n', '\r']).to_owned())
                .collect();
            prop_assert_eq!(lines, want);
        }

        // Token counts are the CLI's numbers: a huge one used to overflow
        // the sum and panic.
        #[test]
        fn any_token_counts_give_a_context_size(
            counts in prop::collection::vec(
                (
                    proptest::option::of(any::<u64>()),
                    proptest::option::of(any::<u64>()),
                    proptest::option::of(any::<u64>()),
                    proptest::option::of(any::<u64>()),
                    any::<bool>(),
                ),
                1..6,
            ),
        ) {
            let mut file = String::new();
            let mut want = None;
            for (input, created, read, post, compact) in &counts {
                if *compact {
                    let meta = match post {
                        Some(p) => json!({"postTokens": p}),
                        None => json!({}),
                    };
                    let line = json!({"type": "system", "subtype": "compact_boundary",
                        "compactMetadata": meta});
                    file.push_str(&format!("{line}\n"));
                    want = *post;
                    continue;
                }
                let mut usage = json!({});
                for (key, n) in [
                    ("input_tokens", input),
                    ("cache_creation_input_tokens", created),
                    ("cache_read_input_tokens", read),
                ] {
                    if let Some(n) = n {
                        usage[key] = json!(n);
                    }
                }
                let line = json!({"type": "assistant", "message": {"usage": usage}});
                file.push_str(&format!("{line}\n"));
                let sum = [input, created, read]
                    .iter()
                    .filter_map(|n| **n)
                    .fold(0u64, u64::saturating_add);
                if sum > 0 {
                    want = Some(sum);
                }
            }
            prop_assert_eq!(context_in(file.as_bytes()), want);
        }
    }
}
