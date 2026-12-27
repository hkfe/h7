//! Budgets that survive a restart (Decision 6). Plan 4's `MemoryBudgets`
//! semantics, plus `restore`: at wake each thread restores its own level
//! from its log (tokens of its turns and of finished children, open
//! children, the time of its first entry).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use h7_warden::{BudgetKey, BudgetLevel, Budgets, Charge, Refusal};

/// A level's usage as its owning thread's log holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub tokens: u64,
    pub children: u32,
    /// Unix ms of the thread's first log entry; `0` means unknown, which
    /// leaves the live clock as it is.
    pub first_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct Usage {
    tokens: u64,
    /// The wall clock starts at the first successful `admit` or at a
    /// restored first entry, never at `record_tokens`.
    first_ms: Option<u64>,
    children: u32,
    expires_ms: u64,
    /// The owning thread restored this level from its log in this
    /// server's life; later wakes must not count the log twice. Pruning an
    /// expired level drops the flag with it, which is harmless: an expired
    /// grant is re-minted under a new key.
    restored: bool,
}

impl Usage {
    fn new(expires_ms: u64) -> Usage {
        Usage {
            tokens: 0,
            first_ms: None,
            children: 0,
            expires_ms,
            restored: false,
        }
    }
}

#[derive(Debug)]
struct State {
    usage: HashMap<BudgetKey, Usage>,
    /// The earliest `expires_ms` kept, so pruning runs only when something
    /// can actually be dropped.
    next_expiry: u64,
}

impl Default for State {
    fn default() -> State {
        State {
            usage: HashMap::new(),
            next_expiry: u64::MAX,
        }
    }
}

impl State {
    fn prune(&mut self, now_ms: u64) {
        if now_ms <= self.next_expiry {
            return;
        }
        self.usage.retain(|_, u| u.expires_ms >= now_ms);
        self.next_expiry = self
            .usage
            .values()
            .map(|u| u.expires_ms)
            .min()
            .unwrap_or(u64::MAX);
    }

    fn entry(&mut self, level: &BudgetLevel) -> &mut Usage {
        self.next_expiry = self.next_expiry.min(level.expires_ms);
        self.usage
            .entry(level.key)
            .or_insert_with(|| Usage::new(level.expires_ms))
    }
}

/// The server's `Budgets`: live usage in memory, merged at wake with what
/// each thread's log holds. A level with `expires_ms == u64::MAX` is never
/// pruned.
#[derive(Debug, Default)]
pub struct LogBudgets {
    state: Mutex<State>,
}

impl LogBudgets {
    pub fn new() -> LogBudgets {
        LogBudgets::default()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Merges a level's logged usage into its live usage, once per server
    /// life. Live usage on a level that was not restored yet comes from
    /// descendants or Warden admits since the restart, which the level's
    /// log does not hold yet, so tokens and children add, and the clock
    /// starts at the earlier of the two. Counting a child's tokens twice
    /// (once live, once in a `thread.child_done` logged meanwhile) errs on
    /// the strict side: a restored level never counts less than its own
    /// log. It can count less than it did live: an ancestor's live usage
    /// also held open grandchildren's slots and open children's tokens,
    /// which its own log does not hold until those children finish.
    pub fn restore(&self, level: &BudgetLevel, restored: Restored) {
        let mut state = self.lock();
        let u = state.entry(level);
        if u.restored {
            return;
        }
        u.tokens = u.tokens.saturating_add(restored.tokens);
        u.children = u.children.saturating_add(restored.children);
        if restored.first_ms > 0 {
            u.first_ms = Some(
                u.first_ms
                    .map_or(restored.first_ms, |first| first.min(restored.first_ms)),
            );
        }
        u.restored = true;
    }

    pub fn tokens_used(&self, key: &BudgetKey) -> u64 {
        self.lock().usage.get(key).map_or(0, |u| u.tokens)
    }

    pub fn children(&self, key: &BudgetKey) -> u32 {
        self.lock().usage.get(key).map_or(0, |u| u.children)
    }

    /// How many grant levels have usage kept.
    pub fn levels(&self) -> usize {
        self.lock().usage.len()
    }
}

impl Budgets for LogBudgets {
    fn admit(&self, chain: &[BudgetLevel], charge: Charge, now_ms: u64) -> Result<(), Refusal> {
        let mut state = self.lock();
        state.prune(now_ms);
        // Check every level first, so a refusal starts no clock and takes no
        // slot anywhere.
        for level in chain {
            let (tokens, first_ms, children) = state
                .usage
                .get(&level.key)
                .map_or((0, None, 0), |u| (u.tokens, u.first_ms, u.children));
            if level.caps.tokens.is_some_and(|cap| tokens >= cap) {
                return Err(Refusal::TokenBudget);
            }
            let elapsed = first_ms.map_or(0, |first| now_ms.saturating_sub(first));
            if level.caps.wall_ms.is_some_and(|cap| elapsed >= cap) {
                return Err(Refusal::WallBudget);
            }
            if charge == Charge::SpawnChild
                && let Some(cap) = level.caps.children.filter(|cap| children >= *cap)
            {
                return Err(Refusal::Concurrency(cap));
            }
        }
        for level in chain {
            let u = state.entry(level);
            u.first_ms.get_or_insert(now_ms);
            if charge == Charge::SpawnChild {
                u.children = u.children.saturating_add(1);
            }
        }
        Ok(())
    }

    fn record_tokens(&self, chain: &[BudgetLevel], tokens: u64) {
        let mut state = self.lock();
        for level in chain {
            let u = state.entry(level);
            u.tokens = u.tokens.saturating_add(tokens);
        }
    }

    fn child_done(&self, chain: &[BudgetLevel]) {
        let mut state = self.lock();
        for level in chain {
            if let Some(u) = state.usage.get_mut(&level.key) {
                u.children = u.children.saturating_sub(1);
            }
        }
    }
}
