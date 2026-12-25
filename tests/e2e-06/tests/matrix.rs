//! Every scenario that cannot run yet is skipped here, with what it waits
//! for, so each run says what the e2e tests do not cover.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_e2e::{PENDING, skip, skip_log};

#[test]
fn every_pending_scenario_is_skipped_with_its_plan() {
    let mut names = BTreeSet::new();
    for (scenario, reason) in PENDING {
        assert!(names.insert(*scenario), "{scenario} is listed twice");
        assert!(
            reason.contains("Plan "),
            "{scenario}: {reason} names no plan"
        );
        assert!(!scenario.contains(char::is_whitespace), "{scenario:?}");
        skip(scenario, reason);
    }
    let log = std::fs::read_to_string(skip_log()).unwrap();
    for (scenario, reason) in PENDING {
        let line = format!("E2E-SKIP {scenario}: {reason}");
        assert!(log.lines().any(|l| l == line), "{line} is not in the log");
    }
}
