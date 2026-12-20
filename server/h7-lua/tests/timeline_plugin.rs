//! The opt-in `timeline` plugin (`plugin-registry/timeline`): `/timeline`
//! shows a thread's turns, tool calls and approval waits on one time line.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use h7_core::{Core, Open, Session};
use h7_lua::{Level, Scripts, Setup, UiPiece};
use serde_json::{Value, json};

fn session(temp: &Path) -> Session {
    let core = Core::new(temp.join("h7"), temp.join("claude")).unwrap();
    let dir = temp.join("chat");
    fs::create_dir_all(&dir).unwrap();
    core.open(Open::New(dir)).unwrap()
}

fn load() -> Scripts {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/timeline/init.luau");
    let code: &'static str = Box::leak(fs::read_to_string(file).unwrap().into_boxed_str());
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![("timeline.luau", code)],
        id_of: Some(Arc::new(|_: &Session| Some("s1".to_string()))),
        ..Setup::default()
    });
    let errors: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(errors.is_empty(), "{errors:?}");
    scripts
}

/// Each row as (depth, name, took, bar start, bar len).
fn rows(scripts: &mut Scripts) -> Vec<(u64, String, String, f64, f64)> {
    let shown: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    let wire = serde_json::to_value(&shown[0]).unwrap();
    assert_eq!(wire["kind"], "list", "{wire}");
    let text = |cell: &Value| -> String {
        (cell.as_array().unwrap().iter())
            .map(|s| s["text"].as_str().unwrap().to_string())
            .collect()
    };
    let rows = wire["rows"].as_array().cloned().unwrap_or_default();
    rows.iter()
        .map(|row| {
            let cells = &row["cells"];
            (
                row["depth"].as_u64().unwrap_or(0),
                text(&cells["name"]),
                text(&cells["took"]),
                cells["bar"]["start"].as_f64().unwrap(),
                cells["bar"]["len"].as_f64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn turns_calls_and_approval_waits_are_measured() {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path());
    let mut scripts = load();
    // A time far in the past, so "now" is far after every event: the bars
    // are checked as fractions of the whole line below.
    let t0: u64 = 1_000_000;
    let events = [
        json!({"kind": "user", "text": "fix the build\nplease", "at_ms": t0}),
        json!({"kind": "tool_call", "id": "c1", "name": "Bash", "input": {}, "at_ms": t0 + 1_000}),
        json!({"kind": "approval_needed", "request_id": "r1", "tool": "Bash", "input": {}, "at_ms": t0 + 1_000}),
        json!({"kind": "approval_resolved", "request_id": "r1", "at_ms": t0 + 31_000}),
        json!({"kind": "tool_result", "id": "c1", "output": "ok", "is_error": false, "at_ms": t0 + 33_000}),
        json!({"kind": "turn_ended", "usage": {}, "cost_usd": 0.1, "duration_ms": 40_000,
               "context_used": 1, "context_window": 2, "at_ms": t0 + 40_000}),
        json!({"kind": "user", "text": "now the tests", "at_ms": t0 + 100_000}),
        json!({"kind": "tool_call", "id": "c2", "name": "Read", "input": {}, "at_ms": t0 + 101_000}),
    ];
    for mut event in events {
        event["session_id"] = json!("s1");
        scripts.dispatch(&event, Some(&session));
    }
    // Another thread's events stay out of this one's.
    scripts.dispatch(
        &json!({"kind": "user", "text": "elsewhere", "session_id": "s2", "at_ms": t0}),
        None,
    );
    assert!(scripts.run_command("timeline", "", Some(&session)));
    let rows = rows(&mut scripts);
    let names: Vec<_> = rows
        .iter()
        .map(|r| (r.0, r.1.as_str(), r.2.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            (0, "fix the build", "40s"),
            (1, "Bash", "32s"),
            (1, "waiting for you: Bash", "30s"),
            (0, "now the tests", "…"),
            (1, "Read", "…"),
        ]
    );
    // One time line: the first turn starts at 0; the wait starts a second
    // after it; a running turn reaches the end.
    assert_eq!(rows[0].3, 0.0);
    assert!(rows[2].3 > 0.0 && rows[2].3 < rows[3].3);
    assert!((rows[3].3 + rows[3].4 - 1.0).abs() < 1e-9);
    assert!(rows[0].4 > 0.0 && rows[0].4 < rows[3].3);
}

#[test]
fn a_stopped_claude_ends_the_turn_and_a_woken_thread_starts_over() {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path());
    let mut scripts = load();
    let events = [
        json!({"kind": "user", "text": "long job", "at_ms": 1_000}),
        json!({"kind": "tool_call", "id": "c1", "name": "Bash", "input": {}, "at_ms": 2_000}),
        json!({"kind": "approval_needed", "request_id": "r1", "tool": "Bash", "input": {}, "at_ms": 2_000}),
        json!({"kind": "ended", "reason": "exit", "at_ms": 12_000}),
    ];
    for mut event in events {
        event["session_id"] = json!("s1");
        scripts.dispatch(&event, Some(&session));
    }
    assert!(scripts.run_command("timeline", "", Some(&session)));
    let ended: Vec<_> = rows(&mut scripts).into_iter().map(|r| (r.1, r.2)).collect();
    assert_eq!(
        ended,
        [
            ("long job".to_string(), "11s".to_string()),
            ("Bash".to_string(), "10s".to_string()),
            ("waiting for you: Bash".to_string(), "10s".to_string()),
        ]
    );
    // Woken, the thread reads its chat again: the turns come from there.
    scripts.dispatch(
        &json!({"kind": "woke", "cwd": "dir", "session_id": "s1", "at_ms": 20_000}),
        Some(&session),
    );
    assert!(scripts.run_command("timeline", "", Some(&session)));
    assert_eq!(rows(&mut scripts), []);
}

#[test]
fn no_thread_or_no_turns() {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path());
    let mut scripts = load();
    assert!(scripts.run_command("timeline", "", None));
    let shown: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(
        matches!(&shown[..], [UiPiece::Notice { text, level: Level::Warn }] if text.contains("open a thread")),
        "{shown:?}"
    );
    assert!(scripts.run_command("timeline", "", Some(&session)));
    assert_eq!(rows(&mut scripts), []);
}
