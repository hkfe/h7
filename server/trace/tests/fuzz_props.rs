#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Property tests over every input h7-trace takes from outside: addresses
//! (`tree_root`), envelope ids, causes, trees and span names
//! (`CauseSpans::span`), and log writes and folder faults
//! (`RotatingLog`). The properties are in `props/`, shared with the
//! cargo-fuzz targets `devtools/fuzz/fuzz_targets/trace_*.rs`.
//!
//! The PR gate runs 32 cases per property; `PROPTEST_CASES` sets the count
//! (the nightly job runs many more).

mod props;

use proptest::prelude::*;
use proptest::test_runner::Config;

use props::{LogOp, SpanOp};

/// The case count: `PROPTEST_CASES` when it is set, else `n`.
fn cases(n: u32) -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(n)
}

fn address() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        "[a-z0-9/]{0,40}",
        "h7://[a-z0-9/]{0,40}",
        "h7://[a-z]{1,4}/[a-z]{1,4}/(thread|agent)/[0-9]{1,3}(/[a-z]{1,5}/[0-9]{1,3}){0,3}",
        "h7:/{0,3}[^a]{0,12}",
        "h7://\\PC{0,30}",
    ]
}

fn id() -> impl Strategy<Value = [u8; 16]> {
    prop_oneof![
        any::<[u8; 16]>(),
        Just([0u8; 16]),
        // The last 8 bytes zero: the stand-in span id must still be valid.
        any::<[u8; 8]>().prop_map(|head| {
            let mut id = [0u8; 16];
            id[..8].copy_from_slice(&head);
            id
        }),
        (0u8..4).prop_map(|n| [n; 16]),
    ]
}

fn span_ops() -> impl Strategy<Value = Vec<SpanOp>> {
    let op = (
        id(),
        prop::option::of(id()),
        prop::option::of(0usize..64),
        prop_oneof![
            Just("h7://you/laptop/thread/1".to_string()),
            Just("h7://you/laptop/thread/2".to_string()),
            address(),
        ],
        prop_oneof![Just("turn".to_string()), any::<String>()],
    );
    prop::collection::vec(op, 0..48).prop_map(|raw| {
        let mut ops: Vec<SpanOp> = Vec::with_capacity(raw.len());
        for (id, cause, earlier, tree, what) in raw {
            // Often caused by an earlier message, so the cache is hit.
            let cause = match earlier {
                Some(n) if !ops.is_empty() => Some(ops[n % ops.len()].id),
                _ => cause,
            };
            ops.push(SpanOp {
                id,
                cause,
                tree,
                what,
            });
        }
        ops
    })
}

fn log_op() -> impl Strategy<Value = LogOp> {
    prop_oneof![
        4 => any::<u16>().prop_map(LogOp::Write),
        1 => any::<u8>().prop_map(LogOp::Stray),
        1 => any::<u8>().prop_map(LogOp::Remove),
        1 => Just(LogOp::Reopen),
        1 => Just(LogOp::Flush),
    ]
}

proptest! {
    #![proptest_config(Config::with_cases(cases(32)))]

    #[test]
    fn tree_root_props(address in address()) {
        props::check_tree_root(&address);
    }

    #[test]
    fn tree_root_bytes_props(data in prop::collection::vec(any::<u8>(), 0..64)) {
        props::tree_root_bytes(&data);
    }

    #[test]
    fn span_props(ops in span_ops()) {
        props::check_spans(&ops, 65_536);
    }

    #[test]
    fn span_evicting_props(ops in span_ops(), capacity in 1usize..8) {
        props::check_spans(&ops, capacity);
    }

    #[test]
    fn span_bytes_props(data in prop::collection::vec(any::<u8>(), 0..256)) {
        props::spans_bytes(&data);
    }

    #[test]
    fn log_props(
        max_bytes in prop_oneof![0u64..8, 0u64..600, Just(u64::MAX)],
        files in 0usize..5,
        sizes in prop::collection::vec(any::<u16>(), 0..60),
        reopen_at in prop::option::of(0usize..60),
    ) {
        props::check_log(max_bytes, files, &sizes, reopen_at);
    }

    #[test]
    fn log_faults_props(
        max_bytes in 0u64..400,
        files in 0usize..4,
        ops in prop::collection::vec(log_op(), 0..40),
    ) {
        props::check_log_faults(max_bytes, files, &ops);
    }
}

// The fuzz targets' decoders on fixed inputs, so they stay compiled and
// sane in plain `cargo test`.
#[test]
fn the_fuzz_decoders_run() {
    for data in [&b""[..], b"\x03you laptop thread 42 agent 7", b"\x00\x00"] {
        props::tree_root_bytes(data);
        props::spans_bytes(data);
        props::log_bytes(data);
        props::log_faults_bytes(data);
    }
}

/// A fuzz target: its name and the check its input goes to.
type Target = (&'static str, fn(&[u8]));

// Minimized crashing inputs from the trace_* cargo-fuzz targets, replayed.
// Nightly only: the rule behind each saved input has its own test (the one
// input today, trace_rotating_log_faults/stray-after-reopen, is
// logfile.rs::a_stray_rotated_log_found_after_reopen_is_shifted_not_a_panic).
#[test]
#[ignore = "nightly"]
fn the_fuzz_regressions_pass() {
    let targets: [Target; 4] = [
        ("trace_tree_root", props::tree_root_bytes),
        ("trace_cause_spans", props::spans_bytes),
        ("trace_rotating_log", props::log_bytes),
        ("trace_rotating_log_faults", props::log_faults_bytes),
    ];
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../devtools/fuzz/regressions");
    for (target, check) in targets {
        let Ok(entries) = std::fs::read_dir(root.join(target)) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|n| n == ".gitkeep") {
                continue;
            }
            check(&std::fs::read(&path).unwrap());
        }
    }
}
