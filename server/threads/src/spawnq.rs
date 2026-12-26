//! Spawns over the parent's concurrency cap wait here (spec 10.1:
//! waiting replaces refusing). Bounded like a mailbox.

use std::collections::VecDeque;

use crate::msg::{SpawnChild, ThreadKind};

pub struct SpawnQueue {
    waiting: VecDeque<SpawnChild>,
    cap: usize,
}

impl SpawnQueue {
    /// A queue that holds at most `cap` spawns (`[limits] mailbox`). A zero
    /// cap is read as one, so a spawn over the concurrency cap still waits.
    pub fn new(cap: usize) -> SpawnQueue {
        SpawnQueue {
            waiting: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    /// Adds `spawn` at the back and gives the new depth. Hands the spawn
    /// back when the queue is full or the same kind and id already waits.
    // The refused spawn comes back by value (the plan's interface) so the
    // caller can build its coded error from it; a refusal is rare, so the
    // large `Err` costs nothing worth a `Box`. Same call as wire's inbox.
    #[allow(clippy::result_large_err)]
    pub fn push(&mut self, spawn: SpawnChild) -> Result<usize, SpawnChild> {
        if self.waiting.len() >= self.cap || self.contains(spawn.kind, &spawn.id) {
            return Err(spawn);
        }
        self.waiting.push_back(spawn);
        Ok(self.waiting.len())
    }

    /// The oldest waiting spawn.
    pub fn pop(&mut self) -> Option<SpawnChild> {
        self.waiting.pop_front()
    }

    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub fn contains(&self, kind: ThreadKind, id: &str) -> bool {
        self.waiting.iter().any(|s| s.kind == kind && s.id == id)
    }

    /// Every waiting spawn, oldest first; the queue is empty afterwards.
    pub fn drain(&mut self) -> Vec<SpawnChild> {
        self.waiting.drain(..).collect()
    }
}
