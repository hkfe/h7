//! Proptest strategies shared by the identity tests.
#![allow(dead_code)]

use h7_identity::{ALL_LEVELS, Level, Limits, Tools, WorkspaceScope};
use proptest::prelude::*;

pub const OWNER: &str = "you";

pub fn arb_isolation() -> impl Strategy<Value = Level> {
    prop::sample::select(ALL_LEVELS.to_vec())
}

pub fn arb_tools() -> impl Strategy<Value = Tools> {
    prop_oneof![
        Just(Tools::All),
        prop::collection::btree_set(
            prop::sample::select(vec!["Read", "Write", "Bash", "Grep", "WebFetch"])
                .prop_map(String::from),
            0..5
        )
        .prop_map(Tools::Only),
    ]
}

pub fn arb_workspace() -> impl Strategy<Value = Option<WorkspaceScope>> {
    prop_oneof![
        Just(None),
        (
            prop::sample::select(vec![
                "ws://you/laptop/h7",
                "ws://you/laptop/h7@3",
                "ws://you/laptop/h7@4",
                "ws://you/laptop/other",
            ]),
            prop::collection::vec(prop::sample::select(vec!["a", "b"]), 0..3),
            any::<bool>(),
        )
            .prop_map(|(handle, subdir, read_only)| Some(WorkspaceScope {
                handle: handle.parse().unwrap(),
                subdir: subdir.into_iter().map(String::from).collect(),
                read_only,
            })),
    ]
}

pub fn arb_limits() -> impl Strategy<Value = Limits> {
    (
        arb_tools(),
        arb_workspace(),
        prop::option::of(0u64..1_000_000),
        prop::option::of(0u64..1_000_000),
        prop::option::of(0u32..16),
        arb_isolation(),
        1_000u64..4_000_000_000,
    )
        .prop_map(
            |(
                tools,
                workspace,
                token_budget,
                wall_budget_ms,
                concurrency,
                isolation,
                expires_at,
            )| {
                Limits {
                    owner: OWNER.to_owned(),
                    tools,
                    workspace,
                    token_budget,
                    wall_budget_ms,
                    concurrency,
                    isolation,
                    expires_at,
                }
            },
        )
}
