//! First-wins prompt book (spec 9.3): the server never blocks on a
//! client; any client may answer, the first answer wins, and a prompt
//! nobody answers times out. Pure: the desk feeds it nodes and time.

use std::collections::{BTreeMap, HashMap, VecDeque};

use h7_kernel::Address;
use h7_services_api::pb::intents::AskForm;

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

/// Why an answer does not fit its prompt.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BadAnswer {
    #[error("a multi answer is a JSON list of ids")]
    NotAList,
    #[error("{0:?} is not one of the prompt's choices")]
    NotAChoice(String),
    #[error("the prompt's pattern is not a regex H7 reads: {0}")]
    BadPattern(String),
    #[error("the answer does not match the pattern {0}")]
    NoMatch(String),
}

/// Checks a client's answer against the open prompt (plugin API v3 9.1):
/// a multi answer is a JSON list of the prompt's choices, and an answer to
/// a prompt with a pattern matches it as a whole. A client checks both
/// before it sends, so an answer refused here came from one that did not.
/// `form` and `pattern` are the Prompt node's props; `choices` its ids,
/// None for a paged ask (its `source` is set), whose ids only the client
/// and the plugin see.
pub fn check_answer(
    form: Option<i64>,
    choices: Option<&[&str]>,
    pattern: Option<&str>,
    answer: &str,
) -> Result<(), BadAnswer> {
    if form == Some(i64::from(AskForm::Multi as i32)) {
        let ids: Vec<String> = serde_json::from_str(answer).map_err(|_| BadAnswer::NotAList)?;
        if let Some(choices) = choices
            && let Some(id) = ids.iter().find(|id| !choices.contains(&id.as_str()))
        {
            return Err(BadAnswer::NotAChoice(id.clone()));
        }
    }
    if let Some(pattern) = pattern {
        let re = regex_lite::Regex::new(&format!("^(?:{pattern})$"))
            .map_err(|e| BadAnswer::BadPattern(e.to_string()))?;
        if !re.is_match(answer) {
            return Err(BadAnswer::NoMatch(pattern.to_string()));
        }
    }
    Ok(())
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
    /// `order` holds the same addresses as `decided`, oldest first.
    decided: HashMap<Address, Outcome>,
    order: VecDeque<Address>,
    cap: usize,
    outbox: VecDeque<Decided<A>>,
}

impl<A: Clone> PromptBook<A> {
    pub fn new(decided_cap: usize) -> PromptBook<A> {
        PromptBook {
            open: BTreeMap::new(),
            decided: HashMap::new(),
            order: VecDeque::new(),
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
    /// a later prompt at the same address. Its `order` entry goes too,
    /// so a closed decision never holds one of the `cap` slots. O(cap).
    pub fn close(&mut self, addr: &Address) {
        self.open.remove(addr);
        if self.decided.remove(addr).is_some() {
            self.order.retain(|a| a != addr);
        }
        self.outbox.retain(|d| d.prompt != *addr);
    }

    /// Remembers the last `cap` decisions. Never called for an address
    /// already in `decided`: `open` refuses it and `answer` returns early.
    fn remember(&mut self, addr: Address, outcome: Outcome) {
        self.decided.insert(addr.clone(), outcome);
        self.order.push_back(addr);
        while self.decided.len() > self.cap {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            self.decided.remove(&old);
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
            Some(Outcome::Answered) => return Answer::AlreadyAnswered,
            Some(Outcome::TimedOut) => return Answer::Expired,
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

    /// Could not send it now: it goes back to the front. Call it only
    /// right after the failed send. If the prompt was closed between
    /// `pop` and `unpop`, the old reply is queued again and can reach a
    /// later prompt at the same address.
    pub fn unpop(&mut self, d: Decided<A>) {
        self.outbox.push_front(d);
    }

    /// True when an answer now would be taken: the prompt is open and
    /// its deadline has not passed.
    pub fn takes_answer(&self, addr: &Address, now_ms: u64) -> bool {
        self.open.get(addr).is_some_and(|p| now_ms < p.deadline_ms)
    }

    pub fn is_open(&self, addr: &Address) -> bool {
        self.open.contains_key(addr)
    }

    pub fn open_count(&self) -> usize {
        self.open.len()
    }
}
