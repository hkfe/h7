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
//! "don't ask again" rules, its queued messages, and whether a plugin
//! started it in the background (and if that ended). The chat itself is in Claude's files; a dormant thread
//! reads it when a window opens it or a message comes, and its `claude`
//! starts with `--resume`. Only a thread closed with `session.close` is
//! forgotten (or one dropped before it ever had a chat). A fork not
//! started yet is kept too, with the chat it forks: it has no chat yet.
//!
//! Each thread also keeps the receipts of its last messages sent with a
//! `send_id`, so the same id is never sent twice, even by the next server;
//! and a change across files not finished yet (a chat's new id, a fork's
//! first id), which the next server finishes ([`Settle`]).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_core::{Fate, QueuedItem, Rule};
use h7_protocol::{Attachment, Background, SendState};
use serde::{Deserialize, Serialize};

use crate::log;

/// The file, in the H7 home.
pub const FILE: &str = "threads.json";

/// One thread to hold again.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// The thread's id; none in a file from before ids were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Claude's id for the chat; none for a fork not started yet, or for
    /// a thread kept for its queue or its receipts before its first turn
    /// said its chat's id (a new chat starts). Left out then, so a server
    /// from before forks were kept skips it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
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
    /// A fork not started yet: what it forks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<KeptFork>,
    /// What became of its last messages sent with a `send_id`, oldest
    /// first (at most [`RECEIPTS`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<Receipt>,
    /// The changes to `chats.json` that follow its new chat ids, oldest
    /// first, that were not known to be done when this was written: the
    /// next server does them, in order (see [`steps`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settle: Vec<Settle>,
    /// A restart left a warning about its messages (some may not have
    /// reached the agent) that no window has seen yet, and no message
    /// went since: the next server shows it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// Messages waiting for a turn to end: they wait again after a
    /// restart, with the same ids. Shared with the session's queue, so
    /// keeping them copies no text or image, and an unchanged item is
    /// the same one (compared without reading it).
    #[serde(default, skip_serializing_if = "Vec::is_empty", with = "queued")]
    pub queued: Vec<Arc<QueuedItem>>,
    /// The number the next queued message's id gets: ids are not given
    /// again after a restart, even those of messages sent since.
    #[serde(default, skip_serializing_if = "is_first")]
    pub queue_next: u64,
    /// What it keeps of the shell that opened it: its next `claude` runs
    /// in it too (see `h7_core::env`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<h7_core::ThreadEnv>,
}

impl Kept {
    /// The chat the thread opens: its own, or the one a fork not started
    /// yet forks.
    pub fn chat(&self) -> &str {
        match &self.fork {
            Some(fork) => &fork.of,
            None => &self.chat_id,
        }
    }
}

/// A fork not started yet (see [`Kept::fork`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptFork {
    /// The chat it forks.
    pub of: String,
    /// The message it ends at, if not the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Its name; its chat gets it once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The step that follows a chat's new id, written before it is done
/// (crash ordering): `threads.json` names the new id first, then
/// `chats.json` follows it, then this is cleared. Each step can be done
/// twice, so the next server simply does them all again. A chat that got
/// another new id before a step was done has one step for each: the
/// first goes to the id the second comes from (see [`steps`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settle {
    /// The id the chat had, or the chat a fork forked.
    pub from: String,
    /// A fork's first id: its extras are inherited from `from` and it is
    /// named; else the chat was resumed under a new id and its extras
    /// move from `from`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fork: bool,
    /// A fork's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The message a fork ends at, if not the last: a fork whose chat
    /// Claude never wrote is held again as a fork not started yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// Done, but Claude has not written the chat it went to yet: kept, so
    /// a crash before Claude does can take it back (see
    /// [`unsettle_unwritten`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub done: bool,
}

/// Each step of `settle`, oldest first, with the chat id it goes to: the
/// id the next step comes from, and the last to `chat_id`, the thread's.
pub fn steps<'a>(settle: &'a [Settle], chat_id: &'a str) -> Vec<(&'a Settle, &'a str)> {
    (settle.iter().enumerate())
        .map(|(i, step)| {
            let to = settle.get(i + 1).map_or(chat_id, |next| next.from.as_str());
            (step, to)
        })
        .collect()
}

