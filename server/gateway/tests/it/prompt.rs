#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_gateway::codec::pb::intents::AskForm;
use h7_gateway::prompt::{Answer, Decided, OpenPrompt, PromptBook, check_answer};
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
fn closing_a_decided_prompt_forgets_it() {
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

/// The book remembers the last `cap` decisions (a cap of 0 acts as 1):
/// older ones are forgotten and answer `Unknown`.
#[test]
fn decisions_are_remembered_up_to_the_cap() {
    /// (cap, decisions made, (prompt, expected answer)...)
    type Row<'a> = (usize, u32, &'a [(u32, Answer)]);
    let cases: [Row; 2] = [
        (2, 3, &[(1, Answer::Unknown), (3, Answer::AlreadyAnswered)]),
        (0, 2, &[(1, Answer::Unknown), (2, Answer::AlreadyAnswered)]),
    ];
    for (cap, made, want) in cases {
        let mut b: PromptBook<String> = PromptBook::new(cap);
        for i in 1..=made {
            let p = numbered(i);
            b.open(prompt(&p, 100));
            b.answer(&a(&p), &a(TUI), "x".into(), 1);
        }
        for (i, answer) in want {
            assert_eq!(
                b.answer(&a(&numbered(*i)), &a(DESK), "y".into(), 2),
                *answer,
                "cap {cap}, prompt {i}"
            );
        }
    }
}

/// How a prompt gets decided in the table tests below.
#[derive(Clone, Copy, Debug)]
enum Decide {
    Answered,
    TimedOut,
}

/// Opens `addr` with a deadline at `now + 10` and decides it.
fn open_and_decide(b: &mut PromptBook<String>, addr: &str, how: Decide, now: u64) {
    assert!(b.open(prompt(addr, now + 10)), "{addr} opens");
    match how {
        Decide::Answered => assert_eq!(
            b.answer(&a(addr), &a(TUI), "x".into(), now),
            Answer::Won { owner: a(OWNER) }
        ),
        Decide::TimedOut => assert_eq!(b.expire(now + 10), 1),
    }
}

/// A prompt decided, closed, reopened and decided again holds one slot in
/// the decided memory, not two: a stale slot from its first decision must
/// not evict it early.
#[test]
fn a_reopened_prompt_keeps_one_decided_slot() {
    for (how, again) in [
        (Decide::Answered, Answer::AlreadyAnswered),
        (Decide::TimedOut, Answer::Expired),
    ] {
        let mut b: PromptBook<String> = PromptBook::new(2);
        open_and_decide(&mut b, P1, how, 0);
        b.close(&a(P1));
        open_and_decide(&mut b, P1, how, 100);
        open_and_decide(&mut b, &numbered(2), how, 200);
        // Two live decisions, cap two: P1 is still decided.
        assert_eq!(
            b.answer(&a(P1), &a(DESK), "y".into(), 300),
            again,
            "{how:?}"
        );
        assert!(!b.open(prompt(P1, 400)), "{how:?}: decided, not closed");
        // The close dropped P1's first decision; the two later ones stay.
        let mut n = 0;
        while b.pop().is_some() {
            n += 1;
        }
        assert_eq!(n, 2, "{how:?}: one decision per live decide, none extra");
    }
}

/// A closed decision gives up its slot in the decided memory, so it cannot
/// push out a live one: with cap 2, deciding P1 and P2, closing P2 and
/// deciding P3 leaves P1 and P3 remembered.
#[test]
fn a_closed_decision_frees_its_slot() {
    let mut b: PromptBook<String> = PromptBook::new(2);
    open_and_decide(&mut b, P1, Decide::Answered, 0);
    open_and_decide(&mut b, &numbered(2), Decide::Answered, 0);
    b.close(&a(&numbered(2)));
    open_and_decide(&mut b, &numbered(3), Decide::Answered, 0);
    for p in [P1.to_string(), numbered(3)] {
        assert_eq!(
            b.answer(&a(&p), &a(DESK), "y".into(), 5),
            Answer::AlreadyAnswered,
            "two live decisions fit a cap of two: {p}"
        );
    }
    assert!(!b.open(prompt(P1, 100)), "decided and not closed");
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

const TEXT: Option<i64> = Some(AskForm::Text as i64);
const MULTI: Option<i64> = Some(AskForm::Multi as i64);

#[test]
fn a_pattern_must_match_the_whole_answer() {
    let p = Some("[a-z]+");
    assert!(check_answer(TEXT, Some(&[]), p, "main").is_ok());
    for off in ["Main", "main branch", ""] {
        let e = check_answer(TEXT, Some(&[]), p, off).unwrap_err();
        assert!(
            e.to_string().contains("does not match the pattern"),
            "{off:?}: {e}"
        );
    }
    assert!(check_answer(TEXT, Some(&[]), Some("a|b"), "ab").is_err());
    assert!(check_answer(TEXT, Some(&[]), None, "anything").is_ok());
    assert!(
        check_answer(TEXT, Some(&[]), Some("("), "x").is_err(),
        "a bad pattern fails closed"
    );
}

#[test]
fn a_multi_answer_is_a_json_list_of_choice_ids() {
    let choices = ["a", "b"];
    assert!(check_answer(MULTI, Some(&choices), None, r#"["a","b"]"#).is_ok());
    assert!(check_answer(MULTI, Some(&choices), None, "[]").is_ok());
    assert!(check_answer(MULTI, Some(&choices), None, "a").is_err());
    assert!(check_answer(MULTI, Some(&choices), None, r#"{"a":1}"#).is_err());
    let e = check_answer(MULTI, Some(&choices), None, r#"["a","z"]"#).unwrap_err();
    assert!(e.to_string().contains("\"z\""), "{e}");
}

#[test]
fn a_paged_multi_is_a_json_list_of_any_ids() {
    // A paged ask lists no ids: the client checks them against the pages.
    assert!(check_answer(MULTI, None, None, r#"["x","y"]"#).is_ok());
    assert!(check_answer(MULTI, None, None, "x").is_err());
}

#[test]
fn other_prompts_take_any_answer() {
    assert!(check_answer(None, Some(&["yes"]), None, "allow").is_ok());
    let pick = Some(AskForm::Pick as i64);
    assert!(check_answer(pick, Some(&["a"]), None, "zzz").is_ok());
}
