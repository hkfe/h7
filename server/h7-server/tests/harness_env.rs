//! Every harness that starts a server gives it its own lock dir, so no
//! test takes a chat lock in ~/.h7 or contends with another test (fixtures
//! share chat ids), and a file for notifications, so none reaches the
//! screen. This reads the harness files: a new harness that starts servers
//! belongs in the list.

use std::path::Path;

const HARNESSES: &[&str] = &[
    "server/h7-server/tests/support/mod.rs",
    "clients/tui/test/server.e2e.test.ts",
    "clients/tui/test/threads.e2e.test.ts",
    "devtools/h7-qa/src/spawn.rs",
    "clients/tui/scripts/render-readme-images.tsx",
];

#[test]
fn every_harness_sets_h7_lock_dir() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for harness in HARNESSES {
        let text = std::fs::read_to_string(root.join(harness))
            .unwrap_or_else(|e| panic!("{harness}: {e}"));
        assert!(
            text.contains("H7_HOME"),
            "{harness} no longer sets H7_HOME: update this list"
        );
        for var in ["H7_LOCK_DIR", "CLAUDE_CONFIG_DIR", "H7_NOTIFY_SINK"] {
            assert!(text.contains(var), "{harness} starts servers without {var}");
        }
    }
}

/// The Rust harnesses, which may start a Codex backend (fake-claude's
/// app-server mode), give it a `CODEX_HOME` of their own.
#[test]
fn every_rust_harness_sets_codex_home() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for harness in [
        "server/h7-server/tests/support/mod.rs",
        "devtools/h7-qa/src/spawn.rs",
    ] {
        let text = std::fs::read_to_string(root.join(harness))
            .unwrap_or_else(|e| panic!("{harness}: {e}"));
        assert!(
            text.contains("CODEX_HOME"),
            "{harness} starts servers without CODEX_HOME"
        );
    }
}
