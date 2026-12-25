//! `/log`: the tail of `server.log` (Plan 11a's rotating log), counted in
//! records: a record starts with an RFC 3339 time and keeps the lines that
//! follow it (a rendered error's `cause:` and `next:`).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use h7_services_api::errors::CommandsError;

pub const USAGE: &str = "/log [lines] [warn|error] [h7/<code>]";
pub const DEFAULT_LINES: usize = 50;
pub const MAX_LINES: usize = 1000;
/// Read at most this much from the end of each file.
pub const TAIL_BYTES: u64 = 4 * 1024 * 1024;

const FILE: &str = "server.log";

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
        LogQuery { lines: DEFAULT_LINES, level: None, code: None }
    }
}

/// Reads `/log`'s words in any order: a count, a level, a code. A count
/// above [`MAX_LINES`] is lowered to it; 0, a second count, level or code,
/// or any other word is a usage error.
pub fn parse_words(words: &[&str]) -> Result<LogQuery, &'static str> {
    let mut q = LogQuery::default();
    let (mut count, mut level, mut code) = (false, false, false);
    for w in words {
        let lower = w.to_ascii_lowercase();
        if let Ok(n) = w.parse::<usize>() {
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
            q.level = Some(if lower == "warn" { Level::Warn } else { Level::Error });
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
    level_ok && q.code.as_deref().is_none_or(|c| record.contains(c))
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
    let unreadable = |path: &Path| CommandsError::CommandLogUnreadable { path: path.display().to_string() };
    let current = dir.join(FILE);
    let newest = tail(&current).map_err(|_| unreadable(&current))?;
    let newest = newest.as_deref().map(records).unwrap_or_default();
    // Whether either file holds any record at all, before filtering.
    let mut any = !newest.is_empty();
    let mut kept: Vec<String> = newest.into_iter().filter(|r| keeps(q, r)).collect();
    if kept.len() < q.lines {
        // Also when server.log is missing: right after a rotation only server.log.1 exists.
        let older = dir.join(format!("{FILE}.1"));
        if let Some(text) = tail(&older).map_err(|_| unreadable(&older))? {
            let older = records(&text);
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
