#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_warden::{Refusal, Taint};

/// Text a hostile peer or agent would put in a name, path or reason:
/// ANSI colour and cursor codes, an 8-bit CSI, a bell, a backspace, a
/// carriage return that rewrites the line, a newline (log forging), DEL,
/// NEL, the Unicode line separator and a right-to-left override.
const HOSTILE: &str = "ok\u{1b}[31mred\u{1b}[2K\u{9b}0m\u{7}\u{8}\rfake\nh7/forged: line\u{7f}\u{85}\u{2028}\u{202e}cba";

/// Raw characters that must never reach a log line or the TUI.
const RAW: [char; 10] = [
    '\u{1b}', '\u{9b}', '\u{7}', '\u{8}', '\r', '\n', '\u{7f}', '\u{85}', '\u{2028}', '\u{202e}',
];

/// Every variant with the exact code it must give. `text` fills every
/// variant that carries text. Changing a code is a wire change (Plan 11
/// registers them), so it fails here first.
fn table(text: &str) -> Vec<(Refusal, &'static str)> {
    let t = || text.to_string();
    vec![
        (Refusal::GrantMissing, "h7/grant_missing"),
        (Refusal::GrantInvalid(t()), "h7/grant_invalid"),
        (Refusal::GrantUntrusted, "h7/grant_untrusted"),
        (Refusal::GrantExpired, "h7/grant_expired"),
        (Refusal::GrantUnknownRef, "h7/grant_unknown_ref"),
        (
            Refusal::GrantSenderMismatch(t()),
            "h7/grant_sender_mismatch",
        ),
        (Refusal::GrantOwnerMismatch(t()), "h7/grant_owner_mismatch"),
        (
            Refusal::IsolationUnavailable(t()),
            "h7/isolation_unavailable",
        ),
        (Refusal::ToolNotGranted(t()), "h7/tool_not_granted"),
        (Refusal::ToolPathsUnknown(t()), "h7/tool_paths_unknown"),
        (Refusal::NoWorkspace, "h7/no_workspace"),
        (Refusal::WorkspaceUnknown(t()), "h7/workspace_unknown"),
        (
            Refusal::PathOutsideWorkspace(t()),
            "h7/path_outside_workspace",
        ),
        (Refusal::ReadOnly(t()), "h7/read_only"),
        (Refusal::TokenBudget, "h7/budget_tokens"),
        (Refusal::WallBudget, "h7/budget_wall"),
        (Refusal::Concurrency(4), "h7/budget_concurrency"),
        (Refusal::UnknownCause, "h7/unknown_cause"),
        (Refusal::LinkControl, "h7/link_control"),
    ]
}

/// Exhaustive on purpose (no `_` arm): a new `Refusal` variant fails to
/// compile here until it gets a slot, and the table test then fails until
/// `table()` and `Refusal::CODES` list it.
fn slot(r: &Refusal) -> usize {
    match r {
        Refusal::GrantMissing => 0,
        Refusal::GrantInvalid(_) => 1,
        Refusal::GrantUntrusted => 2,
        Refusal::GrantExpired => 3,
        Refusal::GrantUnknownRef => 4,
        Refusal::GrantSenderMismatch(_) => 5,
        Refusal::GrantOwnerMismatch(_) => 6,
        Refusal::IsolationUnavailable(_) => 7,
        Refusal::ToolNotGranted(_) => 8,
        Refusal::ToolPathsUnknown(_) => 9,
        Refusal::NoWorkspace => 10,
        Refusal::WorkspaceUnknown(_) => 11,
        Refusal::PathOutsideWorkspace(_) => 12,
        Refusal::ReadOnly(_) => 13,
        Refusal::TokenBudget => 14,
        Refusal::WallBudget => 15,
        Refusal::Concurrency(_) => 16,
        Refusal::UnknownCause => 17,
        Refusal::LinkControl => 18,
    }
}
const SLOTS: usize = 19;

/// `^h7/[a-z_]+$`, without a regex dependency.
fn is_code(s: &str) -> bool {
    s.strip_prefix("h7/").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    })
}

#[test]
fn each_refusal_has_its_pinned_listed_code_and_a_next_step() {
    let plain = table("x");
    let hostile = table(HOSTILE);

    let slots: BTreeSet<usize> = plain.iter().map(|(r, _)| slot(r)).collect();
    assert_eq!(
        slots,
        (0..SLOTS).collect::<BTreeSet<_>>(),
        "table() misses a variant"
    );
    assert_eq!(plain.len(), SLOTS, "table() repeats a variant");

    for ((r, code), (h, _)) in plain.iter().zip(&hostile) {
        assert_eq!(r.code(), *code, "{r:?}");
        assert!(is_code(code), "{code} does not match ^h7/[a-z_]+$");
        assert!(!r.next_step().trim().is_empty(), "{code} has no next step");
        let msg = r.to_string();
        assert!(!msg.trim().is_empty(), "{code} has no message");
        assert!(!msg.contains("h7/"), "messages carry no code: {msg:?}");
        assert_eq!(h.code(), *code, "the code does not depend on the text");
        assert_eq!(h.next_step(), r.next_step(), "nor does the next step");
    }

    let codes: BTreeSet<&str> = plain.iter().map(|(_, c)| *c).collect();
    assert_eq!(codes.len(), SLOTS, "codes are unique");
    assert_eq!(Refusal::CODES.len(), SLOTS, "CODES lists each code once");
    assert_eq!(
        codes,
        Refusal::CODES.into_iter().collect::<BTreeSet<_>>(),
        "CODES lists exactly the codes refusals give"
    );
}

#[test]
fn peer_supplied_text_is_escaped_in_messages() {
    let evil = || HOSTILE.to_string();
    let peer = [
        Refusal::GrantInvalid(evil()),
        Refusal::GrantSenderMismatch(evil()),
        Refusal::GrantOwnerMismatch(evil()),
        Refusal::IsolationUnavailable(evil()),
        Refusal::ToolNotGranted(evil()),
        Refusal::ToolPathsUnknown(evil()),
        Refusal::WorkspaceUnknown(evil()),
        Refusal::PathOutsideWorkspace(evil()),
        Refusal::ReadOnly(evil()),
    ];
    for r in peer {
        let msg = r.to_string();
        for c in RAW {
            assert!(!msg.contains(c), "{}: raw {c:?} in {msg:?}", r.code());
        }
        assert_eq!(msg.lines().count(), 1, "{}: one line only", r.code());
        assert!(msg.contains("\\u{1b}"), "escape not shown in {msg:?}");
    }
}

#[test]
fn a_grant_invalid_reason_reads_as_plain_text_when_it_is_plain() {
    // Task 13 pins this exact message: escaping must not quote plain text.
    let r = Refusal::GrantInvalid("bad signature".into());
    assert_eq!(r.to_string(), "the grant is not valid: bad signature");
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
