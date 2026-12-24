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
//! in Claude's files. Threads of other backends (Codex) go to
//! `backend-threads.json`, with their backend and a snapshot of their
//! displayed transcript, so H7 restores them without reading CLI files.
//! So does a thread that changed agent, also while it is on Claude: no
//! single agent's files have all of what was said in it.
//!
//! The metadata includes each thread's id, its chat's id and folder,
//! its title (so it is listed without reading the chat), model, mode
//! (`bypassPermissions` only for a thread a plugin started in it), effort,
//! "don't ask again" rules, its queued messages, and whether a plugin
//! started it in the background (and if that ended). The chat itself is in Claude's files; a dormant thread
//! reads it when a window opens it or a message comes, and its `claude`
//! starts with `--resume`. Only a thread closed with `session.close` is
//! forgotten (or one dropped before it ever had a chat). A closed thread
//! of a backend whose chats only H7 keeps (Codex), or one that changed
//! agent, is moved to `closed-threads.json` instead, with its transcript
//! snapshot, so it is still listed and can be reopened by its chat id. A
//! fork not started yet is kept too, with the chat it forks: it has no chat
//! yet.
//!
//! Each thread also keeps the receipts of its last messages sent with a
//! `send_id`, so the same id is never sent twice, even by the next server;
//! and a change across files not finished yet (a chat's new id, a fork's
//! first id), which the next server finishes ([`Settle`]).

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_core::swap::{AgentChat, EarlierAgent, PendingSwap, SwapMemory, SwapPoint, SwapStart};
use h7_core::{Fate, QueuedItem, Rule};
use h7_protocol::{Attachment, Background, SendState};
use serde::{Deserialize, Serialize};

use crate::log;

/// The file, in the H7 home.
pub const FILE: &str = "threads.json";

/// Closed threads whose transcript only H7 has (on Codex, or on any agent
/// after a change of agent): listed in `chats.list` and reopened by chat id.
/// A file of its own, so older servers, which read only [`FILE`] and
/// `backend-threads.json`, ignore it.
pub const CLOSED: &str = "closed-threads.json";

/// The held threads of every backend but Claude, and those that changed
/// agent, whatever they are on: older servers, which know only Claude and
/// read its files alone, do not read it.
const BACKENDS: &str = "backend-threads.json";

/// The transcript snapshots that were there when a list was damaged or
/// missing, one name a line. The list may have named any of them, and what
/// is left of it may not say which: they are not removed while this file is
/// there.
const RETAINED: &str = "transcripts.bad";

/// The [`Kept::notice`] of a thread that changed agent and whose transcript
/// is not there any more.
pub const LOST: &str = "The record of this thread's earlier conversation is missing: it is not shown, and cannot be handed over to another agent.";

/// The [`Kept::notice`] of a thread that changed agent and whose Claude chat
/// an older version of H7 held as a thread too.
const CONTINUED: &str = "An older version of H7 also opened this thread's Claude chat. Messages sent there are not shown here, but Claude knows them.";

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
    /// Display transcript for drivers whose history H7 cannot read, and
    /// for a thread that changed agent.
    #[serde(skip)]
    pub transcript: Vec<Arc<h7_protocol::Event>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_file: Option<String>,
    /// Original inline transcripts, migrated on the next successful save.
    #[serde(default, rename = "transcript", skip_serializing)]
    pub legacy_transcript: Vec<h7_protocol::Event>,
    /// A damaged transcript keeps its metadata and file untouched.
    #[serde(skip)]
    pub recovery_error: Option<String>,
    /// What the user is told in the thread when it is held again: something
    /// of it could not be kept. Set while reading, never written.
    #[serde(skip)]
    pub notice: Option<String>,
    /// Preserve newer metadata when this version cannot restore a backend.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
    /// The driver's id for the chat; none for a fork not started yet, or for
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
    /// For a thread that changed agent also every other chat it had, on any
    /// agent: those in `swap.earlier`, and new ones that were given up.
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
    /// The thread changed agent at least once: what it remembers of that.
    /// Its transcript is H7's own then, also on Claude Code. While a swap
    /// is pending, `backend`, `chat_id`, `model` and `effort` are those of
    /// the agent it last settled on, so a version that does not know this
    /// field opens a chat that works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap: Option<KeptSwap>,
}

impl Default for Kept {
    /// A Claude thread with nothing set: as a file with only a folder reads.
    fn default() -> Kept {
        Kept {
            id: None,
            backend: claude_backend(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            notice: None,
            extra: Default::default(),
            chat_id: String::new(),
            cwd: PathBuf::new(),
            model: None,
            mode: None,
            effort: None,
            background: None,
            rules: Vec::new(),
            title: None,
            plugin_bypass: false,
            interrupted: false,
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
            swap: None,
        }
    }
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

/// What is kept of a thread that changed agent (see [`SwapMemory`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptSwap {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<EarlierAgent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<KeptPending>,
    /// Every change of agent that settled ([`SwapMemory::points`]). Empty
    /// if the record has none, or has them in a way this version does not
    /// know: the thread works without them.
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub points: Vec<SwapPoint>,
}

/// A swap that had not settled: the agent the thread was on, with what the
/// user set on it since. Its handoff is not kept: it is built again from
/// the transcript.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeptPending {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The point it adds if it settles ([`PendingSwap::start`]).
    #[serde(
        default,
        deserialize_with = "or_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub start: Option<SwapStart>,
}

impl Kept {
    /// The agent the thread runs on: a pending swap's target, else the one
    /// the record names. Its backend, model and effort.
    pub fn runs_on(&self) -> (&str, Option<&str>, Option<&str>) {
        match self.swap.as_ref().and_then(|swap| swap.pending.as_ref()) {
            Some(to) => (&to.backend, to.model.as_deref(), to.effort.as_deref()),
            None => (&self.backend, self.model.as_deref(), self.effort.as_deref()),
        }
    }

    /// The session's memory of its agents, as it was; none for a thread
    /// that never changed agent.
    pub fn memory(&self) -> Option<SwapMemory> {
        let swap = self.swap.as_ref()?;
        Some(SwapMemory {
            earlier: swap.earlier.clone(),
            points: swap.points.clone(),
            pending: swap.pending.as_ref().map(|to| PendingSwap {
                from: Some(AgentChat {
                    backend: self.backend.clone(),
                    chat_id: self.chat_id.clone(),
                    model: self.model.clone(),
                    // `default` is none, kept so where the config sets one.
                    effort: self.effort.clone().filter(|e| e != "default"),
                }),
                started: None,
                start: to.start.clone(),
            }),
        })
    }

    /// The chat its next process would resume, on the agent it runs on
    /// ([`Kept::runs_on`]). None while a swap is pending to an agent that
    /// had no chat here: it starts a new one.
    pub fn resumes(&self) -> Option<&str> {
        match &self.swap {
            Some(swap) if swap.pending.is_some() => {
                let (backend, ..) = self.runs_on();
                (swap.earlier.iter())
                    .find(|e| e.backend == backend)
                    .map(|e| e.chat_id.as_str())
            }
            _ => Some(&self.chat_id),
        }
    }

    /// The agent the thread runs on no longer has the chat it would
    /// resume: it starts a new one instead, with the whole conversation, as
    /// after a swap that is pending. Nothing for a thread that never
    /// changed agent (H7 has no transcript of it).
    pub fn chat_gone(&mut self) {
        let Some(swap) = &mut self.swap else {
            return;
        };
        let to = swap.pending.get_or_insert_with(|| KeptPending {
            backend: self.backend.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            // It stays with its agent.
            start: None,
        });
        swap.earlier.retain(|e| e.backend != to.backend);
    }

    /// Whether `other` is a record of the same thread, by its chat. A
    /// thread that changed agent has another chat than an earlier record of
    /// it says: that one is among its aliases then.
    pub fn same_thread(&self, other: &Kept) -> bool {
        let had = |a: &Kept, b: &Kept| a.aliases.contains(&b.chat_id);
        (self.backend == other.backend && self.chat_id == other.chat_id)
            || (self.swap.is_some() || other.swap.is_some())
                && (had(self, other) || had(other, self))
    }

    /// A Claude thread that never changed agent: its transcript is in
    /// Claude's own files, and its record where every version reads it.
    fn plain_claude(&self) -> bool {
        self.backend == h7_core::backends::DEFAULT && self.swap.is_none()
    }

    /// Adds `why` to what the user is told once the thread is held again.
    fn tell(&mut self, why: &str) {
        self.notice = Some(match self.notice.take() {
            Some(before) => format!("{before} {why}"),
            None => why.into(),
        });
    }

    /// Chat `chat` is another thread's now: this one neither resumes it nor
    /// is found by it. True if it did or was.
    fn release(&mut self, chat: &str) -> bool {
        let aliases = self.aliases.len();
        self.aliases.retain(|a| a != chat);
        let mut released = self.aliases.len() < aliases;
        if let Some(swap) = &mut self.swap {
            let earlier = swap.earlier.len();
            swap.earlier.retain(|e| e.chat_id != chat);
            released |= swap.earlier.len() < earlier;
        }
        released
    }

    /// The transcript could not be read, and the thread goes on without
    /// it: what the earlier agents have seen is counted from 0 again. The
    /// swaps stay on record, at 0 too: they all came before anything that
    /// is said from now on.
    pub fn transcript_lost(&mut self) {
        let Some(swap) = &mut self.swap else {
            return;
        };
        for agent in &mut swap.earlier {
            agent.seen = 0;
        }
        for point in &mut swap.points {
            point.at = 0;
        }
        if let Some(start) = swap.pending.as_mut().and_then(|to| to.start.as_mut()) {
            start.at = 0;
        }
    }
}

/// A field that is read as its default when it is not what this version
/// knows, so that it does not cost the whole record.
fn or_default<'de, D, T>(from: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(from)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

fn claude_backend() -> String {
    h7_core::backends::DEFAULT.into()
}

fn is_claude(backend: &str) -> bool {
    backend == h7_core::backends::DEFAULT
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
    /// The closed threads of other backends (see [`read_closed`]), as
    /// [`start`] read them; none from [`read`].
    pub closed_threads: Vec<Kept>,
}

