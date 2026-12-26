#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_warden::{BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, MemoryBudgets, Refusal};

fn level(id: u8, caps: BudgetCaps) -> BudgetLevel {
    BudgetLevel {
        key: BudgetKey([id; 32]),
        caps,
        expires_ms: u64::MAX,
    }
}

fn caps(tokens: Option<u64>, wall_ms: Option<u64>, children: Option<u32>) -> BudgetCaps {
    BudgetCaps {
        tokens,
        wall_ms,
        children,
    }
}

/// Usage put on the budgets before the admit under test, through the
/// same trait calls the Warden makes. Levels are named by id.
enum Prior {
    Admit(&'static [u8], Charge, u64),
    Tokens(&'static [u8], u64),
    ChildDone(&'static [u8]),
}

struct Row {
    name: &'static str,
    /// Every level the row uses, by id, with its caps.
    levels: Vec<(u8, BudgetCaps)>,
    prior: Vec<Prior>,
    chain: &'static [u8],
    charge: Charge,
    now_ms: u64,
    want: Result<(), Refusal>,
}

fn rows() -> Vec<Row> {
    use Charge::{SpawnChild, Use};
    use Prior::{Admit, ChildDone, Tokens};
    let none = BudgetCaps::default();
    let tokens = |n| caps(Some(n), None, None);
    let wall = |ms| caps(None, Some(ms), None);
    let kids = |n| caps(None, None, Some(n));
    vec![
        Row {
            name: "no caps means no limits",
            levels: vec![(1, none)],
            prior: vec![
                Tokens(&[1], u64::MAX),
                Tokens(&[1], 5),
                Admit(&[1], SpawnChild, 0),
                Admit(&[1], SpawnChild, 0),
                Admit(&[1], SpawnChild, 0),
            ],
            chain: &[1],
            charge: SpawnChild,
            now_ms: u64::MAX,
            want: Ok(()),
        },
        Row {
            name: "tokens under the cap",
            levels: vec![(1, tokens(100))],
            prior: vec![Admit(&[1], Use, 0), Tokens(&[1], 60)],
            chain: &[1],
            charge: Use,
            now_ms: 0,
            want: Ok(()),
        },
        Row {
            name: "tokens run out at the cap",
            levels: vec![(1, tokens(100))],
            prior: vec![Tokens(&[1], 60), Tokens(&[1], 40)],
            chain: &[1],
            charge: Use,
            now_ms: 0,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "a zero token cap refuses the first envelope",
            levels: vec![(1, tokens(0))],
            prior: vec![],
            chain: &[1],
            charge: Use,
            now_ms: 0,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "token usage saturates instead of wrapping",
            levels: vec![(1, tokens(u64::MAX))],
            prior: vec![Tokens(&[1], u64::MAX), Tokens(&[1], 5)],
            chain: &[1],
            charge: Use,
            now_ms: 0,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "a spawn is refused on tokens too",
            levels: vec![(1, caps(Some(10), None, Some(5)))],
            prior: vec![Tokens(&[1], 10)],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 0,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "the wall clock starts at first use",
            levels: vec![(1, wall(1_000))],
            prior: vec![Admit(&[1], Use, 5_000)],
            chain: &[1],
            charge: Use,
            now_ms: 5_999,
            want: Ok(()),
        },
        Row {
            name: "the wall clock runs out at the cap",
            levels: vec![(1, wall(1_000))],
            prior: vec![Admit(&[1], Use, 5_000)],
            chain: &[1],
            charge: Use,
            now_ms: 6_000,
            want: Err(Refusal::WallBudget),
        },
        Row {
            name: "a clock that goes backwards counts as no time passed",
            levels: vec![(1, wall(100))],
            prior: vec![Admit(&[1], Use, 1_000)],
            chain: &[1],
            charge: Use,
            now_ms: 500,
            want: Ok(()),
        },
        Row {
            name: "a free child slot is taken",
            levels: vec![(1, kids(1))],
            prior: vec![],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 0,
            want: Ok(()),
        },
        Row {
            name: "full child slots refuse and Concurrency carries the cap",
            levels: vec![(1, kids(2))],
            prior: vec![Admit(&[1], SpawnChild, 0), Admit(&[1], SpawnChild, 0)],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 0,
            want: Err(Refusal::Concurrency(2)),
        },
        Row {
            name: "a plain envelope is not refused by full child slots",
            levels: vec![(1, kids(1))],
            prior: vec![Admit(&[1], SpawnChild, 0)],
            chain: &[1],
            charge: Use,
            now_ms: 0,
            want: Ok(()),
        },
        Row {
            name: "a plain envelope takes no child slot",
            levels: vec![(1, kids(1))],
            prior: vec![Admit(&[1], Use, 0)],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 0,
            want: Ok(()),
        },
        Row {
            name: "child_done releases the slot",
            levels: vec![(1, kids(1))],
            prior: vec![Admit(&[1], SpawnChild, 0), ChildDone(&[1])],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 0,
            want: Ok(()),
        },
        Row {
            name: "a parent level limits its child",
            levels: vec![(1, tokens(50)), (2, tokens(1_000))],
            prior: vec![Tokens(&[1, 2], 50)],
            chain: &[1, 2],
            charge: Use,
            now_ms: 0,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "tokens are charged at every level, so a child's own cap holds",
            levels: vec![(1, none), (2, tokens(50))],
            prior: vec![Tokens(&[1, 2], 50)],
            chain: &[1, 2],
            charge: Use,
            now_ms: 0,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "a spawn takes a slot at every level",
            levels: vec![(1, kids(5)), (2, kids(1))],
            prior: vec![Admit(&[1, 2], SpawnChild, 0)],
            chain: &[1, 2],
            charge: SpawnChild,
            now_ms: 0,
            want: Err(Refusal::Concurrency(1)),
        },
        Row {
            name: "the wall clock starts at every level",
            levels: vec![(1, none), (2, wall(100))],
            prior: vec![Admit(&[1, 2], Use, 0)],
            chain: &[1, 2],
            charge: Use,
            now_ms: 100,
            want: Err(Refusal::WallBudget),
        },
        Row {
            name: "levels are checked root first",
            levels: vec![(1, tokens(10)), (2, wall(100))],
            prior: vec![Admit(&[1, 2], Use, 0), Tokens(&[1, 2], 10)],
            chain: &[1, 2],
            charge: Use,
            now_ms: 100,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "tokens recorded on the child only leave the root's budget",
            levels: vec![(1, tokens(50)), (2, none)],
            prior: vec![Tokens(&[2], 50)],
            chain: &[1, 2],
            charge: Use,
            now_ms: 0,
            want: Ok(()),
        },
        Row {
            name: "the root level refuses before a roomier child",
            levels: vec![(1, kids(1)), (2, kids(5))],
            prior: vec![Admit(&[1, 2], SpawnChild, 0)],
            chain: &[1, 2],
            charge: SpawnChild,
            now_ms: 0,
            want: Err(Refusal::Concurrency(1)),
        },
        Row {
            name: "a sibling chain shares the root's slots",
            levels: vec![(1, kids(1)), (2, none), (3, none)],
            prior: vec![Admit(&[1, 2], SpawnChild, 0)],
            chain: &[1, 3],
            charge: SpawnChild,
            now_ms: 1,
            want: Err(Refusal::Concurrency(1)),
        },
        Row {
            name: "every cap out at once: tokens refuse first",
            levels: vec![(1, caps(Some(1), Some(10), Some(1)))],
            prior: vec![Admit(&[1], SpawnChild, 0), Tokens(&[1], 1)],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 10,
            want: Err(Refusal::TokenBudget),
        },
        Row {
            name: "wall and slots out at once: wall refuses first",
            levels: vec![(1, caps(None, Some(10), Some(1)))],
            prior: vec![Admit(&[1], SpawnChild, 0)],
            chain: &[1],
            charge: SpawnChild,
            now_ms: 10,
            want: Err(Refusal::WallBudget),
        },
    ]
}

/// The `admit` contract every `Budgets` implementation must pass. Each row
/// gets a fresh budget from `make` and runs behind `&dyn Budgets`, the way
/// the Warden holds it. A durable implementation reuses this as is.
fn admit_contract(make: impl Fn() -> Box<dyn Budgets>) {
    for row in rows() {
        let made = make();
        let b: &dyn Budgets = made.as_ref();
        let chain = |ids: &[u8]| -> Vec<BudgetLevel> {
            ids.iter()
                .map(|id| {
                    let (_, caps) = row.levels.iter().find(|(l, _)| l == id).unwrap();
                    level(*id, *caps)
                })
                .collect()
        };
        for prior in &row.prior {
            match prior {
                Prior::Admit(ids, charge, now) => b
                    .admit(&chain(ids), *charge, *now)
                    .unwrap_or_else(|r| panic!("{}: setup admit refused: {r}", row.name)),
                Prior::Tokens(ids, n) => b.record_tokens(&chain(ids), *n),
                Prior::ChildDone(ids) => b.child_done(&chain(ids)),
            }
        }
        assert_eq!(
            b.admit(&chain(row.chain), row.charge, row.now_ms),
            row.want,
            "{}",
            row.name
        );
    }
}

#[test]
fn admit() {
    admit_contract(|| Box::new(MemoryBudgets::new()));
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
