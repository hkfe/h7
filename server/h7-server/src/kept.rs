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
//! Only what Claude does not keep is written: each thread's id, its chat's id and folder,
//! its title (so it is listed without reading the chat), model, mode
//! (`bypassPermissions` only for a thread a plugin started in it), effort,
//! "don't ask again" rules, and whether a plugin started it in the
//! background (and if that ended). The chat itself is in Claude's files; a dormant thread
//! reads it when a window opens it or a message comes, and its `claude`
//! starts with `--resume`. Only a thread closed with `session.close` is
//! forgotten (or one dropped before it ever had a chat).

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

/// One thread to hold again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// The thread's id; none in a file from before ids were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Claude's id for the chat.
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

fn is_zero(cost: &f64) -> bool {
    *cost <= 0.0
}

#[derive(Debug, Default, Serialize)]
struct File<'a> {
    epoch: u64,
    threads: &'a [Kept],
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

/// The threads kept in `home` and its epoch; none if the file is
/// missing. A thread that does not parse is skipped; a file that does not
/// parse at all is moved to `threads.json.bad` (both logged), so it is not
/// written over.
pub fn read(home: &Path) -> Held {
    let path = home.join(FILE);
    let Ok(text) = fs::read_to_string(&path) else {
        return Held::default();
    };
    let stored = match serde_json::from_str::<Stored>(&text) {
        Ok(stored) => stored,
        Err(e) => {
            let bad = home.join(format!("{FILE}.bad"));
            let moved = fs::rename(&path, &bad).map_or_else(
                |e| format!("it stays (cannot move it: {e})"),
                |()| format!("it is now {}", bad.display()),
            );
            log::write(format!(
                "{FILE} does not parse ({e}): no thread is held again; {moved}"
            ));
            return Held::default();
        }
    };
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
    Held {
        epoch: stored.epoch,
        threads,
    }
}

/// Starts a server's epoch: one past the last, written before anything
/// is held (the server holds the home's lock). The threads to hold again,
/// and the new epoch.
pub fn start(home: &Path) -> Held {
    let held = read(home);
    let epoch = held.epoch + 1;
    if let Err(e) = write(home, epoch, &held.threads) {
        log::write(format!("cannot keep the threads: {e}"));
    }
    Held { epoch, ..held }
}

/// Writes `threads` as the ones to hold again: whole, to a temporary file
/// of this server's own, flushed to disk, then renamed over the last list,
/// so a crash or a power loss midway leaves one list or the other.
pub fn write(home: &Path, epoch: u64, threads: &[Kept]) -> io::Result<()> {
    let text = serde_json::to_string_pretty(&File { epoch, threads }).map_err(io::Error::other)?;
    let path = home.join(FILE);
    let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temp = home.join(format!("{FILE}.{}-{n}.tmp", std::process::id()));
    let written = (|| {
        let mut file = private(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        replace(&temp, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written?;
    // The rename itself, on disk.
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(home) {
        let _ = dir.sync_all();
    }
    Ok(())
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
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path()), Held::default());
        let threads = vec![
            Kept {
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
                ],
                aliases: vec!["c0".into()],
                cost_usd: 1.25,
                since_ms: Some(1_700_000_000_000),
            },
            Kept {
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
        assert_eq!(read(home.path()), Held { epoch: 3, threads });
        write(home.path(), 4, &[]).unwrap();
        assert_eq!(
            read(home.path()),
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
        let first = start(home.path());
        assert_eq!(first.epoch, 1);
        assert_eq!(first.threads[0].chat_id, "c1");
        assert_eq!(first.threads[0].id, None);
        let second = start(home.path());
        assert_eq!(second.epoch, 2);
        assert_eq!(second.threads, first.threads);
        assert_eq!(read(home.path()).epoch, 2);
    }

    #[test]
    fn a_broken_file_holds_nothing_and_is_kept_aside() {
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(FILE), "{not json").unwrap();
        assert_eq!(read(home.path()), Held::default());
        // Not written over by the next list: it is moved aside.
        let bad = fs::read_to_string(home.path().join(format!("{FILE}.bad"))).unwrap();
        assert_eq!(bad, "{not json");
        assert!(!home.path().join(FILE).exists());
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
        let read = read(home.path()).threads;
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
            {"command":{"tool":"Bash","words":["bash"]}}
        ]}]}"#;
        fs::write(home.path().join(FILE), text).unwrap();
        let held = read(home.path());
        assert_eq!(
            held.threads[0].rules,
            [
                Rule::Tool("Glob".into()),
                Rule::Command {
                    tool: "Bash".into(),
                    words: vec!["cargo".into(), "test".into()],
                },
            ]
        );
    }

    #[test]
    fn writes_leave_no_temporary_file_and_two_writers_never_share_one() {
        let home = tempfile::tempdir().unwrap();
        let thread = |n: usize| Kept {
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
        assert_eq!(read(home.path()).threads.len(), 1);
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
