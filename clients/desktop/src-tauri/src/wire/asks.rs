//! What waits for the user's answer on an H7 0.6 link, as the core reads it
//! on its way to the page: the asks in the logs of the threads the window
//! follows (`thread.approval_needed`, `thread.question`) and the prompts in
//! its tree (`Prompt` nodes).
//!
//! Only an ask or a prompt the server sent on this link may be answered,
//! and not in its first second, so a click or key meant for something else
//! never answers it: the 0.5 gate's rule (`gate/asks.rs`). An ask behind
//! another comes up only when the one in front goes, and its second starts
//! then. Whether it is still open is the server's to say.

use std::collections::HashMap;
use std::time::Instant;

use crate::dialogs::GUARD;
use crate::wire::pb::{self, Value, kind};

/// The most asks a thread keeps the time of, and the most prompts kept:
/// past that the oldest go, and an answer to one of them is refused.
const MOST: usize = 1024;

/// Where the server's streams come from (gateway.toml): their items are
/// `ServerEvent`s, in the `ok` of a `Reply` (`ok` = 1).
const GATEWAY: &str = "/gateway/main";

/// The log entries that open, and that close, an ask (thread.toml).
const ASKS: [&str; 2] = ["thread.approval_needed", "thread.question"];
const ANSWERS: [&str; 3] = [
    "thread.approval",
    "thread.answer",
    "thread.approval_cancelled",
];
const CLOSED: &str = "thread.closed";

/// The state tree's node type of a question for a person (tree.toml).
const PROMPT: &str = "Prompt";

/// Said when the answer is to nothing heard of, or no more.
pub const GONE: &str = "nothing waits for this answer: it was answered or withdrawn";
/// Said when the answer came too soon.
pub const EARLY: &str = "it came up less than a second ago: read it, then answer again";

#[derive(Debug, Default)]
pub struct Asks {
    /// By the thread's address.
    threads: HashMap<String, Thread>,
    /// When each prompt came up, by its address.
    prompts: HashMap<String, Instant>,
}

#[derive(Debug, Default)]
struct Thread {
    /// The open asks by id, oldest first: the first is the one in front.
    open: Vec<String>,
    /// When each ask heard of came up, by id. A log sent again from its
    /// start keeps them: what it has again is not new.
    shown: HashMap<String, Instant>,
}

impl Thread {
    fn front(&self) -> Option<&str> {
        self.open.first().map(String::as_str)
    }

    fn entry(&mut self, kind: &str, payload: &[u8], now: Instant) {
        if kind == CLOSED {
            self.open.clear();
            return;
        }
        let Ok(id) = pb::text_at(payload, 1) else {
            return;
        };
        if ASKS.contains(&kind) {
            if !self.open.iter().any(|open| open == id) {
                self.open.push(id.to_owned());
            }
            self.shown.entry(id.to_owned()).or_insert(now);
        } else if ANSWERS.contains(&kind) {
            self.open.retain(|open| open != id);
        }
    }

    /// The ask in front changed: its first second starts now, so the second
    /// half of a double press does not answer it.
    fn note_front(&mut self, before: Option<&str>, now: Instant) {
        if let Some(front) = self.open.first()
            && Some(front.as_str()) != before
            && let Some(shown) = self.shown.get_mut(front)
        {
            *shown = (*shown).max(now);
        }
    }

    fn bound(&mut self) {
        if self.shown.len() > MOST {
            let open = &self.open;
            self.shown.retain(|id, _| open.contains(id));
        }
    }
}

impl Asks {
    /// Learns from an envelope of the server's.
    pub fn heard(&mut self, env: &pb::Envelope<'_>, now: Instant) {
        if env.kind != kind::STREAM_CHUNK || !env.from.ends_with(GATEWAY) {
            return;
        }
        let Ok(event) = pb::bytes_at(env.payload, 1).and_then(pb::fields) else {
            return;
        };
        for (field, value) in event {
            match (field, value) {
                (2, Value::Bytes(tree)) => self.tree(tree, now),
                (4, Value::Bytes(log)) => self.log(log, now),
                _ => {}
            }
        }
    }

    /// A `LogBatch`: thread = 1, entries = 2 (each a `LogEntry`: kind = 6,
    /// payload = 8), reset = 4.
    fn log(&mut self, batch: &[u8], now: Instant) {
        let (Ok(thread), Ok(entries)) = (pb::text_at(batch, 1), pb::fields(batch)) else {
            return;
        };
        if self.threads.len() >= MOST && !self.threads.contains_key(thread) {
            self.threads.retain(|_, t| !t.open.is_empty());
        }
        let thread = self.threads.entry(thread.to_owned()).or_default();
        // Taken first: an ask in front before a log sent again from #1 is
        // not new when it is in front again.
        let before = thread.front().map(str::to_owned);
        // From #1 again: what is open is told again.
        if pb::uint_at(batch, 4).unwrap_or_default() != 0 {
            thread.open.clear();
        }
        for (field, value) in entries {
            let (2, Value::Bytes(entry)) = (field, value) else {
                continue;
            };
            if let (Ok(kind), Ok(payload)) = (pb::text_at(entry, 6), pb::bytes_at(entry, 8)) {
                thread.entry(kind, payload, now);
            }
        }
        thread.note_front(before.as_deref(), now);
        thread.bound();
    }

