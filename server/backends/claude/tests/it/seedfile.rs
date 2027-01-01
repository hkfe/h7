#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The session file trial (routes spec 7.8): the writer's lines against
//! session files recorded from two Claude Code versions
//! (`tests/fixtures/seedfile`), the folder it writes in, and that it
//! never touches a file that exists. Whether the CLI resumes the file is
//! a manual run (docs/proposals/2026-12-30-claude-session-file-trial.md).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use h7_backend_claude::history::{project_key, rfc3339_ms};
use h7_backend_claude::seedfile::{
    CONFIG_DIR_VAR, Ids, Item, NO_RESULT, Transcript, config_dir_from, lines, project_dir,
    remove_session, shape, write, write_session,
};
use serde_json::{Value, json};

const RECORDED: [(&str, &str); 2] = [
    (
        "2.1.337",
        include_str!("../fixtures/seedfile/2.1.337.jsonl"),
    ),
    (
        "2.1.358",
        include_str!("../fixtures/seedfile/2.1.358.jsonl"),
    ),
];

/// Keys every line must have for the CLI to read it as a chat line.
const NEEDED: [&str; 10] = [
    "parentUuid",
    "isSidechain",
    "type",
    "message",
    "uuid",
    "timestamp",
    "sessionId",
    "cwd",
    "message.role",
    "message.content",
];

/// Keys an assistant line must have too.
const NEEDED_ASSISTANT: [&str; 5] = [
    "message.id",
    "message.model",
    "message.type",
    "message.content[].type",
    "message.stop_reason",
];

fn parse(text: &str) -> Vec<Value> {
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// What kind of chat line `line` is: `user/str`, `assistant/text`,
/// `assistant/tool_use` or `user/tool_result`.
fn kind(line: &Value) -> String {
    let content = &line["message"]["content"];
    let block = match content {
        Value::String(_) => "str",
        _ => content[0]["type"].as_str().unwrap(),
    };
    format!("{}/{block}", line["type"].as_str().unwrap())
}

/// The recorded shapes by kind, for one version.
fn recorded(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in parse(text) {
        out.entry(kind(&line)).or_default().extend(shape(&line));
    }
    out
}

fn is_uuid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    let lens: Vec<usize> = parts.iter().map(|p| p.len()).collect();
    lens == [8, 4, 4, 4, 12]
        && parts
            .iter()
            .all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
}

/// A history with one of each kind: text, a call and its result, more
/// text, then a call whose result never came.
fn history() -> Vec<Item> {
    vec![
        Item::User("fix the tests".into()),
        Item::Text("I will run them.".into()),
        Item::ToolUse {
            id: "toolu_1".into(),
            name: "Bash".into(),
            input: json!({"command": "cargo test", "description": "Run the tests"}),
        },
        Item::ToolResult {
            id: "toolu_1".into(),
            output: "1 failed".into(),
            is_error: false,
        },
        Item::Text("One failed.".into()),
        Item::User("and now?".into()),
        Item::Text("[run] cargo test\nok: all passed".into()),
        Item::ToolUse {
            id: "toolu_2".into(),
            name: "Read".into(),
            input: json!({"file_path": "/work/demo/a.rs"}),
        },
    ]
}

