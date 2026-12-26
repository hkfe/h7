#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Model and race tests for the first-wins prompt book (Plan 8 Task 6).
//!
//! Part A drives a `PromptBook` with random sequences of open, answer,
//! expire, close, pop and unpop over up to 6 prompts and checks every
//! result against a small reference model. Part B answers one prompt from
//! 16 threads at once, some past the deadline and some running `expire`,
//! and checks that exactly one decision comes out.
//!
//! Knobs: `PROPTEST_CASES` (default 256) for Part A,
//! `H7_PROMPT_RACE_ITERS` (default 10000) for Part B.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;

use h7_gateway::prompt::{Answer, Decided, OpenPrompt, PromptBook};
use h7_kernel::Address;
use proptest::prelude::*;

const PROMPTS: u8 = 6;
const CLIENTS: u8 = 8;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

/// The owner of prompt `p` is its parent thread (three threads share the
/// six prompts, so one owner has several open at once).
fn owner(p: u8) -> Address {
    a(&format!("h7://you/laptop/thread/{}", p % 3))
}

fn prompt(p: u8) -> Address {
    a(&format!("h7://you/laptop/thread/{}/prompt/{p}", p % 3))
}

fn client(c: u8) -> Address {
    a(&format!("h7://you/laptop/client/c{c}"))
}

// ---------------------------------------------------------------------------
// Part A: reference model
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Answered,
    TimedOut,
}

/// What the book should do, written as plainly as possible.
///
/// `memory` holds the decided prompts the book still remembers, oldest
/// first, each address at most once. It never holds more than `cap`
/// entries; closing a prompt removes it.
struct Model {
    cap: usize,
    open: BTreeMap<Address, OpenPrompt>,
    memory: VecDeque<(Address, Outcome)>,
    outbox: VecDeque<Decided<u32>>,
    /// Decisions made so far (every one must be delivered exactly once).
    made: usize,
}

impl Model {
    fn new(cap: usize) -> Model {
        Model {
            cap: cap.max(1),
            open: BTreeMap::new(),
            memory: VecDeque::new(),
            outbox: VecDeque::new(),
            made: 0,
        }
    }

    fn remembered(&self, addr: &Address) -> Option<Outcome> {
        self.memory.iter().find(|(x, _)| x == addr).map(|(_, o)| *o)
    }

    fn remember(&mut self, addr: Address, outcome: Outcome) {
        self.memory.retain(|(x, _)| *x != addr);
        self.memory.push_back((addr, outcome));
        while self.memory.len() > self.cap {
            self.memory.pop_front();
        }
    }

    fn decide(&mut self, p: OpenPrompt, answer: Option<(Address, u32)>) {
        let outcome = if answer.is_some() {
            Outcome::Answered
        } else {
            Outcome::TimedOut
        };
        self.remember(p.addr.clone(), outcome);
        let (by, answer) = match answer {
            Some((by, v)) => (Some(by), Some(v)),
            None => (None, None),
        };
        self.outbox.push_back(Decided {
            prompt: p.addr,
            owner: p.owner,
            answer,
            by,
            timed_out: outcome == Outcome::TimedOut,
        });
        self.made += 1;
    }

    fn open(&mut self, p: OpenPrompt) -> bool {
        if self.remembered(&p.addr).is_some() {
            return false;
        }
        self.open.insert(p.addr.clone(), p);
        true
    }

    fn close(&mut self, addr: &Address) {
        self.open.remove(addr);
        self.memory.retain(|(x, _)| x != addr);
    }

    fn answer(&mut self, addr: &Address, by: &Address, v: u32, now: u64) -> Answer {
        match self.remembered(addr) {
            Some(Outcome::Answered) => return Answer::AlreadyAnswered,
            Some(Outcome::TimedOut) => return Answer::Expired,
            None => {}
        }
        let Some(p) = self.open.remove(addr) else {
            return Answer::Unknown;
        };
        if now >= p.deadline_ms {
            self.decide(p, None);
            return Answer::Expired;
        }
        let owner = p.owner.clone();
        self.decide(p, Some((by.clone(), v)));
        Answer::Won { owner }
    }

