#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_gateway::prompt::{Answer, Decided, OpenPrompt, PromptBook};
use h7_kernel::Address;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

const P1: &str = "h7://you/laptop/thread/1/prompt/1";
const OWNER: &str = "h7://you/laptop/thread/1";
const TUI: &str = "h7://you/laptop/client/tui-1";
const DESK: &str = "h7://you/laptop/client/desk-1";

fn prompt(addr: &str, deadline_ms: u64) -> OpenPrompt {
    OpenPrompt {
        addr: a(addr),
        owner: a(OWNER),
        deadline_ms,
    }
}

fn numbered(i: u32) -> String {
    format!("{OWNER}/prompt/{i}")
}

fn book() -> PromptBook<String> {
    let mut b = PromptBook::new(8);
    assert!(b.open(prompt(P1, 1_000)));
    b
}

#[test]
fn the_first_answer_wins() {
    let mut b = book();
    assert_eq!(
        b.answer(&a(P1), &a(TUI), "allow".into(), 10),
        Answer::Won { owner: a(OWNER) }
    );
    assert_eq!(
        b.answer(&a(P1), &a(DESK), "deny".into(), 11),
        Answer::AlreadyAnswered
    );
    assert_eq!(
        b.pop(),
        Some(Decided {
            prompt: a(P1),
            owner: a(OWNER),
            answer: Some("allow".into()),
            by: Some(a(TUI)),
            timed_out: false,
        })
    );
    assert_eq!(b.pop(), None);
    assert!(!b.is_open(&a(P1)));
    assert!(!b.open(prompt(P1, 1_000)), "decided: wait for the owner");
}

#[test]
fn a_prompt_times_out_once() {
    let mut b = book();
    assert_eq!(b.next_deadline(), Some(1_000));
    assert_eq!(b.expire(999), 0);
    assert_eq!(b.expire(1_000), 1);
    assert_eq!(b.expire(5_000), 0);
    let d = b.pop().unwrap();
    assert!(d.timed_out && d.answer.is_none() && d.by.is_none());
    assert_eq!(d.prompt, a(P1));
    assert_eq!(d.owner, a(OWNER));
    assert_eq!(
        b.answer(&a(P1), &a(TUI), "late".into(), 1_001),
        Answer::Expired
    );
    assert_eq!(b.next_deadline(), None);
}

#[test]
fn an_answer_past_the_deadline_is_expired() {
    let mut b = book();
    assert_eq!(
        b.answer(&a(P1), &a(TUI), "late".into(), 1_000),
        Answer::Expired
    );
    assert!(b.pop().unwrap().timed_out);
    assert_eq!(b.pop(), None);
    assert_eq!(
        b.answer(&a(P1), &a(DESK), "later".into(), 1_001),
        Answer::Expired
    );
}

#[test]
fn closing_forgets_and_unknown_prompts_are_unknown() {
    let mut b = book();
    b.answer(&a(P1), &a(TUI), "allow".into(), 10);
    b.close(&a(P1));
    assert_eq!(
        b.answer(&a(P1), &a(DESK), "deny".into(), 11),
        Answer::Unknown
    );
    assert!(
        b.open(prompt(P1, 2_000)),
        "a new prompt at the same address"
    );
    assert_eq!(b.open_count(), 1);
}

#[test]
fn reopening_an_open_prompt_is_idempotent() {
    let mut b = book();
    assert!(b.open(prompt(P1, 3_000)), "the desk re-feeds the node");
    assert_eq!(b.open_count(), 1);
    assert_eq!(b.next_deadline(), Some(3_000));
}

#[test]
fn the_earliest_deadline_is_next() {
    let mut b: PromptBook<String> = PromptBook::new(8);
    b.open(prompt(&numbered(1), 500));
    b.open(prompt(&numbered(2), 200));
    b.open(prompt(&numbered(3), 900));
    assert_eq!(b.next_deadline(), Some(200));
    assert_eq!(b.expire(500), 2);
    assert_eq!(b.next_deadline(), Some(900));
    assert_eq!(b.open_count(), 1);
}

#[test]
fn unsent_decisions_go_back_to_the_front() {
    let mut b: PromptBook<String> = PromptBook::new(8);
    for i in 1..=2 {
        b.open(prompt(&numbered(i), 100));
    }
    b.expire(100);
    let first = b.pop().unwrap();
    assert_eq!(first.prompt, a(&numbered(1)));
    b.unpop(first.clone());
    assert_eq!(b.pop(), Some(first));
    assert_eq!(b.pop().unwrap().prompt, a(&numbered(2)));
    assert_eq!(b.pop(), None);
}

#[test]
fn decisions_are_remembered_up_to_the_cap() {
    let mut b: PromptBook<String> = PromptBook::new(2);
    for i in 1..=3 {
        let p = numbered(i);
        b.open(prompt(&p, 100));
        b.answer(&a(&p), &a(TUI), "x".into(), 1);
    }
    assert_eq!(
        b.answer(&a(&numbered(1)), &a(DESK), "y".into(), 2),
        Answer::Unknown
    );
    assert_eq!(
        b.answer(&a(&numbered(3)), &a(DESK), "y".into(), 2),
        Answer::AlreadyAnswered
    );
}