/// Takes back the new chat ids of `thread` that Claude never wrote (`has`
/// says which chats Claude has): a crash came after `threads.json` named
/// one, but before Claude saved it. The chat goes back to the id it had
/// (its transcript is there), or a fork to one not started yet, and the
/// steps to the ids taken back are dropped: done, they would move the
/// chat's name and meta to a chat that is not there. The steps taken
/// back, latest first, each with the id it went to: one done already is
/// undone by the caller.
pub fn unsettle_unwritten(thread: &mut Kept, has: impl Fn(&str) -> bool) -> Vec<(Settle, String)> {
    let mut back = Vec::new();
    while !thread.chat_id.is_empty() && !has(&thread.chat_id) {
        let Some(step) = thread.settle.pop() else {
            break;
        };
        back.push((step.clone(), thread.chat_id.clone()));
        if step.fork {
            thread.chat_id.clear();
            thread.fork = Some(KeptFork {
                of: step.from,
                at: step.at,
                name: step.name,
            });
            break;
        }
        thread.aliases.retain(|a| *a != step.from);
        thread.chat_id = step.from;
    }
    back
}

/// What `chats.json` must still do for a chat whose thread was closed
/// before it was done (see [`Settle`]): the next server does it, and then
/// forgets it. Kept apart from the threads, so a server from before this
/// was kept never holds such a thread again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Closed {
    /// The chat's id as its thread last had it: the last step goes to it.
    pub chat_id: String,
    pub settle: Vec<Settle>,
}

/// What became of one message sent with a `send_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub id: String,
    pub state: SendState,
}

/// The most receipts a thread keeps.
pub const RECEIPTS: usize = 32;

/// A thread's receipts as they are written: the message whose turn runs
/// (`turn`) reached the agent once it is `written` to its input, even if
/// the queue sent it and the hub has not heard yet; while that turn runs
/// (`running`), it is written as `interrupted`, which it is if the server
/// stops now. Not written yet, it is written as `sending`: the next
/// server does not know it reached the agent (see [`after_restart`]).
pub fn to_keep(
    sends: &[Receipt],
    turn: Option<&str>,
    running: bool,
    written: bool,
) -> Vec<Receipt> {
    let mut sends = sends.to_vec();
    let had = (sends.iter_mut()).find(|r| Some(r.id.as_str()) == turn);
    if let Some(had) = had
        && matches!(
            had.state,
            SendState::Sending | SendState::Queued | SendState::Accepted
        )
    {
        had.state = match (running, written) {
            (true, true) => SendState::Interrupted,
            (true, false) => SendState::Sending,
            (false, _) => SendState::Accepted,
        };
    }
    sends
}

/// The message whose turn runs (`turn`) is `written` to the agent's input:
/// its receipt, `sending` until then, is `accepted`.
pub fn written(sends: &mut [Receipt], turn: Option<&str>, written: bool) {
    if let Some(had) = (sends.iter_mut()).find(|r| Some(r.id.as_str()) == turn)
        && written
        && had.state == SendState::Sending
    {
        had.state = SendState::Accepted;
    }
}

/// Whether a message sent with `send_id` waits in `queued`.
fn waits(queued: &[Arc<QueuedItem>], send_id: &str) -> bool {
    (queued.iter()).any(|item| item.send_id.as_deref() == Some(send_id))
}

/// A thread's receipts as the next server holds them, with its queue
/// (`queued`, as kept): a message that waits in it is still `queued` (its
/// item keeps its `send_id`, so it is never sent twice); what was being
/// sent, or was `queued` but is not in the queue kept (the queue had sent
/// it), is not known to have reached the agent (`unknown`). The turn a
/// crash cut short was written as `interrupted` (see [`to_keep`]).
pub fn after_restart(sends: &[Receipt], queued: &[Arc<QueuedItem>]) -> Vec<Receipt> {
    let mut sends = sends.to_vec();
    for receipt in &mut sends {
        let stays = receipt.state == SendState::Queued && waits(queued, &receipt.id);
        if matches!(receipt.state, SendState::Sending | SendState::Queued) && !stays {
            receipt.state = SendState::Unknown;
        }
    }
    sends
}

/// The receipts of a thread held again with no chat of its own (a new
/// thread whose chat Claude never saved, or a fork not started yet):
/// whatever was on its way or ran may have reached the agent, but nothing
/// of it was kept, so each is `unknown`. Its id is not sent again: the
/// client sends the message again with a new one. A message that waits in
/// its queue (`queued`, kept with it) is still `queued`, and one taken
/// back still `withdrawn`.
pub fn chatless(sends: &[Receipt], queued: &[Arc<QueuedItem>]) -> Vec<Receipt> {
    let mut sends = sends.to_vec();
    for receipt in &mut sends {
        let stays = match receipt.state {
            SendState::Accepted | SendState::Withdrawn => true,
            SendState::Queued => waits(queued, &receipt.id),
            _ => false,
        };
        if !stays {
            receipt.state = SendState::Unknown;
        }
    }
    sends
}

