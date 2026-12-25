#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_warden::{Action, PathAccess, Paths, Refusal, Taint};

fn every_refusal() -> Vec<Refusal> {
    vec![
        Refusal::GrantMissing,
        Refusal::GrantInvalid("x".into()),
        Refusal::GrantUntrusted,
        Refusal::GrantExpired,
        Refusal::GrantUnknownRef,
        Refusal::GrantSenderMismatch("laptop".into()),
        Refusal::GrantOwnerMismatch("mallory".into()),
        Refusal::IsolationUnavailable("I3".into()),
        Refusal::ToolNotGranted("Bash".into()),
        Refusal::ToolPathsUnknown("Bash".into()),
        Refusal::NoWorkspace,
        Refusal::WorkspaceUnknown("ws://you/laptop/h7".into()),
        Refusal::PathOutsideWorkspace("/etc".into()),
        Refusal::ReadOnly("/w/a".into()),
        Refusal::TokenBudget,
        Refusal::WallBudget,
        Refusal::Concurrency(2),
        Refusal::UnknownCause,
        Refusal::LinkControl,
    ]
}

#[test]
fn every_refusal_has_a_unique_listed_code_and_a_next_step() {
    let codes: BTreeSet<&str> = every_refusal().iter().map(Refusal::code).collect();
    assert_eq!(codes.len(), every_refusal().len(), "codes are not unique");
    assert_eq!(codes, Refusal::CODES.into_iter().collect::<BTreeSet<_>>());
    for r in every_refusal() {
        assert!(r.code().starts_with("h7/"), "{}", r.code());
        assert!(!r.next_step().is_empty());
        assert!(!r.to_string().is_empty());
        assert!(
            !r.to_string().contains("h7/"),
            "messages carry no code: {r}"
        );
    }
}

#[test]
fn taint_bits_combine_and_keep_their_frozen_values() {
    let mut t = Taint::NONE;
    assert!(t.is_clean());
    t |= Taint::WEB;
    let both = t | Taint::PLUGIN;
    assert!(both.contains(Taint::WEB) && both.contains(Taint::PLUGIN));
    assert!(!both.contains(Taint::OTHER_AGENT));
    assert_eq!(both.bits(), Taint::WEB.bits() | Taint::PLUGIN.bits());
    let all = [
        Taint::WEB,
        Taint::OUTSIDE_WORKSPACE,
        Taint::OTHER_AGENT,
        Taint::PLUGIN,
    ];
    assert_eq!(
        all.map(Taint::bits),
        [1, 2, 4, 8],
        "frozen: never renumber or reuse"
    );
}

#[test]
fn paths_say_listed_none_or_unknown() {
    let listed = Action::Tool {
        name: "Read".into(),
        paths: Paths::Listed(vec![PathAccess::read("a")]),
        web: false,
    };
    assert!(matches!(listed, Action::Tool { paths: Paths::Listed(ref p), .. } if !p[0].write));
    assert!(PathAccess::write("b").write);
    assert_ne!(Paths::None, Paths::Unknown);
}
