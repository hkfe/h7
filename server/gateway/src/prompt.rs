//! First-wins prompt book (spec 9.3): the server never blocks on a
//! client; any client may answer, the first answer wins, and a prompt
//! nobody answers times out. Pure: the desk feeds it nodes and time.

use std::collections::{BTreeMap, HashMap, VecDeque};

use h7_kernel::Address;

/// A prompt node the tree shows as open, waiting for an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPrompt {
    pub addr: Address,
    pub owner: Address,
    pub deadline_ms: u64,
}

/// What a client's answer did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// This answer was first: it goes to `owner`.
    Won { owner: Address },
    /// Another client answered first.
    AlreadyAnswered,
    /// The prompt timed out before this answer.
    Expired,
    /// No such open prompt here.
    Unknown,
}

/// A decision waiting to be sent to the prompt's owner.
#[derive(Clone, Debug, PartialEq)]
pub struct Decided<A> {
    pub prompt: Address,
    pub owner: Address,
    pub answer: Option<A>,
    pub by: Option<Address>,
    pub timed_out: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Answered,
    TimedOut,
}

/// Open prompts, the decisions remembered until their owners close
/// them (bounded, oldest forgotten first), and the decisions not yet
/// sent.
pub struct PromptBook<A> {
    open: BTreeMap<Address, OpenPrompt>,
    /// Each decision carries the generation it was made in, so a stale
    /// `order` entry left by `close` never evicts a later decision at
    /// the same address.
    decided: HashMap<Address, (Outcome, u64)>,
    order: VecDeque<(Address, u64)>,
    next_gen: u64,
    cap: usize,
    outbox: VecDeque<Decided<A>>,
}

impl<A: Clone> PromptBook<A> {
    pub fn new(decided_cap: usize) -> PromptBook<A> {
        PromptBook {
            open: BTreeMap::new(),
            decided: HashMap::new(),
            order: VecDeque::new(),
            next_gen: 0,
            cap: decided_cap.max(1),
            outbox: VecDeque::new(),
        }
    }

    /// Tracks an open prompt node. Returns false when it was already
    /// decided here and is waiting for its owner to close it.
    /// Re-feeding a prompt that is still open replaces its owner and
    /// deadline (the desk re-feeds nodes as the tree changes).
    pub fn open(&mut self, p: OpenPrompt) -> bool {
        if self.decided.contains_key(&p.addr) {
            return false;
        }
        self.open.insert(p.addr.clone(), p);
        true
    }

    /// The owner closed the prompt (the tree says so): forget it, and
    /// drop any decision for it not yet sent, so a reply never reaches
    /// a later prompt at the same address.
    pub fn close(&mut self, addr: &Address) {
        self.open.remove(addr);
        self.decided.remove(addr);
        self.outbox.retain(|d| d.prompt != *addr);
    }

    fn is_live(&self, addr: &Address, generation: u64) -> bool {
        self.decided
            .get(addr)
            .is_some_and(|(_, g)| *g == generation)
    }

    /// Remembers the last `cap` live decisions. Entries `close` left
    /// stale in `order` never count against the cap and are compacted
    /// away once `order` grows past twice the cap.
    fn remember(&mut self, addr: Address, outcome: Outcome) {
        let generation = self.next_gen;
        self.next_gen = self.next_gen.wrapping_add(1);
        self.decided.insert(addr.clone(), (outcome, generation));
        self.order.push_back((addr, generation));
        while self.decided.len() > self.cap {
            let Some((old, old_gen)) = self.order.pop_front() else {
                break;
            };
            if self.is_live(&old, old_gen) {
                self.decided.remove(&old);
            }
        }
        if self.order.len() > self.cap.saturating_mul(2) {
            let decided = &self.decided;
            self.order
                .retain(|(addr, g)| decided.get(addr).is_some_and(|(_, live)| live == g));
        }
    }

    fn time_out(&mut self, p: OpenPrompt) {
        self.remember(p.addr.clone(), Outcome::TimedOut);
        self.outbox.push_back(Decided {
            prompt: p.addr,
            owner: p.owner,
            answer: None,
            by: None,
            timed_out: true,
        });
    }

    /// A client's answer. The first one before the deadline wins.
    pub fn answer(&mut self, addr: &Address, by: &Address, answer: A, now_ms: u64) -> Answer {
        match self.decided.get(addr) {
            Some((Outcome::Answered, _)) => return Answer::AlreadyAnswered,
            Some((Outcome::TimedOut, _)) => return Answer::Expired,
            None => {}
        }
        let Some(p) = self.open.remove(addr) else {
            return Answer::Unknown;
        };
        if now_ms >= p.deadline_ms {
            self.time_out(p);
            return Answer::Expired;
        }
        let owner = p.owner.clone();
        self.remember(p.addr.clone(), Outcome::Answered);
        self.outbox.push_back(Decided {
            prompt: p.addr,
            owner: p.owner,
            answer: Some(answer),
            by: Some(by.clone()),
            timed_out: false,
        });
        Answer::Won { owner }
    }

    /// Decides every open prompt whose deadline is at or before
    /// `now_ms` as timed out. Returns how many.
    pub fn expire(&mut self, now_ms: u64) -> usize {
        let due: Vec<Address> = self
            .open
            .values()
            .filter(|p| p.deadline_ms <= now_ms)
            .map(|p| p.addr.clone())
            .collect();
        for addr in &due {
            if let Some(p) = self.open.remove(addr) {
                self.time_out(p);
            }
        }
        due.len()
    }

    /// The earliest deadline among open prompts.
    pub fn next_deadline(&self) -> Option<u64> {
        self.open.values().map(|p| p.deadline_ms).min()
    }

    /// The next decision to send to its owner.
    pub fn pop(&mut self) -> Option<Decided<A>> {
        self.outbox.pop_front()
    }

    /// Could not send it now: it goes back to the front.
    pub fn unpop(&mut self, d: Decided<A>) {
        self.outbox.push_front(d);
    }

    pub fn is_open(&self, addr: &Address) -> bool {
        self.open.contains_key(addr)
    }

    pub fn open_count(&self) -> usize {
        self.open.len()
    }
}
