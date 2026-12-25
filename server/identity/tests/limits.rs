#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_identity::{ALL_LEVELS, Enforce, Level, Limits, LimitsError, Tools, WorkspaceScope};
use proptest::prelude::*;
use support::{OWNER, arb_limits};

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn the_meet_is_within_both(a in arb_limits(), b in arb_limits()) {
        let m = a.meet(&b);
        prop_assert!(m.is_within(&a));
        prop_assert!(m.is_within(&b));
    }

    #[test]
    fn within_means_the_meet_changes_nothing(c in arb_limits(), p in arb_limits()) {
        prop_assert_eq!(c.is_within(&p), c.meet(&p) == c);
    }

    #[test]
    fn meet_is_commutative_and_idempotent(a in arb_limits(), b in arb_limits()) {
        prop_assert_eq!(a.meet(&b), b.meet(&a));
        prop_assert_eq!(a.meet(&a), a.clone());
        prop_assert!(a.is_within(&a));
    }

    #[test]
    fn within_is_transitive(x in arb_limits(), y in arb_limits(), z in arb_limits()) {
        // Build a within b within c from random parts so the premise holds,
        // then also try the raw triple.
        let c = z;
        let b = y.meet(&c);
        let a = x.meet(&b);
        prop_assert!(a.is_within(&b) && b.is_within(&c));
        prop_assert!(a.is_within(&c));
        if x.is_within(&y) && y.is_within(&c) {
            prop_assert!(x.is_within(&c));
        }
    }

    #[test]
    fn limits_round_trip_through_json(a in arb_limits()) {
        let json = serde_json::to_string(&a).unwrap();
        prop_assert_eq!(serde_json::from_str::<Limits>(&json).unwrap(), a);
    }

    #[test]
    fn generated_limits_validate(a in arb_limits()) {
        prop_assert!(a.validate().is_ok());
    }

    /// Whatever folder names a (possibly hostile) block carries, a scope
    /// that validates names plain segments: no separators, no `.`/`..`,
    /// and its path splits back into exactly those segments.
    #[test]
    fn a_validated_subdir_is_plain_segments(
        subdir in prop::collection::vec(
            prop_oneof![
                Just("..".to_owned()),
                Just(".".to_owned()),
                Just("../..".to_owned()),
                Just("/etc".to_owned()),
                Just("a".to_owned()),
                "[a-z./\\\\: ]{0,6}",
                any::<String>(),
            ],
            0..4,
        )
    ) {
        let mut l = base();
        l.workspace.as_mut().unwrap().subdir = subdir.clone();
        if l.validate().is_ok() {
            let ws = l.workspace.as_ref().unwrap();
            let path = ws.subdir_path();
            if !subdir.is_empty() {
                prop_assert_eq!(path.split('/').collect::<Vec<_>>(), subdir.iter().map(String::as_str).collect::<Vec<_>>());
            }
            for seg in &subdir {
                prop_assert!(seg != "." && seg != "..");
                prop_assert!(!seg.contains(['/', '\\', ':']));
            }
        }
    }
}

fn base() -> Limits {
    Limits {
        owner: OWNER.to_owned(),
        tools: Tools::All,
        workspace: Some(WorkspaceScope::new("ws://you/laptop/h7", "", false).unwrap()),
        token_budget: Some(1000),
        wall_budget_ms: None,
        concurrency: Some(3),
        isolation: Level::I0,
        expires_at: 10_000,
    }
}

#[test]
fn a_child_with_another_owner_is_not_within() {
    let mut child = base();
    child.owner = "someone-else".into();
    assert!(!child.is_within(&base()));
}

#[test]
fn each_field_narrows_the_right_way() {
    let parent = base();
    let mut c = parent.clone();
    c.token_budget = None;
    assert!(!c.is_within(&parent), "unlimited is wider than 1000");
    let mut c = parent.clone();
    c.isolation = Level::I1;
    assert!(c.is_within(&parent), "a stricter level is narrower");
    let mut c = parent.clone();
    c.expires_at = 20_000;
    assert!(!c.is_within(&parent), "a later expiry is wider");
    let mut c = parent.clone();
    c.workspace = Some(WorkspaceScope::new("ws://you/laptop/h7", "src", true).unwrap());
    assert!(c.is_within(&parent), "a read-only subfolder is narrower");
    let mut c = parent.clone();
    c.workspace = Some(WorkspaceScope::new("ws://you/laptop/other", "", false).unwrap());
    assert!(!c.is_within(&parent), "another workspace is not narrower");
    let mut c = parent.clone();
    c.workspace = None;
    assert!(c.is_within(&parent), "no workspace is the narrowest");
}

