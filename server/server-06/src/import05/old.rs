//! The 0.5 files the importer reads, in their 0.5 shapes (`server/h7-server/
//! src/kept.rs` and `server/h7-core/src/home.rs` at 0.5). Lenient like 0.5:
//! a field this reader does not know is ignored, a thread that does not
//! parse is reported and skipped, and a missing file holds nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::ImportError;

/// The thread lists, in the order 0.5 read them.
pub const THREADS: &str = "threads.json";
pub const BACKEND_THREADS: &str = "backend-threads.json";
pub const CLOSED_THREADS: &str = "closed-threads.json";
/// Per-chat names and pins, by chat id.
pub const CHATS: &str = "chats.json";
pub const RULES: &str = "rules.json";
pub const CONFIG: &str = "config.toml";
pub const SECRETS: &str = "secrets.toml";
/// Installed 0.5 plugins, one folder each.
pub const SCRIPTS: &str = "scripts";

fn claude() -> String {
    // h7-lint: allow(agent-name) the 0.5 default backend, as 0.5 wrote it
    "claude".to_string()
}

/// One kept thread (0.5 `Kept`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct OldThread {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default = "claude")]
    pub backend: String,
    #[serde(default)]
    pub transcript_file: Option<String>,
    /// A transcript inline, from before snapshots had files.
    #[serde(default, rename = "transcript")]
    pub inline_transcript: Vec<Value>,
    #[serde(default)]
    pub chat_id: String,
    pub cwd: PathBuf,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub background: Option<Value>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub interrupted: bool,
    /// Session rules, each a 0.5 `Rule` (the same shape as 0.6's).
    #[serde(default)]
    pub rules: Vec<Value>,
    #[serde(default)]
    pub since_ms: Option<u64>,
    #[serde(default)]
    pub fork: Option<OldFork>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub queued: Vec<OldQueued>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct OldFork {
    #[serde(default)]
    pub of: String,
}

/// A message that waited for a turn to end.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct OldQueued {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub images: Vec<Value>,
}

/// What `chats.json` keeps about one chat.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct OldChat {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Deserialize)]
struct ListFile {
    #[serde(default)]
    threads: Vec<Value>,
}

/// A file or entry that could not be read: what, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreadable {
    pub item: String,
    pub why: String,
}

/// `text` without a UTF-8 byte order mark (0.5 accepted one).
fn no_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// The text of `dir/name`; `None` when it is not there.
pub fn read_text(dir: &Path, name: &str) -> Result<Option<String>, Unreadable> {
    match std::fs::read_to_string(dir.join(name)) {
        Ok(text) => Ok(Some(no_bom(&text).to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Unreadable {
            item: name.to_string(),
            why: e.to_string(),
        }),
    }
}

/// The threads of one list file, each with where it came from.
fn read_list(dir: &Path, name: &str, bad: &mut Vec<Unreadable>) -> Vec<OldThread> {
    let text = match read_text(dir, name) {
        Ok(Some(text)) => text,
        Ok(None) => return Vec::new(),
        Err(e) => {
            bad.push(e);
            return Vec::new();
        }
    };
    let list: ListFile = match serde_json::from_str(&text) {
        Ok(list) => list,
        Err(e) => {
            bad.push(Unreadable {
                item: name.to_string(),
                why: e.to_string(),
            });
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for (n, value) in list.threads.into_iter().enumerate() {
        match serde_json::from_value::<OldThread>(value) {
            Ok(thread) => out.push(thread),
            Err(e) => bad.push(Unreadable {
                item: format!("{name}, thread {}", n + 1),
                why: e.to_string(),
            }),
        }
    }
    out
}

/// The key 0.5 told two records of one thread apart by.
fn key(t: &OldThread) -> (Option<String>, String, String) {
    (t.id.clone(), t.backend.clone(), t.chat_id.clone())
}

/// Every thread to import: the held ones (`threads.json`, then
/// `backend-threads.json`, the later record winning as in 0.5), then the
/// closed ones not held. Threads with neither a chat nor a fork nor a
/// transcript nor queued messages carry nothing and are left out.
pub fn read_threads(dir: &Path) -> (Vec<OldThread>, Vec<Unreadable>) {
    let mut bad = Vec::new();
    let mut held = read_list(dir, THREADS, &mut bad);
    held.extend(read_list(dir, BACKEND_THREADS, &mut bad));
    // The later record of a thread wins (0.5 `kept::read`).
    let mut seen = BTreeSet::new();
    held.reverse();
    held.retain(|t| seen.insert(key(t)));
    held.reverse();
    for closed in read_list(dir, CLOSED_THREADS, &mut bad) {
        if seen.insert(key(&closed)) {
            held.push(closed);
        }
    }
    held.retain(|t| {
        !t.chat_id.is_empty()
            || t.fork.is_some()
            || t.transcript_file.is_some()
            || !t.inline_transcript.is_empty()
            || !t.queued.is_empty()
    });
    (held, bad)
}

/// `chats.json`: names and pins by chat id. A file that does not parse is
/// reported and holds nothing.
pub fn read_chats(dir: &Path) -> (BTreeMap<String, OldChat>, Option<Unreadable>) {
    let text = match read_text(dir, CHATS) {
        Ok(Some(text)) => text,
        Ok(None) => return (BTreeMap::new(), None),
        Err(e) => return (BTreeMap::new(), Some(e)),
    };
    let all: BTreeMap<String, Value> = match serde_json::from_str(&text) {
        Ok(all) => all,
        Err(e) => {
            return (
                BTreeMap::new(),
                Some(Unreadable {
                    item: CHATS.to_string(),
                    why: e.to_string(),
                }),
            );
        }
    };
    let chats = all
        .into_iter()
        .filter_map(|(id, v)| Some((id, serde_json::from_value::<OldChat>(v).ok()?)))
        .collect();
    (chats, None)
}

/// A 0.5 transcript snapshot's name: `transcript-<hex>.json`, a plain file
/// name (0.5 `load_transcript` refused anything else).
pub fn snapshot_name_ok(name: &str) -> bool {
    name.starts_with("transcript-")
        && name.ends_with(".json")
        && !name.contains(['/', '\\', ':'])
        && !name.contains("..")
}

/// A transcript snapshot: a JSON array of 0.5 events, kept as values (the
/// importer reads the kinds it carries and skips the rest).
pub fn read_snapshot(dir: &Path, name: &str) -> Result<Vec<Value>, ImportError> {
    let name = name.to_string();
    if !snapshot_name_ok(&name) {
        return Err(ImportError::SnapshotName { name });
    }
    let bytes = match std::fs::read(dir.join(&name)) {
        Ok(b) => b,
        Err(source) => return Err(ImportError::SnapshotRead { name, source }),
    };
    serde_json::from_slice::<Vec<Value>>(&bytes)
        .map_err(|source| ImportError::SnapshotJson { name, source })
}

/// The 0.5 plugins installed in `dir/scripts` (folder names), sorted.
pub fn plugins(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir.join(SCRIPTS)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    names
}

/// The plugins with values in the 0.5 `secrets.toml` (`[plugins.<name>]`).
/// Only table names are read; no value is ever copied or shown.
pub fn secret_plugins(dir: &Path) -> Vec<String> {
    let Ok(Some(text)) = read_text(dir, SECRETS) else {
        return Vec::new();
    };
    let Ok(table) = toml::from_str::<toml::Table>(&text) else {
        return Vec::new();
    };
    table
        .get("plugins")
        .and_then(toml::Value::as_table)
        .map(|t| t.keys().cloned().collect())
        .unwrap_or_default()
}
