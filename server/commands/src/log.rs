//! `/log`: the tail of `server.log` (Plan 11a's rotating log), counted in
//! records: a record starts with an RFC 3339 time and keeps the lines that
//! follow it (a rendered error's `cause:` and `next:`).
//!
//! The log holds the whole server's records, so reading it needs its own
//! tool, `logs:read`, not only `commands:run`: `/log` calls the service's
//! `log` call with the caller's grant (like `/plugin` calls plugins), and
//! the Warden checks that grant for `logs:read`.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{LogReply, LogRequest};
use h7_services_api::rt::ServiceError;
use prost::Message;

use crate::service::Caller;

pub const USAGE: &str = "/log [lines] [warn|error] [h7/<code>]";
pub const DEFAULT_LINES: usize = 50;
pub const MAX_LINES: usize = 1000;
/// Read at most this much from the end of each file.
pub const TAIL_BYTES: u64 = 4 * 1024 * 1024;

const FILE: &str = "server.log";

/// The tool `commands.log` needs (the schema's `requires`).
pub const TOOL: &str = "logs:read";
/// What a caller without [`TOOL`] is told to do.
pub const NEXT_GRANT: &str = "/log needs logs:read, which a paired device does not get with *: the owner pairs this client again with --tools *,logs:read";

/// The least severe level a record must have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// WARN and ERROR.
    Warn,
    /// ERROR only.
    Error,
}

/// What `/log` shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogQuery {
    /// How many records, at most (1 to [`MAX_LINES`]).
    pub lines: usize,
    pub level: Option<Level>,
    /// Only records whose text holds this code.
    pub code: Option<String>,
}

impl Default for LogQuery {
    fn default() -> LogQuery {
        LogQuery {
            lines: DEFAULT_LINES,
            level: None,
            code: None,
        }
    }
}

/// Reads `/log`'s words in any order: a count, a level, a code. A count
/// above [`MAX_LINES`] is lowered to it; 0, a second count, level or code,
/// or any other word is a usage error.
// h7-lint: allow(plain-error) the error is the usage line; parse() wraps it in ParseError::Usage -> h7/command_usage
pub fn parse_words(words: &[&str]) -> Result<LogQuery, &'static str> {
    let mut q = LogQuery::default();
    let (mut count, mut level, mut code) = (false, false, false);
    for w in words {
        let lower = w.to_ascii_lowercase();
        if let Some(n) = count_of(w) {
            if count || n == 0 {
                return Err(USAGE);
            }
            count = true;
            q.lines = n.min(MAX_LINES);
        } else if lower == "warn" || lower == "error" {
            if level {
                return Err(USAGE);
            }
            level = true;
            q.level = Some(if lower == "warn" {
                Level::Warn
            } else {
                Level::Error
            });
        } else if lower.starts_with("h7/") && lower.len() > 3 {
            if code {
                return Err(USAGE);
            }
            code = true;
            q.code = Some(lower);
        } else {
            return Err(USAGE);
        }
    }
    Ok(q)
}

/// A count word: a number, where a run of digits too big for `usize` counts
/// as `usize::MAX` (so it is lowered to [`MAX_LINES`], not refused).
fn count_of(word: &str) -> Option<usize> {
    match word.parse::<usize>() {
        Ok(n) => Some(n),
        Err(_) if !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) => Some(usize::MAX),
        Err(_) => None,
    }
}

/// Whether `line` starts a record: `YYYY-MM-DDT`.
fn starts_record(line: &str) -> bool {
    let b = line.as_bytes();
    b.len() > 11
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
}

/// Whole records in `text`, oldest first. Lines before the first record
/// start (the cut end of a tail read) are dropped.
pub fn records(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if starts_record(line) {
            out.push(line.to_string());
        } else if let Some(last) = out.last_mut() {
            last.push('\n');
            last.push_str(line);
        }
    }
    out
}

/// The record's level: the word right after the time (`tracing_subscriber`'s
/// full format), so a message that says " ERROR " does not count.
fn level_of(record: &str) -> Option<Level> {
    let head = record.lines().next().unwrap_or("");
    match head.split_whitespace().nth(1) {
        Some("ERROR") => Some(Level::Error),
        Some("WARN") => Some(Level::Warn),
        _ => None,
    }
}

fn keeps(q: &LogQuery, record: &str) -> bool {
    let level_ok = match q.level {
        None => true,
        Some(Level::Warn) => level_of(record).is_some(),
        Some(Level::Error) => level_of(record) == Some(Level::Error),
    };
    level_ok && q.code.as_deref().is_none_or(|c| holds_code(record, c))
}

