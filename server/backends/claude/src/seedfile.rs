//! Trial (routes spec 7.8, task R13): a thread's history written as a
//! new Claude Code session file, so `--resume <id>` opens it as Claude's
//! own chat instead of a text seed. Behind the config-only setting
//! `claude_session_file`, off by default.
//!
//! The file goes in `<config dir>/projects/<project key>/<id>.jsonl`, where
//! the config dir is the account's `CLAUDE_CONFIG_DIR`, else `~/.claude`.
//! Each line is one content block, as the CLI writes them: user text,
//! assistant text, `tool_use` and `tool_result`. Thinking is never
//! written. The format is private to Claude Code and may change:
//! `tests/fixtures/seedfile` holds lines recorded from two CLI versions,
//! and the tests check the writer against both.
//!
//! Only new files: a file that exists is never opened for writing. Any
//! error is the caller's cue to send a text seed instead.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::history::{KEY_CUT, is_project_folder, project_key};

/// Why a session file was not written or removed.
#[derive(Debug, thiserror::Error)]
pub enum SeedFileError {
    #[error("the folder name of {} is too long for a new Claude Code project", .cwd.display())]
    TooLong { cwd: PathBuf },
    #[error("a history with no message of the person's")]
    NoMessage,
    #[error("{id:?} is not a session id")]
    BadId { id: String },
    #[error("the session file could not be written or removed")]
    Io(#[from] io::Error),
}

/// The variable that moves Claude Code's folder.
pub const CONFIG_DIR_VAR: &str = "CLAUDE_CONFIG_DIR";

/// The CLI version the lines say they come from: the newer of the two
/// recorded in `tests/fixtures/seedfile`.
pub const VERSION: &str = "2.1.358";

/// What a failed tool call's missing result says: the API wants a result
/// for every `tool_use`.
pub const NO_RESULT: &str = "[no result: the turn ended before this tool finished]";

/// One thing said in the history, oldest first.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// The person's message.
    User(String),
    /// The agent's text. A tool call from another backend comes as text
    /// too, rendered as the text seed renders it.
    Text(String),
    /// A call of one of Claude's own tools.
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// The result of a [`Item::ToolUse`].
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
}

/// What a session file is made of.
#[derive(Clone, Debug)]
pub struct Transcript<'a> {
    /// The thread's folder: the CLI keeps its chats by it.
    pub cwd: &'a Path,
    /// The model the assistant lines name.
    pub model: &'a str,
    pub items: &'a [Item],
}

/// Ids for a file's lines: UUIDs (version 4 in form) from one random
/// base, so a file's ids are new and its lines' ids are distinct.
#[derive(Clone, Debug)]
pub struct Ids {
    base: u128,
    next: u128,
}

impl Ids {
    /// Ids from a random base.
    pub fn random() -> Ids {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let hi = RandomState::new().hash_one(now);
        let lo = RandomState::new().hash_one((now, hi));
        Ids::from_base((u128::from(hi) << 64) | u128::from(lo))
    }

    /// Ids from a fixed base (tests).
    pub fn from_base(base: u128) -> Ids {
        Ids { base, next: 0 }
    }

    /// The next id.
    pub fn uuid(&mut self) -> String {
        self.next += 1;
        // The count changes the low bits only, so no two ids of one base
        // are the same.
        let low = 0xffff_ffff_u128;
        let mut v = (self.base & !low) | ((self.base ^ self.next) & low);
        // Version 4, variant 1.
        v = (v & !(0xf_u128 << 76)) | (0x4_u128 << 76);
        v = (v & !(0x3_u128 << 62)) | (0x2_u128 << 62);
        let h = format!("{v:032x}");
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
    }

    /// A message id: `msg_` and hex, as the API's are.
    fn message(&mut self) -> String {
        format!("msg_h7{}", self.uuid().replace('-', ""))
    }
}

/// Claude Code's folder for an account whose variables are `env` (the
/// session's, as `SessionStart.env` holds them): its `CLAUDE_CONFIG_DIR`,
/// else this process's, else `~/.claude`. `None` with no home folder.
pub fn config_dir(env: &BTreeMap<String, Option<String>>) -> Option<PathBuf> {
    config_dir_from(env, std::env::var_os(CONFIG_DIR_VAR), std::env::home_dir())
}