    fn expire(&mut self, now: u64) -> usize {
        let due: Vec<Address> = self
            .open
            .values()
            .filter(|p| p.deadline_ms <= now)
            .map(|p| p.addr.clone())
            .collect();
        for addr in &due {
            let p = self.open.remove(addr).unwrap();
            self.decide(p, None);
        }
        due.len()
    }

    fn next_deadline(&self) -> Option<u64> {
        self.open.values().map(|p| p.deadline_ms).min()
    }
}

#[derive(Clone, Debug)]
enum Op {
    /// Open prompt `p` with a deadline `delta` ms after now.
    Open {
        p: u8,
        delta: u64,
    },
    /// Client `c` answers prompt `p` after `advance` ms.
    Answer {
        p: u8,
        c: u8,
        advance: u64,
    },
    /// Time out everything due after `advance` ms.
    Expire {
        advance: u64,
    },
    Close {
        p: u8,
    },
    Pop,
    /// Put the most recently delivered decision back.
    Unpop,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..PROMPTS, 0u64..40).prop_map(|(p, delta)| Op::Open { p, delta }),
        4 => (0..PROMPTS, 1..=CLIENTS, 0u64..15).prop_map(|(p, c, advance)| Op::Answer { p, c, advance }),
        2 => (0u64..30).prop_map(|advance| Op::Expire { advance }),
        2 => (0..PROMPTS).prop_map(|p| Op::Close { p }),
        3 => Just(Op::Pop),
        1 => Just(Op::Unpop),
    ]
}

fn check_views(book: &PromptBook<u32>, model: &Model) -> Result<(), TestCaseError> {
    prop_assert_eq!(book.open_count(), model.open.len(), "open_count");
    prop_assert_eq!(
        book.next_deadline(),
        model.next_deadline(),
        "next_deadline is the minimum open deadline"
    );
    for p in 0..PROMPTS {
        prop_assert_eq!(
            book.is_open(&prompt(p)),
            model.open.contains_key(&prompt(p)),
            "is_open({})",
            p
        );
    }
    Ok(())
}

fn run_model(cap: usize, ops: &[Op]) -> Result<(), TestCaseError> {
    let mut book: PromptBook<u32> = PromptBook::new(cap);
    let mut model = Model::new(cap);
    let mut now: u64 = 0;
    let mut delivered: Vec<Decided<u32>> = Vec::new();

    for (i, op) in ops.iter().enumerate() {
        let v = i as u32;
        match op {
            Op::Open { p, delta } => {
                let o = OpenPrompt {
                    addr: prompt(*p),
                    owner: owner(*p),
                    deadline_ms: now + delta,
                };
                let was_open = model.open.get(&o.addr).cloned();
                let want = model.open(o.clone());
                let got = book.open(o);
                prop_assert_eq!(got, want, "step {}: {:?}", i, op);
                if !want {
                    // Decided and not closed: the prompt must stay decided.
                    prop_assert!(was_open.is_none());
                    prop_assert!(
                        !book.is_open(&prompt(*p)),
                        "step {}: open on a decided prompt reopened it",
                        i
                    );
                }
            }
            Op::Answer { p, c, advance } => {
                now += advance;
                let want = model.answer(&prompt(*p), &client(*c), v, now);
                let got = book.answer(&prompt(*p), &client(*c), v, now);
                prop_assert_eq!(got, want, "step {} at {}ms: {:?}", i, now, op);
            }
            Op::Expire { advance } => {
                now += advance;
                let want = model.expire(now);
                let got = book.expire(now);
                prop_assert_eq!(got, want, "step {} at {}ms: expire", i, now);
            }
            Op::Close { p } => {
                model.close(&prompt(*p));
                book.close(&prompt(*p));
            }
            Op::Pop => {
                let want = model.outbox.pop_front();
                let got = book.pop();
                prop_assert_eq!(&got, &want, "step {}: pop", i);
                if let Some(d) = got {
                    delivered.push(d);
                }
            }
            Op::Unpop => {
                if let Some(d) = delivered.pop() {
                    model.outbox.push_front(d.clone());
                    book.unpop(d);
                }
            }
        }
        check_views(&book, &model)?;
    }

    // Drain: every decision ever made reaches its owner exactly once.
    while let Some(want) = model.outbox.pop_front() {
        let got = book.pop();
        prop_assert_eq!(got.as_ref(), Some(&want), "drain");
        delivered.push(want);
    }
    prop_assert_eq!(book.pop(), None, "nothing left after the drain");
    prop_assert_eq!(delivered.len(), model.made, "each decision delivered once");
    for d in &delivered {
        prop_assert_eq!(
            d.timed_out,
            d.answer.is_none(),
            "timed_out iff no answer: {:?}",
            d
        );
        prop_assert_eq!(
            d.answer.is_none(),
            d.by.is_none(),
            "answer and by together: {:?}",
            d
        );
        prop_assert_eq!(
            &d.owner,
            &d.prompt.parent().unwrap(),
            "decision goes to the prompt's owner"
        );
    }
    Ok(())
}

