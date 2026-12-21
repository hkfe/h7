//! The threads the server holds, kept in `<home>/threads.json` so the
//! next server holds them again: after `h7 stop`, a crash or an upgrade,
//! every thread that had a chat is listed again, dormant, and resumes
//! where it was once used.
//!
//! The file also counts the servers that used the home (its epoch): each
//! start writes it one higher before it holds anything, so the ids of a
//! new server's threads (`s{epoch}-{n}`) were never any earlier server's.
//! A kept thread keeps its id, so a window that comes back after a restart
//! finds its own thread by id, never another's.
//!
//! Claude threads keep only their metadata here; their transcripts stay
//! in Claude's files. Codex threads also keep their displayed transcript
//! and backend identity here so H7 can restore them without reading CLI files.
//!
//! The metadata includes each thread's id, its chat's id and folder,
//! its title (so it is listed without reading the chat), model, mode
//! (`bypassPermissions` only for a thread a plugin started in it), effort,
//! "don't ask again" rules, and whether a plugin started it in the
//! background (and if that ended). The chat itself is in Claude's files; a dormant thread
//! reads it when a window opens it or a message comes, and its `claude`
//! starts with `--resume`. Only a thread closed with `session.close` is
//! forgotten (or one dropped before it ever had a chat). A closed thread
//! of a backend whose chats only H7 keeps (Codex) is moved to
//! `closed-threads.json` instead, with its transcript snapshot, so it is
//! still listed and can be reopened by its chat id.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use h7_core::Rule;
use h7_protocol::Background;
use serde::{Deserialize, Serialize};

use crate::log;

/// The file, in the H7 home.
pub const FILE: &str = "threads.json";

/// Closed threads of backends whose chats only H7 keeps (Codex): listed
/// in `chats.list` and reopened by chat id. A file of its own, so older
/// servers, which read only [`FILE`] and `backend-threads.json`, ignore it.
pub const CLOSED: &str = "closed-threads.json";

/// The most closed threads kept in [`CLOSED`]: the oldest go first.
pub const MAX_CLOSED: usize = 200;

/// One thread to hold again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// The thread's id; none in a file from before ids were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Driver identity. Older files contain Claude threads only.
    #[serde(default = "claude_backend", skip_serializing_if = "is_claude")]
    pub backend: String,
    /// Display transcript for drivers whose history H7 cannot read.
    #[serde(skip)]
    pub transcript: Vec<std::sync::Arc<h7_protocol::Event>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_file: Option<String>,
    /// Original inline transcripts, migrated on the next successful save.
    #[serde(default, rename = "transcript", skip_serializing)]
    pub legacy_transcript: Vec<h7_protocol::Event>,
    /// A damaged transcript keeps its metadata and file untouched.
    #[serde(skip)]
    pub recovery_error: Option<String>,
    /// Preserve newer metadata when this version cannot restore a backend.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// The driver's conversation id.
    pub chat_id: String,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// A plugin started it in the background: who, what, and whether it
    /// ended (what it did last is not kept).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// Its title as last listed (Claude's, else its first message): the
    /// next server lists it so without reading the chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A plugin started it in `bypassPermissions`: only then is that mode
    /// kept, and only while the plugin may still use it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plugin_bypass: bool,
    /// A turn ran, or an answer was awaited, when it was last written: if
    /// the server stops then, the next one says the turn was cut short.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    /// Its "don't ask again" rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
    /// The ids the chat had before Claude resumed it under a new one: a
    /// window that opens one of them after a restart finds this thread,
    /// not a stale copy of the chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// What the chat has cost so far: the next `claude` counts from 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cost_usd: f64,
    /// When it last became busy, waiting or idle (Unix milliseconds): the
    /// next server lists it as idle since then, not since it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
}

fn claude_backend() -> String {
    "claude".into()
}

fn is_claude(backend: &str) -> bool {
    backend == "claude"
}

fn is_zero(cost: &f64) -> bool {
    *cost <= 0.0
}

/// The file as read: each thread on its own, so one that does not parse
/// (a newer server's, a bad edit) is skipped, not every thread with it.
#[derive(Debug, Default, Deserialize)]
struct Stored {
    #[serde(default)]
    epoch: u64,
    #[serde(default)]
    threads: Vec<serde_json::Value>,
}

/// What the file holds.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Held {
    /// The last server's epoch (0 for none).
    pub epoch: u64,
    pub threads: Vec<Kept>,
}

/// Tells temporary files of one server apart.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// The threads kept in `home`, and an epoch no server of the home has
/// passed: the file's, or a kept thread id's if that is higher. None and
/// 0 if the file is missing. A thread that does not parse is skipped
/// (logged), but its id still counts.
///
/// A file that does not parse at all is copied to `threads.json.bad`
/// (logged) and stays where it is until the next list is written over it,
/// so a start that fails midway finds it again. What epoch it had cannot
/// be told for sure (it may have been cut short before or inside it), so
/// the epoch is one no counter reaches: the time in seconds, or higher
/// if the remains say so. The same holds when only `threads.json.bad`
/// is there (an older server moved the file aside and stopped).
///
/// An error, so that the server does not start: a file that is there but
/// cannot be read (no access, a folder, a link to a drive not mounted, a
/// disk error), or one that cannot be copied aside. Holding nothing and
/// starting over at epoch 1 would give ids an earlier server gave.
pub fn read(home: &Path) -> io::Result<Held> {
    let mut held = read_file(home, FILE)?;
    let other = read_file(home, "backend-threads.json")?;
    // threads.json commits the server epoch last. A failed legacy rename
    // must not advance the epoch merely because backend metadata was saved.
    let backend_epoch = other
        .threads
        .iter()
        .filter_map(|thread| thread.id.as_deref().and_then(id_epoch))
        .max()
        .unwrap_or(0);
    held.epoch = held.epoch.max(backend_epoch);
    if missing(&home.join(FILE))? {
        held.epoch = held.epoch.max(other.epoch);
    }
    held.threads.extend(other.threads);
    // A previous migration may have written the modern file before the
    // legacy file was replaced. Prefer the modern record on retry.
    let mut seen = std::collections::BTreeSet::new();
    held.threads.reverse();
    held.threads
        .retain(|t| seen.insert((t.backend.clone(), t.id.clone(), t.chat_id.clone())));
    held.threads.reverse();
    for thread in &mut held.threads {
        thread.transcript = std::mem::take(&mut thread.legacy_transcript)
            .into_iter()
            .map(std::sync::Arc::new)
            .collect();
        if let Some(name) = &thread.transcript_file {
            match load_transcript(home, name) {
                Ok(events) => thread.transcript = events,
                Err(error) => {
                    thread.recovery_error =
                        Some(format!("cannot recover transcript {name}: {error}"))
                }
            }
        }
    }
    Ok(held)
}

