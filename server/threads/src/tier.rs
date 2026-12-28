//! The limits keeper's book of live threads (spec 7.3, Decision 10).
//! Pure: the keeper feeds it tier events and memory readings and acts on
//! its plans.

use std::collections::{HashMap, HashSet};

use h7_kernel::Address;

use crate::signals::TierEvent;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TierEntry {
    pub user_facing: bool,
    pub hot: bool,
    pub busy: bool,
    pub cooling: bool,
    pub parking: bool,
    pub last_active_ms: u64,
    pub mem_bytes: u64,
    pub pid: Option<u32>,
    pub spawns_waiting: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TierAction {
    Cool(Address),
    Park(Address),
}

#[derive(Debug, Default, PartialEq)]
pub struct TierPlan {
    pub actions: Vec<TierAction>,
    pub over_budget: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TierCounts {
    pub hot: u32,
    pub warm: u32,
    pub parked: u32,
    pub hot_bytes: u64,
    pub spawns_waiting: u32,
}

/// Live threads (hot or warm) and the threads parked since this server
/// started. A parked thread leaves `live` and is counted in `parked` until
/// it wakes; events that arrive for it after `Parked` (the actor's last
/// words racing the park) are ignored, so it is never counted twice.
#[derive(Default)]
pub struct TierBook {
    live: HashMap<Address, TierEntry>,
    parked: HashSet<Address>,
}

fn saturating_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl TierBook {
    pub fn new() -> TierBook {
        TierBook::default()
    }

    fn entry(&mut self, thread: &Address, now_ms: u64) -> &mut TierEntry {
        self.live
            .entry(thread.clone())
            .or_insert_with(|| TierEntry {
                last_active_ms: now_ms,
                ..TierEntry::default()
            })
    }

    /// The live entry for a thread that is not parked; `None` for a parked
    /// one (only `Woke` and `Heated` bring a parked thread back).
    fn unparked(&mut self, thread: &Address, now_ms: u64) -> Option<&mut TierEntry> {
        if self.parked.contains(thread) {
            return None;
        }
        Some(self.entry(thread, now_ms))
    }

    pub fn apply(&mut self, event: &TierEvent, now_ms: u64) {
        match event {
            TierEvent::Woke {
                thread,
                user_facing,
            } => {
                // `Woke` always means "live without a session" (create,
                // restart, refused park): a session the book still holds
                // was lost with the old actor, so drop it.
                self.parked.remove(thread);
                let e = self.entry(thread, now_ms);
                e.user_facing = *user_facing;
                e.hot = false;
                e.busy = false;
                e.cooling = false;
                e.parking = false;
                e.pid = None;
                e.mem_bytes = 0;
                e.last_active_ms = now_ms;
            }
            TierEvent::Heated {
                thread,
                user_facing,
                pid,
            } => {
                self.parked.remove(thread);
                let e = self.entry(thread, now_ms);
                e.user_facing = *user_facing;
                e.hot = true;
                e.cooling = false;
                e.parking = false;
                e.pid = *pid;
                e.last_active_ms = now_ms;
            }
            TierEvent::Active { thread } => {
                if let Some(e) = self.unparked(thread, now_ms) {
                    e.last_active_ms = now_ms;
                }
            }
            TierEvent::Busy { thread, busy } => {
                if let Some(e) = self.unparked(thread, now_ms) {
                    e.busy = *busy;
                    e.last_active_ms = now_ms;
                }
            }
            TierEvent::Cooled { thread } => {
                if let Some(e) = self.unparked(thread, now_ms) {
                    e.hot = false;
                    e.cooling = false;
                    e.busy = false;
                    e.pid = None;
                    e.mem_bytes = 0;
                }
            }
            TierEvent::Parked { thread } => {
                self.live.remove(thread);
                self.parked.insert(thread.clone());
            }
            TierEvent::SpawnsWaiting { thread, waiting } => {
                if let Some(e) = self.unparked(thread, now_ms) {
                    e.spawns_waiting = *waiting;
                }
            }
        }
    }

    /// Records a memory reading; ignored for a thread that is not live.
    pub fn set_memory(&mut self, thread: &Address, bytes: u64) {
        if let Some(e) = self.live.get_mut(thread) {
            e.mem_bytes = bytes;
        }
    }

    /// Hot threads and their process ids (the keeper measures these).
    pub fn hot(&self) -> Vec<(Address, Option<u32>)> {
        self.live
            .iter()
            .filter(|(_, e)| e.hot)
            .map(|(a, e)| (a.clone(), e.pid))
            .collect()
    }

    pub fn get(&self, thread: &Address) -> Option<&TierEntry> {
        self.live.get(thread)
    }

    /// A thread being parked stays warm here until its `Parked` arrives.
    pub fn counts(&self) -> TierCounts {
        let mut c = TierCounts {
            parked: saturating_u32(self.parked.len()),
            ..TierCounts::default()
        };
        for e in self.live.values() {
            if e.hot {
                c.hot = c.hot.saturating_add(1);
                c.hot_bytes = c.hot_bytes.saturating_add(e.mem_bytes);
            } else {
                c.warm = c.warm.saturating_add(1);
            }
            c.spawns_waiting = c
                .spawns_waiting
                .saturating_add(saturating_u32(e.spawns_waiting));
        }
        c
    }

    fn hot_ancestor(&self, thread: &Address) -> bool {
        let mut at = thread.parent();
        while let Some(p) = at {
            if self.live.get(&p).is_some_and(|e| e.hot) {
                return true;
            }
            at = p.parent();
        }
        false
    }

    /// What to cool and park now. Chosen entries are marked `cooling` or
    /// `parking`, so the next plan does not choose them again.
    ///
    /// Over `budget_bytes`, hot threads that are not busy and not already
    /// cooling are cooled, background before user-facing, least recently
    /// active first, until the projected hot bytes fit; `over_budget` says
    /// they still do not. Beyond `warm_max` warm threads, the least
    /// recently active warm threads that are not busy, not parking and
    /// have no hot ancestor are parked.
    pub fn plan(&mut self, budget_bytes: u64, warm_max: usize) -> TierPlan {
        let mut plan = TierPlan::default();
        let mut hot_bytes = self
            .live
            .values()
            .filter(|e| e.hot && !e.cooling)
            .fold(0u64, |s, e| s.saturating_add(e.mem_bytes));
        if hot_bytes > budget_bytes {
            let mut cands: Vec<(bool, u64, Address)> = self
                .live
                .iter()
                .filter(|(_, e)| e.hot && !e.busy && !e.cooling)
                .map(|(a, e)| (e.user_facing, e.last_active_ms, a.clone()))
                .collect();
            cands.sort();
            for (_, _, addr) in cands {
                if hot_bytes <= budget_bytes {
                    break;
                }
                if let Some(e) = self.live.get_mut(&addr) {
                    hot_bytes = hot_bytes.saturating_sub(e.mem_bytes);
                    e.cooling = true;
                    plan.actions.push(TierAction::Cool(addr));
                }
            }
            plan.over_budget = hot_bytes > budget_bytes;
        }
        let warm = self.live.values().filter(|e| !e.hot && !e.parking).count();
        if warm > warm_max {
            let mut cands: Vec<(u64, Address)> = self
                .live
                .iter()
                .filter(|(_, e)| !e.hot && !e.busy && !e.parking)
                .map(|(a, e)| (e.last_active_ms, a.clone()))
                .collect();
            cands.sort();
            let any_hot = self.live.values().any(|e| e.hot);
            let mut chosen = Vec::new();
            for (_, addr) in cands {
                if chosen.len() == warm - warm_max {
                    break;
                }
                if any_hot && self.hot_ancestor(&addr) {
                    continue;
                }
                chosen.push(addr);
            }
            for addr in chosen {
                if let Some(e) = self.live.get_mut(&addr) {
                    e.parking = true;
                }
                plan.actions.push(TierAction::Park(addr));
            }
        }
        plan
    }
}