#[test]
fn a_zero_cap_still_remembers_the_last_decision() {
    let mut b: PromptBook<String> = PromptBook::new(0);
    b.open(prompt(P1, 100));
    b.answer(&a(P1), &a(TUI), "x".into(), 1);
    assert_eq!(
        b.answer(&a(P1), &a(DESK), "y".into(), 2),
        Answer::AlreadyAnswered
    );
}

#[test]
fn a_reopened_prompt_is_not_forgotten_early() {
    let mut b: PromptBook<String> = PromptBook::new(2);
    b.open(prompt(P1, 100));
    b.answer(&a(P1), &a(TUI), "x".into(), 1);
    b.close(&a(P1));
    assert!(b.open(prompt(P1, 200)));
    assert_eq!(
        b.answer(&a(P1), &a(TUI), "x".into(), 2),
        Answer::Won { owner: a(OWNER) }
    );
    let p2 = numbered(2);
    b.open(prompt(&p2, 200));
    b.answer(&a(&p2), &a(TUI), "x".into(), 3);
    assert_eq!(
        b.answer(&a(P1), &a(DESK), "y".into(), 4),
        Answer::AlreadyAnswered,
        "the stale first decision must not evict the second"
    );
    assert!(!b.open(prompt(P1, 300)), "still waiting for the owner");
}

#[test]
fn closing_drops_a_decision_not_yet_sent() {
    let mut b = book();
    b.answer(&a(P1), &a(TUI), "allow".into(), 10);
    b.close(&a(P1));
    assert!(
        b.open(prompt(P1, 2_000)),
        "a new prompt at the same address"
    );
    assert_eq!(b.pop(), None, "the first prompt's reply must not be sent");
    assert_eq!(
        b.answer(&a(P1), &a(DESK), "deny".into(), 11),
        Answer::Won { owner: a(OWNER) }
    );
    assert_eq!(b.pop().unwrap().answer, Some("deny".into()));
    assert_eq!(b.pop(), None);
}

#[test]
fn closing_keeps_decisions_for_other_prompts() {
    let mut b: PromptBook<String> = PromptBook::new(8);
    for i in 1..=2 {
        b.open(prompt(&numbered(i), 100));
        b.answer(&a(&numbered(i)), &a(TUI), "x".into(), 1);
    }
    b.close(&a(&numbered(1)));
    assert_eq!(b.pop().unwrap().prompt, a(&numbered(2)));
    assert_eq!(b.pop(), None);
}

#[test]
fn closing_an_undecided_prompt_forgets_it() {
    let mut b = book();
    b.close(&a(P1));
    assert!(!b.is_open(&a(P1)));
    assert_eq!(b.open_count(), 0);
    assert_eq!(b.next_deadline(), None);
    assert_eq!(b.expire(5_000), 0);
    assert_eq!(
        b.answer(&a(P1), &a(TUI), "allow".into(), 10),
        Answer::Unknown
    );
    assert_eq!(b.pop(), None);
}

#[test]
fn answering_a_never_opened_prompt_is_unknown() {
    let mut b: PromptBook<String> = PromptBook::new(8);
    assert_eq!(
        b.answer(&a(P1), &a(TUI), "allow".into(), 10),
        Answer::Unknown
    );
    assert_eq!(b.pop(), None);
    assert!(
        b.open(prompt(P1, 1_000)),
        "an unknown answer leaves no trace"
    );
}

#[test]
fn closed_decisions_do_not_count_against_the_cap() {
    let mut b: PromptBook<String> = PromptBook::new(2);
    let (pb, pa, pc) = (numbered(1), numbered(2), numbered(3));
    for p in [&pb, &pa] {
        b.open(prompt(p, 100));
        b.answer(&a(p), &a(TUI), "x".into(), 1);
    }
    b.close(&a(&pa));
    b.open(prompt(&pc, 100));
    b.answer(&a(&pc), &a(TUI), "x".into(), 1);
    assert_eq!(
        b.answer(&a(&pb), &a(DESK), "y".into(), 2),
        Answer::AlreadyAnswered,
        "two live decisions fit a cap of two"
    );
    assert_eq!(
        b.answer(&a(&pc), &a(DESK), "y".into(), 2),
        Answer::AlreadyAnswered
    );
}

#[test]
fn many_close_cycles_keep_the_cap_working() {
    let mut b: PromptBook<String> = PromptBook::new(2);
    let keep = numbered(0);
    b.open(prompt(&keep, 100));
    b.answer(&a(&keep), &a(TUI), "x".into(), 1);
    for _ in 0..50 {
        b.open(prompt(P1, 100));
        b.answer(&a(P1), &a(TUI), "x".into(), 1);
        b.close(&a(P1));
    }
    assert_eq!(
        b.answer(&a(&keep), &a(DESK), "y".into(), 2),
        Answer::AlreadyAnswered,
        "stale entries never evict a live decision"
    );
    for i in 1..=2 {
        let p = numbered(10 + i);
        b.open(prompt(&p, 100));
        b.answer(&a(&p), &a(TUI), "x".into(), 1);
    }
    assert_eq!(
        b.answer(&a(&keep), &a(DESK), "y".into(), 2),
        Answer::Unknown,
        "the oldest live decision goes first"
    );
}