/// The transcript snapshot `name` in `home`: an error for a name that is
/// not one [`write`] gives, or a file that cannot be read or parsed.
pub fn load_transcript(
    home: &Path,
    name: &str,
) -> io::Result<Vec<std::sync::Arc<h7_protocol::Event>>> {
    if !name.starts_with("transcript-")
        || !name.ends_with(".json")
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid transcript filename",
        ));
    }
    let events = serde_json::from_slice::<Vec<h7_protocol::Event>>(&fs::read(home.join(name))?)
        .map_err(io::Error::other)?;
    Ok(events.into_iter().map(std::sync::Arc::new).collect())
}

/// The closed threads kept in [`CLOSED`], without their transcripts (each
/// names its snapshot; see [`load_transcript`]). None if the file is
/// missing; one that does not parse is copied to `closed-threads.json.bad`
/// (logged) and holds nothing, and an entry that does not parse is skipped.
pub fn read_closed(home: &Path) -> Vec<Kept> {
    #[derive(Deserialize)]
    struct Closed {
        #[serde(default)]
        threads: Vec<serde_json::Value>,
    }
    let path = home.join(CLOSED);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            log::write(format!(
                "cannot read {CLOSED}: {e}: no closed thread is listed"
            ));
            return Vec::new();
        }
    };
    let closed = match serde_json::from_str::<Closed>(&text) {
        Ok(closed) => closed,
        Err(e) => {
            let bad = home.join(format!("{CLOSED}.bad"));
            let _ = fs::write(&bad, &text);
            log::write(format!(
                "{CLOSED} does not parse ({e}): no closed thread is listed; a copy is in {}",
                bad.display()
            ));
            return Vec::new();
        }
    };
    (closed.threads.into_iter())
        .filter_map(|thread| match serde_json::from_value::<Kept>(thread) {
            Ok(mut kept) => {
                kept.rules.retain(Rule::is_valid);
                kept.transcript = Vec::new();
                kept.legacy_transcript = Vec::new();
                Some(kept)
            }
            Err(e) => {
                log::write(format!("{CLOSED}: a thread is skipped: {e}"));
                None
            }
        })
        .collect()
}

fn read_file(home: &Path, filename: &str) -> io::Result<Held> {
    let path = home.join(filename);
    let bad = home.join(format!("{filename}.bad"));
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound && missing(&path)? => {
            if missing(&bad)? {
                return Ok(Held::default());
            }
            let remains = fs::read_to_string(&bad)?;
            log::write(format!(
                "{FILE} is missing but {} is there: the epoch is started past any it can have had",
                bad.display()
            ));
            return Ok(Held {
                epoch: unsure_epoch(&remains),
                threads: Vec::new(),
            });
        }
        Err(e) => return Err(e),
    };
    let stored = match serde_json::from_str::<Stored>(&text) {
        Ok(stored) => stored,
        Err(e) => {
            keep_aside(home, &bad, &text)?;
            log::write(format!(
                "{FILE} does not parse ({e}): no thread is held again; a copy is in {}",
                bad.display()
            ));
            return Ok(Held {
                epoch: unsure_epoch(&text),
                threads: Vec::new(),
            });
        }
    };
    let ids = (stored.threads.iter())
        .filter_map(|t| id_epoch(t.get("id")?.as_str()?))
        .max()
        .unwrap_or(0);
    let threads = (stored.threads.into_iter())
        .filter_map(|thread| match serde_json::from_value::<Kept>(thread) {
            Ok(mut kept) => {
                // A rule no approval could make now (a shell allowed whole,
                // by an older build or a hand edit) is asked again instead.
                let before = kept.rules.len();
                kept.rules.retain(Rule::is_valid);
                if kept.rules.len() < before {
                    log::write(format!(
                        "{FILE}: {} rule(s) of chat {} dropped: they would allow more than an approval can",
                        before - kept.rules.len(),
                        kept.chat_id
                    ));
                }
                Some(kept)
            }
            Err(e) => {
                log::write(format!("{FILE}: a thread is skipped: {e}"));
                None
            }
        })
        .collect();
    Ok(Held {
        epoch: stored.epoch.max(ids),
        threads,
    })
}