    /// A `TreeBatch`: deltas = 4, each a `Delta` with set = 1 (`PropDelta`:
    /// node = 1, node_type = 2) or removed = 2 (`Removed`: the same).
    fn tree(&mut self, batch: &[u8], now: Instant) {
        let Ok(fields) = pb::fields(batch) else {
            return;
        };
        for (field, value) in fields {
            let (4, Value::Bytes(delta)) = (field, value) else {
                continue;
            };
            let Ok(delta) = pb::fields(delta) else {
                continue;
            };
            for (change, value) in delta {
                let Value::Bytes(node) = value else { continue };
                let (Ok(address), Ok(PROMPT)) = (pb::text_at(node, 1), pb::text_at(node, 2)) else {
                    continue;
                };
                match change {
                    1 => self.prompt(address, now),
                    2 => {
                        self.prompts.remove(address);
                    }
                    _ => {}
                }
            }
        }
    }

    fn prompt(&mut self, address: &str, now: Instant) {
        if self.prompts.contains_key(address) {
            return;
        }
        if self.prompts.len() >= MOST
            && let Some(oldest) = (self.prompts.iter())
                .min_by_key(|(_, shown)| **shown)
                .map(|(address, _)| address.clone())
        {
            self.prompts.remove(&oldest);
        }
        self.prompts.insert(address.to_owned(), now);
    }

    /// Whether ask `request` of `thread` may be answered now.
    pub fn ask(&self, thread: &str, request: &str, now: Instant) -> Result<(), &'static str> {
        let thread = self.threads.get(thread);
        let open = thread.is_some_and(|t| t.open.iter().any(|id| id == request));
        match thread.and_then(|t| t.shown.get(request)) {
            Some(shown) if open => guard(*shown, now),
            _ => Err(GONE),
        }
    }

    /// Whether the prompt at `address` may be answered now.
    pub fn prompt_open(&self, address: &str, now: Instant) -> Result<(), &'static str> {
        match self.prompts.get(address) {
            Some(shown) => guard(*shown, now),
            None => Err(GONE),
        }
    }
}