proptest! {
    #[test]
    fn prompt_book_matches_the_model(cap in 1usize..5, ops in prop::collection::vec(op(), 1..120)) {
        run_model(cap, &ops)?;
    }
}

// Shrunk cases found by the model, kept as plain regression tests.

/// A prompt decided, closed, reopened and decided again must not leave a
/// stale slot in the decided memory that later evicts it early: with room
/// for 2 decisions, P0 and P1 both stay remembered.
#[test]
fn a_reopened_prompt_keeps_its_decided_slot() {
    let mut b: PromptBook<u32> = PromptBook::new(2);
    let open = |b: &mut PromptBook<u32>, p: u8| {
        b.open(OpenPrompt {
            addr: prompt(p),
            owner: owner(p),
            deadline_ms: 100,
        })
    };
    assert!(open(&mut b, 0));
    assert_eq!(
        b.answer(&prompt(0), &client(1), 1, 10),
        Answer::Won { owner: owner(0) }
    );
    b.close(&prompt(0));
    assert!(open(&mut b, 0), "closed: a new prompt at the same address");
    assert_eq!(
        b.answer(&prompt(0), &client(2), 2, 20),
        Answer::Won { owner: owner(0) }
    );
    assert!(open(&mut b, 1));
    assert_eq!(
        b.answer(&prompt(1), &client(3), 3, 30),
        Answer::Won { owner: owner(1) }
    );
    // Two decisions held, cap is two: P0 is still decided and not closed.
    assert_eq!(
        b.answer(&prompt(0), &client(4), 4, 40),
        Answer::AlreadyAnswered
    );
    assert!(!open(&mut b, 0), "decided and not closed: must not reopen");
    let mut n = 0;
    while b.pop().is_some() {
        n += 1;
    }
    assert_eq!(n, 3, "three decisions, no fourth from a reopened prompt");
}

/// A closed decision must not keep a slot in the decided memory: with
/// room for 2, deciding P0 and P1, closing P1 and deciding P2 leaves two
/// live decisions (P0, P2), so P0 is still remembered.
#[test]
fn a_closed_decision_does_not_cost_a_live_one_its_slot() {
    let mut b: PromptBook<u32> = PromptBook::new(2);
    let open = |b: &mut PromptBook<u32>, p: u8| {
        b.open(OpenPrompt {
            addr: prompt(p),
            owner: owner(p),
            deadline_ms: 100,
        })
    };
    for p in 0..2 {
        assert!(open(&mut b, p));
        assert_eq!(
            b.answer(&prompt(p), &client(1), 1, 10),
            Answer::Won { owner: owner(p) }
        );
    }
    b.close(&prompt(1));
    assert!(open(&mut b, 2));
    assert_eq!(
        b.answer(&prompt(2), &client(1), 1, 20),
        Answer::Won { owner: owner(2) }
    );
    assert_eq!(
        b.answer(&prompt(0), &client(2), 2, 30),
        Answer::AlreadyAnswered,
        "P0 is decided and not closed"
    );
    assert!(!open(&mut b, 0), "decided and not closed: must not reopen");
}

