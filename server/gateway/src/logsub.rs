//! Log subscriptions (spec 9.3: "log events batch but never drop"): pages
//! read from the store from the client's own mark.
//!
//! A page is read only when the session's link has room, so a slow client
//! lags and catches up, losing nothing. Entries are the stored bytes, so the
//! client can check the hash chain itself only across entries that were all
//! sent: server-only kinds are left out, the head still moves past them
//! (decision 14), and the next entry's prev hash then names an entry the
//! client never got. Clients must not check the chain strictly across such
//! a gap. A mark that is not on the chain, or is past the head, answers one
//! `reset` page and the log is sent again from #1.

use std::collections::HashSet;
use std::sync::Arc;

use bytes::Bytes;
use h7_kernel::Address;
use h7_statetree::image::Mark;
use h7_statetree::source::{EntrySource, Page};

use crate::GatewayError;

/// Entry kinds that never leave the server.
#[derive(Clone, Debug, Default)]
pub struct LogFilter {
    server_only: HashSet<String>,
}

impl LogFilter {
    pub fn new(server_only: &[&str]) -> LogFilter {
        LogFilter {
            server_only: server_only.iter().map(|k| (*k).to_owned()).collect(),
        }
    }

    /// True when entries of this kind go to clients.
    pub fn shows(&self, kind: &str) -> bool {
        !self.server_only.contains(kind)
    }
}

/// One batch of a thread's log for one client.
#[derive(Clone, Debug, PartialEq)]
pub struct LogPage {
    pub thread: Address,
    /// Stored entry bytes (`StoredEntry::raw`), server-only kinds left out.
    /// When an entry was left out, the hash chain has a gap there (and
    /// `head.hash` cannot be checked when the last entry was left out).
    pub entries: Vec<Bytes>,
    /// The mark after this page, also past any entries left out.
    pub head: Mark,
    /// The client's mark was not on the chain: drop the log, it comes again from #1.
    pub reset: bool,
    /// This page reached the head of the log.
    pub live: bool,
}

/// A client's subscription to one thread's log, resumed from its own mark.
pub struct LogSub {
    thread: Address,
    have: Mark,
    filter: Arc<LogFilter>,
    source: Arc<dyn EntrySource>,
    page: usize,
}

impl LogSub {
    /// `from: None` starts before entry #1. `page` is the most entries read
    /// per call (at least 1).
    pub fn new(
        thread: Address,
        from: Option<Mark>,
        filter: Arc<LogFilter>,
        source: Arc<dyn EntrySource>,
        page: usize,
    ) -> LogSub {
        let have = from.unwrap_or_else(|| Mark::genesis(&thread));
        LogSub {
            thread,
            have,
            filter,
            source,
            page: page.max(1),
        }
    }

    pub fn thread(&self) -> &Address {
        &self.thread
    }

    /// The mark the client holds after the pages sent so far.
    pub fn have(&self) -> Mark {
        self.have
    }

    /// The next page, or `None` when the client is caught up.
    pub async fn next(&mut self) -> Result<Option<LogPage>, GatewayError> {
        let page = self
            .source
            .catch_up(&self.thread, self.have, self.page)
            .await
            .map_err(|e| {
                // The store's text can name server paths: keep it in the
                // server log and give the client a fixed message.
                tracing::warn!(thread = %self.thread, error = %e, "log read failed");
                GatewayError::SessionFailed(format!("log read failed for {}", self.thread))
            })?;
        match page {
            Page::Entries { entries, more } => {
                let Some(last) = entries.last() else {
                    return Ok(None);
                };
                let head = Mark {
                    seq: last.entry.seq,
                    hash: last.hash,
                };
                let shown = entries
                    .iter()
                    .filter(|e| self.filter.shows(&e.entry.kind))
                    .map(|e| e.raw.clone())
                    .collect();
                self.have = head;
                Ok(Some(LogPage {
                    thread: self.thread.clone(),
                    entries: shown,
                    head,
                    reset: false,
                    live: !more,
                }))
            }
            Page::Fork { .. } | Page::Ahead { .. } => {
                self.have = Mark::genesis(&self.thread);
                Ok(Some(LogPage {
                    thread: self.thread.clone(),
                    entries: Vec::new(),
                    head: self.have,
                    reset: true,
                    live: false,
                }))
            }
        }
    }
}

/// The most marks `check_marks` reads per call. Marks past it are left
/// out (those threads reset), so one client cannot make the session do an
/// unbounded number of store reads.
pub const MAX_MARKS: usize = 4096;

/// The marks that are on their thread's chain, keyed by the whole mark
/// (review M5). A fork, a mark past the head, a store error, or a mark past
/// the first `MAX_MARKS` leaves the mark out, so the client gets the log
/// again from #1.
pub async fn check_marks(
    source: &dyn EntrySource,
    marks: &[(Address, Mark)],
) -> HashSet<(Address, Mark)> {
    if marks.len() > MAX_MARKS {
        tracing::warn!(
            sent = marks.len(),
            max = MAX_MARKS,
            "too many marks: the rest reset"
        );
    }
    let mut ok = HashSet::new();
    for (t, m) in marks.iter().take(MAX_MARKS) {
        if ok.contains(&(t.clone(), *m)) {
            continue;
        }
        match source.catch_up(t, *m, 1).await {
            Ok(Page::Entries { .. }) => {
                ok.insert((t.clone(), *m));
            }
            Ok(Page::Fork { .. } | Page::Ahead { .. }) => {}
            Err(e) => {
                tracing::warn!(thread = %t, error = %e, "mark check failed: the thread resets");
            }
        }
    }
    ok
}
