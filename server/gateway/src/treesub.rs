//! One tree subscription (spec 9.3): the matching subtree as deltas into
//! a read-only replica, resumable by log marks. Pure: the session calls
//! it under a short read guard and sends what it returns.
//!
//! - Fresh: the first batch has `full: true`; the subtree goes out in
//!   pages, then the subscription goes live at the version taken at open,
//!   so anything that changed while paging is sent again (latest value).
//! - Resume: a valid client mark keeps only properties and tombstones of
//!   that thread past the mark; an invalid one resets the thread. If the
//!   tree forgot removals past a mark, the resume becomes fresh.
//! - Live: one change per property since the last batch (latest wins). If
//!   the tree forgot removals past the watermark, the subscription starts
//!   over fresh.
//!
//! `page` is a size hint, not a hard cap: a live batch may hold up to
//! `4 * page` changes from one scan, the last initial page also carries
//! the live catch-up, and a resume header carries every matching
//! tombstone.

use std::collections::{HashMap, HashSet};

use h7_kernel::{AddrPattern, Address};
use h7_statetree::image::Mark;
use h7_statetree::traits::TreeRead;
use h7_statetree::tree::{Change, StateTree, View};

/// What a client asks for when it opens a tree subscription.
#[derive(Clone, Debug)]
pub struct TreeOpen {
    /// The subtree to replicate.
    pub pattern: AddrPattern,
    /// The schema rules version the client's replica was built with.
    pub rules: u32,
    /// The client's resume marks: the last log position it holds per thread.
    pub marks: Vec<(Address, Mark)>,
    /// Whether the client holds a replica to resume from.
    pub resume: bool,
}

/// One batch of deltas for a client replica. Apply in field order: drop
/// what `full`, `reset_ephemeral` and `resets` say, then apply `changes`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeBatch {
    /// Drop the whole replica for this subscription first.
    pub full: bool,
    /// Drop every property without a source first.
    pub reset_ephemeral: bool,
    /// Drop every property sourced from these threads first.
    pub resets: Vec<Address>,
    /// Then apply these in order.
    pub changes: Vec<Change>,
    /// The client's new resume marks; only on a batch with `live: true`.
    pub marks: Vec<(Address, Mark)>,
    /// This batch reached the tree's current version.
    pub live: bool,
}

enum Phase {
    Initial { from: Option<String> },
    Live,
}

/// The state of one tree subscription between batches.
pub struct TreeSub {
    pattern: AddrPattern,
    phase: Phase,
    /// The tree version the client holds everything up to (live phase),
    /// or the version taken when paging started (initial phase).
    watermark: u64,
    resume: bool,
    /// Per thread: the client's valid mark seq; skip what is not past it.
    keep_after: HashMap<Address, u64>,
    /// Threads reset on the client: resend everything they sourced.
    resend: HashSet<Address>,
    /// Nodes the resume header removes that exist again: resend them whole.
    renew: HashSet<Address>,
    /// The header of the first batch (full or resume).
    pending: Option<TreeBatch>,
    /// Threads that sourced something since the last marks went out.
    touched: HashSet<Address>,
    /// The last batch sent was not live: the client still waits for one.
    owes_live: bool,
}

/// How many scans of `4 * page` version slots one live batch may take.
const LIVE_SCANS: usize = 16;

/// How many pages of nodes one initial batch may walk while every page
/// comes out empty (a resume over an unchanged subtree).
const EMPTY_PAGES: usize = 16;