/// The same, through a timeout: an expired prompt that was closed and
/// reopened must not be forgotten early either.
#[test]
fn a_reopened_timed_out_prompt_keeps_its_decided_slot() {
    let mut b: PromptBook<u32> = PromptBook::new(2);
    let open = |b: &mut PromptBook<u32>, p: u8, d: u64| {
        b.open(OpenPrompt {
            addr: prompt(p),
            owner: owner(p),
            deadline_ms: d,
        })
    };
    assert!(open(&mut b, 0, 10));
    assert_eq!(b.expire(10), 1);
    b.close(&prompt(0));
    assert!(open(&mut b, 0, 20));
    assert_eq!(b.expire(20), 1);
    assert!(open(&mut b, 1, 30));
    assert_eq!(b.expire(30), 1);
    assert_eq!(b.answer(&prompt(0), &client(1), 1, 31), Answer::Expired);
    assert!(
        !open(&mut b, 0, 100),
        "timed out and not closed: must not reopen"
    );
}

// ---------------------------------------------------------------------------
// Part B: 16 threads race on one prompt
// ---------------------------------------------------------------------------

const THREADS: usize = 16;
const DEADLINE: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    OnTime,
    Late,
    Expire,
}

#[derive(Debug)]
enum Res {
    Answer(Answer),
    Expired(usize),
}

struct Round {
    addr: Address,
    roles: [Role; THREADS],
}

