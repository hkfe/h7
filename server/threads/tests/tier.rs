#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_kernel::Address;
use h7_threads::signals::TierEvent;
use h7_threads::tier::{TierAction, TierBook};

const MB: u64 = 1024 * 1024;

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn heat(book: &mut TierBook, t: &str, user_facing: bool, at: u64, mb: u64) {
    book.apply(
        &TierEvent::Woke {
            thread: a(t),
            user_facing,
        },
        at,
    );
    book.apply(
        &TierEvent::Heated {
            thread: a(t),
            user_facing,
            pid: Some(1),
        },
        at,
    );
    book.set_memory(&a(t), mb * MB);
}

#[test]
fn background_and_older_threads_cool_first() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", true, 10, 300);
    heat(&mut book, "h7://o/n/thread/2", false, 20, 300);
    heat(&mut book, "h7://o/n/thread/3", true, 5, 300);
    let plan = book.plan(400 * MB, 100);
    assert_eq!(
        plan.actions,
        vec![
            TierAction::Cool(a("h7://o/n/thread/2")),
            TierAction::Cool(a("h7://o/n/thread/3"))
        ]
    );
    assert!(!plan.over_budget);
    assert!(
        book.plan(400 * MB, 100).actions.is_empty(),
        "already cooling: not chosen twice"
    );
}

#[test]
fn a_busy_thread_is_never_cooled_and_the_rest_is_over_budget() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", false, 1, 500);
    book.apply(
        &TierEvent::Busy {
            thread: a("h7://o/n/thread/1"),
            busy: true,
        },
        2,
    );
    let plan = book.plan(100 * MB, 100);
    assert!(plan.actions.is_empty());
    assert!(plan.over_budget);
}

#[test]
fn activity_moves_a_thread_to_the_back() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", false, 1, 300);
    heat(&mut book, "h7://o/n/thread/2", false, 2, 300);
    book.apply(
        &TierEvent::Active {
            thread: a("h7://o/n/thread/1"),
        },
        50,
    );
    assert_eq!(
        book.plan(400 * MB, 100).actions,
        vec![TierAction::Cool(a("h7://o/n/thread/2"))]
    );
}

#[test]
fn warm_threads_beyond_the_cap_park_but_never_under_a_hot_parent() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", true, 100, 10);
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/1/agent/7"),
            user_facing: false,
        },
        1,
    );
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/2"),
            user_facing: false,
        },
        2,
    );
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/3"),
            user_facing: false,
        },
        3,
    );
    let plan = book.plan(u64::MAX, 1);
    assert_eq!(
        plan.actions,
        vec![
            TierAction::Park(a("h7://o/n/thread/2")),
            TierAction::Park(a("h7://o/n/thread/3"))
        ],
        "the child under hot thread/1 stays"
    );
    book.apply(
        &TierEvent::Parked {
            thread: a("h7://o/n/thread/2"),
        },
        4,
    );
    let c = book.counts();
    assert_eq!((c.hot, c.warm, c.parked), (1, 2, 1));
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/2"),
            user_facing: false,
        },
        5,
    );
    assert_eq!(book.counts().parked, 0, "woken again");
}

#[test]
fn cooled_threads_are_warm_and_free_their_memory() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", false, 1, 300);
    book.apply(
        &TierEvent::Cooled {
            thread: a("h7://o/n/thread/1"),
        },
        2,
    );
    let c = book.counts();
    assert_eq!((c.hot, c.warm, c.hot_bytes), (0, 1, 0));
    assert!(book.hot().is_empty());
    book.apply(
        &TierEvent::SpawnsWaiting {
            thread: a("h7://o/n/thread/1"),
            waiting: 3,
        },
        3,
    );
    assert_eq!(book.counts().spawns_waiting, 3);
}

#[test]
fn late_events_after_park_are_ignored() {
    let mut book = TierBook::new();
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/1"),
            user_facing: false,
        },
        1,
    );
    book.apply(
        &TierEvent::Parked {
            thread: a("h7://o/n/thread/1"),
        },
        2,
    );
    book.apply(
        &TierEvent::Active {
            thread: a("h7://o/n/thread/1"),
        },
        3,
    );
    book.apply(
        &TierEvent::Busy {
            thread: a("h7://o/n/thread/1"),
            busy: false,
        },
        3,
    );
    book.apply(
        &TierEvent::Cooled {
            thread: a("h7://o/n/thread/1"),
        },
        3,
    );
    book.apply(
        &TierEvent::SpawnsWaiting {
            thread: a("h7://o/n/thread/1"),
            waiting: 0,
        },
        3,
    );
    let c = book.counts();
    assert_eq!(
        (c.hot, c.warm, c.parked),
        (0, 0, 1),
        "a parked thread is counted once"
    );
    assert!(book.get(&a("h7://o/n/thread/1")).is_none());
    assert!(
        book.plan(u64::MAX, 0).actions.is_empty(),
        "nothing left to park"
    );
}

#[test]
fn woke_after_a_restart_drops_the_lost_session() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", true, 1, 300);
    book.apply(
        &TierEvent::Busy {
            thread: a("h7://o/n/thread/1"),
            busy: true,
        },
        2,
    );
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/1/agent/7"),
            user_facing: false,
        },
        3,
    );
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/1"),
            user_facing: true,
        },
        4,
    );
    let c = book.counts();
    assert_eq!((c.hot, c.warm, c.hot_bytes), (0, 2, 0), "restarted warm");
    assert!(book.hot().is_empty());
    let e = book.get(&a("h7://o/n/thread/1")).unwrap();
    assert!(!e.busy && !e.cooling && e.pid.is_none());
    assert_eq!(
        book.plan(0, 1).actions,
        vec![TierAction::Park(a("h7://o/n/thread/1/agent/7"))],
        "no hot parent any more, nothing to cool"
    );
}

#[test]
fn cooling_entry_not_chosen_twice_while_still_over() {
    let mut book = TierBook::new();
    heat(&mut book, "h7://o/n/thread/1", false, 1, 500);
    book.apply(
        &TierEvent::Busy {
            thread: a("h7://o/n/thread/1"),
            busy: true,
        },
        2,
    );
    heat(&mut book, "h7://o/n/thread/2", false, 3, 300);
    let plan = book.plan(100 * MB, 100);
    assert_eq!(plan.actions, vec![TierAction::Cool(a("h7://o/n/thread/2"))]);
    assert!(plan.over_budget);
    let again = book.plan(100 * MB, 100);
    assert!(
        again.actions.is_empty(),
        "already cooling: not chosen twice"
    );
    assert!(again.over_budget);
}

#[test]
fn heated_on_parked_thread_unparks() {
    let mut book = TierBook::new();
    book.apply(
        &TierEvent::Woke {
            thread: a("h7://o/n/thread/1"),
            user_facing: false,
        },
        1,
    );
    book.apply(
        &TierEvent::Parked {
            thread: a("h7://o/n/thread/1"),
        },
        2,
    );
    book.apply(
        &TierEvent::Heated {
            thread: a("h7://o/n/thread/1"),
            user_facing: true,
            pid: Some(9),
        },
        3,
    );
    let c = book.counts();
    assert_eq!((c.hot, c.warm, c.parked), (1, 0, 0));
    assert_eq!(book.hot(), vec![(a("h7://o/n/thread/1"), Some(9))]);
}