/// [`config_dir`] with this process's variable and home folder given.
/// An account that removes the variable (`None`) uses `~/.claude`, as the
/// CLI it starts would. A leading `~` is the home folder.
pub fn config_dir_from(
    env: &BTreeMap<String, Option<String>>,
    var: Option<OsString>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    let set = match env.get(CONFIG_DIR_VAR) {
        Some(value) => value.clone().map(PathBuf::from),
        None => var.map(PathBuf::from),
    };
    match set.filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => match dir.strip_prefix("~") {
            Ok(rest) => home.map(|h| h.join(rest)),
            Err(_) => Some(dir),
        },
        None => home.map(|h| h.join(".claude")),
    }
}

/// The folder of `cwd`'s chats under `config`: one that exists for it (the
/// CLI reuses it, whatever its case), else a new one named as the CLI
/// names it. A key too long for the CLI to keep whole is cut and hashed
/// by the CLI in a way H7 does not copy, so it fails unless the folder
/// exists.
pub fn project_dir(config: &Path, cwd: &Path) -> Result<PathBuf, SeedFileError> {
    let projects = config.join("projects");
    let key = project_key(cwd);
    if let Ok(list) = fs::read_dir(&projects) {
        for entry in list.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if entry.path().is_dir() && is_project_folder(name, &key) {
                return Ok(entry.path());
            }
        }
    }
    if key.len() > KEY_CUT {
        return Err(SeedFileError::TooLong {
            cwd: cwd.to_path_buf(),
        });
    }
    Ok(projects.join(key))
}

/// The lines of a session file `session` holding `t`, at `now_ms`.
pub fn lines(session: &str, t: &Transcript, ids: &mut Ids, now_ms: u64) -> Vec<Value> {
    let mut out = Writer {
        session,
        cwd: t.cwd.to_string_lossy().into_owned(),
        model: t.model,
        ids,
        now_ms,
        lines: Vec::new(),
        parent: None,
        message: None,
        open: Vec::new(),
        calls: BTreeMap::new(),
    };
    for item in t.items {
        match item {
            Item::User(text) => {
                out.close_calls();
                out.user(json!(text), None);
            }
            Item::Text(text) => out.assistant(json!({"type": "text", "text": text}), false),
            Item::ToolUse { id, name, input } => {
                let input = match input {
                    Value::Object(_) => input.clone(),
                    _ => json!({}),
                };
                out.assistant(
                    json!({"type": "tool_use", "id": id, "name": name, "input": input}),
                    true,
                );
                out.open.push(id.clone());
            }
            Item::ToolResult {
                id,
                output,
                is_error,
            } => match out.calls.get(id).cloned() {
                Some(from) if out.open.contains(id) => {
                    out.open.retain(|o| o != id);
                    out.result(id, output, *is_error, from);
                }
                // A result with no open call: said as text.
                _ => {
                    let how = if *is_error { "failed:" } else { "ok:" };
                    out.assistant(
                        json!({"type": "text", "text": format!("{how} {output}")}),
                        false,
                    );
                }
            },
        }
    }
    out.close_calls();
    let mut lines = out.lines;
    // Every line of a message that calls a tool says so, as the last one
    // the CLI wrote does.
    let calling: BTreeSet<String> = (lines.iter())
        .filter(|l| l["message"]["content"][0]["type"] == "tool_use")
        .filter_map(|l| l["message"]["id"].as_str().map(str::to_owned))
        .collect();
    for line in &mut lines {
        let id = line["message"]["id"].as_str().map(str::to_owned);
        if id.is_some_and(|id| calling.contains(&id)) {
            line["message"]["stop_reason"] = json!("tool_use");
        }
    }
    lines
}

struct Writer<'a> {
    session: &'a str,
    cwd: String,
    model: &'a str,
    ids: &'a mut Ids,
    now_ms: u64,
    lines: Vec<Value>,
    /// The last line's uuid.
    parent: Option<String>,
    /// The id of the assistant message being written. A user line ends
    /// it.
    message: Option<String>,
    /// Calls with no result yet, in order.
    open: Vec<String>,
    /// Each call's assistant line uuid.
    calls: BTreeMap<String, String>,
}