fn written(items: &[Item]) -> Vec<Value> {
    let t = Transcript {
        cwd: Path::new("/work/demo"),
        model: "claude-opus-5",
        items,
    };
    let mut ids = Ids::from_base(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    lines("11111111-2222-4333-8444-555555555555", &t, &mut ids, 0)
}

#[test]
fn the_recorded_files_link_lines_as_the_writer_does() {
    for (version, text) in RECORDED {
        let lines = parse(text);
        let mut parent = Value::Null;
        let mut calls: BTreeMap<String, Value> = BTreeMap::new();
        for line in &lines {
            assert_eq!(line["parentUuid"], parent, "{version}");
            assert!(is_uuid(line["uuid"].as_str().unwrap()), "{version}");
            assert_eq!(line["version"], version);
            parent = line["uuid"].clone();
            let block = &line["message"]["content"][0];
            match block["type"].as_str() {
                Some("tool_use") => {
                    calls.insert(
                        block["id"].as_str().unwrap().to_owned(),
                        line["uuid"].clone(),
                    );
                }
                Some("tool_result") => {
                    let from = &calls[block["tool_use_id"].as_str().unwrap()];
                    assert_eq!(&line["sourceToolAssistantUUID"], from, "{version}");
                }
                _ => {}
            }
        }
        let kinds: BTreeSet<String> = lines.iter().map(kind).collect();
        for want in [
            "user/str",
            "assistant/text",
            "assistant/tool_use",
            "user/tool_result",
        ] {
            assert!(kinds.contains(want), "{version} has no {want}");
        }
    }
}

#[test]
fn every_line_has_only_keys_both_versions_write() {
    let lines = written(&history());
    for (version, text) in RECORDED {
        let shapes = recorded(text);
        for line in &lines {
            let k = kind(line);
            let known = &shapes[&k];
            let ours = shape(line);
            let extra: Vec<_> = ours.difference(known).collect();
            assert!(extra.is_empty(), "{version} {k}: {extra:?}");
        }
    }
}

#[test]
fn every_line_has_the_keys_the_cli_reads() {
    for line in written(&history()) {
        let ours = shape(&line);
        for key in NEEDED {
            assert!(ours.contains(key), "{}: {key}", kind(&line));
        }
        if line["type"] == "assistant" {
            for key in NEEDED_ASSISTANT {
                assert!(ours.contains(key), "{}: {key}", kind(&line));
            }
        }
        assert_eq!(line["isSidechain"], false);
        assert_eq!(line["userType"], "external");
        assert_eq!(line["cwd"], "/work/demo");
        let at = line["timestamp"].as_str().unwrap();
        assert!(rfc3339_ms(at).is_some(), "{at}");
    }
}

#[test]
fn ids_and_parent_links_are_as_the_cli_writes_them() {
    let lines = written(&history());
    let mut parent = Value::Null;
    let mut seen = BTreeSet::new();
    let mut calls: BTreeMap<String, Value> = BTreeMap::new();
    for line in &lines {
        assert_eq!(line["sessionId"], "11111111-2222-4333-8444-555555555555");
        assert_eq!(line["parentUuid"], parent);
        let uuid = line["uuid"].as_str().unwrap();
        assert!(is_uuid(uuid), "{uuid}");
        assert!(seen.insert(uuid.to_owned()), "{uuid} twice");
        parent = line["uuid"].clone();
        let block = &line["message"]["content"][0];
        match block["type"].as_str() {
            Some("tool_use") => {
                calls.insert(
                    block["id"].as_str().unwrap().to_owned(),
                    line["uuid"].clone(),
                );
            }
            Some("tool_result") => {
                let from = &calls[block["tool_use_id"].as_str().unwrap()];
                assert_eq!(&line["sourceToolAssistantUUID"], from);
            }
            _ => {}
        }
    }
    // Blocks of one reply share its message id, and a user line ends it.
    let ids: Vec<&str> = (lines.iter())
        .filter(|l| l["type"] == "assistant")
        .map(|l| l["message"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids[0], ids[1], "text then its call");
    assert_ne!(ids[1], ids[2], "the reply after the result");
    assert!(ids.iter().all(|id| id.starts_with("msg_")));
}

#[test]
fn the_history_becomes_the_lines_it_should() {
    let lines = written(&history());
    let kinds: Vec<String> = lines.iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            "user/str",
            "assistant/text",
            "assistant/tool_use",
            "user/tool_result",
            "assistant/text",
            "user/str",
            "assistant/text",
            "assistant/tool_use",
            "user/tool_result",
        ]
    );
    // A call with no result gets one, so the API takes the history.
    let last = &lines[8]["message"]["content"][0];
    assert_eq!(last["tool_use_id"], "toolu_2");
    assert_eq!(last["content"], NO_RESULT);
    assert_eq!(last["is_error"], true);
    // Each line of a reply that calls a tool says so.
    assert_eq!(lines[1]["message"]["stop_reason"], "tool_use");
    assert_eq!(lines[4]["message"]["stop_reason"], "end_turn");
    assert_eq!(lines[0]["message"]["content"], "fix the tests");
    assert_eq!(
        lines[6]["message"]["content"][0]["text"],
        "[run] cargo test\nok: all passed"
    );
}

#[test]
fn a_result_with_no_call_is_text() {
    let items = [
        Item::User("hi".into()),
        Item::ToolResult {
            id: "lost".into(),
            output: "out".into(),
            is_error: true,
        },
    ];
    let lines = written(&items);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["message"]["content"][0]["text"], "failed: out");
}

fn env(value: Option<&str>) -> BTreeMap<String, Option<String>> {
    BTreeMap::from([(CONFIG_DIR_VAR.to_owned(), value.map(str::to_owned))])
}