#[test]
fn tools_meet_and_allow() {
    let a = Tools::only(["Read", "Bash"]);
    let b = Tools::only(["Read", "Write"]);
    assert_eq!(a.meet(&b), Tools::only(["Read"]));
    assert_eq!(Tools::All.meet(&a), a);
    assert!(Tools::All.allows("Anything"));
    assert!(a.allows("Bash") && !a.allows("Write"));
    assert!(!Tools::All.is_within(&a));
}

#[test]
fn disjoint_subfolders_meet_to_no_workspace() {
    let a = WorkspaceScope::new("ws://you/laptop/h7", "a", false).unwrap();
    let b = WorkspaceScope::new("ws://you/laptop/h7", "b", false).unwrap();
    assert_eq!(a.meet(&b), None);
    let deeper = WorkspaceScope::new("ws://you/laptop/h7", "a/x", false).unwrap();
    assert_eq!(a.meet(&deeper), Some(deeper.clone()));
    assert_eq!(deeper.subdir_path(), "a/x");
}

#[test]
fn the_level_is_h7_configs_and_follows_its_rules() {
    assert_eq!(ALL_LEVELS.len(), 5);
    assert!(ALL_LEVELS.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(Level::I2.enforce(Enforce::V0_6).unwrap().runs_as, Level::I1);
    assert_eq!(
        Level::I3.enforce(Enforce::V0_6),
        None,
        "I3 is refused, never weakened"
    );
}

#[test]
fn the_frozen_json_form_does_not_drift() {
    // Grant JSON is frozen wire form; the level strings come from h7-config.
    assert_eq!(serde_json::to_string(&Level::I2).unwrap(), "\"I2\"");
    assert_eq!(serde_json::to_string(&Tools::All).unwrap(), "\"all\"");
    assert_eq!(
        serde_json::to_string(&Tools::only(["Read"])).unwrap(),
        "{\"only\":[\"Read\"]}"
    );
    let ws = WorkspaceScope::new("ws://you/laptop/h7@3", "a/b", true).unwrap();
    assert_eq!(
        serde_json::to_string(&ws).unwrap(),
        "{\"handle\":\"ws://you/laptop/h7@3\",\"subdir\":[\"a\",\"b\"],\"read_only\":true}"
    );
}

#[test]
fn a_pinned_revision_is_narrower_than_the_live_workspace() {
    let live = WorkspaceScope::new("ws://you/laptop/h7", "", false).unwrap();
    let at3 = WorkspaceScope::new("ws://you/laptop/h7@3", "", false).unwrap();
    let at4 = WorkspaceScope::new("ws://you/laptop/h7@4", "", false).unwrap();
    assert!(at3.is_within(&live));
    assert!(!live.is_within(&at3));
    assert_eq!(live.meet(&at3), Some(at3.clone()));
    assert_eq!(at3.meet(&at4), None);
}

#[test]
fn unknown_json_fields_are_refused() {
    let json = serde_json::to_string(&base()).unwrap();
    let extra = json.replacen('{', "{\"new_narrowing\":1,", 1);
    assert!(
        serde_json::from_str::<Limits>(&extra).is_err(),
        "fail closed on fields a later H7 adds"
    );
}

#[test]
fn the_owner_follows_address_rules_and_owns_the_workspace() {
    let mut l = base();
    l.owner = "a b".into();
    assert!(matches!(l.validate(), Err(LimitsError::BadOwner(_))));
    for dots in [".", ".."] {
        let mut l = base();
        l.owner = dots.into();
        assert!(
            matches!(l.validate(), Err(LimitsError::BadOwner(_))),
            "{dots}"
        );
        assert!(h7_kernel::Address::new(dots, "laptop").is_err(), "{dots}");
    }
    let mut l = base();
    l.owner = "mallory".into();
    assert!(
        matches!(l.validate(), Err(LimitsError::OwnerMismatch(_))),
        "ws://you/... is not mallory's"
    );
    assert!(
        h7_kernel::Address::new(OWNER, "laptop").is_ok(),
        "parity with Plan 1A segment rules"
    );
}

#[test]
fn bad_handles_and_subdirs_are_refused() {
    for handle in [
        "",
        "ws://you/laptop",
        "http://a/b/c",
        "ws://you//h7",
        "ws://you/laptop/h7@",
        "ws://a/b/c/d",
        "ws://a b/c d/e",
    ] {
        assert!(
            matches!(
                WorkspaceScope::new(handle, "", false),
                Err(LimitsError::BadHandle(_))
            ),
            "{handle}"
        );
    }
    assert!(WorkspaceScope::new("ws://you/laptop/h7@abc123", "", false).is_ok());
    for subdir in ["..", "a/../b", "/abs", "a//b", "a\\b", "C:", "./a", "a\tb"] {
        assert!(
            matches!(
                WorkspaceScope::new("ws://you/laptop/h7", subdir, false),
                Err(LimitsError::BadSubdir(_))
            ),
            "{subdir}"
        );
    }
}

/// Review C1: serde skips `WorkspaceScope::new`'s split on `/`, so a
/// deserialized block could carry `../..` as one segment, pass `validate`
/// and look narrower than its parent while the jail escapes the workspace.
#[test]
fn a_block_cannot_smuggle_slashes_into_a_subdir_segment() {
    let mut parent = base();
    parent.workspace = Some(WorkspaceScope::new("ws://you/laptop/h7", "src", false).unwrap());
    for seg in ["../..", "/etc", "a/b", "x/../../y", "a\\b", "C:", "..", "."] {
        let mut child = parent.clone();
        child.workspace.as_mut().unwrap().subdir = vec!["src".into(), seg.into()];
        assert!(
            matches!(child.validate(), Err(LimitsError::BadSubdir(_))),
            "{seg:?}"
        );
        // The same block arriving as JSON is refused after decoding too.
        let json = serde_json::to_string(&child).unwrap();
        let decoded: Limits = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(decoded.validate(), Err(LimitsError::BadSubdir(_))),
            "json {seg:?}"
        );
    }
    let json = serde_json::to_value(&parent).unwrap();
    let mut hostile = json.clone();
    hostile["workspace"]["subdir"] = serde_json::json!(["src", "../.."]);
    let decoded: Limits = serde_json::from_value(hostile).unwrap();
    assert!(matches!(decoded.validate(), Err(LimitsError::BadSubdir(_))));
}

