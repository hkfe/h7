#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_threads::budgets::{LogBudgets, Restored};
use h7_warden::{BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, Refusal};

fn level(n: u8, caps: BudgetCaps) -> BudgetLevel {
    BudgetLevel {
        key: BudgetKey([n; 32]),
        caps,
        expires_ms: u64::MAX,
    }
}

#[test]
fn restored_tokens_count_against_the_budget() {
    let b = LogBudgets::new();
    let l = level(
        1,
        BudgetCaps {
            tokens: Some(1_000),
            ..BudgetCaps::default()
        },
    );
    b.restore(
        &l,
        Restored {
            tokens: 1_000,
            children: 0,
            first_ms: 5,
        },
    );
    assert_eq!(b.admit(&[l], Charge::Use, 10), Err(Refusal::TokenBudget));
}

#[test]
fn restored_children_hold_their_slots() {
    let b = LogBudgets::new();
    let l = level(
        2,
        BudgetCaps {
            children: Some(2),
            ..BudgetCaps::default()
        },
    );
    b.restore(
        &l,
        Restored {
            tokens: 0,
            children: 2,
            first_ms: 0,
        },
    );
    assert_eq!(
        b.admit(&[l], Charge::SpawnChild, 1),
        Err(Refusal::Concurrency(2))
    );
    b.child_done(&[l]);
    assert_eq!(b.admit(&[l], Charge::SpawnChild, 1), Ok(()));
    assert_eq!(b.children(&l.key), 2);
}

#[test]
fn the_wall_clock_starts_at_the_first_entry() {
    let b = LogBudgets::new();
    let l = level(
        3,
        BudgetCaps {
            wall_ms: Some(100),
            ..BudgetCaps::default()
        },
    );
    b.restore(
        &l,
        Restored {
            tokens: 0,
            children: 0,
            first_ms: 1_000,
        },
    );
    assert_eq!(b.admit(&[l], Charge::Use, 1_050), Ok(()));
    assert_eq!(b.admit(&[l], Charge::Use, 1_100), Err(Refusal::WallBudget));
}

#[test]
fn a_child_that_wakes_first_does_not_lose_the_parents_log() {
    // After a restart a child (or the Warden admitting it) touches the
    // parent's level before the parent wakes: the level exists with the
    // child's live usage, 0 logged tokens and first_ms = now.
    let b = LogBudgets::new();
    let parent = level(
        4,
        BudgetCaps {
            tokens: Some(1_000),
            wall_ms: Some(10_000),
            ..BudgetCaps::default()
        },
    );
    let child = level(14, BudgetCaps::default());
    b.admit(&[parent, child], Charge::Use, 9_000).unwrap();
    b.record_tokens(&[parent, child], 70);
    b.restore(
        &parent,
        Restored {
            tokens: 900,
            children: 1,
            first_ms: 1_000,
        },
    );
    assert_eq!(
        b.tokens_used(&parent.key),
        970,
        "logged tokens plus the child's since the restart"
    );
    assert_eq!(b.children(&parent.key), 1);
    assert_eq!(
        b.admit(&[parent], Charge::Use, 11_000),
        Err(Refusal::WallBudget),
        "the clock started at the first logged entry, not at the child's wake"
    );
    b.restore(
        &parent,
        Restored {
            tokens: 900,
            children: 1,
            first_ms: 1_000,
        },
    );
    assert_eq!(
        b.tokens_used(&parent.key),
        970,
        "a second wake in the same server life changes nothing"
    );
    assert_eq!(b.children(&parent.key), 1);
}

#[test]
fn tokens_and_children_flow_down_every_level() {
    let b = LogBudgets::new();
    let root = level(
        5,
        BudgetCaps {
            tokens: Some(100),
            children: Some(1),
            ..BudgetCaps::default()
        },
    );
    let child = level(6, BudgetCaps::default());
    b.admit(&[root], Charge::SpawnChild, 0).unwrap();
    b.record_tokens(&[root, child], 100);
    assert_eq!(b.tokens_used(&root.key), 100);
    assert_eq!(
        b.admit(&[root, child], Charge::Use, 1),
        Err(Refusal::TokenBudget),
        "a child is stopped by its parent's budget"
    );
    assert_eq!(b.levels(), 2);
}

#[test]
fn a_refused_admit_keeps_no_usage() {
    let b = LogBudgets::new();
    let root = level(
        7,
        BudgetCaps {
            children: Some(0),
            ..BudgetCaps::default()
        },
    );
    let child = level(8, BudgetCaps::default());
    assert_eq!(
        b.admit(&[child, root], Charge::SpawnChild, 0),
        Err(Refusal::Concurrency(0))
    );
    assert_eq!(b.levels(), 0, "a refusal starts no clock and takes no slot");
}

#[test]
fn restore_with_no_first_entry_keeps_the_live_clock() {
    let b = LogBudgets::new();
    let l = level(
        9,
        BudgetCaps {
            wall_ms: Some(100),
            ..BudgetCaps::default()
        },
    );
    assert_eq!(b.admit(&[l], Charge::Use, 500), Ok(()));
    b.restore(
        &l,
        Restored {
            tokens: 0,
            children: 0,
            first_ms: 0,
        },
    );
    assert_eq!(b.admit(&[l], Charge::Use, 600), Err(Refusal::WallBudget));
}

#[test]
fn tokens_recorded_before_restore_do_not_start_the_clock() {
    let b = LogBudgets::new();
    let l = level(
        10,
        BudgetCaps {
            wall_ms: Some(100),
            ..BudgetCaps::default()
        },
    );
    b.record_tokens(&[l], 5);
    b.restore(
        &l,
        Restored {
            tokens: 10,
            children: 0,
            first_ms: 0,
        },
    );
    assert_eq!(b.tokens_used(&l.key), 15);
    assert_eq!(b.admit(&[l], Charge::Use, 10_000), Ok(()));
    assert_eq!(b.admit(&[l], Charge::Use, 10_099), Ok(()));
    assert_eq!(b.admit(&[l], Charge::Use, 10_100), Err(Refusal::WallBudget));
}

#[test]
fn an_expired_restored_level_is_pruned_and_restores_again() {
    let b = LogBudgets::new();
    let short = BudgetLevel {
        key: BudgetKey([11; 32]),
        caps: BudgetCaps {
            tokens: Some(10),
            ..BudgetCaps::default()
        },
        expires_ms: 100,
    };
    let long = level(12, BudgetCaps::default());
    let logged = Restored {
        tokens: 5,
        children: 1,
        first_ms: 1,
    };
    b.restore(&short, logged);
    assert_eq!(b.levels(), 1);
    assert_eq!(b.admit(&[long], Charge::Use, 100), Ok(()));
    assert_eq!(b.levels(), 2, "a level is kept up to its expiry");
    assert_eq!(b.admit(&[long], Charge::Use, 101), Ok(()));
    assert_eq!(
        b.levels(),
        1,
        "an expired level is dropped at the next admit"
    );
    assert_eq!(b.tokens_used(&short.key), 0);
    assert_eq!(b.children(&short.key), 0);
    b.restore(&short, logged);
    assert_eq!(
        b.tokens_used(&short.key),
        5,
        "pruning drops the restored flag, so the log merges again"
    );
    assert_eq!(b.children(&short.key), 1);
}