#[test]
fn the_folder_follows_the_accounts_claude_config_dir() {
    let home = Some(PathBuf::from("/home/u"));
    let process = Some(OsString::from("/srv/claude"));
    // The account's own folder wins.
    let got = config_dir_from(&env(Some("/acct/work")), process.clone(), home.clone());
    assert_eq!(got, Some(PathBuf::from("/acct/work")));
    let got = config_dir_from(&env(Some("~/.claude-work")), process.clone(), home.clone());
    assert_eq!(got, Some(PathBuf::from("/home/u").join(".claude-work")));
    // An account that removes it: the default folder.
    let got = config_dir_from(&env(None), process.clone(), home.clone());
    assert_eq!(got, Some(PathBuf::from("/home/u").join(".claude")));
    // The default login: the server's variable, else `~/.claude`.
    let got = config_dir_from(&BTreeMap::new(), process, home.clone());
    assert_eq!(got, Some(PathBuf::from("/srv/claude")));
    let got = config_dir_from(&BTreeMap::new(), Some(OsString::new()), home.clone());
    assert_eq!(got, Some(PathBuf::from("/home/u").join(".claude")));
    assert_eq!(config_dir_from(&BTreeMap::new(), None, None), None);
}

#[test]
fn the_file_goes_in_the_projects_folder_of_the_config_dir() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("acct");
    let cwd = temp.path().join("work").join("demo");
    let items = history();
    let t = Transcript {
        cwd: &cwd,
        model: "claude-opus-5",
        items: &items,
    };
    let id = write_session(&config, &t).unwrap();
    let file = config
        .join("projects")
        .join(project_key(&cwd))
        .join(format!("{id}.jsonl"));
    let text = fs::read_to_string(&file).unwrap();
    let lines = parse(&text);
    assert_eq!(lines.len(), 9);
    assert!(lines.iter().all(|l| l["sessionId"] == id.as_str()));
    assert!(is_uuid(&id), "{id}");
}

#[test]
fn an_unused_file_is_removed() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("acct");
    let cwd = temp.path().join("work").join("demo");
    let items = history();
    let t = Transcript {
        cwd: &cwd,
        model: "claude-opus-5",
        items: &items,
    };
    let id = write_session(&config, &t).unwrap();
    let file = config
        .join("projects")
        .join(project_key(&cwd))
        .join(format!("{id}.jsonl"));
    assert!(file.exists());
    assert!(remove_session(&config, &cwd, "../x").is_err());
    remove_session(&config, &cwd, &id).unwrap();
    assert!(!file.exists());
}

#[test]
fn an_existing_project_folder_is_reused() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = Path::new("/work/demo");
    let there = temp.path().join("projects").join(project_key(cwd));
    fs::create_dir_all(&there).unwrap();
    assert_eq!(project_dir(temp.path(), cwd).unwrap(), there);
}

#[test]
fn a_key_too_long_for_a_new_folder_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = PathBuf::from(format!("/{}", "a".repeat(260)));
    assert!(project_dir(temp.path(), &cwd).is_err());
}

#[test]
fn no_existing_file_is_modified() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("p");
    fs::create_dir_all(&dir).unwrap();
    let session = "11111111-2222-4333-8444-555555555555";
    let path = dir.join(format!("{session}.jsonl"));
    fs::write(&path, "the CLI's own\n").unwrap();
    let lines = written(&history());
    assert!(write(&dir, session, &lines).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "the CLI's own\n");
}

#[test]
fn a_write_error_leaves_no_file() {
    let temp = tempfile::tempdir().unwrap();
    // The projects folder is a file: no folder can be made in it.
    fs::write(temp.path().join("projects"), "not a folder").unwrap();
    let items = history();
    let t = Transcript {
        cwd: Path::new("/work/demo"),
        model: "m",
        items: &items,
    };
    assert!(write_session(temp.path(), &t).is_err());
    assert_eq!(
        fs::read_to_string(temp.path().join("projects")).unwrap(),
        "not a folder"
    );
}

#[test]
fn a_history_with_no_message_is_not_written() {
    let temp = tempfile::tempdir().unwrap();
    let items = [Item::Text("only the agent".into())];
    let t = Transcript {
        cwd: Path::new("/work/demo"),
        model: "m",
        items: &items,
    };
    assert!(write_session(temp.path(), &t).is_err());
    assert!(!temp.path().join("projects").exists());
}