impl TreeSub {
    /// Opens a subscription. `rules` is the tree's current rules version;
    /// `valid(thread, mark)` says whether the client's mark is on the
    /// store's chain. Call under the same read guard as the first
    /// `next_batch`.
    pub fn open(
        tree: &StateTree,
        rules: u32,
        open: TreeOpen,
        valid: &dyn Fn(&Address, &Mark) -> bool,
    ) -> TreeSub {
        let mut sub = TreeSub {
            pattern: open.pattern,
            phase: Phase::Initial { from: None },
            watermark: tree.version(),
            resume: false,
            keep_after: HashMap::new(),
            resend: HashSet::new(),
            renew: HashSet::new(),
            pending: None,
            touched: HashSet::new(),
            owes_live: false,
        };
        let mut resume = open.resume && open.rules == rules;
        if resume {
            for (t, m) in &open.marks {
                if !valid(t, m) {
                    sub.resend.insert(t.clone());
                    continue;
                }
                if tree.floor(t) > m.seq {
                    // The tree forgot removals past this mark (tombstone cap,
                    // or a restart from a checkpoint): a removed node may hold
                    // properties sourced from other threads, which a thread
                    // reset would leave behind, so resend everything.
                    resume = false;
                    break;
                }
                // A mark below the thread's drop head is still on the
                // chain, but the client may hold values of the dropped
                // branch past it: reset the thread like an invalid mark.
                if tree.drop_head(t) > m.seq {
                    sub.resend.insert(t.clone());
                    continue;
                }
                // Not `touched`: a thread gets a mark only when it sourced
                // something sent under the pattern, so marks never leak the
                // log head of a thread outside it.
                sub.keep_after.insert(t.clone(), m.seq);
            }
            // A thread the client keeps no mark for (none, or one that
            // resets) whose removals the tree forgot: one of them may have
            // removed a node the client still holds, and no kept tombstone
            // can name it, so resend everything.
            if resume && tree.floors().any(|(t, _)| !sub.keep_after.contains_key(t)) {
                resume = false;
            }
        }
        if resume {
            let mut header = TreeBatch {
                reset_ephemeral: true,
                ..TreeBatch::default()
            };
            let mut resets: Vec<Address> = sub.resend.iter().cloned().collect();
            resets.sort();
            header.resets = resets;
            let mut kept: Vec<(&Address, &u64)> = sub.keep_after.iter().collect();
            kept.sort();
            for (t, seq) in kept {
                header
                    .changes
                    .extend(tree.tombstones_since(&sub.pattern, View::Client, t, *seq));
            }
            // Removals driven by a thread the client holds no valid mark
            // for (no mark, or a reset one): resend every kept tombstone of
            // such a thread, like its properties.
            let marked = |t: &Address| sub.keep_after.contains_key(t);
            header
                .changes
                .extend(tree.tombstones_where(&sub.pattern, View::Client, &|t| !marked(t)));
            // A header removal of a node that exists again (created since
            // by a thread whose mark is kept) drops it on the client: resend
            // every property of such a node.
            for c in &header.changes {
                if tree.exists(c.addr()) {
                    sub.renew.insert(c.addr().clone());
                }
            }
            sub.resume = true;
            sub.pending = Some(header);
        } else {
            sub.start_fresh(tree);
        }
        sub
    }

    fn start_fresh(&mut self, tree: &StateTree) {
        self.phase = Phase::Initial { from: None };
        self.watermark = tree.version();
        self.resume = false;
        self.keep_after.clear();
        self.resend.clear();
        self.renew.clear();
        self.touched.clear();
        self.pending = Some(TreeBatch {
            full: true,
            ..TreeBatch::default()
        });
    }

    /// The subtree this subscription replicates.
    pub fn pattern(&self) -> &AddrPattern {
        &self.pattern
    }

    fn note_sources(&mut self, changes: &[Change]) {
        for c in changes {
            if let Some(s) = c.src() {
                self.touched.insert(s.thread.clone());
            }
        }
    }

    fn take_marks(&mut self, tree: &StateTree) -> Vec<(Address, Mark)> {
        let mut marks: Vec<(Address, Mark)> = self
            .touched
            .drain()
            .filter_map(|t| tree.position(&t).map(|m| (t, m)))
            .collect();
        marks.sort_by(|x, y| x.0.cmp(&y.0));
        marks
    }

