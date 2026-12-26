//! Budgets flow down the thread tree: a grant chain is charged at every
//! level, root first, and the first level out of budget refuses.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::Refusal;

/// One grant in a chain (Task 11 uses the grant level's id).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BudgetKey(pub [u8; 32]);

/// A grant level's caps; `None` means no limit at that level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BudgetCaps {
    pub tokens: Option<u64>,
    pub wall_ms: Option<u64>,
    /// Children at once.
    pub children: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetLevel {
    pub key: BudgetKey,
    pub caps: BudgetCaps,
    /// When this grant level expires (unix ms): its usage can go then.
    /// A key keeps the expiry it was first seen with, so every level with
    /// the same key must carry the same `expires_ms`.
    pub expires_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Charge {
    /// Any envelope: refused once tokens or wall-clock run out.
    Use,
    /// Also takes one child slot at every level until `child_done`.
    SpawnChild,
}

/// Charged by the Warden for every admitted envelope. A chain is root
/// first; each key appears once (a repeated key would be charged twice).
pub trait Budgets: Send + Sync {
    /// Checks every level; on success a `SpawnChild` takes a slot at every
    /// level. A refusal changes nothing.
    fn admit(&self, chain: &[BudgetLevel], charge: Charge, now_ms: u64) -> Result<(), Refusal>;
    /// Adds tokens a turn used to every level.
    fn record_tokens(&self, chain: &[BudgetLevel], tokens: u64);
    /// Gives back the child slot a `SpawnChild` took.
    fn child_done(&self, chain: &[BudgetLevel]);
}

#[derive(Clone, Copy, Debug)]
struct Usage {
    tokens: u64,
    /// The wall clock starts at the first successful `admit`, never at
    /// `record_tokens`.
    first_ms: Option<u64>,
    children: u32,
    expires_ms: u64,
}

impl Usage {
    fn new(expires_ms: u64) -> Usage {
        Usage {
            tokens: 0,
            first_ms: None,
            children: 0,
            expires_ms,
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

/// Budgets kept in memory for this server's life: for tests and single
/// runs. Everything is forgotten on restart; durable budgets implement the
/// same trait from the log. A level with `expires_ms == u64::MAX` is never
/// pruned, so callers must not map "no expiry" to `u64::MAX` for grants
/// that come and go, or usage grows for the server's life.
#[derive(Debug, Default)]
pub struct MemoryBudgets {
    state: Mutex<State>,
}

impl MemoryBudgets {
    pub fn new() -> MemoryBudgets {
        MemoryBudgets::default()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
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

impl Budgets for MemoryBudgets {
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