fn iters() -> usize {
    std::env::var("H7_PROMPT_RACE_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000)
}

/// Small deterministic generator so a failing round can be replayed.
fn roles_for(round: usize) -> [Role; THREADS] {
    let mut x = (round as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut roles = [Role::OnTime; THREADS];
    for r in roles.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *r = match x % 8 {
            0..=3 => Role::OnTime,
            4 | 5 => Role::Late,
            _ => Role::Expire,
        };
    }
    // Every so often a round with no on-time answer, or with no late
    // party at all, so both extremes are covered.
    match round % 16 {
        5 => roles.iter_mut().for_each(|r| {
            if *r == Role::OnTime {
                *r = Role::Late;
            }
        }),
        11 => roles = [Role::OnTime; THREADS],
        _ => {}
    }
    roles
}

#[test]
fn sixteen_threads_one_decision() {
    let rounds = iters();
    let book: Arc<Mutex<PromptBook<u32>>> = Arc::new(Mutex::new(PromptBook::new(64)));
    let current: Arc<Mutex<Option<Round>>> = Arc::new(Mutex::new(None));
    let results: Arc<Mutex<Vec<(usize, Res)>>> = Arc::new(Mutex::new(Vec::with_capacity(THREADS)));
    let start = Arc::new(Barrier::new(THREADS + 1));
    let end = Arc::new(Barrier::new(THREADS + 1));
    let own = a("h7://you/laptop/thread/race");

    let workers: Vec<_> = (0..THREADS)
        .map(|t| {
            let (book, current, results, start, end) = (
                book.clone(),
                current.clone(),
                results.clone(),
                start.clone(),
                end.clone(),
            );
            let me = a(&format!("h7://you/laptop/client/r{t}"));
            thread::spawn(move || {
                for _ in 0..rounds {
                    start.wait();
                    let (addr, role) = {
                        let g = current.lock().unwrap();
                        let r = g.as_ref().unwrap();
                        (r.addr.clone(), r.roles[t])
                    };
                    let res = match role {
                        Role::OnTime => Res::Answer(book.lock().unwrap().answer(
                            &addr,
                            &me,
                            t as u32,
                            DEADLINE - 1 - t as u64,
                        )),
                        Role::Late => Res::Answer(book.lock().unwrap().answer(
                            &addr,
                            &me,
                            t as u32,
                            DEADLINE + t as u64,
                        )),
                        Role::Expire => {
                            Res::Expired(book.lock().unwrap().expire(DEADLINE + t as u64))
                        }
                    };
                    results.lock().unwrap().push((t, res));
                    end.wait();
                }
            })
        })
        .collect();

    for round in 0..rounds {
        let addr = a(&format!("h7://you/laptop/thread/race/prompt/{round}"));
        let roles = roles_for(round);
        assert!(book.lock().unwrap().open(OpenPrompt {
            addr: addr.clone(),
            owner: own.clone(),
            deadline_ms: DEADLINE
        }));
        *current.lock().unwrap() = Some(Round {
            addr: addr.clone(),
            roles,
        });
        start.wait();
        end.wait();

        let res: Vec<(usize, Res)> = std::mem::take(&mut *results.lock().unwrap());
        assert_eq!(res.len(), THREADS, "round {round}");
        let mut b = book.lock().unwrap();
        let decided = b.pop();
        assert_eq!(
            b.pop(),
            None,
            "round {round}: exactly one decision, {res:?}"
        );
        let d = decided.unwrap_or_else(|| panic!("round {round}: no decision, {res:?}"));
        assert_eq!(d.prompt, addr);
        assert_eq!(d.owner, own);
        assert!(!b.is_open(&addr));
        assert_eq!(b.open_count(), 0);

        let won: Vec<usize> = res
            .iter()
            .filter(|(_, r)| matches!(r, Res::Answer(Answer::Won { .. })))
            .map(|(t, _)| *t)
            .collect();
        let expired_by_sweep: usize = res
            .iter()
            .map(|(_, r)| if let Res::Expired(n) = r { *n } else { 0 })
            .sum();
        assert!(won.len() <= 1, "round {round}: two winners {won:?}");
        assert!(expired_by_sweep <= 1, "round {round}: swept twice, {res:?}");
        assert!(
            !res.iter()
                .any(|(_, r)| matches!(r, Res::Answer(Answer::Unknown))),
            "round {round}: {res:?}"
        );
        if !roles.iter().any(|r| *r != Role::OnTime) {
            assert_eq!(
                won.len(),
                1,
                "round {round}: only on-time answers, one must win"
            );
        }

        if let [w] = won.as_slice() {
            assert_eq!(roles[*w], Role::OnTime, "round {round}: a late answer won");
            assert!(!d.timed_out, "round {round}: {d:?}");
            assert_eq!(d.answer, Some(*w as u32));
            assert_eq!(d.by, Some(a(&format!("h7://you/laptop/client/r{w}"))));
            assert_eq!(expired_by_sweep, 0, "round {round}: answered and swept");
            for (t, r) in &res {
                match r {
                    Res::Answer(Answer::Won { owner }) => assert_eq!(owner, &own),
                    Res::Answer(x) => {
                        assert_eq!(x, &Answer::AlreadyAnswered, "round {round}: thread {t}")
                    }
                    Res::Expired(_) => {}
                }
            }
        } else {
            assert!(
                d.timed_out && d.answer.is_none() && d.by.is_none(),
                "round {round}: {d:?}"
            );
            for (t, r) in &res {
                if let Res::Answer(x) = r {
                    assert_eq!(x, &Answer::Expired, "round {round}: thread {t}");
                }
            }
        }

        b.close(&addr);
        assert_eq!(
            b.answer(&addr, &own, 0, 0),
            Answer::Unknown,
            "round {round}: closed"
        );
        assert_eq!(b.pop(), None);
    }

    for w in workers {
        w.join().unwrap();
    }
}
