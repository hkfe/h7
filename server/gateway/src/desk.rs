//! The prompt desk (decision 11): follows Prompt nodes in the tree, keeps
//! the first-wins book, expires prompts, and tells each owner.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use h7_errors::codes;
use h7_kernel::{AddrPattern, Address, Envelope, Grant, Kind};
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::{StateTree, View};
use prost::Message;
use tokio::sync::Notify;

use crate::codec::{encode, pb};
use crate::gateway::Shared;
use crate::link::LinkError;
use crate::prompt::{Answer, BadAnswer, OpenPrompt, PromptBook};

/// How many `changes_after` slices one desk pass reads before it lets go
/// of the read guard (review M7).
const DESK_SCANS: usize = 16;

/// Version slots per `changes_after` slice.
const SCAN_SLOTS: usize = 4096;

/// The longest wait between retries of a decision the server link refused.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// How long the desk sleeps when nothing is due.
const IDLE: Duration = Duration::from_secs(3600);

pub(crate) struct Desk {
    book: Mutex<PromptBook<String>>,
    wake: Notify,
}

impl Desk {
    pub(crate) fn new(decided_cap: usize) -> Desk {
        Desk {
            book: Mutex::new(PromptBook::new(decided_cap)),
            wake: Notify::new(),
        }
    }

    fn book(&self) -> MutexGuard<'_, PromptBook<String>> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A client's answer. A decision wakes the desk to send it. `check`
    /// runs only while the prompt still takes an answer, so a late one
    /// hears that the prompt was answered or expired, not that it was
    /// badly shaped. When `check` refuses, the prompt stays open.
    pub(crate) fn answer(
        &self,
        prompt: &Address,
        by: &Address,
        answer: String,
        now_ms: u64,
        check: impl FnOnce(&str) -> Result<(), BadAnswer>,
    ) -> Result<Answer, BadAnswer> {
        let mut book = self.book();
        if book.takes_answer(prompt, now_ms) {
            check(&answer)?;
        }
        let r = book.answer(prompt, by, answer, now_ms);
        drop(book);
        if !matches!(r, Answer::Unknown) {
            self.wake.notify_one();
        }
        Ok(r)
    }

    pub(crate) fn open_count(&self) -> usize {
        self.book().open_count()
    }
}

/// Feeds one Prompt node's current state to the book: open with a
/// deadline, or closed (any other status, or removed).
fn sync_one(tree: &StateTree, book: &mut PromptBook<String>, addr: &Address) {
    let open = tree.get(addr, "status").and_then(|v| v.as_str()) == Some("open");
    let deadline = tree.get(addr, "deadline_ms").and_then(|v| v.as_u64());
    match (open, deadline, addr.parent()) {
        (true, Some(deadline_ms), Some(owner)) => {
            book.open(OpenPrompt {
                addr: addr.clone(),
                owner,
                deadline_ms,
            });
        }
        _ => book.close(addr),
    }
}

/// Sends every decision; returns how long to wait when the server link is
/// busy or down. A decision is put back on any failure, never dropped
/// (review I13): the book already counts it as decided, so dropping it
/// would leave the prompt open forever.
fn send_decided(shared: &Shared, now_ms: u64, down_for: &mut u32) -> Option<Duration> {
    let mut book = shared.desk.book();
    while let Some(d) = book.pop() {
        let args = pb::prompt::ReplyRequest {
            prompt: d.prompt.to_string(),
            answer: d.answer.clone(),
            by: d.by.as_ref().map(ToString::to_string),
            timed_out: d.timed_out,
        };
        let call = pb::common::Call {
            target: Some(pb::common::call::Target::Method("reply".into())),
            args: args.encode_to_vec(),
        };
        // The gateway's own node-minted grant (prompt:reply), not a client's.
        let token = match shared.own_grant.token(&shared.config.address, now_ms) {
            Ok(t) => t,
            Err(e) => {
                book.unpop(d);
                drop(book);
                shared.note_failure(format!("{}: {e}", codes::GATEWAY_GRANT));
                return Some(Duration::from_secs(1));
            }
        };
        let env = Envelope::new(
            Kind::Call,
            shared.config.address.clone(),
            d.owner.clone(),
            encode(&call),
        )
        .with_grant(Grant::Token(token));
        match shared.server.send(env) {
            Ok(()) => *down_for = 0,
            Err(LinkError::Busy(wait)) => {
                book.unpop(d);
                return Some(wait.max(shared.config.link_retry_min));
            }
            Err(LinkError::Down) => {
                let owner = d.owner.clone();
                book.unpop(d);
                drop(book);
                *down_for = down_for.saturating_add(1);
                shared.note_failure(format!(
                    "{}: the prompt reply to {owner} was not delivered; retrying",
                    codes::GATEWAY_REFUSED
                ));
                let backoff = shared
                    .config
                    .link_retry_min
                    .saturating_mul(1u32 << (*down_for).min(10));
                return Some(backoff.min(MAX_BACKOFF));
            }
        }
    }
    None
}

/// Reads the tree's Prompt changes since `watermark` into the book.
/// Returns true when it stopped at `DESK_SCANS` with more to read.
fn scan(shared: &Shared, watermark: &mut u64, everything: &AddrPattern) -> bool {
    let tree = shared.replicator.read();
    let mut book = shared.desk.book();
    for _ in 0..DESK_SCANS {
        let slice = tree.changes_after(*watermark, everything, View::Server, SCAN_SLOTS);
        if slice.reset {
            // The tree forgot changes past the watermark: read every prompt.
            tree.visit(everything, View::Server, &mut |n| {
                if n.ty.name == "Prompt" {
                    sync_one(&tree, &mut book, n.addr);
                }
            });
            *watermark = tree.version();
            return false;
        }
        for c in &slice.changes {
            if c.ty() == "Prompt" {
                sync_one(&tree, &mut book, c.addr());
            }
        }
        *watermark = slice.cursor;
        if slice.done {
            return false;
        }
    }
    true
}

/// The desk's loop. The first pass (watermark 0) reads every prompt in
/// the tree once.
pub(crate) async fn run(shared: Arc<Shared>) {
    let mut changed = shared.replicator.subscribe();
    let everything = AddrPattern::subtree(&shared.config.address.node_address());
    let mut watermark = 0u64;
    let mut down_for = 0u32;
    loop {
        let more = scan(&shared, &mut watermark, &everything);
        let now = (shared.clock)();
        shared.desk.book().expire(now);
        let retry = send_decided(&shared, now, &mut down_for);
        let next = shared
            .desk
            .book()
            .next_deadline()
            .map(|d| Duration::from_millis(d.saturating_sub(now)));
        let wait = match (next, retry) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => IDLE,
        };
        if more {
            tokio::task::yield_now().await;
            continue;
        }
        tokio::select! {
            r = changed.changed() => {
                if r.is_err() {
                    return;
                }
            }
            _ = shared.desk.wake.notified() => {}
            _ = tokio::time::sleep(wait) => {}
        }
    }
}
