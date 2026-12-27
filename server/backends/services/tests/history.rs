#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;

use h7_backend_claude::history::{Entry, project_key};
use h7_backend_services::{ClaudeHistory, TEXT_MAX, entry};
use h7_svc_history::HistorySource;
use serde_json::json;

#[test]
fn entries_map_to_service_entries() {
    let call = entry(&Entry::ToolCall {
        id: "1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
    });
    assert_eq!(
        (call.kind.as_str(), call.tool.as_deref()),
        ("tool_call", Some("Bash"))
    );
    assert!(call.text.contains("ls"));
    let res = entry(&Entry::ToolResult {
        id: "1".into(),
        output: "boom".into(),
        is_error: true,
    });
    assert!(res.is_error);
    assert_eq!(entry(&Entry::User("hi".into())).kind, "user");
    assert_eq!(entry(&Entry::Compacted).kind, "compacted");
}

#[test]
fn every_entry_kind_has_its_text() {
    let text = entry(&Entry::Text("hello".into()));
    assert_eq!((text.kind.as_str(), text.text.as_str()), ("text", "hello"));
    assert_eq!((text.tool, text.is_error), (None, false));
    let res = entry(&Entry::ToolResult {
        id: "1".into(),
        output: "a.txt".into(),
        is_error: false,
    });
    assert_eq!(
        (res.kind.as_str(), res.text.as_str(), res.tool),
        ("tool_result", "a.txt", None)
    );
    let ended = entry(&Entry::TaskEnded {
        task_id: "t1".into(),
        tool_use_id: None,
        status: "completed".into(),
        summary: "built it".into(),
    });
    assert_eq!(
        (ended.kind.as_str(), ended.text.as_str()),
        ("task_ended", "completed: built it")
    );
    assert_eq!(entry(&Entry::Compacted).text, "");
}

#[test]
fn long_entry_text_is_cut_on_a_char_boundary() {
    // 4095 ASCII bytes then 2-byte chars: byte 4096 falls inside one.
    let output = format!("{}{}", "a".repeat(TEXT_MAX - 1), "\u{e9}".repeat(50_000));
    let res = entry(&Entry::ToolResult {
        id: "1".into(),
        output: output.clone(),
        is_error: false,
    });
    assert!(res.text.len() <= TEXT_MAX);
    assert_eq!(res.text, "a".repeat(TEXT_MAX - 1));
    assert!(output.starts_with(&res.text));

    // A `Write` input carries a whole file.
    let call = entry(&Entry::ToolCall {
        id: "2".into(),
        name: "Write".into(),
        input: json!({"file_path": "a.txt", "content": "x".repeat(100 * 1024)}),
    });
    assert_eq!(call.text.len(), TEXT_MAX);
    assert!(call.text.starts_with("{"));

    for e in [
        Entry::User("u".repeat(100 * 1024)),
        Entry::Text("t".repeat(100 * 1024)),
    ] {
        assert_eq!(entry(&e).text.len(), TEXT_MAX);
    }
    // Short text is untouched.
    assert_eq!(entry(&Entry::User("hi".into())).text, "hi");
}

#[test]
fn an_empty_claude_folder_has_no_chats() {
    let dir = tempfile::tempdir().unwrap();
    let h = ClaudeHistory::new(dir.path().to_path_buf());
    assert_eq!(h.backend(), "claude");
    assert!(h.list(Some(dir.path())).unwrap().is_empty());
    assert!(h.read("nope", None).unwrap().is_none());
    assert!(h.usage(None).unwrap().is_empty());
    assert!(h.scan(None, 1024).unwrap().done);
}

const ID: &str = "33333333-3333-3333-3333-333333333333";

/// Puts the merged Claude backend's `tools.jsonl` fixture into
/// `claude_dir` as chat [`ID`] of the project in `work`.
fn store_chat(claude_dir: &Path, work: &Path) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../claude/tests/fixtures/history/sessions/tools.jsonl");
    let project = claude_dir.join("projects").join(project_key(work));
    fs::create_dir_all(&project).unwrap();
    fs::copy(fixture, project.join(format!("{ID}.jsonl"))).unwrap();
}