/// True if nothing at all is at `path` (not even a link to something
/// missing); an error if that cannot be told.
fn missing(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

/// Writes `text` as `bad`, the way the list itself is written: a new file
/// of this server's own renamed over it, so a link or another name for
/// the same file at `bad` is replaced, never written through.
fn keep_aside(home: &Path, bad: &Path, text: &str) -> io::Result<()> {
    let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = home.join(format!("{FILE}.bad.{}-{n}.tmp", std::process::id()));
    let written = (|| {
        let mut file = private(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace(&temp, bad)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// The epoch in a thread id `s{epoch}-{n}`.
fn id_epoch(id: &str) -> Option<u64> {
    let (epoch, n) = id.strip_prefix('s')?.split_once('-')?;
    n.parse::<u64>().ok()?;
    epoch.parse().ok()
}

/// An epoch past any a broken file can have had: the time in seconds
/// (counters start at 1 and go up by one a start), or past the largest
/// epoch or thread id still readable in it.
fn unsure_epoch(text: &str) -> u64 {
    let now =
        (h7_core::testkit::now().duration_since(std::time::UNIX_EPOCH)).map_or(0, |d| d.as_secs());
    now.max(salvage_epoch(text))
}

/// The largest epoch still readable in a broken file: whole `"epoch": <n>`
/// values (one cut short, `{"epoch":4` of 41, is not), and thread ids
/// (`"s{epoch}-{n}"`).
fn salvage_epoch(text: &str) -> u64 {
    let key = "\"epoch\"";
    let mut largest = 0;
    for (at, _) in text.match_indices(key) {
        let Some(rest) = text[at + key.len()..].trim_start().strip_prefix(':') else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(end) = rest.find(|c: char| !c.is_ascii_digit()) else {
            continue;
        };
        let whole = matches!(
            rest[end..].chars().next(),
            Some(',' | '}' | ' ' | '\n' | '\r' | '\t')
        );
        if let (true, Ok(n)) = (whole && end > 0, rest[..end].parse::<u64>()) {
            largest = largest.max(n);
        }
    }
    for (at, _) in text.match_indices("\"s") {
        let rest = &text[at + 1..];
        if let Some(id) = rest.split('"').next().filter(|_| rest[1..].contains('"'))
            && let Some(epoch) = id_epoch(id)
        {
            largest = largest.max(epoch);
        }
    }
    largest
}

/// Starts a server's epoch: one past the last (and past any kept id),
/// written before anything is held (the server holds the home's lock).
/// The threads to hold again, and the new epoch.
///
/// An error if the file cannot be read or the new epoch cannot be
/// written: the server must not start then, as the next one would read
/// the old epoch again and give the same thread ids a second time.
pub fn start(home: &Path) -> io::Result<Held> {
    remove_temps(home);
    let held = read(home)?;
    let epoch = (held.epoch.checked_add(1))
        .ok_or_else(|| io::Error::other("the epoch is at its largest"))?;
    write(home, epoch, &held.threads)?;
    Ok(Held { epoch, ..held })
}

/// Writes `threads` as the ones to hold again: whole, to a temporary file
/// of this server's own, flushed to disk, then renamed over the last list,
/// so a crash or a power loss midway leaves one list or the other.
///
/// The closed threads in [`CLOSED`] are kept as they are (see
/// [`write_with_closed`]).
pub fn write(home: &Path, epoch: u64, threads: &[Kept]) -> io::Result<()> {
    write_with_closed(home, epoch, threads, &read_closed(home)).map(|_| ())
}

/// The transcript snapshot of `events`, named by its content: written if
/// no such file is there yet. Its name.
fn write_snapshot(
    home: &Path,
    events: &[std::sync::Arc<h7_protocol::Event>],
) -> io::Result<String> {
    // Shared references were captured under the hub lock. All text
    // assembly, serialization and disk I/O happen here.
    let mut events = events.to_vec();
    crate::hub::settle_deltas(
        &mut events,
        &h7_protocol::Event::Ended {
            reason: "checkpoint".into(),
        },
    );
    let events: Vec<_> = events.iter().map(|event| event.as_ref()).collect();
    let bytes = serde_json::to_vec(&events).map_err(io::Error::other)?;
    use sha2::{Digest, Sha256};
    // Immutable snapshots keep the previous metadata recoverable if the
    // new metadata cannot be committed.
    let name = format!("transcript-{:x}.json", Sha256::digest(&bytes));
    if !home.join(&name).try_exists()? {
        write_synced(home, &name, &bytes)?;
    }
    Ok(name)
}

/// [`write`], with `closed` as the closed threads to keep in [`CLOSED`]: a
/// closed thread that still carries its transcript has it written as a
/// snapshot first. The closed threads as written: each names its snapshot
/// and carries no transcript, so the next write does not write it again.
/// A snapshot a closed thread names is never removed.
pub fn write_with_closed(
    home: &Path,
    epoch: u64,
    threads: &[Kept],
    closed: &[Kept],
) -> io::Result<Vec<Kept>> {
    h7_core::testkit::fault("kept.write")?;
    let mut claude = Vec::new();
    let mut other = Vec::new();
    for saved in threads {
        let mut thread = saved.clone();
        // Claude's go where older servers, which know only Claude, read.
        if thread.backend == h7_core::backends::DEFAULT {
            claude.push(thread);
        } else {
            // Only a thread whose chat H7 cannot read back carries a
            // transcript of H7's own (see `kept_of`).
            let own = thread.transcript_file.is_some() || !thread.transcript.is_empty();
            if own && thread.recovery_error.is_none() {
                thread.transcript_file = Some(write_snapshot(home, &thread.transcript)?);
            }
            other.push(thread);
        }
    }
    // A closed thread's snapshot is written once: it carries no transcript
    // after that, only the snapshot's name.
    let mut written_closed = Vec::with_capacity(closed.len());
    for thread in closed {
        let mut thread = thread.clone();
        if !thread.transcript.is_empty() {
            thread.transcript_file = Some(write_snapshot(home, &thread.transcript)?);
            thread.transcript = Vec::new();
        }
        written_closed.push(thread);
    }
    let referenced: std::collections::BTreeSet<_> = (other.iter().chain(&written_closed))
        .filter_map(|thread| thread.transcript_file.clone())
        .collect();
    // A thread reopened since the last write leaves the closed list only
    // once the held threads' files name it: a failure in between leaves it
    // listed in both (a held chat is not listed as closed, see
    // `Hub::closed_chats`), never in neither.
    let had_closed = !missing(&home.join(CLOSED))?;
    let same = |a: &Kept, b: &Kept| a.backend == b.backend && a.chat_id == b.chat_id;
    let reopened: Vec<Kept> = if had_closed {
        (read_closed(home).into_iter())
            .filter(|t| threads.iter().any(|held| same(held, t)))
            .filter(|t| !written_closed.iter().any(|c| same(c, t)))
            .collect()
    } else {
        Vec::new()
    };
    let write_closed = |threads: &[Kept]| {
        let index = serde_json::json!({"threads":threads});
        write_synced(
            home,
            CLOSED,
            &serde_json::to_vec_pretty(&index).map_err(io::Error::other)?,
        )
    };
    // Written first: the snapshots it names are never removed before it
    // is on disk, and a thread closed now is in it before it leaves the
    // held threads' files. No file for a home that never closed a thread.
    if !written_closed.is_empty() || had_closed {
        let mut first = written_closed.clone();
        first.extend(reopened.iter().cloned());
        write_closed(&first)?;
    }
    let legacy = serde_json::json!({"epoch":epoch, "threads":claude});
    let modern = serde_json::json!({"epoch":epoch, "threads":other});
    write_synced(
        home,
        "backend-threads.json",
        &serde_json::to_vec_pretty(&modern).map_err(io::Error::other)?,
    )?;
    write_synced(
        home,
        FILE,
        &serde_json::to_vec_pretty(&legacy).map_err(io::Error::other)?,
    )?;
    // The held threads' files name the reopened ones: now they may go.
    if !reopened.is_empty() {
        write_closed(&written_closed)?;
    }
    // Metadata now references the new snapshots. Retire only snapshots
    // named by our content-hash scheme, after both metadata writes succeed.
    if let Ok(entries) = fs::read_dir(home) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(hash) = name
                .strip_prefix("transcript-")
                .and_then(|s| s.strip_suffix(".json"))
                && hash.len() == 64
                && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                && !referenced.contains(&name)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    // The rename itself, on disk.
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(home) {
        let _ = dir.sync_all();
    }
    Ok(written_closed)
}

/// Replaces a file with a new private one, synced before renaming it.
/// The caller syncs the directory after the rename on Unix.
pub(crate) fn write_synced(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    let (temp, mut file) = new_temp(dir, name, &NEXT_TEMP)?;
    let written = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // This hook models the commit of threads.json. Other snapshots
        // must not consume its startup/follow-up fault counter.
        if name == FILE {
            h7_core::testkit::fault("kept.rename")?;
        }
        replace(&temp, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// A crashed server with the same pid may have left its temporary file behind.
fn new_temp(dir: &Path, name: &str, next: &AtomicU64) -> io::Result<(PathBuf, fs::File)> {
    let mut retries = 0;
    loop {
        let n = next.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!("{name}.{}-{n}.tmp", std::process::id()));
        match private(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if retries < 3 && e.kind() == io::ErrorKind::AlreadyExists => retries += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Removes the temporary files of servers that died writing (killed
/// between writing one and renaming it). Only at start, with the home's
/// lock held: no other server is writing.
fn remove_temps(home: &Path) {
    let Ok(entries) = fs::read_dir(home) else {
        return;
    };
    for entry in entries.flatten() {
        if is_temp(&entry.file_name().to_string_lossy()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A name [`write`] or [`keep_aside`] gives its temporary file:
/// `threads.json.<pid>-<n>.tmp` or `threads.json.bad.<pid>-<n>.tmp`.
fn is_temp(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(&format!("{FILE}.")) else {
        return false;
    };
    let rest = rest.strip_prefix("bad.").unwrap_or(rest);
    let Some((pid, n)) = rest.strip_suffix(".tmp").and_then(|r| r.split_once('-')) else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(pid) && digits(n)
}

/// A new file only its owner reads (first messages and rules are in it).
fn private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Renames `from` over `to`. On Windows a program that has `to` open (an
/// indexer, an antivirus, an editor) makes that fail for a moment: it is
/// tried again a few times.
fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if cfg!(windows) && tries < 10 && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Whether the folder `dir` is surely gone: it is not a folder, or it is
/// not found while a folder above it is there. One that cannot be reached
/// now (a share or a WSL folder not up yet, a drive not mounted, no
/// access) is not gone: its thread is kept.
pub fn folder_gone(dir: &Path) -> bool {
    match fs::metadata(dir) {
        Ok(meta) => !meta.is_dir(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (dir.ancestors().skip(1))
            .filter(|above| !above.as_os_str().is_empty())
            .any(|above| fs::metadata(above).is_ok_and(|m| m.is_dir())),
        Err(_) => false,
    }
}

/// What of a background thread is kept: who started it, what it is, and
/// whether it ended.
pub fn background(background: &Background) -> Background {
    Background {
        by: background.by.clone(),
        name: background.name.clone(),
        started_at: background.started_at,
        ended: background.ended,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn backend_metadata_and_transcript_round_trip_without_legacy_exposure() {
        let home = tempfile::tempdir().unwrap();
        let mut thread: Kept = serde_json::from_value(serde_json::json!({
            "chat_id":"codex-id", "cwd":"/work", "backend":"codex",
            "transcript_file":"transcript-test.json"
        }))
        .unwrap();
        thread
            .transcript
            .push(std::sync::Arc::new(h7_protocol::Event::Text {
                text: "saved response".into(),
            }));
        write(home.path(), 3, &[thread.clone()]).unwrap();
        let held = read(home.path()).unwrap();
        assert_eq!(held.threads[0].backend, thread.backend);
        assert_eq!(held.threads[0].transcript, thread.transcript);
        let legacy: serde_json::Value =
            serde_json::from_slice(&fs::read(home.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(legacy["threads"], serde_json::json!([]));
        let modern = fs::read_to_string(home.path().join("backend-threads.json")).unwrap();
        assert!(!modern.contains("saved response"));
        assert!(modern.contains(held.threads[0].transcript_file.as_ref().unwrap()));
    }

    // A backend whose chats H7 reads back (as Claude's) keeps no
    // transcript of H7's own, whatever its id.
    #[test]
    fn a_thread_without_an_h7_transcript_writes_no_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let thread: Kept = serde_json::from_value(serde_json::json!({
            "id":"s3-1", "chat_id":"readable", "cwd":"/work", "backend":"other"
        }))
        .unwrap();
        write(home.path(), 3, &[thread]).unwrap();
        let snapshots = fs::read_dir(home.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("transcript-"))
            .count();
        assert_eq!(snapshots, 0);
        let held = read(home.path()).unwrap();
        assert_eq!(held.threads.len(), 1);
        assert_eq!(held.threads[0].backend, "other");
        assert_eq!(held.threads[0].transcript_file, None);
        assert_eq!(held.threads[0].recovery_error, None);
    }

    // A closed thread's snapshot is written once, named in its own file,
    // and outlives every later write of the held threads.
    #[test]
    fn closed_threads_keep_their_snapshot_across_writes() {
        let home = tempfile::tempdir().unwrap();
        let mut closed: Kept = serde_json::from_value(serde_json::json!({
            "id":"s3-1", "chat_id":"codex-id", "cwd":"/work", "backend":"codex",
            "title":"closed one", "since_ms":5
        }))
        .unwrap();
        closed
            .transcript
            .push(std::sync::Arc::new(h7_protocol::Event::Text {
                text: "kept after close".into(),
            }));
        let written = write_with_closed(home.path(), 3, &[], &[closed]).unwrap();
        assert!(written[0].transcript.is_empty());
        let name = written[0].transcript_file.clone().unwrap();
        // The held threads' files know nothing of it.
        for file in [FILE, "backend-threads.json"] {
            let text = fs::read_to_string(home.path().join(file)).unwrap();
            assert!(!text.contains("codex-id"), "{file}: {text}");
        }
        // Writes of the held threads alone (a start, say) keep it.
        write(home.path(), 4, &[]).unwrap();
        let again = write_with_closed(home.path(), 4, &[], &read_closed(home.path())).unwrap();
        assert_eq!(again, written);
        let back = read_closed(home.path());
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].chat_id, "codex-id");
        assert_eq!(back[0].title.as_deref(), Some("closed one"));
        assert_eq!(back[0].since_ms, Some(5));
        let events = load_transcript(home.path(), &name).unwrap();
        assert!(
            matches!(events[0].as_ref(), h7_protocol::Event::Text { text } if text == "kept after close")
        );
        // Once it leaves the list, its snapshot goes.
        write_with_closed(home.path(), 4, &[], &[]).unwrap();
        assert!(!home.path().join(&name).exists());
        assert!(read_closed(home.path()).is_empty());
    }

    // A reopened thread leaves the closed list only once the held threads'
    // files name it: a write that fails in between loses it from neither.
    #[test]
    fn a_reopened_thread_stays_closed_until_it_is_held_on_disk() {
        let home = tempfile::tempdir().unwrap();
        for backend in ["claude", "codex"] {
            let thread: Kept = serde_json::from_value(serde_json::json!({
                "id":"s3-1", "chat_id":format!("{backend}-chat"), "cwd":"/work",
                "backend":backend
            }))
            .unwrap();
            write_with_closed(home.path(), 3, &[], std::slice::from_ref(&thread)).unwrap();
            // The held threads' file for its backend cannot be replaced.
            let file = if backend == "claude" {
                FILE
            } else {
                "backend-threads.json"
            };
            let path = home.path().join(file);
            let _ = fs::remove_file(&path);
            fs::create_dir(&path).unwrap();
            assert!(write_with_closed(home.path(), 3, std::slice::from_ref(&thread), &[]).is_err());
            let closed = read_closed(home.path());
            assert!(
                closed.iter().any(|t| t.chat_id == thread.chat_id),
                "{backend}: {closed:?}"
            );
            // Once it is written, it leaves the closed list.
            fs::remove_dir(&path).unwrap();
            write_with_closed(home.path(), 3, std::slice::from_ref(&thread), &[]).unwrap();
            assert!(read_closed(home.path()).is_empty(), "{backend}");
            let held = read(home.path()).unwrap();
            assert!(
                held.threads.iter().any(|t| t.chat_id == thread.chat_id),
                "{backend}"
            );
            write(home.path(), 3, &[]).unwrap();
        }
    }

    // No closed thread, no file: a home that never closed one is as before.
    #[test]
    fn no_closed_index_is_written_without_a_closed_thread() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 1, &[]).unwrap();
        assert!(!home.path().join(CLOSED).exists());
        fs::write(home.path().join(CLOSED), "{not json").unwrap();
        assert!(read_closed(home.path()).is_empty());
        assert!(home.path().join(format!("{CLOSED}.bad")).exists());
    }

    #[test]
    fn inline_transcripts_migrate_before_legacy_records_are_removed() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(FILE), r#"{"epoch":2,"threads":[{"backend":"codex","chat_id":"old-codex","cwd":"/work","transcript":[{"kind":"text_delta","text":"partial"}]}]}"#).unwrap();
        let held = read(home.path()).unwrap();
        assert_eq!(held.threads[0].transcript.len(), 1);
        write(home.path(), held.epoch, &held.threads).unwrap();
        let migrated = read(home.path()).unwrap();
        assert!(
            matches!(migrated.threads[0].transcript[0].as_ref(), h7_protocol::Event::Text { text } if text == "partial")
        );
        let old: serde_json::Value =
            serde_json::from_slice(&fs::read(home.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(old["threads"], serde_json::json!([]));
    }

    #[test]
    fn damaged_transcripts_and_newer_metadata_are_retained() {
        for contents in [None, Some("broken")] {
            let home = tempfile::tempdir().unwrap();
            fs::write(home.path().join("backend-threads.json"), r#"{"epoch":5,"threads":[{"backend":"future","chat_id":"future-id","cwd":"/work","newer_field":{"keep":true},"transcript_file":"transcript-damaged.json"}]}"#).unwrap();
            if let Some(contents) = contents {
                fs::write(home.path().join("transcript-damaged.json"), contents).unwrap();
            }
            let held = read(home.path()).unwrap();
            assert!(held.threads[0].recovery_error.is_some());
            write(home.path(), held.epoch, &held.threads).unwrap();
            let saved: serde_json::Value = serde_json::from_slice(
                &fs::read(home.path().join("backend-threads.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(saved["threads"][0]["newer_field"]["keep"], true);
            assert_eq!(
                saved["threads"][0]["transcript_file"],
                "transcript-damaged.json"
            );
            assert_eq!(
                fs::read_to_string(home.path().join("transcript-damaged.json"))
                    .ok()
                    .as_deref(),
                contents
            );
        }
    }

    #[test]
    fn failed_metadata_write_keeps_previous_transcript_snapshot() {
        let home = tempfile::tempdir().unwrap();
        let mut thread: Kept = serde_json::from_value(
            serde_json::json!({"backend":"codex","chat_id":"c","cwd":"/work"}),
        )
        .unwrap();
        thread
            .transcript
            .push(std::sync::Arc::new(h7_protocol::Event::Text {
                text: "first".into(),
            }));
        write(home.path(), 1, &[thread.clone()]).unwrap();
        let previous = fs::read(home.path().join("backend-threads.json")).unwrap();
        fs::rename(
            home.path().join("backend-threads.json"),
            home.path().join("previous.json"),
        )
        .unwrap();
        fs::create_dir(home.path().join("backend-threads.json")).unwrap();
        thread
            .transcript
            .push(std::sync::Arc::new(h7_protocol::Event::Text {
                text: "second".into(),
            }));
        assert!(write(home.path(), 1, &[thread]).is_err());
        fs::remove_dir(home.path().join("backend-threads.json")).unwrap();
        fs::write(home.path().join("backend-threads.json"), previous).unwrap();
        assert_eq!(read(home.path()).unwrap().threads[0].transcript.len(), 1);
    }

    #[test]
    fn failed_legacy_commit_does_not_advance_the_backend_epoch() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 5, &[]).unwrap();
        let previous = fs::read(home.path().join(FILE)).unwrap();
        fs::remove_file(home.path().join(FILE)).unwrap();
        fs::create_dir(home.path().join(FILE)).unwrap();
        assert!(write(home.path(), 6, &[]).is_err());
        fs::remove_dir(home.path().join(FILE)).unwrap();
        fs::write(home.path().join(FILE), previous).unwrap();
        assert_eq!(read(home.path()).unwrap().epoch, 5);
        assert_eq!(start(home.path()).unwrap().epoch, 6);
    }

    #[test]
    fn old_metadata_without_backend_loads_as_claude() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join(FILE),
            r#"{"epoch":1,"threads":[{"chat_id":"old","cwd":"/work"}]}"#,
        )
        .unwrap();
        let held = read(home.path()).unwrap();
        assert_eq!(held.threads[0].backend, "claude");
        assert!(held.threads[0].transcript.is_empty());
    }

    #[test]
    fn only_its_own_temporary_files_are_temporary() {
        for name in ["threads.json.12-0.tmp", "threads.json.bad.12-345.tmp"] {
            assert!(is_temp(name), "{name}");
        }
        for name in [
            "threads.json",
            "threads.json.backup.tmp",
            "threads.json.12.tmp",
            "threads.json.12-.tmp",
            "threads.json.-1.tmp",
            "threads.json.a-1.tmp",
            "threads.json.bad.backup.tmp",
            "threads.json.12-0.tmp.keep",
            "other.json.12-0.tmp",
        ] {
            assert!(!is_temp(name), "{name}");
        }
    }

    /// v0.2.0's thread, frozen: a server rolled back to v0.2.x must still
    /// read every thread this one writes (it skips one that does not parse).
    mod v020 {
        #![allow(dead_code)]

        use std::path::PathBuf;

        use serde::Deserialize;

        #[derive(Debug, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Rule {
            Tool(String),
            Command { tool: String, words: Vec<String> },
            Files { tool: String, dir: PathBuf },
            Host { tool: String, host: String },
        }

        #[derive(Debug, Deserialize)]
        pub struct Background {
            pub by: String,
            pub name: String,
            pub started_at: u64,
            #[serde(default)]
            pub action: Option<String>,
            #[serde(default)]
            pub tools: u32,
            #[serde(default)]
            pub ended: bool,
        }

        #[derive(Debug, Deserialize)]
        pub struct Kept {
            #[serde(default)]
            pub id: Option<String>,
            pub chat_id: String,
            pub cwd: PathBuf,
            #[serde(default)]
            pub model: Option<String>,
            #[serde(default)]
            pub mode: Option<String>,
            #[serde(default)]
            pub effort: Option<String>,
            #[serde(default)]
            pub background: Option<Background>,
            #[serde(default)]
            pub title: Option<String>,
            #[serde(default)]
            pub plugin_bypass: bool,
            #[serde(default)]
            pub interrupted: bool,
            #[serde(default)]
            pub rules: Vec<Rule>,
            #[serde(default)]
            pub aliases: Vec<String>,
            #[serde(default)]
            pub cost_usd: f64,
        }

        #[derive(Debug, Deserialize)]
        pub struct Stored {
            #[serde(default)]
            pub epoch: u64,
            #[serde(default)]
            pub threads: Vec<serde_json::Value>,
        }
    }

    #[test]
    fn a_v0_2_0_server_reads_every_thread_this_one_writes() {
        let temp = tempfile::tempdir().unwrap();
        let thread = Kept {
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
            id: Some("t1".into()),
            chat_id: "chat".into(),
            cwd: temp.path().to_path_buf(),
            model: Some("opus".into()),
            mode: Some("plan".into()),
            effort: Some("high".into()),
            background: Some(Background {
                by: "dispatch".into(),
                name: "dispatch #1".into(),
                started_at: 1,
                action: Some("Bash ls".into()),
                tools: 2,
                ended: true,
            }),
            title: Some("A title".into()),
            plugin_bypass: true,
            interrupted: true,
            rules: vec![
                Rule::Tool("Glob".into()),
                Rule::parse_spec("Bash(cargo test)").unwrap(),
                Rule::parse_spec("Edit(src)").unwrap(),
                Rule::parse_spec("WebFetch(docs.rs)").unwrap(),
            ],
            aliases: vec!["old".into()],
            cost_usd: 1.5,
            since_ms: Some(2),
        };
        write(temp.path(), 7, &[thread.clone(), thread]).unwrap();
        let text = fs::read_to_string(temp.path().join(FILE)).unwrap();
        let stored: v020::Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(stored.epoch, 7);
        assert_eq!(stored.threads.len(), 2);
        for value in stored.threads {
            let old: v020::Kept = serde_json::from_value(value).unwrap();
            assert_eq!(old.chat_id, "chat");
            assert_eq!(old.rules.len(), 4);
            assert!(old.background.is_some_and(|b| b.ended && b.tools == 2));
        }
    }

    // A thread whose folder could not be reached at start (a network or
    // WSL share, a USB drive) was forgotten for good.
    #[test]
    fn only_a_folder_surely_gone_is_gone() {
        let temp = tempfile::tempdir().unwrap();
        assert!(!folder_gone(temp.path()));
        assert!(folder_gone(&temp.path().join("deleted")));
        assert!(folder_gone(&temp.path().join("deleted").join("deeper")));
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        assert!(folder_gone(&file));
        #[cfg(windows)]
        {
            // A drive that is not there: nothing above the folder answers.
            let missing = (b'D'..=b'Z')
                .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
                .find(|root| fs::metadata(root).is_err());
            if let Some(root) = missing {
                assert!(!folder_gone(&root.join("work").join("app")));
            }
        }
    }

    #[test]
    fn threads_written_are_read_back() {
        let fetch = serde_json::json!({"url": "https://[::1]:8080/docs"});
        let web = Rule::for_request("WebFetch", &fetch).unwrap();
        let edit = serde_json::json!({"file_path": "/work/src/a.rs"});
        let file = Rule::for_request("Edit", &edit).unwrap();
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path()).unwrap(), Held::default());
        let threads = vec![
            Kept {
                backend: "claude".into(),
                transcript: Vec::new(),
                transcript_file: None,
                legacy_transcript: Vec::new(),
                recovery_error: None,
                extra: Default::default(),
                id: Some("s3-1".into()),
                chat_id: "c1".into(),
                cwd: PathBuf::from("/work"),
                model: Some("haiku".into()),
                mode: Some("plan".into()),
                effort: Some("high".into()),
                background: None,
                title: Some("fix the build".into()),
                plugin_bypass: false,
                interrupted: false,
                rules: vec![
                    Rule::Tool("Glob".into()),
                    Rule::Command {
                        tool: "Bash".into(),
                        words: vec!["cargo".into(), "test".into()],
                    },
                    // Rules as approvals make them come back as they were.
                    web.clone(),
                    file.clone(),
                ],
                aliases: vec!["c0".into()],
                cost_usd: 1.25,
                since_ms: Some(1_700_000_000_000),
            },
            Kept {
                backend: "claude".into(),
                transcript: Vec::new(),
                transcript_file: None,
                legacy_transcript: Vec::new(),
                recovery_error: None,
                extra: Default::default(),
                id: None,
                chat_id: "c2".into(),
                cwd: PathBuf::from("/other"),
                model: None,
                mode: None,
                effort: None,
                background: Some(Background {
                    by: "dispatch".into(),
                    name: "dispatch #7".into(),
                    started_at: 5,
                    ..Default::default()
                }),
                title: None,
                plugin_bypass: true,
                interrupted: true,
                rules: Vec::new(),
                aliases: Vec::new(),
                cost_usd: 0.0,
                since_ms: None,
            },
        ];
        write(home.path(), 3, &threads).unwrap();
        let back = read(home.path()).unwrap();
        assert!(back.threads[0].rules[2].allows("WebFetch", &fetch));
        assert!(back.threads[0].rules[3].allows("Edit", &edit));
        assert_eq!(back, Held { epoch: 3, threads });
        write(home.path(), 4, &[]).unwrap();
        assert_eq!(
            read(home.path()).unwrap(),
            Held {
                epoch: 4,
                threads: Vec::new()
            }
        );
    }

    #[test]
    fn each_start_is_one_epoch_past_the_last_and_keeps_the_threads() {
        let home = tempfile::tempdir().unwrap();
        // A file from before epochs: none, and threads without ids.
        fs::write(
            home.path().join(FILE),
            r#"{"threads":[{"chat_id":"c1","cwd":"/a"}]}"#,
        )
        .unwrap();
        let first = start(home.path()).unwrap();
        assert_eq!(first.epoch, 1);
        assert_eq!(first.threads[0].chat_id, "c1");
        assert_eq!(first.threads[0].id, None);
        let second = start(home.path()).unwrap();
        assert_eq!(second.epoch, 2);
        assert_eq!(second.threads, first.threads);
        assert_eq!(read(home.path()).unwrap().epoch, 2);
    }

    fn now() -> u64 {
        (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH))
            .unwrap()
            .as_secs()
    }

    #[test]
    fn a_broken_file_holds_nothing_and_is_kept_aside() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(FILE), "{not json").unwrap();
        let held = read(home.path()).unwrap();
        assert!(held.threads.is_empty());
        // Not lost when the next list is written over it: a copy is aside.
        let bad = fs::read_to_string(home.path().join(format!("{FILE}.bad"))).unwrap();
        assert_eq!(bad, "{not json");
        let epoch = start(home.path()).unwrap().epoch;
        assert!(epoch > now() - 60, "{epoch}");
        assert_eq!(read(home.path()).unwrap().epoch, epoch);
        assert_eq!(start(home.path()).unwrap().epoch, epoch + 1);
    }

    // A file that did not parse started the epoch over at 1: the next
    // server gave ids an earlier one had given. Whatever is left of the
    // file, the next epoch is past any it held.
    #[test]
    fn every_cut_of_a_file_starts_past_its_epoch() {
        let home = tempfile::tempdir().unwrap();
        let kept = |id: &str| Kept {
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
            id: Some(id.into()),
            chat_id: "c".into(),
            cwd: PathBuf::from("/a"),
            model: None,
            mode: None,
            effort: None,
            background: None,
            title: None,
            plugin_bypass: false,
            interrupted: false,
            rules: Vec::new(),
            aliases: Vec::new(),
            cost_usd: 0.0,
            since_ms: None,
        };
        write(home.path(), 5, &[kept("s5-1")]).unwrap();
        let whole = fs::read_to_string(home.path().join(FILE)).unwrap();
        for cut in 0..whole.len() {
            if !whole.is_char_boundary(cut) {
                continue;
            }
            fs::write(home.path().join(FILE), &whole[..cut]).unwrap();
            let epoch = start(home.path()).unwrap().epoch;
            assert!(epoch > 5, "cut at {cut}: {epoch}");
        }
        // Past the clock: only what is left of the file can say so.
        let far = now() * 10;
        assert_eq!(salvage_epoch(r#"{"epoch":7,"x":{"epoch" : 9}}"#), 9);
        assert_eq!(salvage_epoch(r#"{"epoch":4"#), 0);
        assert_eq!(salvage_epoch(r#"{"epoch":"7"}"#), 0);
        assert_eq!(salvage_epoch(r#"{"epoch":99999999999999999999,"#), 0);
        assert_eq!(
            salvage_epoch(r#"{"threads":[{"id":"s12-3","model":"sonnet"#),
            12
        );
        let text = format!(r#"{{"epoch":3,"threads":[{{"id":"s{far}-1""#);
        assert_eq!(salvage_epoch(&text), far);
    }

    // The broken file was moved aside before the new epoch was written: a
    // start that failed then left no file, and the next began at 1.
    #[test]
    fn a_broken_file_stays_until_a_start_writes_over_it() {
        let home = tempfile::tempdir().unwrap();
        let text = format!(r#"{{"epoch":{},"threads":["#, u64::MAX);
        fs::write(home.path().join(FILE), &text).unwrap();
        assert!(start(home.path()).is_err());
        assert!(start(home.path()).is_err());
        assert_eq!(fs::read_to_string(home.path().join(FILE)).unwrap(), text);
    }

    // An older server moved a broken file aside and stopped before it
    // wrote the next list: only `threads.json.bad` is there.
    #[test]
    fn only_the_file_aside_is_not_a_new_home() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join(format!("{FILE}.bad")),
            r#"{"epoch":41,"thr"#,
        )
        .unwrap();
        assert!(start(home.path()).unwrap().epoch > now() - 60);
    }

    // `fs::copy` onto `.bad` wrote through a link (or another name of the
    // same file), and could empty the broken file itself.
    #[cfg(unix)]
    #[test]
    fn the_copy_aside_never_writes_through_a_link() {
        let home = tempfile::tempdir().unwrap();
        let text = format!(r#"{{"epoch":{},"threads":["#, u64::MAX);
        fs::write(home.path().join(FILE), &text).unwrap();
        fs::hard_link(
            home.path().join(FILE),
            home.path().join(format!("{FILE}.bad")),
        )
        .unwrap();
        assert!(start(home.path()).is_err());
        assert_eq!(fs::read_to_string(home.path().join(FILE)).unwrap(), text);
    }

    // A file from before epochs holds ids such as `s1-1`: the first new
    // thread of epoch 1 took the id of a kept one. A thread that is
    // skipped (it does not parse) still counts.
    #[test]
    fn the_epoch_is_past_every_kept_id() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join(FILE),
            r#"{"threads":[{"id":"s3-2","chat_id":"c1","cwd":"/a"},{"id":"x","chat_id":"c2","cwd":"/b"},
                {"id":"s5-1","chat_id":"c3","cwd":null}]}"#,
        )
        .unwrap();
        let held = start(home.path()).unwrap();
        assert_eq!(held.epoch, 6);
        assert_eq!(held.threads.len(), 2);
    }

    // A failed write was logged and the server went on with an epoch it
    // had not kept: the next start read the old one and gave the same
    // thread ids again.
    #[test]
    fn a_start_that_cannot_keep_its_epoch_fails() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 5, &[]).unwrap();
        // A folder where the file goes: the rename over it fails on
        // every OS, and so does reading it.
        let aside = home.path().join("aside.json");
        fs::rename(home.path().join(FILE), &aside).unwrap();
        fs::create_dir(home.path().join(FILE)).unwrap();
        assert!(read(home.path()).is_err());
        assert!(start(home.path()).is_err());
        // No temporary file is left, and nothing was moved aside.
        let names: Vec<String> = fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
        fs::remove_dir(home.path().join(FILE)).unwrap();
        fs::rename(&aside, home.path().join(FILE)).unwrap();
        assert_eq!(start(home.path()).unwrap().epoch, 6);
    }

    // The file reads, but the new epoch cannot be written (a home made
    // read-only here; a full disk in the wild).
    #[cfg(unix)]
    #[test]
    fn a_start_whose_write_fails_fails_and_the_next_is_one_higher() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 5, &[]).unwrap();
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o500)).unwrap();
        // Root writes anyway: nothing to see then.
        let writable = fs::write(home.path().join("probe"), "").is_ok();
        if !writable {
            assert!(start(home.path()).is_err());
            assert_eq!(read(home.path()).unwrap().epoch, 5);
        }
        fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(start(home.path()).unwrap().epoch, 6);
    }

    // Another program has the file open without delete sharing (an
    // indexer, an editor): it reads, but cannot be replaced.
    #[cfg(windows)]
    #[test]
    fn a_start_whose_rename_fails_fails_and_the_next_is_one_higher() {
        use std::os::windows::fs::OpenOptionsExt;
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 5, &[]).unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ only
            .open(home.path().join(FILE))
            .unwrap();
        assert!(start(home.path()).is_err());
        drop(held);
        assert_eq!(read(home.path()).unwrap().epoch, 5);
        let names: Vec<String> = fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
        assert_eq!(start(home.path()).unwrap().epoch, 6);
    }

    // A link to a drive that is not mounted reads as missing: it was taken
    // for a new home, and replaced by epoch 1.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_not_a_missing_file() {
        let home = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/nonexistent/threads.json", home.path().join(FILE)).unwrap();
        assert!(read(home.path()).is_err());
        assert!(start(home.path()).is_err());
    }

    #[test]
    fn a_thread_that_does_not_parse_skips_only_itself() {
        let home = tempfile::tempdir().unwrap();
        let text = r#"{"threads":[
            {"chat_id":"c1","cwd":"/a"},
            {"chat_id":"c2","cwd":"/b","rules":[{"tool_from_the_future":1}]},
            {"chat_id":"c3","cwd":"/c","title":"three"}
        ]}"#;
        fs::write(home.path().join(FILE), text).unwrap();
        let read = read(home.path()).unwrap().threads;
        let ids: Vec<&str> = read.iter().map(|k| k.chat_id.as_str()).collect();
        assert_eq!(ids, ["c1", "c3"]);
    }

    #[test]
    fn rules_no_approval_could_make_are_dropped_when_read() {
        let home = tempfile::tempdir().unwrap();
        let text = r#"{"threads":[{"chat_id":"c1","cwd":"/a","rules":[
            {"tool":"Bash"},
            {"tool":"Glob"},
            {"command":{"tool":"Bash","words":["cargo","test"]}},
            {"command":{"tool":"Bash","words":["bash"]}},
            {"files":{"tool":"Write","dir":""}},
            {"files":{"tool":"Write","dir":"/a/src"}},
            {"files":{"tool":"NotebookEdit","dir":"/a/nb"}},
            {"files":{"tool":"Write","dir":"/a/.git"}},
            {"files":{"tool":"Write","dir":"/a/../b"}},
            {"host":{"tool":"WebFetch","host":"[::1]:8080"}},
            {"host":{"tool":"WebFetch","host":"docs.rs"}},
            {"host":{"tool":"WebFetch","host":"[::1"}},
            {"host":{"tool":"WebFetch","host":"\t"}}
        ]}]}"#;
        fs::write(home.path().join(FILE), text).unwrap();
        let held = read(home.path()).unwrap();
        let files = |tool: &str, dir: &str| Rule::Files {
            tool: tool.into(),
            dir: PathBuf::from(dir),
        };
        let host = |host: &str| Rule::Host {
            tool: "WebFetch".into(),
            host: host.into(),
        };
        assert_eq!(
            held.threads[0].rules,
            [
                Rule::Tool("Glob".into()),
                Rule::Command {
                    tool: "Bash".into(),
                    words: vec!["cargo".into(), "test".into()],
                },
                files("Write", ""),
                files("Write", "/a/src"),
                files("NotebookEdit", "/a/nb"),
                host("[::1]:8080"),
                host("docs.rs"),
            ]
        );
    }

    #[test]
    fn a_stale_temporary_file_is_skipped_and_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let stale = home
            .path()
            .join(format!("{FILE}.{}-0.tmp", std::process::id()));
        fs::write(&stale, "old").unwrap();
        let (temp, _file) = new_temp(home.path(), FILE, &AtomicU64::new(0)).unwrap();
        assert_ne!(temp, stale);
        assert_eq!(fs::read_to_string(stale).unwrap(), "old");
    }

    #[test]
    fn writes_leave_no_temporary_file_and_two_writers_never_share_one() {
        let home = tempfile::tempdir().unwrap();
        let thread = |n: usize| Kept {
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
            id: None,
            chat_id: format!("c{n}"),
            cwd: PathBuf::from("/w"),
            model: None,
            mode: None,
            effort: None,
            background: None,
            title: Some("x".repeat(10_000)),
            plugin_bypass: false,
            interrupted: false,
            rules: Vec::new(),
            aliases: Vec::new(),
            cost_usd: 0.0,
            since_ms: None,
        };
        std::thread::scope(|scope| {
            for n in 0..8 {
                let home = home.path();
                scope.spawn(move || {
                    for _ in 0..20 {
                        // A writer whose rename lost a race tries later.
                        let _ = write(home, 1, &[thread(n)]);
                    }
                });
            }
        });
        // Whatever won, the file is one whole list.
        assert_eq!(read(home.path()).unwrap().threads.len(), 1);
        let left: Vec<_> = fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn what_a_background_thread_did_last_is_not_kept_but_its_end_is() {
        let kept = background(&Background {
            by: "p".into(),
            name: "n".into(),
            started_at: 1,
            action: Some("Bash ls".into()),
            tools: 3,
            ended: true,
        });
        assert_eq!(kept.action, None);
        assert_eq!(kept.tools, 0);
        assert!(kept.ended, "a finished job would come back as running");
        assert_eq!((kept.by.as_str(), kept.name.as_str()), ("p", "n"));
    }
}