fn guard(shown: Instant, now: Instant) -> Result<(), &'static str> {
    if now.saturating_duration_since(shown) < GUARD {
        return Err(EARLY);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;
    use crate::wire::pb::{Out, encode, envelope, put_bytes, put_uint};

    pub const NODE: &str = "h7://ann/box";
    pub const THREAD: &str = "h7://ann/box/thread/7";

    /// A gateway stream item of the server's, as the page gets it.
    pub fn item(field: u64, body: &[u8]) -> Vec<u8> {
        let mut event = Vec::new();
        put_bytes(&mut event, field, body);
        let mut reply = Vec::new();
        put_bytes(&mut reply, 1, &event);
        encode(&Out {
            ver: 1,
            kind: kind::STREAM_CHUNK,
            id: &[2; 16],
            from: &format!("{NODE}{GATEWAY}"),
            to: "h7://ann/box/client/desktop",
            cause: &[3; 16],
            payload: &reply,
        })
    }

    /// A `LogBatch` of `thread` with entries of (kind, request id).
    pub fn log(thread: &str, entries: &[(&str, &str)], reset: bool) -> Vec<u8> {
        let mut batch = Vec::new();
        put_bytes(&mut batch, 1, thread.as_bytes());
        for (kind, id) in entries {
            let mut payload = Vec::new();
            put_bytes(&mut payload, 1, id.as_bytes());
            let mut entry = Vec::new();
            put_bytes(&mut entry, 6, kind.as_bytes());
            put_bytes(&mut entry, 8, &payload);
            put_bytes(&mut batch, 2, &entry);
        }
        put_uint(&mut batch, 4, u64::from(reset));
        item(4, &batch)
    }

    /// A `TreeBatch` that sets (`1`) or removes (`2`) a node.
    pub fn tree(change: u64, address: &str, node_type: &str) -> Vec<u8> {
        let mut node = Vec::new();
        put_bytes(&mut node, 1, address.as_bytes());
        put_bytes(&mut node, 2, node_type.as_bytes());
        let mut delta = Vec::new();
        put_bytes(&mut delta, change, &node);
        let mut batch = Vec::new();
        put_bytes(&mut batch, 4, &delta);
        item(2, &batch)
    }

    pub fn hear(asks: &mut Asks, bytes: &[u8], now: Instant) {
        asks.heard(&envelope(bytes).unwrap(), now);
    }

    const LATER: Duration = Duration::from_millis(1000);
    const SOON: Duration = Duration::from_millis(999);

    #[test]
    fn an_ask_is_answered_only_after_its_first_second() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let opened = log(THREAD, &[("thread.approval_needed", "r1")], false);
        hear(&mut asks, &opened, t0);
        assert_eq!(asks.ask(THREAD, "r1", t0 + SOON), Err(EARLY));
        assert_eq!(asks.ask(THREAD, "r1", t0 + LATER), Ok(()));
        // Not of another thread, nor another ask.
        let other = "h7://ann/box/thread/8";
        assert_eq!(asks.ask(other, "r1", t0 + LATER), Err(GONE));
        assert_eq!(asks.ask(THREAD, "r2", t0 + LATER), Err(GONE));
    }

    #[test]
    fn an_ask_answered_or_withdrawn_or_of_a_closed_thread_is_gone() {
        for end in [
            "thread.approval",
            "thread.answer",
            "thread.approval_cancelled",
        ] {
            let (mut asks, t0) = (Asks::default(), Instant::now());
            let both = [("thread.question", "r1"), (end, "r1")];
            hear(&mut asks, &log(THREAD, &both, false), t0);
            assert_eq!(asks.ask(THREAD, "r1", t0 + LATER), Err(GONE), "{end}");
        }
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let closed = [("thread.approval_needed", "r1"), ("thread.closed", "")];
        hear(&mut asks, &log(THREAD, &closed, false), t0);
        assert_eq!(asks.ask(THREAD, "r1", t0 + LATER), Err(GONE));
    }

    #[test]
    fn an_ask_behind_another_comes_up_when_that_one_goes() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let two = [
            ("thread.approval_needed", "r1"),
            ("thread.approval_needed", "r2"),
        ];
        hear(&mut asks, &log(THREAD, &two, false), t0);
        let t1 = t0 + Duration::from_secs(5);
        hear(
            &mut asks,
            &log(THREAD, &[("thread.approval", "r1")], false),
            t1,
        );
        assert_eq!(asks.ask(THREAD, "r2", t1 + SOON), Err(EARLY));
        assert_eq!(asks.ask(THREAD, "r2", t1 + LATER), Ok(()));
    }

    #[test]
    fn a_log_sent_again_from_its_start_keeps_when_an_ask_came_up() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let opened = [("thread.approval_needed", "r1")];
        hear(&mut asks, &log(THREAD, &opened, false), t0);
        let t1 = t0 + Duration::from_secs(5);
        hear(&mut asks, &log(THREAD, &opened, true), t1);
        assert_eq!(asks.ask(THREAD, "r1", t1), Ok(()));
        // What it no longer has is no longer open.
        hear(&mut asks, &log(THREAD, &[], true), t1);
        assert_eq!(asks.ask(THREAD, "r1", t1), Err(GONE));
    }

    #[test]
    fn a_prompt_is_answered_only_after_its_first_second() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let prompt = "h7://ann/box/svc/plugins/prompt/install-1";
        hear(&mut asks, &tree(1, prompt, PROMPT), t0);
        assert_eq!(asks.prompt_open(prompt, t0 + SOON), Err(EARLY));
        // A later change of it is not a new prompt.
        hear(&mut asks, &tree(1, prompt, PROMPT), t0 + SOON);
        assert_eq!(asks.prompt_open(prompt, t0 + LATER), Ok(()));
        hear(&mut asks, &tree(2, prompt, PROMPT), t0 + LATER);
        assert_eq!(asks.prompt_open(prompt, t0 + LATER), Err(GONE));
        // A node of another type is no prompt.
        let thread = "h7://ann/box/thread/7";
        hear(&mut asks, &tree(1, thread, "Thread"), t0);
        assert_eq!(asks.prompt_open(thread, t0 + LATER), Err(GONE));
    }

    #[test]
    fn only_the_gateway_s_stream_items_teach() {
        let (mut asks, t0) = (Asks::default(), Instant::now());
        let bytes = log(THREAD, &[("thread.approval_needed", "r1")], false);
        let env = envelope(&bytes).unwrap();
        let from_elsewhere = Out {
            ver: 1,
            kind: kind::STREAM_CHUNK,
            id: env.id,
            from: "h7://ann/box/svc/threads",
            to: env.to,
            cause: env.cause,
            payload: env.payload,
        };
        hear(&mut asks, &encode(&from_elsewhere), t0);
        assert_eq!(asks.ask(THREAD, "r1", t0 + LATER), Err(GONE));
    }
}