impl Writer<'_> {
    /// A line's common keys.
    fn line(&mut self, kind: &str, message: Value) -> (String, Value) {
        let uuid = self.ids.uuid();
        let at = iso_ms(self.now_ms + self.lines.len() as u64);
        let line = json!({
            "parentUuid": self.parent,
            "isSidechain": false,
            "userType": "external",
            "cwd": self.cwd,
            "sessionId": self.session,
            "version": VERSION,
            "type": kind,
            "message": message,
            "uuid": uuid,
            "timestamp": at,
        });
        self.parent = Some(uuid.clone());
        (uuid, line)
    }

    fn user(&mut self, content: Value, from: Option<String>) {
        if content.as_str().is_some_and(|t| t.trim().is_empty()) {
            return;
        }
        self.message = None;
        let (_, mut line) = self.line("user", json!({"role": "user", "content": content}));
        if let Some(from) = from {
            line["sourceToolAssistantUUID"] = json!(from);
        }
        self.lines.push(line);
    }

    fn assistant(&mut self, block: Value, calls: bool) {
        if block["type"] == "text" && block["text"].as_str().is_none_or(|t| t.trim().is_empty()) {
            return;
        }
        // Any block after a user line starts a new message.
        let id = match self.message.take() {
            Some(id) => id,
            None => self.ids.message(),
        };
        let stop = if calls { "tool_use" } else { "end_turn" };
        let message = json!({
            "model": self.model,
            "id": id,
            "type": "message",
            "role": "assistant",
            "content": [block],
            "stop_reason": stop,
            "stop_sequence": null,
            "usage": {"input_tokens": 0, "output_tokens": 0},
        });
        let (uuid, line) = self.line("assistant", message);
        if let Some(tool) = line["message"]["content"][0]["id"].as_str()
            && calls
        {
            self.calls.insert(tool.to_owned(), uuid);
        }
        self.lines.push(line);
        self.message = Some(id);
    }

    fn result(&mut self, id: &str, output: &str, is_error: bool, from: String) {
        let block = json!([{
            "tool_use_id": id,
            "type": "tool_result",
            "content": output,
            "is_error": is_error,
        }]);
        self.user(block, Some(from));
    }

    /// Gives every open call a result, so the history the CLI sends is
    /// one the API takes.
    fn close_calls(&mut self) {
        for id in std::mem::take(&mut self.open) {
            if let Some(from) = self.calls.get(&id).cloned() {
                self.result(&id, NO_RESULT, true, from);
            }
        }
    }
}

/// Writes `lines` as the new file `<dir>/<session>.jsonl`. It never opens
/// a file that exists, and removes what it wrote when a write fails.
pub fn write(dir: &Path, session: &str, lines: &[Value]) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{session}.jsonl"));
    let mut text = String::new();
    for line in lines {
        text.push_str(&serde_json::to_string(line).map_err(io::Error::other)?);
        text.push('\n');
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(e) = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(path)
}

/// Writes `t` as a new session file under `config` (see [`config_dir`])
/// and gives its id, for `--resume`.
pub fn write_session(config: &Path, t: &Transcript) -> Result<String, SeedFileError> {
    if !t.items.iter().any(|i| matches!(i, Item::User(_))) {
        return Err(SeedFileError::NoMessage);
    }
    let dir = project_dir(config, t.cwd)?;
    let mut ids = Ids::random();
    let session = ids.uuid();
    let lines = lines(&session, t, &mut ids, crate::limits::now_ms());
    write(&dir, &session, &lines)?;
    Ok(session)
}

/// Removes the session file `id` that [`write_session`] wrote under
/// `config` for `cwd`. An id that is not a plain name is left alone.
pub fn remove_session(config: &Path, cwd: &Path, id: &str) -> Result<(), SeedFileError> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(SeedFileError::BadId { id: id.to_owned() });
    }
    let dir = project_dir(config, cwd)?;
    fs::remove_file(dir.join(format!("{id}.jsonl")))?;
    Ok(())
}

/// The keys of `line` and of its message and first content block, for
/// comparing shapes: `key`, `message.key`, `message.content[].key`.
pub fn shape(line: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(top) = line.as_object() else {
        return out;
    };
    out.extend(top.keys().cloned());
    if let Some(message) = line["message"].as_object() {
        out.extend(message.keys().map(|k| format!("message.{k}")));
    }
    if let Some(block) = line["message"]["content"][0].as_object() {
        out.extend(block.keys().map(|k| format!("message.content[].{k}")));
    }
    out
}

/// `ms` since 1970 as `2026-12-30T10:00:00.000Z`.
pub fn iso_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        ms % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_ms_reads_back() {
        for ms in [0, 1_767_225_600_123, 1_798_624_800_000, 951_782_400_999] {
            let text = iso_ms(ms);
            assert_eq!(crate::history::rfc3339_ms(&text), Some(ms), "{text}");
        }
    }

    #[test]
    fn ids_are_uuids_and_distinct() {
        let mut ids = Ids::from_base(u128::MAX);
        let a = ids.uuid();
        let b = ids.uuid();
        assert_ne!(a, b);
        for id in [&a, &b] {
            assert_eq!(id.len(), 36);
            assert_eq!(&id[14..15], "4");
        }
    }
}