/// Whether `record` holds the code `code` as a whole word: `h7/plugin` does
/// not match `h7/plugin_error`.
fn holds_code(record: &str, code: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = record.as_bytes();
    record.match_indices(code).any(|(at, _)| {
        let end = at + code.len();
        (at == 0 || !word(bytes[at - 1])) && bytes.get(end).is_none_or(|&b| !word(b))
    })
}

/// The last [`TAIL_BYTES`] of `path` as text; `None` when it does not exist.
fn tail(path: &Path) -> io::Result<Option<String>> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    if len > TAIL_BYTES {
        file.seek(SeekFrom::Start(len - TAIL_BYTES))?;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// `/log` over the log folder `dir`: the newest `q.lines` records that
/// pass the filters, oldest first, from `server.log` and, when it has too
/// few, `server.log.1`. The line format is a contract with `h7_trace`'s
/// file layer (`tracing_subscriber::fmt`, no ANSI, RFC 3339 time first).
pub fn read(dir: &Path, q: &LogQuery) -> Result<String, CommandsError> {
    let unreadable = |path: &Path| CommandsError::CommandLogUnreadable {
        path: path.display().to_string(),
    };
    let current = dir.join(FILE);
    let newest = tail(&current).map_err(|_| unreadable(&current))?;
    let newest = newest.as_deref().map(records).unwrap_or_default();
    // Whether either file holds any record at all, before filtering.
    let mut any = !newest.is_empty();
    let first_newest = newest.first().cloned();
    let mut kept: Vec<String> = newest.into_iter().filter(|r| keeps(q, r)).collect();
    if kept.len() < q.lines {
        // Also when server.log is missing: right after a rotation only server.log.1 exists.
        let older = dir.join(format!("{FILE}.1"));
        if let Some(text) = tail(&older).map_err(|_| unreadable(&older))? {
            let mut older = records(&text);
            // A rotation between the two reads leaves what was read from
            // server.log in server.log.1 too: drop that overlap.
            if let Some(first) = &first_newest
                && let Some(at) = older.iter().position(|r| r == first)
            {
                older.truncate(at);
            }
            any |= !older.is_empty();
            let mut before: Vec<String> = older.into_iter().filter(|r| keeps(q, r)).collect();
            before.append(&mut kept);
            kept = before;
        }
    }
    if !any {
        return Ok("server.log is empty".to_string());
    }
    if kept.is_empty() {
        return Ok("no matching records in server.log".to_string());
    }
    let start = kept.len().saturating_sub(q.lines);
    Ok(kept[start..].join("\n"))
}

/// The `commands.log` request for `q`.
pub fn request(q: &LogQuery) -> LogRequest {
    LogRequest {
        lines: u32::try_from(q.lines).unwrap_or(u32::MAX),
        level: q.level.map(|l| match l {
            Level::Warn => "warn".to_string(),
            Level::Error => "error".to_string(),
        }),
        code: q.code.clone(),
    }
}

/// A `commands.log` request as a query, checked like `/log`'s words: 0
/// lines is [`DEFAULT_LINES`], more than [`MAX_LINES`] is lowered, a level
/// other than `warn` or `error` or a code without `h7/` is `h7/command_usage`.
pub fn query(req: &LogRequest) -> Result<LogQuery, CommandsError> {
    let usage = || CommandsError::CommandUsage {
        usage: USAGE.to_string(),
    };
    let lines = match usize::try_from(req.lines).unwrap_or(usize::MAX) {
        0 => DEFAULT_LINES,
        n => n.min(MAX_LINES),
    };
    let level = match req.level.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("") => None,
        Some("warn") => Some(Level::Warn),
        Some("error") => Some(Level::Error),
        Some(_) => return Err(usage()),
    };
    let code = match req.code.as_deref().map(str::to_ascii_lowercase) {
        None => None,
        Some(c) if c.is_empty() => None,
        Some(c) if c.starts_with("h7/") && c.len() > 3 => Some(c),
        Some(_) => return Err(usage()),
    };
    Ok(LogQuery { lines, level, code })
}

/// `/log`: calls `commands.log` with the caller's grant, so the Warden
/// checks it for [`TOOL`]. A refusal keeps its code and message and gets
/// [`NEXT_GRANT`] as its next step.
pub async fn run<C: Caller + ?Sized>(q: &LogQuery, caller: &C) -> Result<String, CommandsError> {
    let bytes = caller
        .call("commands", "log", request(q).encode_to_vec())
        .await
        .map_err(|e| CommandsError::Other(with_next(e)))?;
    LogReply::decode(bytes.as_slice())
        .map(|r| r.text)
        .map_err(|_| CommandsError::CommandFailed {
            what: "commands.log".to_string(),
        })
}

fn with_next(mut e: ServiceError) -> ServiceError {
    if e.code == h7_errors::codes::TOOL_NOT_GRANTED.as_str() {
        e.next = NEXT_GRANT.to_string();
    }
    e
}