/// Takes in what became of messages after they were queued or written: one
/// the queue sent is `sending` until it is written (see [`written`]); one
/// whose turn ended, or written into a running turn, was `accepted`; one
/// that was never written was not sent, so its id may be sent again; one
/// whose turn the agent cut short (it stopped) is `unknown`; one taken
/// back from the queue is `withdrawn` (its id is not sent again).
pub fn told(sends: &mut Vec<Receipt>, fates: Vec<Fate>) {
    for fate in fates {
        let (id, state) = match fate {
            Fate::Started(id) => (id, Some(SendState::Sending)),
            Fate::Answered(id) | Fate::Steered(id) => (id, Some(SendState::Accepted)),
            Fate::Dropped(id) => (id, None),
            Fate::Cut(id) => (id, Some(SendState::Unknown)),
            Fate::Withdrawn(id) => (id, Some(SendState::Withdrawn)),
        };
        match state {
            Some(state) => (sends.iter_mut().filter(|r| r.id == id)).for_each(|r| r.state = state),
            None => sends.retain(|r| r.id != id),
        }
    }
}

/// Drops the oldest receipts past [`RECEIPTS`], but never one still on its
/// way (`sending`, `queued`) or the one whose turn runs (`turn`): its id
/// would be sent again.
pub fn evict(sends: &mut Vec<Receipt>, turn: Option<&str>) {
    let mut over = sends.len().saturating_sub(RECEIPTS);
    sends.retain(|r| {
        let going = matches!(r.state, SendState::Sending | SendState::Queued)
            || Some(r.id.as_str()) == turn;
        if over > 0 && !going {
            over -= 1;
            return false;
        }
        true
    });
}

/// A queued message, as the file has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Queued {
    id: String,
    rev: u64,
    text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<Attachment>,
    /// The `send_id` it was sent with: its receipt waits with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    send_id: Option<String>,
}

/// [`Kept::queued`] in the file: each item as [`Queued`].
mod queued {
    use std::sync::Arc;

    use h7_core::{Image, QueuedItem};
    use h7_protocol::Attachment;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Queued;

    /// [`Queued`] as written: borrowed, so a write copies no text or
    /// image (a full queue holds up to some 1 GiB).
    #[derive(Serialize)]
    struct Written<'a> {
        id: &'a str,
        rev: u64,
        text: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<WrittenImage<'a>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        send_id: Option<&'a str>,
    }

    /// An [`Attachment::Image`], borrowed.
    #[derive(Serialize)]
    #[serde(tag = "kind", rename = "image")]
    struct WrittenImage<'a> {
        media_type: &'a str,
        data: &'a str,
    }

    pub fn serialize<S: Serializer>(items: &[Arc<QueuedItem>], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(items.iter().map(|item| {
            Written {
                id: &item.id,
                rev: item.rev,
                text: &item.text,
                images: (item.images.iter())
                    .map(|image| WrittenImage {
                        media_type: &image.media_type,
                        data: &image.data,
                    })
                    .collect(),
                send_id: item.send_id.as_deref(),
            }
        }))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Vec<Arc<QueuedItem>>, D::Error> {
        let file = Vec::<Queued>::deserialize(from)?;
        Ok((file.into_iter())
            .map(|item| {
                Arc::new(QueuedItem {
                    id: item.id,
                    rev: item.rev,
                    text: item.text,
                    images: (item.images.into_iter())
                        .map(|attachment| {
                            let Attachment::Image { media_type, data } = attachment;
                            Image { media_type, data }
                        })
                        .collect(),
                    send_id: item.send_id,
                })
            })
            .collect())
    }
}

fn is_first(next: &u64) -> bool {
    *next <= 1
}

fn is_zero(cost: &f64) -> bool {
    *cost <= 0.0
}

#[derive(Debug, Default, Serialize)]
struct File<'a> {
    epoch: u64,
    threads: &'a [Kept],
    #[serde(skip_serializing_if = "<[Closed]>::is_empty")]
    closed: &'a [Closed],
}

/// The file as read: each thread on its own, so one that does not parse
/// (a newer server's, a bad edit) is skipped, not every thread with it.
#[derive(Debug, Default, Deserialize)]
struct Stored {
    #[serde(default)]
    epoch: u64,
    #[serde(default)]
    threads: Vec<serde_json::Value>,
    #[serde(default)]
    closed: Vec<serde_json::Value>,
}