/// The threads kept in `home`, and an epoch no server of the home has
/// passed: the file's, or a kept thread id's if that is higher. None and
/// 0 if the file is missing. A thread that does not parse is skipped
/// (logged) and the file copied aside as below, but its id still counts.
///
/// A file that does not parse at all is copied to `threads.json.bad`
/// (logged) and stays where it is until the next list is written over it,
/// so a start that fails midway finds it again. What epoch it had cannot
/// be told for sure (it may have been cut short before or inside it), so
/// the epoch is one no counter reaches: the time in seconds, or higher
/// if the remains say so. The same holds when only `threads.json.bad`
/// is there (an older server moved the file aside and stopped). The
/// transcripts the file may have named are kept (see [`keep_aside`]).
/// All of this goes for `backend-threads.json` too.
///
/// An error, so that the server does not start: a file that is there but
/// cannot be read (no access, a folder, a link to a drive not mounted, a
/// disk error), or one that cannot be copied aside. Holding nothing and
/// starting over at epoch 1 would give ids an earlier server gave.
///
/// A thread whose transcript cannot be read has a `recovery_error`, and
/// cannot be held. Only one that changed agent and whose transcript is not
/// there at all (an older version removed it) goes on without: its agent
/// still has its chat. Its `notice` says so.
pub fn read(home: &Path) -> io::Result<Held> {
    let mut held = read_file(home, FILE)?;
    let other = read_file(home, BACKENDS)?;
    // threads.json commits the server epoch last. A failed legacy rename
    // must not advance the epoch merely because backend metadata was saved.
    let backend_epoch = (other.threads.iter())
        .filter_map(|thread| thread.id.as_deref().and_then(id_epoch))
        .max()
        .unwrap_or(0);
    held.epoch = held.epoch.max(backend_epoch);
    if missing(&home.join(FILE))? {
        held.epoch = held.epoch.max(other.epoch);
    }
    held.threads.extend(other.threads);
    held.closed.extend(other.closed);
    // A previous migration may have written the modern file before the
    // legacy file was replaced. Prefer the modern record on retry.
    let mut seen = BTreeSet::new();
    held.threads.reverse();
    held.threads
        .retain(|t| seen.insert((t.backend.clone(), t.id.clone(), t.chat_id.clone())));
    held.threads.reverse();
    for thread in &mut held.threads {
        thread.transcript = (std::mem::take(&mut thread.legacy_transcript).into_iter())
            .map(Arc::new)
            .collect();
        if let Some(name) = &thread.transcript_file {
            match load_transcript(home, name) {
                Ok(events) => thread.transcript = events,
                Err(error)
                    if thread.swap.is_some()
                        && error.kind() == io::ErrorKind::NotFound
                        && missing(&home.join(name))? =>
                {
                    log::write(format!(
                        "chat {}: its transcript {name} is gone: held without it",
                        thread.chat_id
                    ));
                    thread.transcript_file = None;
                    thread.transcript_lost();
                    thread.tell(LOST);
                }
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
/// not one [`write_snapshot`] gives, or a file that cannot be read or parsed.
pub fn load_transcript(home: &Path, name: &str) -> io::Result<Vec<Arc<h7_protocol::Event>>> {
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
    Ok(events.into_iter().map(Arc::new).collect())
}

/// The closed threads kept in [`CLOSED`], without their transcripts (each
/// names its snapshot; see [`load_transcript`]). None if the file is
/// missing; one that does not parse is copied to `closed-threads.json.bad`
/// (logged) and holds nothing, and an entry that does not parse is skipped
/// once the file is copied so. One without a list of threads does not parse.
///
/// An error for a file that is there but cannot be read, or not be copied
/// aside: as in [`read`], taking it for an empty list would have the next
/// write replace it.
pub fn read_closed(home: &Path) -> io::Result<Vec<Kept>> {
    let path = home.join(CLOSED);
    let bad = home.join(format!("{CLOSED}.bad"));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound && missing(&path)? => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(cannot("read", CLOSED, &e)),
    };
    let closed = match parse(CLOSED, &bytes) {
        Ok(closed) => closed,
        Err(e) => {
            keep_aside(home, &bad, &bytes)?;
            log::write(format!(
                "{CLOSED} does not parse ({e}): no closed thread is listed; a copy is in {}",
                bad.display()
            ));
            return Ok(Vec::new());
        }
    };
    let entries = closed.threads.len();
    let threads: Vec<Kept> = (closed.threads.into_iter())
        .filter_map(|thread| match serde_json::from_value::<Kept>(thread) {
            Ok(mut kept) => {
                kept.rules.retain(Rule::is_valid);
                kept.transcript = Vec::new();
                kept.legacy_transcript = Vec::new();
                Some(kept)
            }
            Err(e) => {
                log::write(format!(
                    "{CLOSED}: a thread is skipped: {e}; a copy is in {}",
                    bad.display()
                ));
                None
            }
        })
        .collect();
    if threads.len() < entries {
        keep_aside(home, &bad, &bytes)?;
    }
    Ok(threads)
}

/// Error `e`, saying what could not be done to which file.
fn cannot(what: &str, name: &str, e: &io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("cannot {what} {name}: {e}"))
}

/// List `filename` as read. Only [`FILE`] may lack its threads (one from
/// before they were kept): the other lists are never written without.
fn parse(filename: &str, bytes: &[u8]) -> serde_json::Result<Stored> {
    #[derive(Deserialize)]
    struct Listed {
        #[serde(rename = "threads")]
        _threads: Vec<serde::de::IgnoredAny>,
    }
    if filename != FILE {
        serde_json::from_slice::<Listed>(bytes)?;
    }
    serde_json::from_slice(bytes)
}

/// One list of held threads, [`FILE`] or [`BACKENDS`], as [`read`] says.
fn read_file(home: &Path, filename: &str) -> io::Result<Held> {
    let path = home.join(filename);
    let bad = home.join(format!("{filename}.bad"));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound && missing(&path)? => {
            if missing(&bad)? {
                return Ok(Held::default());
            }
            let remains =
                fs::read(&bad).map_err(|e| cannot("read", &format!("{filename}.bad"), &e))?;
            log::write(format!(
                "{filename} is missing but {} is there: the epoch is started past any it can have had",
                bad.display()
            ));
            return Ok(Held {
                epoch: unsure_epoch(&String::from_utf8_lossy(&remains)),
                ..Held::default()
            });
        }
        Err(e) => return Err(cannot("read", filename, &e)),
    };
    let stored = match parse(filename, &bytes) {
        Ok(stored) => stored,
        Err(e) => {
            keep_aside(home, &bad, &bytes)?;
            log::write(format!(
                "{filename} does not parse ({e}): no thread is held again; a copy is in {}",
                bad.display()
            ));
            return Ok(Held {
                epoch: unsure_epoch(&String::from_utf8_lossy(&bytes)),
                ..Held::default()
            });
        }
    };
    let ids = (stored.threads.iter())
        .filter_map(|t| id_epoch(t.get("id")?.as_str()?))
        .max()
        .unwrap_or(0);
    let entries = stored.threads.len();
    let threads: Vec<Kept> = (stored.threads.into_iter())
        .filter_map(|thread| match serde_json::from_value::<Kept>(thread) {
            Ok(mut kept) => {
                // A rule no approval could make now (a shell allowed whole,
                // by an older build or a hand edit) is asked again instead.
                let before = kept.rules.len();
                kept.rules.retain(Rule::is_valid);
                if kept.rules.len() < before {
                    log::write(format!(
                        "{filename}: {} rule(s) of chat {} dropped: they would allow more than an approval can",
                        before - kept.rules.len(),
                        kept.chat_id
                    ));
                }
                Some(kept)
            }
            Err(e) => {
                log::write(format!(
                    "{filename}: a thread is skipped: {e}; a copy is in {}",
                    bad.display()
                ));
                None
            }
        })
        .collect();
    if threads.len() < entries {
        keep_aside(home, &bad, &bytes)?;
    }
    let closed = (stored.closed.into_iter())
        .filter_map(|closed| match serde_json::from_value::<Closed>(closed) {
            Ok(closed) => Some(closed),
            Err(e) => {
                log::write(format!("{filename}: a closed chat's step is skipped: {e}"));
                None
            }
        })
        .collect();
    Ok(Held {
        epoch: stored.epoch.max(ids),
        threads,
        closed,
        ..Held::default()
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

/// Keeps `bytes`, a list that did not parse whole, as `bad`, and first the
/// transcripts it may have named (see [`RETAINED`]). An earlier copy that
/// says something else moves on to `<bad>.1`, or the next number that is
/// free.
fn keep_aside(home: &Path, bad: &Path, bytes: &[u8]) -> io::Result<()> {
    retain_all(home)?;
    let kept = (|| {
        if fs::symlink_metadata(bad).is_ok_and(|m| m.is_file()) && fs::read(bad)? != bytes {
            let mut n = 1;
            let free = loop {
                let mut name = bad.as_os_str().to_owned();
                name.push(format!(".{n}"));
                let path = PathBuf::from(name);
                if missing(&path)? {
                    break path;
                }
                n += 1;
            };
            fs::rename(bad, &free)?;
        }
        write_aside(bad, bytes)
    })();
    kept.map_err(|e| cannot("write", &bad.display().to_string(), &e))
}

/// Keeps every transcript snapshot now in `home` from being removed: their
/// names go to [`RETAINED`], in place of the ones there (each of those that
/// still exists is found again). No error if that file could not be read
/// either: nothing is removed then (see [`remove_unnamed`]).
fn retain_all(home: &Path) -> io::Result<()> {
    let names: Vec<String> = snapshots(home)?.into_iter().collect();
    if names.is_empty() {
        return Ok(());
    }
    match write_aside(&home.join(RETAINED), names.join("\n").as_bytes()) {
        Err(e) if retained(home).is_ok() => Err(cannot("write", RETAINED, &e)),
        _ => Ok(()),
    }
}

/// Retains every snapshot if one is there that no list names while a list
/// is missing: the list may have named it. (A crash can also leave one
/// unnamed: the two look the same then.)
fn retain_unnamed(home: &Path, threads: &[Kept], closed: &[Kept]) -> io::Result<()> {
    if !missing(&home.join(BACKENDS))? && !missing(&home.join(CLOSED))? {
        return Ok(());
    }
    let mut unnamed = snapshots(home)?;
    for thread in threads.iter().chain(closed) {
        if let Some(name) = &thread.transcript_file {
            unnamed.remove(name);
        }
    }
    let retained = retained(home).unwrap_or_default();
    if unnamed.is_subset(&retained) {
        return Ok(());
    }
    log::write(format!(
        "a thread list is missing, and transcripts are there that no list names: they are kept, see {RETAINED}"
    ));
    retain_all(home)
}

/// The snapshots [`RETAINED`] names; none if it is missing. An error if it
/// cannot be read or is not as [`retain_all`] writes it.
fn retained(home: &Path) -> io::Result<BTreeSet<String>> {
    let path = home.join(RETAINED);
    let names = match fs::read_to_string(&path) {
        Ok(names) => names,
        Err(e) if e.kind() == io::ErrorKind::NotFound && missing(&path)? => {
            return Ok(BTreeSet::new());
        }
        Err(e) => return Err(cannot("read", RETAINED, &e)),
    };
    if names.is_empty() || !names.lines().all(is_snapshot) {
        return Err(io::Error::other(format!("{RETAINED} is damaged")));
    }
    Ok(names.lines().map(String::from).collect())
}

/// The transcript snapshots in `home`.
fn snapshots(home: &Path) -> io::Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(home)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if is_snapshot(&name) {
            names.insert(name);
        }
    }
    Ok(names)
}

/// Removes the snapshots that neither `named` nor [`RETAINED`] has. If the
/// latter cannot be told, none is removed, and all are retained from now
/// on; said once, as every save comes here.
fn remove_unnamed(home: &Path, named: &BTreeSet<String>) {
    static SAID: AtomicBool = AtomicBool::new(false);
    let retained = match retained(home) {
        Ok(retained) => retained,
        Err(e) => {
            if !SAID.swap(true, Ordering::Relaxed) {
                log::write(format!("{e}: every transcript now there is kept"));
            }
            let _ = retain_all(home);
            return;
        }
    };
    for name in snapshots(home).unwrap_or_default() {
        if !named.contains(&name) && !retained.contains(&name) {
            let _ = fs::remove_file(home.join(name));
        }
    }
}

/// A name [`write_snapshot`] gives.
fn is_snapshot(name: &str) -> bool {
    (name.strip_prefix("transcript-"))
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Writes `bytes` as `path`, the way the list itself is written: a new file
/// of this server's own renamed over it, so a link or another name for
/// the same file at `path` is replaced, never written through.
fn write_aside(path: &Path, bytes: &[u8]) -> io::Result<()> {
    h7_core::atomic::write(path, bytes)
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
/// The threads to hold again, and the new epoch. Of two records that name
/// one chat, what [`one_thread_a_chat`] leaves.
///
/// An error if a list (the closed threads' too) cannot be read or the new
/// epoch cannot be written: the server must not start then, as the next one
/// would read the old epoch again and give the same thread ids a second
/// time, or the unread list would be replaced by an empty one.
pub fn start(home: &Path) -> io::Result<Held> {
    remove_temps(home);
    let mut held = read(home)?;
    let mut closed_threads = read_closed(home)?;
    one_thread_a_chat(&mut held.threads, &mut closed_threads);
    let epoch = (held.epoch.checked_add(1))
        .ok_or_else(|| io::Error::other("the epoch is at its largest"))?;
    retain_unnamed(home, &held.threads, &closed_threads)?;
    let written = write_with_closed(home, epoch, &held.threads, &held.closed, &closed_threads);
    written.and_then(|closed| closed).map_err(|e| {
        let why = format!("cannot record the server epoch: {e}");
        io::Error::new(e.kind(), why)
    })?;
    Ok(Held {
        epoch,
        closed_threads,
        ..held
    })
}

/// Sees to it that a thread that changed agent and a plain Claude thread
/// never both resume one chat. Two records can name one after a crash, or
/// after an older version, which does not know the first, opened a chat of
/// it as a thread:
///
/// - Both have the same id: a crash came between writing the two lists,
///   just after the thread changed agent. The plain one is the thread as it
///   was before, and goes.
/// - The plain one has a chat the other had earlier: it is a thread of its
///   own now, with what was said in it since. The other lets go of the chat,
///   and starts a new one if it ever comes back to Claude.
/// - It has the very chat the other is on: the plain one goes, as the other
///   has more of what was said, and the user is told. Both stay if the other
///   cannot be held, or is closed (it is not listed while a thread has its
///   chat).
fn one_thread_a_chat(threads: &mut Vec<Kept>, closed: &mut [Kept]) {
    let (plain, mut rest): (Vec<_>, Vec<_>) = std::mem::take(threads)
        .into_iter()
        .partition(Kept::plain_claude);
    for thread in plain {
        let chat = &thread.chat_id;
        if (rest.iter().chain(closed.iter()))
            .any(|t| t.swap.is_some() && t.id.is_some() && t.id == thread.id)
        {
            log::write(format!(
                "chat {chat}: its thread has changed agent since this record of it, which is dropped"
            ));
            continue;
        }
        if let Some(on_it) = (rest.iter_mut())
            .find(|t| t.swap.is_some() && t.recovery_error.is_none() && t.chat_id == *chat)
        {
            log::write(format!(
                "chat {chat}: an older version held it as a second thread, which is dropped"
            ));
            on_it.tell(CONTINUED);
            continue;
        }
        for other in (rest.iter_mut().chain(closed.iter_mut()))
            .filter(|t| t.swap.is_some() && t.chat_id != *chat)
        {
            // Claude may have resumed the chat under a new id since: the one
            // it had is this thread's too.
            for had in std::iter::once(chat).chain(&thread.aliases) {
                if *had != other.chat_id && other.release(had) {
                    log::write(format!(
                        "chat {had}: a thread of its own since an older version opened it, no longer part of the thread on chat {}",
                        other.chat_id
                    ));
                }
            }
        }
        threads.push(thread);
    }
    threads.append(&mut rest);
}

/// [`write_with_closed`], with the closed threads in [`CLOSED`] as they are,
/// and nothing left to do for their chats.
#[cfg(test)]
pub fn write(home: &Path, epoch: u64, threads: &[Kept]) -> io::Result<()> {
    write_with_closed(home, epoch, threads, &[], &read_closed(home)?)?.map(|_| ())
}

/// The transcript snapshot of `events`, named by its content: written if
/// no such file is there yet. Its name.
fn write_snapshot(home: &Path, events: &[Arc<h7_protocol::Event>]) -> io::Result<String> {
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
        h7_core::atomic::write(&home.join(&name), &bytes)?;
    }
    Ok(name)
}

/// Writes `threads` as the ones to hold again: whole, to a temporary file
/// of this server's own, flushed to disk, then renamed over the last list,
/// so a crash or a power loss midway leaves one list or the other. `closed`
/// is what `chats.json` must still do for chats of threads closed (see
/// [`Closed`]).
///
/// `closed_threads` are the closed threads to keep in [`CLOSED`], written so
/// too: a closed thread that still carries its transcript has it written as a
/// snapshot first. The closed threads as written: each names its snapshot
/// and carries no transcript, so the next write does not write it again.
/// A snapshot a closed thread names is never removed, nor one a damaged
/// list may have named (see [`RETAINED`]).
///
/// The inner error is of [`CLOSED`] alone, which cannot be read or written
/// now and is as it was. The held threads are saved then, and no snapshot is
/// removed. `closed_threads` has to be written again later: until then, a
/// thread of it that was held stays in the held threads' file, so a crash
/// holds it again rather than losing it.
pub fn write_with_closed(
    home: &Path,
    epoch: u64,
    threads: &[Kept],
    closed: &[Closed],
    closed_threads: &[Kept],
) -> io::Result<io::Result<Vec<Kept>>> {
    // A fault at `kept.write` is a write that failed (a full disk) and
    // `kept.rename` one of threads.json cut before its rename. The failed
    // write is noted as threads.json's, as a real one is by
    // `atomic::write_checked`, so the windows hear the disk is full.
    let fault = h7_core::testkit::fault("kept.write");
    if fault.is_err() {
        h7_core::atomic::note(&home.join(FILE), &fault);
    }
    fault?;
    let mut claude = Vec::new();
    let mut other = Vec::new();
    for saved in threads {
        let mut thread = saved.clone();
        // Claude's go where older servers, which know only Claude, read. Not
        // one that changed agent: they would show only Claude's part of it.
        if thread.plain_claude() {
            claude.push(thread);
        } else {
            // Only a thread whose chat H7 cannot read back, or that
            // changed agent, carries a transcript of H7's own (see
            // `kept_of`).
            let own = thread.transcript_file.is_some() || !thread.transcript.is_empty();
            if own && thread.recovery_error.is_none() {
                thread.transcript_file = Some(write_snapshot(home, &thread.transcript)?);
            }
            other.push(thread);
        }
    }
    // A closed thread's snapshot is written once: it carries no transcript
    // after that, only the snapshot's name.
    let mut written_closed = Vec::with_capacity(closed_threads.len());
    for thread in closed_threads {
        let mut thread = thread.clone();
        if !thread.transcript.is_empty() {
            thread.transcript_file = Some(write_snapshot(home, &thread.transcript)?);
            thread.transcript = Vec::new();
        }
        written_closed.push(thread);
    }
    // A thread reopened since the last write leaves the closed list only
    // once the held threads' files name it: a failure in between leaves it
    // listed in both (a held chat is not listed as closed, see
    // `Hub::closed_chats`), never in neither.
    let write_closed = |threads: &[Kept]| {
        let index = serde_json::json!({"threads":threads});
        write_list(home, CLOSED, &index)
    };
    // Written first: the snapshots it names are never removed before it
    // is on disk, and a thread closed now is in it before it leaves the
    // held threads' files. A home with nothing but Claude threads that never
    // changed agent has no file; any other has one from its first save, if an
    // empty one, so that a missing one says it was lost (see
    // `retain_unnamed`).
    let first = (|| {
        let had_closed = !missing(&home.join(CLOSED))?;
        let reopened: Vec<Kept> = (read_closed(home)?.into_iter())
            .filter(|t| threads.iter().any(|held| held.same_thread(t)))
            .filter(|t| !written_closed.iter().any(|c| c.same_thread(t)))
            .collect();
        if !written_closed.is_empty() || !other.is_empty() || had_closed {
            write_closed(&[&written_closed[..], &reopened].concat())?;
        }
        Ok(reopened)
    })();
    if first.is_err() {
        let was_held = read_file(home, BACKENDS)?.threads;
        // One that changed agent and was closed since the last write is
        // still in the other file, as the Claude thread it was.
        let was_plain = if written_closed.iter().any(|t| t.swap.is_some()) {
            read_file(home, FILE)?.threads
        } else {
            Vec::new()
        };
        let was_plain = |t: &Kept| {
            t.swap.is_some() && t.id.is_some() && was_plain.iter().any(|held| held.id == t.id)
        };
        other.extend(
            (written_closed.iter())
                .filter(|t| was_held.iter().any(|held| held.same_thread(t)) || was_plain(t))
                .cloned(),
        );
    }
    let mut legacy = serde_json::json!({"epoch":epoch, "threads":claude});
    if !closed.is_empty() {
        legacy["closed"] = serde_json::json!(closed);
    }
    let modern = serde_json::json!({"epoch":epoch, "threads":other});
    write_list(home, BACKENDS, &modern)?;
    write_list(home, FILE, &legacy)?;
    let written = match first {
        Ok(reopened) => {
            // The held threads' files name the reopened ones: now they may go.
            if !reopened.is_empty() {
                write_closed(&written_closed)?;
            }
            // Metadata now references the new snapshots. Retire only
            // snapshots named by our content-hash scheme, after both
            // metadata writes succeed.
            let named = (other.iter().chain(&written_closed))
                .filter_map(|thread| thread.transcript_file.clone())
                .collect();
            remove_unnamed(home, &named);
            Ok(written_closed)
        }
        Err(e) => Err(e),
    };
    // The rename itself, on disk.
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(home) {
        let _ = dir.sync_all();
    }
    Ok(written)
}

/// Replaces list `name` with `list` (see [`h7_core::atomic`]): a full disk
/// keeps the old one. An error names it.
fn write_list(home: &Path, name: &str, list: &serde_json::Value) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(list).map_err(io::Error::other)?;
    // Only threads.json's rename is the commit the fault models: the other
    // lists must not take its count.
    let written = h7_core::atomic::write_checked(&home.join(name), &bytes, || match name {
        FILE => h7_core::testkit::fault("kept.rename"),
        _ => Ok(()),
    });
    written.map_err(|e| cannot("write", name, &e))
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
    let bad = [FILE, BACKENDS, CLOSED].map(|list| format!("{list}.bad"));
    h7_core::atomic::remove_temps(home, |name| {
        [
            FILE,
            BACKENDS,
            CLOSED,
            RETAINED,
            crate::crash::RUN_STATE,
            "chats.json",
        ]
        .contains(&name)
            || bad.iter().any(|bad| bad == name)
            || is_snapshot(name)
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

    // A closed list that could not be read was taken for an empty one, and
    // the next write replaced it.
    #[test]
    fn a_closed_list_that_cannot_be_read_is_never_replaced() {
        let (home, before) = home_with_snapshots();
        // A folder where the file goes cannot be read on any OS.
        let (path, aside) = (home.path().join(CLOSED), home.path().join("aside.json"));
        fs::rename(&path, &aside).unwrap();
        fs::create_dir(&path).unwrap();
        let error = start(home.path()).unwrap_err().to_string();
        assert!(error.contains(CLOSED), "{error}");
        // Nor by a save of a server that had read it.
        let held = [codex("held", "one")];
        let saved = write_with_closed(home.path(), 3, &held, &[], &[]).unwrap();
        assert!(saved.is_err());
        assert_eq!(snapshots(home.path()), before);
        fs::remove_dir(&path).unwrap();
        fs::rename(&aside, &path).unwrap();
        assert_eq!(start(home.path()).unwrap().epoch, 4);
        assert_eq!(snapshots(home.path()), before);
        assert!(fs::read_to_string(&path).unwrap().contains("\"closed\""));
    }

    // The same for a file that is there but not readable: unlike a folder,
    // the rename over it would work.
    #[cfg(unix)]
    #[test]
    fn a_closed_list_without_read_access_is_never_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let (home, before) = home_with_snapshots();
        let path = home.path().join(CLOSED);
        let text = fs::read(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads anyway: nothing to see then.
        if fs::read(&path).is_err() {
            assert!(start(home.path()).is_err());
            let saved = write_with_closed(home.path(), 4, &[], &[], &[]).unwrap();
            assert!(saved.is_err());
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), text);
        assert_eq!(snapshots(home.path()), before);
    }

    #[test]
    fn a_swapped_thread_resumes_the_chat_of_the_agent_it_is_on() {
        let kept = |swap: serde_json::Value| -> Kept {
            serde_json::from_value(serde_json::json!({
                "chat_id": "A", "cwd": "/work", "swap": swap
            }))
            .unwrap()
        };
        let earlier = serde_json::json!([{"backend": "codex", "chat_id": "B", "seen": 2}]);
        let settled = kept(serde_json::json!({"earlier": earlier}));
        assert_eq!(settled.resumes(), Some("A"));
        let back = kept(serde_json::json!({
            "earlier": earlier, "pending": {"backend": "codex"}
        }));
        assert_eq!(back.resumes(), Some("B"));
        // Never the chat of the agent it was swapped from.
        let mut first = kept(serde_json::json!({"pending": {"backend": "codex"}}));
        assert_eq!(first.resumes(), None);
        // A chat that is gone is not resumed; the record still names it.
        for mut gone in [settled, back] {
            gone.chat_gone();
            assert_eq!(gone.resumes(), None, "{gone:?}");
            assert_eq!(gone.chat_id, "A");
        }
        first.swap = None;
        assert_eq!(first.resumes(), Some("A"));
    }

    // A list that did not parse held nothing, so the start's own write
    // removed every transcript it had named, and the copy aside named
    // files that were gone.
    #[test]
    fn a_damaged_list_never_loses_transcripts() {
        for file in [BACKENDS, CLOSED, FILE] {
            let (home, before) = home_with_snapshots();
            let path = home.path().join(file);
            // Cut short, before any name: what it named cannot be told.
            fs::write(&path, r#"{"threads":[{"#).unwrap();
            for round in 0..2 {
                let held = start(home.path()).unwrap();
                assert!(
                    snapshots(home.path()).is_superset(&before),
                    "{file} {round}"
                );
                write(home.path(), held.epoch, &held.threads).unwrap();
                assert!(
                    snapshots(home.path()).is_superset(&before),
                    "{file} {round}"
                );
            }
            let bad = fs::read_to_string(home.path().join(format!("{file}.bad"))).unwrap();
            assert_eq!(bad, r#"{"threads":[{"#);
            // What is written since is still cleaned up.
            write(home.path(), 9, &[codex("new", "three")]).unwrap();
            let more = snapshots(home.path());
            write(home.path(), 9, &[codex("new", "four")]).unwrap();
            assert!(more.len() > before.len() && more != snapshots(home.path()));
            assert_eq!(snapshots(home.path()).len(), more.len(), "{file}");
        }
    }

    // Which transcripts to keep cannot be told: all are, and neither a save
    // nor a start with one more damaged list fails for it.
    #[test]
    fn a_damaged_list_of_retained_transcripts_removes_none() {
        for damage in ["folder", "", "transcript-cut", "\u{0}"] {
            let (home, before) = home_with_snapshots();
            let retained = home.path().join(RETAINED);
            match damage {
                "folder" => fs::create_dir(&retained).unwrap(),
                text => fs::write(&retained, text).unwrap(),
            }
            write_with_closed(home.path(), 3, &[], &[], &[])
                .unwrap()
                .unwrap();
            assert!(snapshots(home.path()).is_superset(&before), "{damage:?}");
            fs::write(home.path().join(BACKENDS), "{").unwrap();
            start(home.path()).unwrap();
            assert!(snapshots(home.path()).is_superset(&before), "{damage:?}");
            if damage != "folder" {
                still_cleans_up(home.path());
            }
        }
    }

    // A home that never closed a thread has nothing missing.
    #[test]
    fn a_home_that_never_closed_a_thread_retains_nothing() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 3, &[codex("held", "one")]).unwrap();
        start(home.path()).unwrap();
        start(home.path()).unwrap();
        assert!(!home.path().join(RETAINED).exists());
        still_cleans_up(home.path());
    }

    // One byte that is no UTF-8 stopped every start, until the user moved
    // the list away.
    #[test]
    fn a_list_that_is_not_utf8_is_kept_aside_as_it_was() {
        for file in [FILE, BACKENDS, CLOSED] {
            let (home, before) = home_with_snapshots();
            let path = home.path().join(file);
            let mut bytes = fs::read(&path).unwrap();
            let at = bytes.iter().position(|b| *b == b't').unwrap();
            bytes[at] = 0xff;
            fs::write(&path, &bytes).unwrap();
            let epoch = start(home.path()).unwrap().epoch;
            let bad = home.path().join(format!("{file}.bad"));
            assert_eq!(fs::read(&bad).unwrap(), bytes, "{file}");
            assert!(snapshots(home.path()).is_superset(&before), "{file}");
            if file == FILE {
                assert!(epoch > now() - 60, "{epoch}");
                // Only the copy is left: it reads too.
                fs::remove_file(&path).unwrap();
                assert!(start(home.path()).unwrap().epoch > now() - 60);
            }
        }
    }

    // A list with no threads in it at all was taken for an empty one.
    #[test]
    fn a_list_without_threads_is_damaged() {
        for file in [BACKENDS, CLOSED] {
            for text in ["{}", "[]", r#"{"epoch":3}"#, r#"{"threads":null}"#] {
                let (home, before) = home_with_snapshots();
                fs::write(home.path().join(file), text).unwrap();
                start(home.path()).unwrap();
                assert!(snapshots(home.path()).is_superset(&before), "{file} {text}");
                let bad = home.path().join(format!("{file}.bad"));
                assert_eq!(fs::read_to_string(bad).unwrap(), text, "{file}");
            }
        }
        // threads.json from before threads were kept: only an epoch.
        let home = tempfile::tempdir().unwrap();
        fs::write(home.path().join(FILE), r#"{"epoch":3}"#).unwrap();
        assert_eq!(start(home.path()).unwrap().epoch, 4);
        assert!(!home.path().join(format!("{FILE}.bad")).exists());
    }

    // A list the user moved away (the server had refused to start on it)
    // was taken for a home that never had one, and its transcripts went.
    #[test]
    fn a_missing_list_never_loses_transcripts() {
        for file in [BACKENDS, CLOSED] {
            let (home, before) = home_with_snapshots();
            let path = home.path().join(file);
            fs::rename(&path, home.path().join(format!("{file}.bad"))).unwrap();
            for round in 0..2 {
                let held = start(home.path()).unwrap();
                write(home.path(), held.epoch, &held.threads).unwrap();
                let left = snapshots(home.path());
                assert!(left.is_superset(&before), "{file} {round}: {left:?}");
            }
            still_cleans_up(home.path());
        }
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
            write_with_closed(home.path(), 3, &[], &[], std::slice::from_ref(&thread))
                .unwrap()
                .unwrap();
            // The held threads' file for its backend cannot be replaced.
            let file = if backend == "claude" {
                FILE
            } else {
                "backend-threads.json"
            };
            let path = home.path().join(file);
            let _ = fs::remove_file(&path);
            fs::create_dir(&path).unwrap();
            assert!(
                write_with_closed(home.path(), 3, std::slice::from_ref(&thread), &[], &[]).is_err()
            );
            let closed = read_closed(home.path()).unwrap();
            assert!(
                closed.iter().any(|t| t.chat_id == thread.chat_id),
                "{backend}: {closed:?}"
            );
            // Once it is written, it leaves the closed list.
            fs::remove_dir(&path).unwrap();
            write_with_closed(home.path(), 3, std::slice::from_ref(&thread), &[], &[])
                .unwrap()
                .unwrap();
            assert!(read_closed(home.path()).unwrap().is_empty(), "{backend}");
            let held = read(home.path()).unwrap();
            assert!(
                held.threads.iter().any(|t| t.chat_id == thread.chat_id),
                "{backend}"
            );
            write(home.path(), 3, &[]).unwrap();
        }
    }

    // A second damaged list was copied over the first one's copy.
    #[test]
    fn a_second_damaged_list_leaves_the_first_copy() {
        let home = tempfile::tempdir().unwrap();
        let bad = |name: &str| fs::read_to_string(home.path().join(name)).unwrap();
        for text in ["{first", "{second", "{third", "{third"] {
            fs::write(home.path().join(FILE), text).unwrap();
            start(home.path()).unwrap();
            assert_eq!(bad("threads.json.bad"), text);
        }
        assert_eq!(bad("threads.json.bad.1"), "{first");
        assert_eq!(bad("threads.json.bad.2"), "{second");
        assert!(!home.path().join("threads.json.bad.3").exists());
    }

    // A server killed in mid-write left what it was writing for good.
    #[test]
    fn a_start_removes_every_temporary_file_of_its_own() {
        let (home, before) = home_with_snapshots();
        let snapshot = before.first().unwrap();
        let temps = [FILE, "threads.json.bad", BACKENDS, CLOSED, snapshot]
            .map(|name| home.path().join(format!("{name}.12-3.tmp")));
        let other = home.path().join("transcript-notes.json.12-3.tmp");
        for path in temps.iter().chain([&other]) {
            fs::write(path, "[]").unwrap();
        }
        start(home.path()).unwrap();
        for path in &temps {
            assert!(!path.exists(), "{}", path.display());
        }
        assert!(other.exists());
        assert_eq!(snapshots(home.path()), before);
    }

    // With every list read whole, a snapshot no thread names goes.
    #[test]
    fn a_start_with_whole_lists_removes_only_unnamed_snapshots() {
        let (home, before) = home_with_snapshots();
        let stray = format!("transcript-{}.json", "0".repeat(64));
        fs::write(home.path().join(&stray), "[]").unwrap();
        start(home.path()).unwrap();
        assert_eq!(snapshots(home.path()), before);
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

    // An entry that did not parse was dropped by the next write, and its
    // transcript with it.
    #[test]
    fn an_entry_that_does_not_parse_is_kept_aside_with_its_transcript() {
        for file in [FILE, BACKENDS, CLOSED] {
            let (home, before) = home_with_snapshots();
            let path = home.path().join(file);
            let mut list: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            let threads = list["threads"].as_array_mut().unwrap();
            match threads.first_mut() {
                Some(thread) => thread["cwd"] = serde_json::Value::Null,
                None => threads.push(serde_json::json!({"chat_id":"odd", "cwd":null})),
            }
            let text = serde_json::to_string(&list).unwrap();
            fs::write(&path, &text).unwrap();
            for round in 0..2 {
                start(home.path()).unwrap();
                assert_eq!(snapshots(home.path()), before, "{file} {round}");
                let bad = fs::read_to_string(home.path().join(format!("{file}.bad"))).unwrap();
                assert_eq!(bad, text, "{file} {round}");
            }
        }
    }

    // With a list missing, such a snapshot cannot be told from one the
    // list named.
    #[test]
    fn an_unnamed_snapshot_beside_a_missing_list_is_kept_once() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 3, &[codex("held", "one")]).unwrap();
        fs::remove_file(home.path().join(CLOSED)).unwrap();
        let stray = format!("transcript-{}.json", "0".repeat(64));
        fs::write(home.path().join(&stray), "[]").unwrap();
        start(home.path()).unwrap();
        assert!(home.path().join(&stray).exists());
        // Later starts have nothing new to retain.
        let retained = fs::read(home.path().join(RETAINED)).unwrap();
        write(home.path(), 4, &[codex("held", "two")]).unwrap();
        start(home.path()).unwrap();
        assert_eq!(fs::read(home.path().join(RETAINED)).unwrap(), retained);
        assert!(home.path().join(&stray).exists());
        // Deleting the file of names lets them go, as the docs say.
        fs::remove_file(home.path().join(RETAINED)).unwrap();
        start(home.path()).unwrap();
        assert!(!home.path().join(&stray).exists());
        assert!(!home.path().join(RETAINED).exists());
    }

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
        let written = (write_with_closed(home.path(), 3, &[], &[], &[closed]).unwrap()).unwrap();
        assert!(written[0].transcript.is_empty());
        let name = written[0].transcript_file.clone().unwrap();
        // The held threads' files know nothing of it.
        for file in [FILE, "backend-threads.json"] {
            let text = fs::read_to_string(home.path().join(file)).unwrap();
            assert!(!text.contains("codex-id"), "{file}: {text}");
        }
        // Writes of the held threads alone (a start, say) keep it.
        write(home.path(), 4, &[]).unwrap();
        let again = write_with_closed(home.path(), 4, &[], &[], &read_closed(home.path()).unwrap())
            .unwrap();
        assert_eq!(again.unwrap(), written);
        let back = read_closed(home.path()).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].chat_id, "codex-id");
        assert_eq!(back[0].title.as_deref(), Some("closed one"));
        assert_eq!(back[0].since_ms, Some(5));
        let events = load_transcript(home.path(), &name).unwrap();
        assert!(
            matches!(events[0].as_ref(), h7_protocol::Event::Text { text } if text == "kept after close")
        );
        // Once it leaves the list, its snapshot goes.
        write_with_closed(home.path(), 4, &[], &[], &[])
            .unwrap()
            .unwrap();
        assert!(!home.path().join(&name).exists());
        assert!(read_closed(home.path()).unwrap().is_empty());
    }

    /// A codex thread whose transcript is `text`.
    fn codex(chat_id: &str, text: &str) -> Kept {
        let mut thread: Kept = serde_json::from_value(serde_json::json!({
            "id":"s3-1", "chat_id":chat_id, "cwd":"/work", "backend":"codex"
        }))
        .unwrap();
        (thread.transcript).push(std::sync::Arc::new(h7_protocol::Event::Text {
            text: text.into(),
        }));
        thread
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

    // While the closed list cannot be read, the held threads are saved, and
    // a thread closed or reopened meanwhile is named by one list or the other.
    #[test]
    fn held_threads_are_saved_while_the_closed_list_cannot_be_read() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let (a, b, c) = (codex("a", "one"), codex("b", "two"), codex("c", "three"));
        let written = write_with_closed(home, 3, &[a, b.clone()], &[], std::slice::from_ref(&c));
        written.unwrap().unwrap();
        let names = |file: &str, chat: &str| {
            let list: serde_json::Value =
                serde_json::from_slice(&fs::read(home.join(file)).unwrap()).unwrap();
            let threads = list["threads"].as_array().unwrap();
            threads.iter().any(|t| t["chat_id"] == chat)
        };
        let before = snapshots(home);
        fs::rename(home.join(CLOSED), home.join("aside.json")).unwrap();
        fs::create_dir(home.join(CLOSED)).unwrap();
        // b is closed, c reopened, and a goes on.
        let held = [codex("a", "one more"), c];
        for _ in 0..2 {
            let error = write_with_closed(home, 3, &held, &[], std::slice::from_ref(&b));
            let error = error.unwrap().unwrap_err().to_string();
            assert!(error.contains(CLOSED), "{error}");
            for chat in ["a", "b", "c"] {
                assert!(names(BACKENDS, chat), "{chat}");
            }
            assert!(snapshots(home).is_superset(&before));
        }
        fs::remove_dir(home.join(CLOSED)).unwrap();
        fs::rename(home.join("aside.json"), home.join(CLOSED)).unwrap();
        let written = write_with_closed(home, 3, &held, &[], &[b])
            .unwrap()
            .unwrap();
        assert_eq!(written.len(), 1);
        assert!(names(CLOSED, "b") && !names(BACKENDS, "b"));
        assert!(names(BACKENDS, "c") && !names(CLOSED, "c"));
        assert_eq!(snapshots(home).len(), 3);
    }

    /// A home with a held and a closed codex thread, and their snapshots.
    fn home_with_snapshots() -> (tempfile::TempDir, BTreeSet<String>) {
        let home = tempfile::tempdir().unwrap();
        let (held, closed) = (codex("held", "one"), codex("closed", "two"));
        write_with_closed(home.path(), 3, &[held], &[], &[closed])
            .unwrap()
            .unwrap();
        let names = snapshots(home.path());
        assert_eq!(names.len(), 2);
        (home, names)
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

    // A kill between the lists and the cleanup leaves a snapshot no list
    // names. With no closed list for a home that never closed a thread, the
    // next start retained it, and every other one, for good.
    #[test]
    fn kills_before_the_cleanup_leave_nothing_behind() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 3, &[codex("held", "one")]).unwrap();
        for n in 0..3 {
            let stray = format!("transcript-{}.json", n.to_string().repeat(64));
            fs::write(home.path().join(&stray), "[]").unwrap();
            start(home.path()).unwrap();
            assert_eq!(snapshots(home.path()).len(), 1, "{n}");
            assert!(!home.path().join(RETAINED).exists(), "{n}");
        }
    }

    // Only Claude's threads, no file: such a home is as before.
    #[test]
    fn no_closed_index_is_written_without_a_closed_thread() {
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 1, &[]).unwrap();
        assert!(!home.path().join(CLOSED).exists());
        fs::write(home.path().join(CLOSED), "{not json").unwrap();
        assert!(read_closed(home.path()).unwrap().is_empty());
        assert!(home.path().join(format!("{CLOSED}.bad")).exists());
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

    /// The names of the transcript snapshots in `home`.
    fn snapshots(home: &Path) -> BTreeSet<String> {
        super::snapshots(home).unwrap()
    }

    /// Saves two more transcripts of one thread: the first one goes, so
    /// what is written after the damage is still cleaned up.
    fn still_cleans_up(home: &Path) {
        write(home, 9, &[codex("new", "three")]).unwrap();
        let three = read(home).unwrap().threads[0].transcript_file.clone();
        write(home, 9, &[codex("new", "four")]).unwrap();
        assert!(!home.join(three.unwrap()).exists());
    }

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
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            notice: None,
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
            swap: None,
        };
        let receipts = Kept {
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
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
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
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
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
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
            swap: None,
            notice: None,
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
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            extra: Default::default(),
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
            swap: None,
            notice: None,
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
                backend: "claude".into(),
                transcript: Vec::new(),
                transcript_file: None,
                legacy_transcript: Vec::new(),
                recovery_error: None,
                notice: None,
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
                swap: None,
            },
            Kept {
                backend: "claude".into(),
                transcript: Vec::new(),
                transcript_file: None,
                legacy_transcript: Vec::new(),
                recovery_error: None,
                notice: None,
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
                fork: None,
                sends: Vec::new(),
                settle: Vec::new(),
                warning: None,
                queued: Vec::new(),
                queue_next: 0,
                env: None,
                swap: None,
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
                closed: Vec::new(),
                ..Held::default()
            }
        );
        write(home.path(), 4, &[]).unwrap();
        assert_eq!(
            read(home.path()).unwrap(),
            Held {
                epoch: 4,
                threads: Vec::new(),
                closed: Vec::new(),
                ..Held::default()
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
        write_with_closed(home.path(), 3, &[], &closed, &[])
            .unwrap()
            .unwrap();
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
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            notice: None,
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
            fork: None,
            sends: Vec::new(),
            settle: Vec::new(),
            warning: None,
            queued: Vec::new(),
            queue_next: 0,
            env: None,
            swap: None,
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
            backend: "claude".into(),
            transcript: Vec::new(),
            transcript_file: None,
            legacy_transcript: Vec::new(),
            recovery_error: None,
            notice: None,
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
            fork: None,
            sends: Vec::new(),
            settle: Vec::new(),
            warning: None,
            queued: Vec::new(),
            queue_next: 0,
            env: None,
            swap: None,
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

/// Threads that changed agent.
#[cfg(test)]
mod swap_tests {
    #![allow(clippy::unwrap_used)]

    use h7_protocol::Event;
    use serde_json::{Value, json};
    use std::sync::Arc;

    use super::*;

    fn record(fields: Value) -> Kept {
        serde_json::from_value(fields).unwrap()
    }

    /// `thread` with what was said in it.
    fn said(mut thread: Kept, texts: &[&str]) -> Kept {
        for (n, text) in texts.iter().enumerate() {
            let text = (*text).to_string();
            thread.transcript.push(Arc::new(match n % 2 {
                0 => Event::User {
                    text,
                    send_id: None,
                    context: Default::default(),
                },
                _ => Event::Text { text },
            }));
        }
        thread
    }

    /// The thread before it changed agent: Claude's own, on chat A.
    fn plain() -> Kept {
        record(json!({
            "id": "s3-1", "chat_id": "A", "cwd": "/work", "title": "The thread",
            "model": "opus", "effort": "high"
        }))
    }

    /// Swapped from Claude to Codex, and no turn there succeeded yet.
    fn pending() -> Kept {
        let thread = record(json!({
            "id": "s3-1", "chat_id": "A", "cwd": "/work", "title": "The thread",
            "model": "opus", "effort": "high", "mode": "plan", "cost_usd": 1.5,
            "swap": {
                "earlier": [{"backend": "claude", "chat_id": "A", "seen": 2}],
                "pending": {"backend": "codex", "model": "gpt", "effort": "low",
                            "start": {"from": "claude", "at": 2, "time_ms": 70}}
            }
        }));
        said(thread, &["q1", "a1"])
    }

    /// The same once a turn succeeded: on Codex, in chat B.
    fn on_codex() -> Kept {
        let thread = record(json!({
            "id": "s3-1", "chat_id": "B", "cwd": "/work", "title": "The thread",
            "backend": "codex", "model": "gpt", "aliases": ["A"],
            "swap": {"earlier": [{"backend": "claude", "chat_id": "A", "seen": 2}],
                     "points": [{"from": "claude", "to": "codex", "at": 2, "time_ms": 70}]}
        }));
        said(thread, &["q1", "a1", "q2", "a2"])
    }

    /// And back on Claude, in the chat it had there.
    fn on_claude() -> Kept {
        let thread = record(json!({
            "id": "s3-1", "chat_id": "A", "cwd": "/work", "title": "The thread",
            "aliases": ["B"],
            "swap": {"earlier": [{"backend": "codex", "chat_id": "B", "seen": 4}],
                     "points": [{"from": "claude", "to": "codex", "at": 2, "time_ms": 70},
                                {"from": "codex", "to": "claude", "at": 4, "time_ms": 80}]}
        }));
        said(thread, &["q1", "a1", "q2", "a2", "q3", "a3"])
    }

    fn states() -> [Kept; 3] {
        [pending(), on_codex(), on_claude()]
    }

    /// `thread` without what only one of a record and its file has.
    fn bare(thread: &Kept) -> Kept {
        Kept {
            transcript_file: None,
            ..thread.clone()
        }
    }

    fn list(home: &Path, file: &str) -> Vec<Value> {
        let list: Value = serde_json::from_slice(&fs::read(home.join(file)).unwrap()).unwrap();
        list["threads"].as_array().unwrap().clone()
    }

    fn put(home: &Path, file: &str, threads: &[Value]) {
        let list = json!({"epoch": 3, "threads": threads});
        fs::write(home.join(file), list.to_string()).unwrap();
    }

    /// Runs `write` while list `file` cannot be replaced, and puts the file
    /// back as it was.
    fn blocked<T>(home: &Path, file: &str, write: impl FnOnce() -> T) -> T {
        let (path, aside) = (home.join(file), home.join("aside"));
        let there = path.exists();
        if there {
            fs::rename(&path, &aside).unwrap();
        }
        // A folder cannot be read or renamed over as a file, on any OS.
        fs::create_dir(&path).unwrap();
        let result = write();
        fs::remove_dir(&path).unwrap();
        if there {
            fs::rename(&aside, &path).unwrap();
        }
        result
    }

    #[test]
    fn a_swapped_thread_comes_back_as_it_was_in_every_state() {
        for thread in states() {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, std::slice::from_ref(&thread)).unwrap();
            // Not where a server that reads only Claude threads looks.
            assert!(list(home, FILE).is_empty());
            let stored = list(home, BACKENDS);
            assert_eq!(stored.len(), 1);
            assert_eq!(
                stored[0].get("backend").is_none(),
                thread.backend == "claude"
            );
            assert!(stored[0].get("transcript").is_none());
            assert!(stored[0].get("notice").is_none());
            for _ in 0..2 {
                let held = start(home).unwrap();
                assert_eq!(held.threads.len(), 1);
                assert_eq!(bare(&held.threads[0]), thread);
                let name = held.threads[0].transcript_file.clone().unwrap();
                assert!(home.join(name).exists());
                assert_eq!(snapshots(home).unwrap().len(), 1);
            }
        }
    }

    #[test]
    fn a_record_says_what_the_session_goes_on_with() {
        let kept = pending();
        assert_eq!(kept.runs_on(), ("codex", Some("gpt"), Some("low")));
        assert_eq!(kept.resumes(), None);
        let memory = kept.memory().unwrap();
        assert_eq!(memory.earlier("claude").unwrap().seen, 2);
        let waiting = memory.pending.unwrap();
        assert_eq!(waiting.started, None);
        let from = waiting.from.unwrap();
        assert_eq!(
            (from.backend.as_str(), from.chat_id.as_str()),
            ("claude", "A")
        );
        assert_eq!(from.model.as_deref(), Some("opus"));
        assert_eq!(from.effort.as_deref(), Some("high"));

        let kept = on_codex();
        assert_eq!(kept.runs_on(), ("codex", Some("gpt"), None));
        assert_eq!(kept.memory().unwrap().pending, None);
        assert_eq!(kept.resumes(), Some("B"));
        assert_eq!(plain().memory(), None);
    }

    #[test]
    fn the_swaps_of_a_thread_are_read_or_empty_but_never_cost_the_thread() {
        let memory = on_claude().memory().unwrap();
        let at = |points: &[SwapPoint]| points.iter().map(|p| p.at).collect::<Vec<_>>();
        assert_eq!(at(&memory.points), [2, 4]);
        let start = pending().memory().unwrap().pending.unwrap().start.unwrap();
        assert_eq!(
            (start.from.as_str(), start.at, start.time_ms),
            ("claude", 2, 70)
        );
        // Without its transcript the thread counts from 0 again: all its
        // swaps were before that.
        let mut lost = on_claude();
        lost.transcript_lost();
        assert_eq!(at(&lost.memory().unwrap().points), [0, 0]);
        let mut lost = pending();
        lost.transcript_lost();
        let start = lost.memory().unwrap().pending.unwrap().start.unwrap();
        assert_eq!((start.at, start.time_ms), (0, 70));

        // Missing, or as no version writes them so far.
        for odd in [
            None,
            Some(json!(null)),
            Some(json!(7)),
            Some(json!([{"at": "x"}])),
        ] {
            let mut kept = serde_json::to_value(pending()).unwrap();
            let swap = kept["swap"].as_object_mut().unwrap();
            swap["pending"].as_object_mut().unwrap().remove("start");
            if let Some(odd) = odd {
                swap.insert("points".into(), odd.clone());
                swap["pending"]["start"] = odd;
            }
            let memory = record(kept).memory().unwrap();
            assert_eq!(memory.points, []);
            assert_eq!(memory.earlier("claude").unwrap().seen, 2);
            assert_eq!(memory.pending.unwrap().start, None);
        }
    }

    // Swapped several times: only the chat of the agent it runs on is
    // given up, and every count starts again without the transcript.
    #[test]
    fn a_lost_chat_or_transcript_leaves_the_rest_of_the_memory() {
        // Back to Claude, pending, from Codex.
        let mut kept = on_codex();
        kept.swap = serde_json::from_value(json!({
            "earlier": [
                {"backend": "claude", "chat_id": "A", "seen": 2},
                {"backend": "codex", "chat_id": "B", "seen": 4}
            ],
            "pending": {"backend": "claude"}
        }))
        .unwrap();
        assert_eq!(kept.resumes(), Some("A"));
        let mut lost = kept.clone();
        lost.transcript_lost();
        let earlier = lost.memory().unwrap().earlier;
        assert_eq!(earlier.iter().map(|e| e.seen).collect::<Vec<_>>(), [0, 0]);
        assert_eq!(lost.resumes(), Some("A"));

        kept.chat_gone();
        assert_eq!(kept.resumes(), None);
        assert_eq!(kept.runs_on().0, "claude");
        let memory = kept.memory().unwrap();
        assert_eq!(memory.earlier("claude"), None);
        assert_eq!(memory.earlier("codex").unwrap().chat_id, "B");

        // Settled: a new chat of the same agent, with what was set on it.
        let mut kept = on_codex();
        kept.chat_gone();
        assert_eq!(kept.runs_on(), ("codex", Some("gpt"), None));
        assert_eq!(kept.resumes(), None);
        assert!(kept.memory().unwrap().earlier("claude").is_some());
        // Nothing to go on with: H7 has no transcript of a plain thread.
        let mut kept = plain();
        kept.chat_gone();
        kept.transcript_lost();
        assert_eq!(kept, plain());
    }

    #[test]
    fn the_snapshot_of_a_swapped_thread_stays_while_a_list_names_it() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let name = |home: &Path| {
            let threads = read(home).unwrap().threads;
            let swapped = threads.into_iter().find(|t| t.swap.is_some()).unwrap();
            swapped.transcript_file.unwrap()
        };
        write(home, 3, &[pending()]).unwrap();
        let first = name(home);
        // Saves with other threads, and with the thread as it was read.
        let mut other = plain();
        (other.id, other.chat_id) = (Some("s3-2".into()), "C".into());
        write(
            home,
            3,
            &[read(home).unwrap().threads[0].clone(), other.clone()],
        )
        .unwrap();
        assert_eq!(name(home), first);
        // The next state has its own; the old one goes only then.
        write(home, 3, &[on_claude(), other.clone()]).unwrap();
        let second = name(home);
        assert_ne!(first, second);
        assert_eq!(snapshots(home).unwrap(), BTreeSet::from([second.clone()]));
        // Closed: the closed list names it.
        let mut closed = on_claude();
        closed.transcript_file = None;
        write_with_closed(home, 3, std::slice::from_ref(&other), &[], &[closed])
            .unwrap()
            .unwrap();
        write(home, 3, std::slice::from_ref(&other)).unwrap();
        start(home).unwrap();
        assert_eq!(snapshots(home).unwrap(), BTreeSet::from([second.clone()]));
        // Its list damaged: kept, though nothing names it any more.
        fs::write(home.join(CLOSED), "{").unwrap();
        for _ in 0..2 {
            assert!(start(home).unwrap().closed.is_empty());
            assert!(home.join(&second).exists());
        }
    }

    #[test]
    fn lists_without_swapped_threads_are_read_and_written_as_before() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let claude = json!({"id": "s3-1", "chat_id": "A", "cwd": "/work", "aliases": ["Z"]});
        // From before ids were kept, and one a newer version wrote more of.
        let old = json!({"chat_id": "old", "cwd": "/work"});
        let newer = json!({"id": "s3-4", "chat_id": "n", "cwd": "/work", "later": {"x": 1}});
        // The aliases of a thread that never changed agent take nothing
        // from another.
        let codex = json!({"id": "s3-2", "backend": "codex", "chat_id": "B", "cwd": "/work",
            "aliases": ["A"]});
        let closed = json!({"id": "s3-3", "backend": "codex", "chat_id": "C", "cwd": "/work",
            "aliases": ["A", "B"]});
        put(home, FILE, &[claude.clone(), old.clone(), newer.clone()]);
        put(home, BACKENDS, std::slice::from_ref(&codex));
        put(home, CLOSED, std::slice::from_ref(&closed));
        for _ in 0..2 {
            let held = start(home).unwrap();
            assert_eq!(held.threads.len(), 4);
            for thread in held.threads.iter().chain(&held.closed_threads) {
                assert_eq!((&thread.swap, &thread.notice), (&None, &None));
            }
            assert_eq!(
                list(home, FILE),
                [claude.clone(), old.clone(), newer.clone()]
            );
            assert_eq!(list(home, BACKENDS), std::slice::from_ref(&codex));
            assert_eq!(list(home, CLOSED), std::slice::from_ref(&closed));
        }
    }

    /// The records as the version that first kept Codex threads reads and
    /// writes them: it does not know `swap`.
    mod before {
        use super::*;

        #[derive(Clone, Deserialize, Serialize)]
        pub struct Kept {
            pub id: Option<String>,
            #[serde(default = "claude_backend", skip_serializing_if = "is_claude")]
            pub backend: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub transcript_file: Option<String>,
            pub chat_id: String,
            pub cwd: PathBuf,
            #[serde(default)]
            pub aliases: Vec<String>,
            #[serde(flatten)]
            pub extra: std::collections::BTreeMap<String, Value>,
        }

        pub fn read(home: &Path) -> Vec<Kept> {
            ([FILE, BACKENDS].iter())
                .flat_map(|file| list(home, file))
                .map(|thread| serde_json::from_value(thread).unwrap())
                .collect()
        }

        /// Saves `threads`: `held` ones as the session knows them, without
        /// `extra`; others (not reopened) as they were read. A snapshot goes
        /// unless a record on another agent than Claude names it.
        pub fn write(home: &Path, threads: &[Kept], held: bool) {
            let (claude, other): (Vec<Kept>, Vec<Kept>) = (threads.iter().cloned())
                .map(|mut thread| {
                    if held {
                        thread.extra.clear();
                    }
                    if held && thread.backend == "claude" {
                        thread.transcript_file = None;
                    }
                    thread
                })
                .partition(|thread| thread.backend == "claude");
            for name in snapshots(home).unwrap() {
                if !other
                    .iter()
                    .any(|t| t.transcript_file.as_ref() == Some(&name))
                {
                    fs::remove_file(home.join(name)).unwrap();
                }
            }
            let json = |threads: Vec<Kept>| -> Vec<Value> {
                (threads.iter())
                    .map(|t| serde_json::to_value(t).unwrap())
                    .collect()
            };
            put(home, BACKENDS, &json(other));
            put(home, FILE, &json(claude));
        }
    }

    #[test]
    fn an_older_version_opens_a_chat_that_works() {
        for (thread, backend, chat) in [
            (pending(), "claude", "A"),
            (on_codex(), "codex", "B"),
            (on_claude(), "claude", "A"),
        ] {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, std::slice::from_ref(&thread)).unwrap();
            let old = before::read(home);
            assert_eq!(old.len(), 1);
            assert_eq!(
                (old[0].backend.as_str(), old[0].chat_id.as_str()),
                (backend, chat)
            );
            // Codex's transcript is H7's own there too.
            let name = old[0].transcript_file.as_ref().unwrap();
            assert_eq!(load_transcript(home, name).unwrap(), thread.transcript);
            // It saves the thread as it knows it, and this version holds
            // that again: an ordinary thread, on the same chat.
            before::write(home, &old, true);
            let held = start(home).unwrap();
            assert_eq!(held.threads.len(), 1);
            let back = &held.threads[0];
            assert_eq!(
                (back.backend.as_str(), back.chat_id.as_str()),
                (backend, chat)
            );
            assert_eq!((&back.swap, &back.recovery_error), (&None, &None));
            assert_eq!(back.transcript.is_empty(), backend == "claude");
        }
    }

    // Point 4 of the spec's storage: the older version could not open the
    // thread, and its save removed the snapshot of one on Claude.
    #[test]
    fn a_swapped_thread_without_its_snapshot_is_held_with_a_notice() {
        for thread in [pending(), on_claude()] {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, std::slice::from_ref(&thread)).unwrap();
            before::write(home, &before::read(home), false);
            assert!(snapshots(home).unwrap().is_empty());
            assert_eq!(list(home, FILE).len(), 1);
            let held = start(home).unwrap();
            let back = &held.threads[0];
            assert_eq!(back.recovery_error, None);
            assert_eq!(back.notice.as_deref(), Some(LOST));
            assert_eq!((&back.transcript_file, back.transcript.len()), (&None, 0));
            assert_eq!(back.runs_on(), thread.runs_on());
            assert_eq!(back.resumes(), thread.resumes());
            assert!(back.memory().unwrap().earlier.iter().all(|e| e.seen == 0));
            // From now on where it belongs, and it says so only once.
            assert!(list(home, FILE).is_empty());
            assert_eq!(list(home, BACKENDS).len(), 1);
            assert!(
                !fs::read_to_string(home.join(BACKENDS))
                    .unwrap()
                    .contains(LOST)
            );
            let again = start(home).unwrap();
            assert_eq!(
                (&again.threads[0].notice, &again.threads[0].recovery_error),
                (&None, &None)
            );
        }
        // On Codex that version keeps the snapshot.
        let home = tempfile::tempdir().unwrap();
        write(home.path(), 3, &[on_codex()]).unwrap();
        before::write(home.path(), &before::read(home.path()), false);
        assert_eq!(bare(&start(home.path()).unwrap().threads[0]), on_codex());
    }

    #[test]
    fn a_damaged_snapshot_or_a_plain_threads_missing_one_is_still_an_error() {
        // Damaged: the record and the file stay as they are.
        for thread in states() {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, std::slice::from_ref(&thread)).unwrap();
            let name = read(home).unwrap().threads[0]
                .transcript_file
                .clone()
                .unwrap();
            fs::write(home.join(&name), "[{").unwrap();
            for _ in 0..2 {
                let held = start(home).unwrap();
                let back = &held.threads[0];
                assert!(back.recovery_error.is_some());
                assert_eq!(back.notice, None);
                assert_eq!(
                    (&back.transcript_file, &back.swap),
                    (&Some(name.clone()), &thread.swap)
                );
                assert_eq!(fs::read_to_string(home.join(&name)).unwrap(), "[{");
            }
            // A folder in its place is there, but cannot be read.
            fs::remove_file(home.join(&name)).unwrap();
            fs::create_dir(home.join(&name)).unwrap();
            assert!(read(home).unwrap().threads[0].recovery_error.is_some());
        }
        // Missing, on a Codex thread that never changed agent.
        let home = tempfile::tempdir().unwrap();
        let mut thread = on_codex();
        thread.swap = None;
        write(home.path(), 3, &[thread]).unwrap();
        for name in snapshots(home.path()).unwrap() {
            fs::remove_file(home.path().join(name)).unwrap();
        }
        let held = start(home.path()).unwrap();
        assert!(held.threads[0].recovery_error.is_some());
        assert_eq!(held.threads[0].notice, None);
    }

    /// A home with `swapped` held, or closed, and the plain Claude records
    /// `others` in `threads.json`.
    fn home_with(swapped: &Kept, closed: bool, others: &[Kept]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        let one = std::slice::from_ref(swapped);
        let (held, shut): (&[Kept], &[Kept]) = if closed { (&[], one) } else { (one, &[]) };
        write_with_closed(home.path(), 3, held, &[], shut)
            .unwrap()
            .unwrap();
        let others: Vec<Value> = (others.iter())
            .map(|t| serde_json::to_value(t).unwrap())
            .collect();
        put(home.path(), FILE, &others);
        home
    }

    /// A plain Claude thread of an older version on chat `chat`.
    fn opened_before(chat: &str, aliases: &[&str]) -> Kept {
        record(json!({"id": "s9-1", "chat_id": chat, "cwd": "/work", "aliases": aliases}))
    }

    // Point 3, first case: a crash between the two lists.
    #[test]
    fn the_record_from_before_the_swap_is_dropped() {
        for thread in states() {
            for closed in [false, true] {
                let home = home_with(&thread, closed, &[plain()]);
                for _ in 0..2 {
                    let held = start(home.path()).unwrap();
                    let (there, not) = match closed {
                        true => (&held.closed_threads, &held.threads),
                        false => (&held.threads, &held.closed_threads),
                    };
                    assert_eq!((there.len(), not.len()), (1, 0), "{closed} {held:?}");
                    assert_eq!((&there[0].swap, &there[0].notice), (&thread.swap, &None));
                    assert!(list(home.path(), FILE).is_empty());
                }
            }
        }
    }

    // Second case: an older version went on in the chat of an earlier agent.
    #[test]
    fn a_chat_an_older_version_went_on_in_is_a_thread_of_its_own() {
        for closed in [false, true] {
            // Also where Claude has given the chat a new id since.
            for opened in [opened_before("A", &[]), opened_before("X", &["A"])] {
                let home = home_with(&on_codex(), closed, std::slice::from_ref(&opened));
                for _ in 0..2 {
                    let held = start(home.path()).unwrap();
                    assert!(held.threads.contains(&opened));
                    assert_eq!(held.threads.len() + held.closed_threads.len(), 2);
                    let swapped = (held.threads.iter().chain(&held.closed_threads))
                        .find(|t| t.chat_id == "B")
                        .unwrap();
                    assert!(swapped.aliases.is_empty());
                    // It still owns its transcript, but not the chat.
                    let memory = swapped.memory().unwrap();
                    assert_eq!(memory.earlier("claude"), None);
                    assert_eq!(swapped.notice, None);
                    let name = swapped.transcript_file.as_ref().unwrap();
                    assert_eq!(load_transcript(home.path(), name).unwrap().len(), 4);
                    // Both lists say so on disk too.
                    let file = if closed { CLOSED } else { BACKENDS };
                    assert!(!list(home.path(), file)[0].to_string().contains("\"A\""));
                }
            }
        }
        // On its way back to that chat: it starts a new one instead.
        let mut back = on_codex();
        back.swap.as_mut().unwrap().pending = Some(KeptPending {
            backend: "claude".into(),
            ..Default::default()
        });
        let home = home_with(&back, false, &[opened_before("A", &[])]);
        let held = start(home.path()).unwrap();
        let back = held.threads.iter().find(|t| t.chat_id == "B").unwrap();
        assert_eq!((back.runs_on().0, back.resumes()), ("claude", None));
    }

    // Third case: it went on in the very chat the thread is on.
    #[test]
    fn a_second_thread_on_the_chat_of_a_swapped_one_is_dropped_with_a_notice() {
        for thread in [pending(), on_claude()] {
            let opened = opened_before("A", &[]);
            let home = home_with(&thread, false, std::slice::from_ref(&opened));
            let held = start(home.path()).unwrap();
            assert_eq!(held.threads.len(), 1);
            assert_eq!(held.threads[0].swap, thread.swap);
            assert_eq!(held.threads[0].notice.as_deref(), Some(CONTINUED));
            assert_eq!(held.threads[0].transcript, thread.transcript);
            assert_eq!(start(home.path()).unwrap().threads[0].notice, None);

            // Closed: both stay as they are.
            let home = home_with(&thread, true, std::slice::from_ref(&opened));
            for _ in 0..2 {
                let held = start(home.path()).unwrap();
                assert_eq!(held.threads, std::slice::from_ref(&opened));
                assert_eq!(
                    (held.closed_threads.len(), &held.closed_threads[0].swap),
                    (1, &thread.swap)
                );
            }

            // It cannot be held: the other one works.
            let home = home_with(&thread, false, std::slice::from_ref(&opened));
            for name in snapshots(home.path()).unwrap() {
                fs::write(home.path().join(name), "[{").unwrap();
            }
            for _ in 0..2 {
                let held = start(home.path()).unwrap();
                assert_eq!(held.threads.len(), 2);
                assert!(held.threads.contains(&opened));
            }

            // Its transcript is gone as well: the user is told both.
            let home = home_with(&thread, false, std::slice::from_ref(&opened));
            for name in snapshots(home.path()).unwrap() {
                fs::remove_file(home.path().join(name)).unwrap();
            }
            let held = start(home.path()).unwrap();
            let notice = held.threads[0].notice.clone().unwrap();
            assert!(
                notice.contains(LOST) && notice.contains(CONTINUED),
                "{notice}"
            );
        }
    }

    #[test]
    fn a_plain_thread_on_another_chat_is_left_alone() {
        let other = opened_before("other", &[]);
        for thread in states() {
            let home = home_with(&thread, false, std::slice::from_ref(&other));
            let held = start(home.path()).unwrap();
            assert_eq!(held.threads.len(), 2);
            assert!(held.threads.contains(&other));
            assert!(held.threads.iter().any(|t| bare(t) == thread));
        }
    }

    // The swap could not be saved: whatever was written before the failure,
    // the next server has the thread, on a chat that works.
    #[test]
    fn a_failed_save_after_a_swap_loses_nothing() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write(home, 3, &[plain()]).unwrap();
        let failed = blocked(home, CLOSED, || {
            write_with_closed(home, 3, &[pending()], &[], &[])
                .unwrap()
                .is_err()
        });
        // Only the closed list failed: the held threads are saved.
        assert!(failed);
        assert_eq!(bare(&start(home).unwrap().threads[0]), pending());

        for (file, swapped) in [(BACKENDS, false), (FILE, true)] {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, &[plain()]).unwrap();
            blocked(home, file, || write(home, 3, &[pending()]).unwrap_err());
            let held = start(home).unwrap();
            assert_eq!(held.threads.len(), 1, "{file}");
            let expected = if swapped { pending() } else { plain() };
            assert_eq!(bare(&held.threads[0]), expected, "{file}");
            // The next save has it all.
            write(home, 4, &[pending()]).unwrap();
            assert_eq!(bare(&start(home).unwrap().threads[0]), pending());
            assert_eq!(snapshots(home).unwrap().len(), 1);
        }
    }

    // Settling, and the swap back, could not be saved: the state before.
    #[test]
    fn a_failed_save_of_a_later_state_leaves_the_one_before() {
        for (before, after) in [(pending(), on_codex()), (on_codex(), on_claude())] {
            for (file, saved) in [(BACKENDS, false), (FILE, true)] {
                let home = tempfile::tempdir().unwrap();
                let home = home.path();
                write(home, 3, std::slice::from_ref(&before)).unwrap();
                let one = std::slice::from_ref(&after);
                blocked(home, file, || write(home, 3, one).unwrap_err());
                let held = start(home).unwrap();
                assert_eq!(held.threads.len(), 1, "{file}");
                let expected = if saved { &after } else { &before };
                assert_eq!(&bare(&held.threads[0]), expected, "{file}");
            }
        }
    }

    // The transcript is the first thing written: without it nothing is.
    #[cfg(unix)]
    #[test]
    fn a_snapshot_that_cannot_be_written_leaves_the_lists() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write(home, 3, &[plain()]).unwrap();
        fs::set_permissions(home, fs::Permissions::from_mode(0o500)).unwrap();
        // Root writes anyway: nothing to see then.
        let root = fs::write(home.join("probe"), "").is_ok();
        let failed = write(home, 3, &[pending()]).is_err();
        fs::set_permissions(home, fs::Permissions::from_mode(0o700)).unwrap();
        if !root {
            assert!(failed);
            assert_eq!(start(home).unwrap().threads, [plain()]);
        }
    }

    /// Closed, as the hub hands it over.
    fn shut(thread: &Kept) -> Vec<Kept> {
        vec![thread.clone()]
    }

    #[test]
    fn a_closed_swapped_thread_can_be_reopened_and_swapped_again() {
        for thread in states() {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, std::slice::from_ref(&thread)).unwrap();
            write_with_closed(home, 3, &[], &[], &shut(&thread))
                .unwrap()
                .unwrap();
            let held = start(home).unwrap();
            assert!(held.threads.is_empty());
            let closed = &held.closed_threads[0];
            let name = closed.transcript_file.as_ref().unwrap();
            assert_eq!(load_transcript(home, name).unwrap(), thread.transcript);
            assert_eq!(
                (&closed.swap, closed.runs_on()),
                (&thread.swap, thread.runs_on())
            );
        }

        // Reopened while pending, and settled before the next save: under
        // another agent and chat than the closed list says.
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        write_with_closed(home, 3, &[], &[], &shut(&pending()))
            .unwrap()
            .unwrap();
        let mut reopened = on_codex();
        reopened.id = Some("s4-1".into());
        let one = std::slice::from_ref(&reopened);
        // Until the held threads' file names it, the closed list does.
        blocked(home, BACKENDS, || {
            write_with_closed(home, 4, one, &[], &[]).unwrap_err();
        });
        assert_eq!(read_closed(home).unwrap().len(), 1);
        write_with_closed(home, 4, one, &[], &[]).unwrap().unwrap();
        assert!(read_closed(home).unwrap().is_empty());
        assert_eq!(bare(&start(home).unwrap().threads[0]), reopened);
        // And closed again.
        write_with_closed(home, 4, &[], &[], &shut(&reopened))
            .unwrap()
            .unwrap();
        assert_eq!(start(home).unwrap().closed_threads[0].chat_id, "B");
    }

    // Swapped and closed since the last save, while the closed list cannot
    // be written: `threads.json` was the only file that named the thread.
    #[test]
    fn a_swapped_thread_stays_held_until_the_closed_list_has_it() {
        for thread in states() {
            let home = tempfile::tempdir().unwrap();
            let home = home.path();
            write(home, 3, &[plain()]).unwrap();
            blocked(home, CLOSED, || {
                for _ in 0..2 {
                    let saved = write_with_closed(home, 3, &[], &[], &shut(&thread)).unwrap();
                    assert!(saved.is_err());
                }
            });
            let held = start(home).unwrap();
            assert_eq!(held.threads.len(), 1);
            let back = &held.threads[0];
            assert_eq!((&back.swap, &back.recovery_error), (&thread.swap, &None));
            assert_eq!(back.transcript, thread.transcript);
            // The closed list works again.
            write_with_closed(home, 4, &[], &[], &shut(&thread))
                .unwrap()
                .unwrap();
            let held = start(home).unwrap();
            assert_eq!((held.threads.len(), held.closed_threads.len()), (0, 1));
        }
    }

    #[test]
    fn records_of_one_swapped_thread_are_told_by_their_chats() {
        let [pending, codex, claude] = states();
        for (a, b) in [(&pending, &codex), (&codex, &claude), (&pending, &claude)] {
            assert!(a.same_thread(b) && b.same_thread(a));
        }
        assert!(codex.same_thread(&plain()) && plain().same_thread(&codex));
        // Aliases say nothing between threads that never changed agent.
        let resumed = opened_before("X", &["A"]);
        assert!(!resumed.same_thread(&plain()) && !plain().same_thread(&resumed));
        assert!(!codex.same_thread(&opened_before("other", &[])));
    }
}
