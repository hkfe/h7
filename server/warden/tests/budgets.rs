#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_warden::{BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, MemoryBudgets, Refusal};

fn level(id: u8, caps: BudgetCaps) -> BudgetLevel {
    BudgetLevel {
        key: BudgetKey([id; 32]),
        caps,
        expires_ms: u64::MAX,
    }
}

#[test]
fn tokens_run_out_after_the_cap() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            tokens: Some(100),
            ..Default::default()
        },
    )];
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.record_tokens(&chain, 60);
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.record_tokens(&chain, 40);
    assert_eq!(b.tokens_used(&BudgetKey([1; 32])), 100);
    assert_eq!(b.admit(&chain, Charge::Use, 0), Err(Refusal::TokenBudget));
}

#[test]
fn wall_clock_starts_at_first_use() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            wall_ms: Some(1_000),
            ..Default::default()
        },
    )];
    b.admit(&chain, Charge::Use, 5_000).unwrap();
    b.admit(&chain, Charge::Use, 5_999).unwrap();
    assert_eq!(
        b.admit(&chain, Charge::Use, 6_000),
        Err(Refusal::WallBudget)
    );
}

#[test]
fn children_are_reserved_and_released() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            children: Some(1),
            ..Default::default()
        },
    )];
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    assert_eq!(
        b.admit(&chain, Charge::SpawnChild, 0),
        Err(Refusal::Concurrency(1))
    );
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.child_done(&chain);
    assert_eq!(b.children(&BudgetKey([1; 32])), 0);
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
}

#[test]
fn a_parent_level_limits_its_child() {
    let b = MemoryBudgets::new();
    let parent = level(
        1,
        BudgetCaps {
            tokens: Some(50),
            ..Default::default()
        },
    );
    let child = level(
        2,
        BudgetCaps {
            tokens: Some(1_000),
            ..Default::default()
        },
    );
    b.record_tokens(&[parent, child], 50);
    assert_eq!(b.tokens_used(&BudgetKey([2; 32])), 50);
    assert_eq!(
        b.admit(&[parent, child], Charge::Use, 0),
        Err(Refusal::TokenBudget)
    );
}

#[test]
fn a_refused_spawn_reserves_nothing() {
    let b = MemoryBudgets::new();
    let parent = level(
        1,
        BudgetCaps {
            children: Some(5),
            ..Default::default()
        },
    );
    let child = level(
        2,
        BudgetCaps {
            children: Some(0),
            ..Default::default()
        },
    );
    assert_eq!(
        b.admit(&[parent, child], Charge::SpawnChild, 0),
        Err(Refusal::Concurrency(0))
    );
    assert_eq!(b.children(&BudgetKey([1; 32])), 0);
}

#[test]
fn expired_levels_are_pruned() {
    let b = MemoryBudgets::new();
    let short = BudgetLevel {
        expires_ms: 1_000,
        ..level(1, BudgetCaps::default())
    };
    b.admit(&[short], Charge::Use, 0).unwrap();
    b.admit(&[level(2, BudgetCaps::default())], Charge::Use, 0)
        .unwrap();
    assert_eq!(b.levels(), 2);
    b.admit(&[level(2, BudgetCaps::default())], Charge::Use, 1_001)
        .unwrap();
    assert_eq!(b.levels(), 1, "the expired grant level's usage is dropped");
}

#[test]
fn no_caps_means_no_limits() {
    let b = MemoryBudgets::new();
    let chain = [level(1, BudgetCaps::default())];
    b.record_tokens(&chain, u64::MAX);
    b.record_tokens(&chain, 5);
    for _ in 0..100 {
        b.admit(&chain, Charge::SpawnChild, u64::MAX).unwrap();
    }
    assert_eq!(b.tokens_used(&BudgetKey([1; 32])), u64::MAX);
    assert_eq!(b.children(&BudgetKey([1; 32])), 100);
}

#[test]
fn a_stray_child_done_does_not_underflow() {
    let b = MemoryBudgets::new();
    let chain = [level(1, BudgetCaps::default())];
    b.child_done(&chain);
    assert_eq!(b.children(&BudgetKey([1; 32])), 0);
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.child_done(&chain);
    assert_eq!(b.children(&BudgetKey([1; 32])), 0);
}

#[test]
fn tokens_recorded_on_a_pruned_level_are_pruned_again() {
    let b = MemoryBudgets::new();
    let short = BudgetLevel {
        expires_ms: 1_000,
        ..level(1, BudgetCaps::default())
    };
    let long = level(2, BudgetCaps::default());
    b.admit(&[short], Charge::Use, 0).unwrap();
    b.admit(&[long], Charge::Use, 1_001).unwrap();
    assert_eq!(b.levels(), 1);
    b.record_tokens(&[short], 1);
    assert_eq!(b.levels(), 2, "a late record re-creates the level");
    b.admit(&[long], Charge::Use, 1_002).unwrap();
    assert_eq!(b.levels(), 1, "the next admit prunes it again");
}

#[test]
fn a_refusal_keeps_no_usage() {
    let b = MemoryBudgets::new();
    let parent = level(
        1,
        BudgetCaps {
            wall_ms: Some(1_000),
            ..Default::default()
        },
    );
    let child = level(
        2,
        BudgetCaps {
            tokens: Some(0),
            ..Default::default()
        },
    );
    assert_eq!(
        b.admit(&[parent, child], Charge::Use, 0),
        Err(Refusal::TokenBudget)
    );
    assert_eq!(
        b.levels(),
        0,
        "a refused admit starts no clock and keeps no entry"
    );
    b.admit(&[parent], Charge::Use, 5_000).unwrap();
    b.admit(&[parent], Charge::Use, 5_999).unwrap();
}

#[test]
fn tokens_recorded_first_do_not_start_the_wall_clock() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            wall_ms: Some(1_000),
            ..Default::default()
        },
    )];
    b.record_tokens(&chain, 10);
    b.admit(&chain, Charge::Use, 5_000).unwrap();
    b.admit(&chain, Charge::Use, 5_999).unwrap();
    assert_eq!(
        b.admit(&chain, Charge::Use, 6_000),
        Err(Refusal::WallBudget)
    );
}