/// What the file holds.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Held {
    /// The last server's epoch (0 for none).
    pub epoch: u64,
    pub threads: Vec<Kept>,
    /// What `chats.json` must still do for chats of threads closed.
    pub closed: Vec<Closed>,
}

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
    let path = home.join(FILE);
    let bad = home.join(format!("{FILE}.bad"));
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
                ..Held::default()
            });
        }
        Err(e) => return Err(e),
    };
    let stored = match serde_json::from_str::<Stored>(&text) {
        Ok(stored) => stored,
        Err(e) => {
            keep_aside(&bad, &text)?;
            log::write(format!(
                "{FILE} does not parse ({e}): no thread is held again; a copy is in {}",
                bad.display()
            ));
            return Ok(Held {
                epoch: unsure_epoch(&text),
                ..Held::default()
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
    let closed = (stored.closed.into_iter())
        .filter_map(|closed| match serde_json::from_value::<Closed>(closed) {
            Ok(closed) => Some(closed),
            Err(e) => {
                log::write(format!("{FILE}: a closed chat's step is skipped: {e}"));
                None
            }
        })
        .collect();
    Ok(Held {
        epoch: stored.epoch.max(ids),
        threads,
        closed,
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
fn keep_aside(bad: &Path, text: &str) -> io::Result<()> {
    h7_core::atomic::write(bad, text.as_bytes())
}

/// threads.json in `home`.
pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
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
    write_all(home, epoch, &held.threads, &held.closed)?;
    Ok(Held { epoch, ..held })
}

/// Writes `threads` as the ones to hold again: whole, to a temporary file
/// of this server's own, flushed to disk, then renamed over the last list,
/// so a crash or a power loss midway leaves one list or the other.
#[cfg(test)]
pub fn write(home: &Path, epoch: u64, threads: &[Kept]) -> io::Result<()> {
    write_all(home, epoch, threads, &[])
}

/// [`write`], with what `chats.json` must still do for chats of threads
/// closed (see [`Closed`]).
pub fn write_all(home: &Path, epoch: u64, threads: &[Kept], closed: &[Closed]) -> io::Result<()> {
    let file = File {
        epoch,
        threads,
        closed,
    };
    let text = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
    // A fault at `kept.write` is a write that failed (a full disk) and
    // `kept.rename` one cut before its rename.
    h7_core::atomic::write_checked(&home.join(FILE), text.as_bytes(), || {
        h7_core::testkit::fault("kept.write")?;
        h7_core::testkit::fault("kept.rename")
    })?;
    // The rename itself, on disk.
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(home) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Replaces a file with a new private one, synced before renaming it
/// (see [`h7_core::atomic`]): a full disk keeps the old file. The caller
/// syncs the directory after the rename on Unix.
pub(crate) fn write_synced(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    h7_core::atomic::write_checked(&dir.join(name), bytes, || {
        h7_core::testkit::fault("store.write")?;
        h7_core::testkit::fault("kept.rename")
    })
}

/// Removes the temporary files of servers that died writing (killed
/// between writing one and renaming it): only those of the files a
/// server writes, and that no other program does. Only at start, with
/// the home's lock held: no other server is writing.
fn remove_temps(home: &Path) {
    // Not config.toml (`h7 config set` holds no home lock), nor any file
    // H7 does not write: another program's temporary file is its own.
    let bad = format!("{FILE}.bad");
    h7_core::atomic::remove_temps(home, |name| {
        [FILE, bad.as_str(), crate::crash::RUN_STATE, "chats.json"].contains(&name)
    });
    // The server's crash records; the TUI writes its own. Not through a
    // link: nothing outside the home is touched.
    let crashes = home.join(crate::crash::DIR);
    if fs::symlink_metadata(&crashes).is_ok_and(|m| m.is_dir()) {
        h7_core::atomic::remove_temps(&crashes, |name| {
            name.starts_with("server-") && name.ends_with(".json")
        });
    }
    remove_store_temps(&home.join("plugin-data"), 3);
}

/// [`h7_core::atomic::remove_temps`] for the plugin stores
/// (`store.json`) in folder `dir` and its folders, `depth` deep at most.
/// Links are not followed: nothing outside the home is touched.
fn remove_store_temps(dir: &Path, depth: usize) {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return;
    }
    h7_core::atomic::remove_temps(dir, |name| name == "store.json");
    let Some(depth) = depth.checked_sub(1) else {
        return;
    };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        remove_store_temps(&entry.path(), depth);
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
    fn a_start_removes_the_temporary_files_of_its_own_writers_only() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let crashes = home.join(crate::crash::DIR);
        let store = home.join("plugin-data").join("@builtin").join("p");
        fs::create_dir_all(&crashes).unwrap();
        fs::create_dir_all(&store).unwrap();
        let temps = [
            home.join("threads.json.12-0.tmp"),
            home.join("run.state.12-1.tmp"),
            crashes.join("server-1.json.12-2.tmp"),
            store.join("store.json.12-3.tmp"),
            home.join("chats.json.12-7.tmp"),
            home.join("threads.json.bad.12-8.tmp"),
        ];
        for temp in &temps {
            fs::write(temp, "").unwrap();
        }
        // Files H7 does not write, or that another program may be
        // writing now: left alone.
        let others = [
            home.join("threads.json.backup.tmp"),
            home.join("other.json.12-0.tmp"),
            home.join("config.toml.12-4.tmp"),
            crashes.join("tui-1.json.12-5.tmp"),
            store.join("other.json.12-6.tmp"),
        ];
        for other in &others {
            fs::write(other, "").unwrap();
        }
        start(home).unwrap();
        for temp in &temps {
            assert!(!temp.exists(), "{}", temp.display());
        }
        for other in &others {
            assert!(other.exists(), "{}", other.display());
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
            fork: None,
            sends: Vec::new(),
            settle: Vec::new(),
            warning: None,
            queued: vec![Arc::new(QueuedItem {
                id: "q1".into(),
                rev: 1,
                text: "next".into(),
                images: Vec::new(),
                send_id: None,
            })],
            queue_next: 4,
            env: None,
        };
        let receipts = Kept {
            sends: vec![Receipt {
                id: "w1-1".into(),
                state: SendState::Accepted,
            }],
            settle: vec![Settle {
                from: "older".into(),
                fork: false,
                name: None,
                at: None,
                done: false,
            }],
            ..thread.clone()
        };
        // A fork not started yet has no chat: an old server skips it
        // rather than take the chat it forks for its own.
        let fork = Kept {
            chat_id: String::new(),
            fork: Some(KeptFork {
                of: "chat".into(),
                at: None,
                name: Some("later".into()),
            }),
            ..thread.clone()
        };
        write(temp.path(), 7, &[thread.clone(), receipts, fork]).unwrap();
        let text = fs::read_to_string(temp.path().join(FILE)).unwrap();
        let stored: v020::Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(stored.epoch, 7);
        assert_eq!(stored.threads.len(), 3);
        let read: Vec<v020::Kept> = (stored.threads.into_iter())
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect();
        assert_eq!(read.len(), 2);
        for old in read {
            assert_eq!(old.chat_id, "chat");
            assert_eq!(old.rules.len(), 4);
            assert!(old.background.is_some_and(|b| b.ended && b.tools == 2));
        }
    }

    fn receipt(id: &str, state: SendState) -> Receipt {
        Receipt {
            id: id.into(),
            state,
        }
    }

    // A crash left the window guessing whether its message got through,
    // and a retry could send it twice.
    #[test]
    fn receipts_after_a_restart_say_what_is_known() {
        use SendState::*;
        let sends = vec![
            receipt("a", Accepted),
            receipt("b", Accepted),
            receipt("c", Queued),
            receipt("d", Sending),
        ];
        let cut = after_restart(&to_keep(&sends, Some("b"), true, true), &[]);
        assert_eq!(
            cut,
            vec![
                receipt("a", Accepted),
                receipt("b", Interrupted),
                receipt("c", Unknown),
                receipt("d", Unknown),
            ]
        );
        let ended = after_restart(&to_keep(&sends[..2], Some("b"), false, true), &[]);
        assert_eq!(ended, sends[..2].to_vec());
        // Read back after one more restart, nothing changes.
        assert_eq!(after_restart(&to_keep(&cut, None, false, true), &[]), cut);
    }

    fn waiting(id: &str, send_id: Option<&str>) -> Arc<QueuedItem> {
        Arc::new(QueuedItem {
            id: id.into(),
            rev: 1,
            text: id.into(),
            images: Vec::new(),
            send_id: send_id.map(str::to_string),
        })
    }

    // Owner rule: a queued message's receipt id survives a restart. The
    // queue is kept with its ids, so one still in it is still `queued`;
    // one the queue had sent (not in it) may have reached the agent.
    #[test]
    fn a_receipt_still_in_the_kept_queue_stays_queued_after_a_restart() {
        use SendState::*;
        let sends = vec![
            receipt("a", Accepted),
            receipt("q", Queued),
            receipt("r", Queued),
            receipt("w", Withdrawn),
        ];
        let queue = [waiting("q1", Some("q")), waiting("q2", None)];
        let held = after_restart(&to_keep(&sends, None, false, true), &queue);
        assert_eq!(
            held,
            vec![
                receipt("a", Accepted),
                receipt("q", Queued),
                receipt("r", Unknown),
                receipt("w", Withdrawn),
            ]
        );
        // Read back after one more restart, nothing changes.
        assert_eq!(after_restart(&held, &queue), held);
        // A thread held again with no chat keeps them too.
        let chatless = chatless(&sends, &queue);
        assert_eq!(chatless, held);
        // A withdrawn one is told as such, and stays.
        let mut sends = vec![receipt("q", Queued)];
        told(&mut sends, vec![Fate::Withdrawn("q".into())]);
        assert_eq!(sends, vec![receipt("q", Withdrawn)]);
        // Steered into a running turn: the agent had it.
        let mut sends = vec![receipt("s", Sending)];
        told(&mut sends, vec![Fate::Steered("s".into())]);
        assert_eq!(sends, vec![receipt("s", Accepted)]);
    }

    // The kept queue item carries its send_id, so the id survives the
    // file; one with none (sent without an id) writes no field.
    #[test]
    fn a_queued_items_send_id_is_kept_in_the_file() {
        #[derive(Serialize, Deserialize)]
        struct File {
            #[serde(with = "queued")]
            queued: Vec<Arc<QueuedItem>>,
        }
        let file = File {
            queued: vec![waiting("q1", Some("s1")), waiting("q2", None)],
        };
        let text = serde_json::to_string(&file).unwrap();
        assert_eq!(text.matches("send_id").count(), 1, "{text}");
        let read: File = serde_json::from_str(&text).unwrap();
        let ids: Vec<_> = (read.queued.iter()).map(|i| i.send_id.clone()).collect();
        assert_eq!(ids, [Some("s1".to_string()), None]);
    }

    // w1 ran and ended, w2 was queued and then sent, and the server died:
    // w1 was marked interrupted and w2 unknown.
    #[test]
    fn a_crash_after_the_queue_sent_a_message_cuts_short_that_message() {
        use SendState::*;
        let sends = vec![receipt("w1", Accepted), receipt("w2", Queued)];
        let cut = after_restart(&to_keep(&sends, Some("w2"), true, true), &[]);
        assert_eq!(
            cut,
            vec![receipt("w1", Accepted), receipt("w2", Interrupted)]
        );
        // Its turn ended before the crash: the agent had it.
        let ended = after_restart(&to_keep(&sends, Some("w2"), false, true), &[]);
        assert_eq!(
            ended,
            vec![receipt("w1", Accepted), receipt("w2", Accepted)]
        );
        // A message without an id ran last: nothing is cut short.
        assert_eq!(to_keep(&sends, None, true, true), sends);
        // Still waiting for the writer when the server died: the agent
        // never had it, so it is not interrupted.
        let unwritten = after_restart(&to_keep(&sends, Some("w2"), true, false), &[]);
        assert_eq!(
            unwritten,
            vec![receipt("w1", Accepted), receipt("w2", Unknown)]
        );
        // Written since: accepted.
        let mut going = vec![receipt("w2", Sending)];
        written(&mut going, Some("w2"), false);
        assert_eq!(going, vec![receipt("w2", Sending)]);
        written(&mut going, Some("w2"), true);
        assert_eq!(going, vec![receipt("w2", Accepted)]);
    }

    #[test]
    fn what_became_of_a_message_later_is_taken_in() {
        use SendState::*;
        let mut sends = vec![
            receipt("a", Queued),
            receipt("b", Accepted),
            receipt("c", Queued),
        ];
        let fates = vec![
            Fate::Started("a".into()),
            Fate::Cut("a".into()),
            Fate::Dropped("c".into()),
        ];
        told(&mut sends, fates);
        // c was not sent: the same id may be sent again.
        assert_eq!(sends, vec![receipt("a", Unknown), receipt("b", Accepted)]);
        // The queue gave it to the agent: on its way, until its turn ends.
        let mut sends = vec![receipt("q", Queued)];
        told(&mut sends, vec![Fate::Started("q".into())]);
        assert_eq!(sends, vec![receipt("q", Sending)]);
        told(&mut sends, vec![Fate::Answered("q".into())]);
        assert_eq!(sends, vec![receipt("q", Accepted)]);
    }

    // A thread held again with no chat dropped its receipts, so a retry
    // of a message the agent may have had went again.
    #[test]
    fn a_chatless_thread_keeps_its_receipts_as_unknown() {
        use SendState::*;
        let sends = vec![
            receipt("a", Accepted),
            receipt("b", Interrupted),
            receipt("c", Sending),
            receipt("d", Queued),
        ];
        let held = chatless(&sends, &[]);
        assert_eq!(
            held,
            vec![
                receipt("a", Accepted),
                receipt("b", Unknown),
                receipt("c", Unknown),
                receipt("d", Unknown),
            ]
        );
    }

    fn step(from: &str, fork: bool) -> Settle {
        Settle {
            from: from.into(),
            fork,
            name: fork.then(|| "fork: x".into()),
            at: fork.then(|| "m1".into()),
            done: false,
        }
    }

    // A second new id replaced a step not done yet: A -> B became B -> C,
    // and A's name, pin and meta stayed under A.
    #[test]
    fn each_step_goes_to_the_id_the_next_comes_from() {
        let settle = vec![step("a", false), step("b", false)];
        let steps = steps(&settle, "c");
        assert_eq!(steps, vec![(&settle[0], "b"), (&settle[1], "c")]);
    }

    // A restart finished A -> B before it checked Claude had B: A's name
    // went to a chat that is not there, and the thread was left blank.
    #[test]
    fn a_new_id_claude_never_wrote_is_taken_back() {
        let thread = |chat: &str, aliases: &[&str], settle: Vec<Settle>| Kept {
            id: Some("s1-1".into()),
            chat_id: chat.into(),
            cwd: PathBuf::from("/w"),
            model: None,
            mode: None,
            effort: None,
            background: None,
            title: None,
            plugin_bypass: false,
            interrupted: false,
            rules: Vec::new(),
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
            cost_usd: 0.0,
            since_ms: None,
            fork: None,
            sends: Vec::new(),
            settle,
            warning: None,
            queued: Vec::new(),
            queue_next: 0,
            env: None,
        };
        let has = |chat: &str| chat == "a" || chat == "b";
        // C was never written: back to B, whose step is still to do.
        let mut moved = thread("c", &["a", "b"], vec![step("a", false), step("b", false)]);
        assert_eq!(unsettle_unwritten(&mut moved, has).len(), 1);
        assert_eq!(moved, thread("b", &["a"], vec![step("a", false)]));
        // Nothing to take back.
        assert!(unsettle_unwritten(&mut moved, has).is_empty());
        // A fork whose first id was never written: a fork not started yet,
        // with its parent, fork point and name.
        let mut fork = thread("f", &[], vec![step("a", true)]);
        assert_eq!(unsettle_unwritten(&mut fork, has).len(), 1);
        let back = KeptFork {
            of: "a".into(),
            at: Some("m1".into()),
            name: Some("fork: x".into()),
        };
        assert_eq!(fork.chat(), "a");
        assert_eq!(fork.fork, Some(back));
        assert!(fork.chat_id.is_empty() && fork.settle.is_empty());
        // A chat gone with no step: left as it is (it is not held again).
        let mut gone = thread("z", &[], Vec::new());
        assert!(unsettle_unwritten(&mut gone, has).is_empty());
        assert_eq!(gone.chat_id, "z");
    }

    // A held id could be pushed out by 32 newer ones, or by one that then
    // failed, and a retry of it was sent twice.
    #[test]
    fn a_receipt_on_its_way_is_never_dropped() {
        use SendState::*;
        let mut sends = vec![
            receipt("going", Sending),
            receipt("waits", Queued),
            receipt("runs", Accepted),
        ];
        for n in 0..RECEIPTS {
            sends.push(receipt(&format!("r{n}"), Accepted));
        }
        // The turn of "runs" has not ended: 32 messages queued behind it
        // must not push it out.
        evict(&mut sends, Some("runs"));
        assert_eq!(sends.len(), RECEIPTS);
        assert_eq!(sends[0], receipt("going", Sending));
        assert_eq!(sends[1], receipt("waits", Queued));
        assert_eq!(sends[2], receipt("runs", Accepted));
        assert_eq!(sends[3], receipt("r3", Accepted));
        // Under the cap, nothing goes.
        let mut few = vec![receipt("a", Accepted)];
        evict(&mut few, None);
        assert_eq!(few.len(), 1);
    }

    #[test]
    fn a_fork_not_started_names_the_chat_it_forks() {
        let fork = Kept {
            id: Some("s1-2".into()),
            chat_id: String::new(),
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
            fork: Some(KeptFork {
                of: "parent".into(),
                at: Some("m1".into()),
                name: Some("later".into()),
            }),
            sends: Vec::new(),
            settle: Vec::new(),
            warning: None,
            queued: Vec::new(),
            queue_next: 0,
            env: None,
        };
        assert_eq!(fork.chat(), "parent");
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 2, std::slice::from_ref(&fork)).unwrap();
        let text = fs::read_to_string(home.path().join(FILE)).unwrap();
        assert!(!text.contains("chat_id"), "{text}");
        assert_eq!(read(home.path()).unwrap().threads, vec![fork]);
    }

    // Queued messages are written borrowed, as they were written copied:
    // the file reads the same.
    #[test]
    fn queued_messages_are_written_as_before() {
        let item = QueuedItem {
            id: "q2".into(),
            rev: 3,
            text: "see \"this\"".into(),
            images: vec![h7_core::Image {
                media_type: "image/png".into(),
                data: "AAAA".into(),
            }],
            send_id: None,
        };
        let plain = QueuedItem {
            images: Vec::new(),
            ..item.clone()
        };
        let items = [Arc::new(item.clone()), Arc::new(plain.clone())];
        let mut written = serde_json::Serializer::new(Vec::new());
        queued::serialize(&items, &mut written).unwrap();
        let copied: Vec<Queued> = [item, plain]
            .into_iter()
            .map(|item| Queued {
                id: item.id,
                rev: item.rev,
                text: item.text,
                images: (item.images.into_iter())
                    .map(|image| Attachment::Image {
                        media_type: image.media_type,
                        data: image.data,
                    })
                    .collect(),
                send_id: item.send_id,
            })
            .collect();
        assert_eq!(
            String::from_utf8(written.into_inner()).unwrap(),
            serde_json::to_string(&copied).unwrap()
        );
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
                fork: None,
                sends: vec![
                    receipt("w1-1", SendState::Accepted),
                    receipt("w1-2", SendState::Unknown),
                ],
                settle: vec![
                    Settle {
                        from: "c0".into(),
                        fork: true,
                        name: Some("fork: x".into()),
                        at: Some("m3".into()),
                        done: false,
                    },
                    Settle {
                        from: "c1-before".into(),
                        fork: false,
                        name: None,
                        at: None,
                        done: true,
                    },
                ],
                warning: Some("check the transcript".into()),
                queued: vec![
                    Arc::new(QueuedItem {
                        id: "q2".into(),
                        rev: 3,
                        text: "then this".into(),
                        images: vec![h7_core::Image {
                            media_type: "image/png".into(),
                            data: "AAAA".into(),
                        }],
                        send_id: None,
                    }),
                    Arc::new(QueuedItem {
                        id: "q5".into(),
                        rev: 1,
                        text: "and this".into(),
                        images: Vec::new(),
                        send_id: None,
                    }),
                ],
                queue_next: 6,
                env: Some(h7_core::ThreadEnv::capture([
                    ("PATH".to_string(), "/work/.venv/bin".to_string()),
                    ("VIRTUAL_ENV".to_string(), "/work/.venv".to_string()),
                ])),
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
                fork: None,
                sends: Vec::new(),
                settle: Vec::new(),
                warning: None,
                queued: Vec::new(),
                queue_next: 0,
                env: None,
            },
        ];
        write(home.path(), 3, &threads).unwrap();
        let back = read(home.path()).unwrap();
        assert!(back.threads[0].rules[2].allows("WebFetch", &fetch));
        assert!(back.threads[0].rules[3].allows("Edit", &edit));
        assert_eq!(
            back,
            Held {
                epoch: 3,
                threads,
                closed: Vec::new()
            }
        );
        write(home.path(), 4, &[]).unwrap();
        assert_eq!(
            read(home.path()).unwrap(),
            Held {
                epoch: 4,
                threads: Vec::new(),
                closed: Vec::new()
            }
        );
    }

    // R5 round 5: what chats.json had to do for a closed thread was only
    // in memory: a restart lost it.
    #[test]
    fn a_closed_chats_steps_are_kept_and_survive_a_start() {
        let home = tempfile::tempdir().unwrap();
        let closed = vec![Closed {
            chat_id: "new".into(),
            settle: vec![Settle {
                from: "old".into(),
                fork: false,
                name: None,
                at: None,
                done: false,
            }],
        }];
        write_all(home.path(), 3, &[], &closed).unwrap();
        let text = fs::read_to_string(home.path().join(FILE)).unwrap();
        assert!(text.contains("\"closed\""), "{text}");
        let started = start(home.path()).unwrap();
        assert_eq!(started.epoch, 4);
        assert_eq!(started.closed, closed);
        assert_eq!(read(home.path()).unwrap().closed, closed);
        // None left: the key is not written.
        write(home.path(), 4, &[]).unwrap();
        let text = fs::read_to_string(home.path().join(FILE)).unwrap();
        assert!(!text.contains("closed"), "{text}");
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
            fork: None,
            sends: Vec::new(),
            settle: Vec::new(),
            warning: None,
            queued: Vec::new(),
            queue_next: 0,
            env: None,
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
            fork: None,
            sends: Vec::new(),
            settle: Vec::new(),
            warning: None,
            queued: Vec::new(),
            queue_next: 0,
            env: None,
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