    /// Scans live changes after the watermark. `Err(())` means the tree
    /// forgot removals the client has not seen: start over.
    fn scan_live(&mut self, tree: &StateTree, page: usize) -> Result<(Vec<Change>, bool), ()> {
        let mut changes = Vec::new();
        for _ in 0..LIVE_SCANS {
            let scan = tree.changes_after(
                self.watermark,
                &self.pattern,
                View::Client,
                page.max(1).saturating_mul(4),
            );
            if scan.reset {
                return Err(());
            }
            self.watermark = scan.cursor;
            changes.extend(scan.changes);
            if scan.done {
                return Ok((changes, true));
            }
            if changes.len() >= page {
                break;
            }
        }
        Ok((changes, false))
    }

    /// The next batch to send, of about `page` nodes or changes. `None`:
    /// nothing new since the last batch. Call under a read guard.
    pub fn next_batch(&mut self, tree: &StateTree, page: usize) -> Option<TreeBatch> {
        match &self.phase {
            Phase::Initial { from } => {
                let mut from = from.clone();
                let (keep_after, resend, renew, resume) =
                    (&self.keep_after, &self.resend, &self.renew, self.resume);
                let mut keep = |c: &Change| match c.src() {
                    None => true,
                    Some(_) if !resume => true,
                    Some(_) if renew.contains(c.addr()) => true,
                    Some(s) if resend.contains(&s.thread) => true,
                    Some(s) => keep_after.get(&s.thread).is_none_or(|seq| s.seq > *seq),
                };
                // Walk on past pages that `keep` empties, so a resume over a
                // large unchanged subtree does not send one empty batch per
                // page; a page with changes ends the walk, so a batch still
                // holds at most one page of nodes.
                let mut pg = tree.subtree_page(
                    &self.pattern,
                    View::Client,
                    from.as_deref(),
                    page,
                    &mut keep,
                );
                for _ in 1..EMPTY_PAGES {
                    if !pg.changes.is_empty() || pg.next.is_none() {
                        break;
                    }
                    from = pg.next.take();
                    pg = tree.subtree_page(
                        &self.pattern,
                        View::Client,
                        from.as_deref(),
                        page,
                        &mut keep,
                    );
                }
                let mut batch = self.pending.take().unwrap_or_default();
                batch.changes.extend(pg.changes);
                match pg.next {
                    Some(next) => self.phase = Phase::Initial { from: Some(next) },
                    None => {
                        self.phase = Phase::Live;
                        match self.scan_live(tree, page) {
                            Ok((more, live)) => {
                                batch.changes.extend(more);
                                batch.live = live;
                            }
                            Err(()) => {
                                self.start_fresh(tree);
                                return self.next_batch(tree, page);
                            }
                        }
                    }
                }
                self.note_sources(&batch.changes);
                if batch.live {
                    batch.marks = self.take_marks(tree);
                }
                self.owes_live = !batch.live;
                Some(batch)
            }
            Phase::Live => {
                // Keep scanning past slots outside the pattern, so `None`
                // always means the tree's current version is reached. This
                // has no fixed per-call bound: one call may walk every slot
                // changed since the watermark (each `scan_live` advances it
                // by at least one slot, so it ends). Accepted for 0.6.0; the
                // read guard is held for that walk.
                let (changes, live) = loop {
                    match self.scan_live(tree, page) {
                        Ok((changes, live)) if live || !changes.is_empty() => {
                            break (changes, live);
                        }
                        Ok(_) => {}
                        Err(()) => {
                            self.start_fresh(tree);
                            return self.next_batch(tree, page);
                        }
                    }
                };
                if changes.is_empty() {
                    // The last batch filled up just before the head: the
                    // client still gets one live batch, with its marks,
                    // before `None` means caught up.
                    if !self.owes_live {
                        return None;
                    }
                    self.owes_live = false;
                    return Some(TreeBatch {
                        marks: self.take_marks(tree),
                        live: true,
                        ..TreeBatch::default()
                    });
                }
                self.note_sources(&changes);
                let marks = if live {
                    self.take_marks(tree)
                } else {
                    Vec::new()
                };
                self.owes_live = !live;
                Some(TreeBatch {
                    changes,
                    marks,
                    live,
                    ..TreeBatch::default()
                })
            }
        }
    }
}
