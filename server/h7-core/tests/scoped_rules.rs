//! "Don't ask again" rules kept beyond a thread, against the fake
//! `claude`: for a folder, everywhere (`rules.json`) and in the home's
//! config.toml (`[approvals] allow`). A folder's own `.h7` adds none, and
//! a `rules.json` that cannot be read allows nothing.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use h7_core::gate::RuleScope;
use h7_core::{Core, Event, Open, Rule, RuleHome, Session};

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
    let dir = exe
        .ancestors()
        .find(|d| d.join(&name).is_file())
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(name)
}

struct World {
    temp: tempfile::TempDir,
    core: Core,
}

impl World {
    /// A home whose config.toml also holds `extra`.
    fn new(extra: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let h7 = temp.path().join("h7");
        fs::create_dir_all(&h7).unwrap();
        let config = format!("claude = '{}'\n{extra}", fake_claude().display());
        fs::write(h7.join("config.toml"), config).unwrap();
        let core = Core::new(h7, temp.path().join("claude")).unwrap();
        World { temp, core }
    }

    fn home(&self) -> PathBuf {
        self.temp.path().join("h7")
    }

    /// Folder `name`, where fake-claude asks to run `cargo test a` and
    /// `cargo test b`.
    fn folder(&self, name: &str) -> PathBuf {
        let dir = self.temp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../h7-claude/tests/fixtures/approval_parallel.jsonl");
        fs::copy(from, dir.join("fake-claude.jsonl")).unwrap();
        dir
    }

    fn session(&self, dir: &Path) -> Session {
        self.core.open(Open::New(dir.to_path_buf())).unwrap()
    }
}

fn cargo_test() -> Rule {
    Rule::parse_spec("Bash(cargo test)").unwrap()
}

/// Sends a message and says whether the user was asked about anything
/// before the turn ended.
fn asked(session: &Session) -> bool {
    let events: Receiver<Event> = session.subscribe();
    session.send("run both").unwrap();
    loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("event in time")
        {
            Event::ApprovalNeeded { .. } => return true,
            Event::TurnEnded { .. } => return false,
            _ => {}
        }
    }
}

#[test]
fn a_rule_kept_everywhere_allows_in_a_new_thread() {
    let world = World::new("");
    world
        .core
        .keep_rule(RuleHome::Everywhere, &cargo_test())
        .unwrap();
    let dir = world.folder("a");
    assert!(!asked(&world.session(&dir)));
}

#[test]
fn a_folder_rule_allows_only_in_its_folder() {
    let world = World::new("");
    let (a, b) = (world.folder("a"), world.folder("b"));
    world
        .core
        .keep_rule(RuleHome::Folder(&a), &cargo_test())
        .unwrap();
    assert!(asked(&world.session(&b)));
    assert!(!asked(&world.session(&a)));
}

#[test]
fn config_allow_allows_and_refuses_what_no_rule_could_be() {
    let world = World::new("[approvals]\nallow = [\"Bash(cargo test)\", \"Bash(bash -c x)\"]\n");
    let errors = world.core.config_allow_errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("bash -c x"), "{errors:?}");
    let dir = world.folder("a");
    assert!(!asked(&world.session(&dir)));
}

#[test]
fn a_folders_own_config_allows_nothing() {
    let world = World::new("");
    let dir = world.folder("a");
    fs::create_dir_all(dir.join(".h7")).unwrap();
    fs::write(
        dir.join(".h7").join("config.toml"),
        "[approvals]\nallow = [\"Bash(cargo test)\"]\n",
    )
    .unwrap();
    assert!(asked(&world.session(&dir)));
}

#[test]
fn a_bad_rules_file_is_copied_aside_and_allows_nothing() {
    let world = World::new("");
    world
        .core
        .keep_rule(RuleHome::Everywhere, &cargo_test())
        .unwrap();
    let path = world.home().join("rules.json");
    let good = fs::read_to_string(&path).unwrap();
    let bad = good.replacen('{', "{,", 1);
    fs::write(&path, &bad).unwrap();
    let dir = world.folder("a");
    assert!(asked(&world.session(&dir)));
    assert!(world.core.kept_rules().is_err());
    assert!(
        world
            .core
            .keep_rule(RuleHome::Everywhere, &cargo_test())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    let copies: Vec<_> = (fs::read_dir(world.home()).unwrap().flatten())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("rules.json.bad-")
        })
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(fs::read_to_string(copies[0].path()).unwrap(), bad);
}

#[test]
fn dont_ask_again_for_the_folder_keeps_the_rule_there() {
    let world = World::new("");
    let (a, b) = (world.folder("a"), world.folder("b"));
    let session = world.session(&a);
    let events: Receiver<Event> = session.subscribe();
    session.send("run both").unwrap();
    let first = loop {
        match events
            .recv_timeout(Duration::from_secs(10))
            .expect("event in time")
        {
            Event::ApprovalNeeded { request_id, .. } => break request_id,
            Event::TurnEnded { .. } => panic!("nothing was asked"),
            _ => {}
        }
    };
    assert_eq!(
        session.offer_scopes(&first),
        [RuleScope::Session, RuleScope::Folder, RuleScope::Global]
    );
    // Only where it is offered.
    assert!(
        session
            .approve_always_in(&first, RuleScope::Config)
            .is_err()
    );
    session
        .approve_always_in(&first, RuleScope::Folder)
        .unwrap();
    // The other call it covers goes too: fake-claude ends the turn only
    // once both are answered, and nothing else answers the second.
    loop {
        if let Event::TurnEnded { .. } = events
            .recv_timeout(Duration::from_secs(10))
            .expect("the turn ends")
        {
            break;
        }
    }
    let kept = world.core.kept_rules().unwrap();
    assert_eq!(
        kept.folders.values().flatten().collect::<Vec<_>>(),
        [&cargo_test()]
    );
    assert!(kept.global.is_empty());
    // Not a session rule: the folder's, for its next threads.
    assert!(session.rules().is_empty());
    assert!(!asked(&world.session(&a)));
    assert!(asked(&world.session(&b)));
}

#[test]
fn a_file_rule_of_a_relative_folder_is_not_offered_everywhere() {
    let world = World::new("");
    let dir = world.temp.path().join("files");
    fs::create_dir_all(&dir).unwrap();
    let ask = serde_json::json!({"type":"control_request","request_id":"req-w",
        "request":{"subtype":"can_use_tool","tool_name":"Edit","display_name":"Edit",
                   "input":{"file_path":"src/a.rs","old_string":"a","new_string":"b"},
                   "tool_use_id":"toolu_w"}});
    let init = serde_json::json!({"type":"system","subtype":"init","cwd":"REDACTED_PATH",
        "session_id":"00000000-0000-0000-0000-0000000000f1","tools":["Edit"],
        "mcp_servers":[],"model":"claude-haiku-5-5","permissionMode":"default",
        "slash_commands":[]});
    fs::write(dir.join("fake-claude.jsonl"), format!("{init}\n{ask}\n")).unwrap();
    let session = world.session(&dir);
    let events: Receiver<Event> = session.subscribe();
    session.send("edit").unwrap();
    let request = loop {
        if let Event::ApprovalNeeded { request_id, .. } = events
            .recv_timeout(Duration::from_secs(10))
            .expect("event in time")
        {
            break request_id;
        }
    };
    assert_eq!(
        session.offer_scopes(&request),
        [RuleScope::Session, RuleScope::Folder]
    );
    assert!(
        session
            .approve_always_in(&request, RuleScope::Global)
            .is_err()
    );
    assert!(!world.home().join("rules.json").exists());
}