#[test]
fn windows_alias_and_overlong_segments_are_refused() {
    for subdir in ["a.", "a ", " a", "src/b.", "src/b "] {
        assert!(
            matches!(
                WorkspaceScope::new("ws://you/laptop/h7", subdir, false),
                Err(LimitsError::BadSubdir(_))
            ),
            "{subdir:?}"
        );
    }
    let long = "a".repeat(256);
    assert!(matches!(
        WorkspaceScope::new("ws://you/laptop/h7", &long, false),
        Err(LimitsError::BadSubdir(_))
    ));
    assert!(WorkspaceScope::new("ws://you/laptop/h7", &"a".repeat(255), false).is_ok());
    assert!(WorkspaceScope::new("ws://you/laptop/h7", "my dir/.config/a.b", false).is_ok());
}

#[test]
fn padded_or_overlong_tool_names_are_refused() {
    let long = "x".repeat(129);
    for bad in [" Read", "Read ", "\tBash", long.as_str()] {
        let mut l = base();
        l.tools = Tools::only([bad]);
        assert!(
            matches!(l.validate(), Err(LimitsError::BadTool(_))),
            "{bad:?}"
        );
    }
    let mut l = base();
    let max = "x".repeat(128);
    l.tools = Tools::only(["mcp__server__tool", max.as_str()]);
    assert!(l.validate().is_ok());
}

#[test]
fn validate_catches_bad_tools_owners_and_huge_budgets() {
    let mut l = base();
    l.tools = Tools::only(["*"]);
    assert!(matches!(l.validate(), Err(LimitsError::BadTool(_))));
    let mut l = base();
    l.owner.clear();
    assert_eq!(l.validate(), Err(LimitsError::NoOwner));
    let mut l = base();
    l.token_budget = Some(u64::MAX);
    assert!(matches!(l.validate(), Err(LimitsError::TooLarge(_))));
}