#[test]
fn a_stored_chat_lists_reads_and_scans() {
    let claude = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    store_chat(claude.path(), work.path());
    let h = ClaudeHistory::new(claude.path().to_path_buf());

    let here = h.list(Some(work.path())).unwrap();
    assert_eq!(here.len(), 1);
    assert_eq!(
        (here[0].id.as_str(), here[0].backend.as_str()),
        (ID, "claude")
    );
    assert!(here[0].here);
    assert!(here[0].modified_ms > 0);

    // No folder asked: the chat is listed, but nowhere is "here".
    let anywhere = h.list(None).unwrap();
    assert_eq!(anywhere.len(), 1);
    assert!(!anywhere[0].here);

    // Another folder: listed, not here.
    let other = tempfile::tempdir().unwrap();
    let elsewhere = h.list(Some(other.path())).unwrap();
    assert_eq!(elsewhere.len(), 1);
    assert!(!elsewhere[0].here);

    let all = h.read(ID, None).unwrap().unwrap();
    assert!(
        all.iter()
            .any(|e| e.kind == "tool_call" && e.tool.as_deref() == Some("Bash"))
    );
    let last = h.read(ID, Some(1)).unwrap().unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(&last[0], all.last().unwrap());
    assert!(h.read(ID, Some(0)).unwrap().unwrap().is_empty());
    assert_eq!(h.read(ID, Some(10_000)).unwrap().unwrap(), all);

    let scanned = h.scan(None, 1 << 20).unwrap();
    assert!(scanned.done);
    assert!(!scanned.items.is_empty());
    assert!(scanned.items.iter().all(|i| i.chat_id == ID));
    assert!(!scanned.cursor.is_empty());
}

#[test]
fn usage_rows_keep_every_count() {
    let claude = tempfile::tempdir().unwrap();
    let project = claude.path().join("projects").join("-work");
    fs::create_dir_all(&project).unwrap();
    let line = json!({
        "type": "assistant",
        "timestamp": "2026-12-03T10:00:00.000Z",
        "message": {"id": "msg_1", "model": "claude-opus-5-5", "usage": {
            "input_tokens": 10, "output_tokens": 20,
            "cache_creation_input_tokens": 30, "cache_read_input_tokens": 40
        }}
    });
    fs::write(project.join("chat.jsonl"), format!("{line}\n")).unwrap();
    let h = ClaudeHistory::new(claude.path().to_path_buf());
    let rows = h.usage(None).unwrap();
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(
        (r.day.as_str(), r.model.as_str()),
        ("2026-12-03", "claude-opus-5-5")
    );
    assert_eq!(
        (
            r.input_tokens,
            r.output_tokens,
            r.cache_creation_tokens,
            r.cache_read_tokens,
            r.messages
        ),
        (10, 20, 30, 40, 1)
    );
    // Since a later time: nothing.
    assert!(h.usage(Some(u64::MAX)).unwrap().is_empty());
}

#[test]
fn read_refuses_ids_that_leave_the_projects_folder() {
    let claude = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    store_chat(claude.path(), work.path());
    let h = ClaudeHistory::new(claude.path().to_path_buf());
    for id in ["../x", "a/b", r"a\b", "C:x", ".."] {
        assert!(h.read(id, None).unwrap().is_none(), "{id}");
    }
}

/// The history service resolves the asked folder through the Warden's
/// jail, which canonicalizes it: on Windows that is `\\?\C:\...`, while
/// Claude Code keys its project folders on the plain path.
#[cfg(windows)]
#[test]
fn a_verbatim_folder_still_finds_its_chats() {
    let claude = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    // Canonical, so 8.3 short names (`RUNNER~1`) are expanded too.
    let verbatim = fs::canonicalize(work.path()).unwrap();
    let shown = verbatim.to_string_lossy().into_owned();
    let plain = shown.strip_prefix(r"\\?\").unwrap();
    store_chat(claude.path(), Path::new(plain));
    let h = ClaudeHistory::new(claude.path().to_path_buf());
    let chats = h.list(Some(&verbatim)).unwrap();
    assert_eq!(chats.len(), 1);
    assert!(chats[0].here);
}
