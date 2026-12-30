#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The 0.5 import against a small 0.5 home written in the 0.5 file formats
//! (`server/h7-server/src/kept.rs` and `server/h7-core/src/home.rs` at the
//! last 0.5 commit): what each kept thread becomes, that a run is recorded
//! and never writes twice, and that a failure is reported, not hidden.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use h7_gateway::kinds::{TreeKinds, node_types};
use h7_identity::{Level, Limits, Tools};
use h7_kernel::{Address, genesis_hash};
use h7_server::import05::{
    self, Report, Target, codes, marker, pending, run_pending, settings, thread::TEXT_MAX,
};
use h7_server::open_chat::StoredChats;
use h7_services_api::pb::history::HistoryChat;
use h7_services_api::pb::thread as t;
use h7_statetree::derive::Derivers;
use h7_statetree::replicator::{Replicator, ReplicatorConfig};
use h7_store::StoreConfig;
use h7_store::catchup::CatchUp;
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use h7_svc_history::{ChatOpener, OpenChat};
use h7_threads::approval::kept::{RULES_FILE, RulesFile};
use h7_threads::approval::rules::Rule;
use h7_threads::derive::ThreadDeriver;
use h7_threads::facts::SchemaFacts;
use h7_threads::state::ThreadState;
use prost::Message;
use serde_json::{Value, json};

const NODE: &str = "h7://you/laptop";
const NOW_MS: u64 = 1_900_000_000_000;
/// A window the syncer never reaches inside one test.
const NEVER_MS: u64 = 3_600_000;

fn node() -> Address {
    NODE.parse().unwrap()
}

fn limits() -> Limits {
    Limits {
        owner: "you".into(),
        tools: Tools::All,
        workspace: None,
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation: Level::I0,
        expires_at: 2_000_000_000,
    }
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn write_json(dir: &Path, name: &str, v: &Value) {
    write(dir, name, &serde_json::to_string_pretty(v).unwrap());
}

fn rule(spec: &str) -> Value {
    serde_json::to_value(Rule::parse_spec(spec).unwrap()).unwrap()
}

/// A Claude Code chat file (`<claude dir>/projects/<key>/<id>.jsonl`), in
/// the CLI's own line format.
fn claude_chat(claude: &Path, cwd: &Path, id: &str) {
    let key = h7_backend_claude::history::project_key(cwd);
    let s = |v: Value| v.to_string();
    let lines = [
        s(
            json!({"parentUuid": null, "isSidechain": false, "type": "user",
            "message": {"role": "user", "content": "List the files here, please."},
            "uuid": "u1", "timestamp": "2026-12-03T10:00:00.000Z", "cwd": cwd, "sessionId": id}),
        ),
        s(
            json!({"parentUuid": "u1", "isSidechain": false, "type": "assistant",
            "message": {"model": "m", "id": "msg_c", "type": "message", "role": "assistant",
                "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}]},
            "uuid": "u2", "timestamp": "2026-12-03T10:00:01.000Z", "sessionId": id}),
        ),
        s(
            json!({"parentUuid": "u2", "isSidechain": false, "type": "user",
            "message": {"role": "user", "content": [{"tool_use_id": "toolu_1", "type": "tool_result", "content": "a.txt", "is_error": false}]},
            "uuid": "u3", "timestamp": "2026-12-03T10:00:02.000Z", "sessionId": id}),
        ),
        s(
            json!({"parentUuid": "u3", "isSidechain": false, "type": "assistant",
            "message": {"model": "m", "id": "msg_d", "type": "message", "role": "assistant",
                "content": [{"type": "text", "text": "Done: a.txt."}]},
            "uuid": "u4", "timestamp": "2026-12-03T10:00:03.000Z", "sessionId": id}),
        ),
    ];
    write(
        &claude.join("projects").join(key),
        &format!("{id}.jsonl"),
        &(lines.join("\n") + "\n"),
    );
}

/// The small 0.5 home: a Claude thread (pinned and named in chats.json,
/// with a session rule and a queued message), a Codex thread with its
/// transcript snapshot, a closed Codex thread, and the settings files.
struct Old {
    _temp: tempfile::TempDir,
    home: PathBuf,
    backup: PathBuf,
    claude: PathBuf,
    cwd: PathBuf,
}

fn old_home() -> Old {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("h7");
    let backup = home.join("backup-0.5-1800000000");
    let claude = temp.path().join(".claude");
    let cwd = temp.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    claude_chat(&claude, &cwd, "chat-claude");

    write_json(
        &backup,
        "threads.json",
        &json!({"epoch": 3, "threads": [{
            "id": "s3-1", "chat_id": "chat-claude", "cwd": cwd, "model": "opus",
            "mode": "acceptEdits", "effort": "high", "title": "Old title",
            "rules": [rule("Bash(cargo test)")], "since_ms": 1_700_000_000_000u64,
            "queued": [{"id": "q1", "rev": 1, "text": "and then run the tests"}],
            "queue_next": 2, "aliases": ["older-id"], "cost_usd": 0.25
        }]}),
    );
    write_json(
        &backup,
        "backend-threads.json",
        &json!({"epoch": 3, "threads": [{
            "id": "s3-2", "backend": "codex", "chat_id": "codex-thread", "cwd": cwd,
            "transcript_file": "transcript-ab12.json", "interrupted": true
        }]}),
    );
    write_json(
        &backup,
        "transcript-ab12.json",
        &json!([
            {"kind": "started", "session_id": "codex-thread", "model": "gpt", "cwd": "/w", "tools": [], "mcp_servers": [], "slash_commands": []},
            {"kind": "user", "text": "fix the build"},
            {"kind": "text_delta", "text": "Look"},
            {"kind": "thinking", "id": "th1", "text": "the build fails on lint"},
            {"kind": "tool_call", "id": "c1", "name": "shell", "input": {"command": ["cargo", "build"]}},
            {"kind": "tool_result", "id": "c1", "output": "ok", "is_error": false},
            {"kind": "text", "text": "Fixed."},
            {"kind": "turn_ended", "usage": {}, "cost_usd": 0.1, "duration_ms": 5, "context_used": 1, "context_window": 9},
            {"kind": "notice", "text": "rate limited", "level": "warn"},
            {"kind": "a_kind_from_a_newer_0.5", "x": 1}
        ]),
    );
    write_json(
        &backup,
        "closed-threads.json",
        &json!({"threads": [{
            "id": "s2-7", "backend": "codex", "chat_id": "codex-closed", "cwd": cwd,
            "transcript_file": "transcript-cd34.json"
        }]}),
    );
    write_json(
        &backup,
        "transcript-cd34.json",
        &json!([{"kind": "user", "text": "an old question"}, {"kind": "text", "text": "an old answer"}]),
    );
    write_json(
        &backup,
        "chats.json",
        &json!({"chat-claude": {"name": "Listing files", "pinned": true, "plugins": {"x": {}}}}),
    );
    write_json(
        &backup,
        "rules.json",
        &json!({"format": 1, "folders": {"/w": [rule("Bash(npm test)")]}, "global": [rule("Bash(cargo check)")]}),
    );
    write(
        &backup,
        "config.toml",
        r#"model = "opus"
effort = "high"

[approvals]
allow = ["Bash(cargo fmt)", { rule = "mcp__h7__git_status", by = "install:git" }, "Bash(cd x && rm)"]

[plugins.allowed]
weather = ["http"]

[plugins.weather]
city = "Dublin"
"#,
    );
    write(
        &backup,
        "secrets.toml",
        "[plugins.weather]\napi_key = \"x\"\n",
    );
    write(
        &backup,
        "scripts/weather/plugin.toml",
        "name = \"weather\"\n",
    );
    Old {
        _temp: temp,
        home,
        backup,
        claude,
        cwd,
    }
}

fn open_store(home: &Path) -> Store {
    let mut cfg = StoreConfig::new(home).with_sync_window_ms(NEVER_MS);
    cfg.search_heap_bytes = 15_000_000;
    Store::open(cfg).unwrap()
}

async fn run(old: &Old, store: &Store) -> Report {
    let node = node();
    let limits = limits();
    let target = Target {
        home: &old.home,
        store,
        node: &node,
        limits: &limits,
        claude_dir: Some(&old.claude),
        now_ms: NOW_MS,
    };
    import05::import(&target, &old.backup).await
}

async fn log(store: &Store, thread: &Address) -> Vec<StoredEntry> {
    match store
        .logs()
        .catch_up(thread, 0, genesis_hash(thread), 10_000)
        .await
        .unwrap()
    {
        CatchUp::Entries { entries, more } => {
            assert!(!more);
            entries
        }
        other => panic!("expected entries, got {other:?}"),
    }
}

fn thread(id: &str) -> Address {
    node().child("thread", id).unwrap()
}

fn kinds(entries: &[StoredEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.entry.kind.as_str()).collect()
}

fn fold(me: &Address, entries: &[StoredEntry]) -> ThreadState {
    let mut state = ThreadState::new(me);
    for e in entries {
        state.apply(me, &e.entry, e.hash, &SchemaFacts);
    }
    state
}

fn notices(entries: &[StoredEntry]) -> Vec<t::NoticeEvent> {
    entries
        .iter()
        .filter(|e| e.entry.kind == "thread.notice")
        .map(|e| t::NoticeEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_thread_resumes_its_chat_with_its_transcript_title_pin_and_rules() {
    let old = old_home();
    let store = open_store(&old.home);
    let report = run(&old, &store).await;
    assert_eq!(report.failed, vec![]);
    let me = thread("v05-s3-1");
    let got = log(&store, &me).await;
    assert_eq!(
        kinds(&got),
        [
            "thread.created",
            "thread.pinned",
            "thread.rule_added",
            "thread.user_message",
            "thread.tool_call",
            "thread.tool_result",
            "thread.text",
            "thread.notice",
            "thread.session_started",
        ]
    );
    let state = fold(&me, &got);
    let created = state.created.clone().unwrap();
    assert_eq!(
        (
            created.backend.as_str(),
            created.title.as_str(),
            created.cwd.as_path()
        ),
        ("claude", "Listing files", old.cwd.as_path())
    );
    assert_eq!(created.mode.as_deref(), Some("acceptEdits"));
    assert_eq!(created.chain, vec![limits()]);
    assert_eq!(state.session_id.as_deref(), Some("chat-claude"));
    assert_eq!(
        state.session_rules,
        vec![Rule::parse_spec("Bash(cargo test)").unwrap()]
    );
    assert_eq!(state.bad_entries, 0);
    // The CLI's own times; entries never go back in time.
    let times: Vec<u64> = got.iter().map(|e| e.entry.time_ms).collect();
    assert_eq!(times[3], 1_796_292_000_000);
    assert!(times.windows(2).all(|w| w[0] <= w[1]), "{times:?}");
    let user = t::UserMessageEvent::decode(got[3].entry.payload.as_ref()).unwrap();
    assert_eq!(user.text, "List the files here, please.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_h7_transcript_carries_what_it_said_and_skips_live_state() {
    let old = old_home();
    let store = open_store(&old.home);
    run(&old, &store).await;
    let me = thread("v05-s3-2");
    let got = log(&store, &me).await;
    assert_eq!(
        kinds(&got),
        [
            "thread.created",
            "thread.user_message",
            "thread.thinking",
            "thread.tool_call",
            "thread.tool_result",
            "thread.text",
            "thread.notice",
            "thread.notice",
            "thread.session_started",
        ]
    );
    let state = fold(&me, &got);
    assert_eq!(state.created.as_ref().unwrap().backend, "codex");
    assert_eq!(state.created.as_ref().unwrap().title, "fix the build");
    assert_eq!(state.session_id.as_deref(), Some("codex-thread"));
    let call = t::ToolCallEvent::decode(got[3].entry.payload.as_ref()).unwrap();
    assert_eq!(call.input_json, r#"{"command":["cargo","build"]}"#);
    let codes: Vec<Option<String>> = notices(&got).into_iter().map(|n| n.code).collect();
    assert_eq!(
        codes,
        [
            Some(codes::NOTICE.to_string()),
            Some(codes::INTERRUPTED.to_string())
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_thread_is_imported_too() {
    let old = old_home();
    let store = open_store(&old.home);
    let report = run(&old, &store).await;
    assert_eq!((report.threads, report.already), (3, 0));
    let got = log(&store, &thread("v05-s2-7")).await;
    assert_eq!(
        kinds(&got),
        [
            "thread.created",
            "thread.user_message",
            "thread.text",
            "thread.session_started"
        ]
    );
    let listed = store
        .index()
        .threads_under(&format!("{NODE}/thread/"), 10)
        .unwrap();
    assert_eq!(listed.len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_messages_become_a_notice_and_are_never_sent() {
    let old = old_home();
    let store = open_store(&old.home);
    run(&old, &store).await;
    let got = log(&store, &thread("v05-s3-1")).await;
    let queued = notices(&got);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].code.as_deref(), Some(codes::QUEUED));
    assert!(
        queued[0].text.contains("and then run the tests"),
        "{}",
        queued[0].text
    );
    let users = got
        .iter()
        .filter(|e| e.entry.kind == "thread.user_message")
        .count();
    assert_eq!(users, 1);
}

/// The chat `id` as the history service hands it to the opener.
fn stored(old: &Old, id: &str) -> OpenChat {
    OpenChat {
        chat: HistoryChat {
            id: id.into(),
            backend: "claude".into(),
            title: "List the files".into(),
            cwd: Some(old.cwd.display().to_string()),
            modified_ms: 0,
            here: false,
        },
        cwd: old.cwd.clone(),
        node: node(),
        limits: limits(),
    }
}

/// `history.list` also gives the chats H7's own threads go on with. Opening
/// one gives that thread: a second would write to the CLI's same file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_a_thread_goes_on_with_already_opens_as_that_thread() {
    let old = old_home();
    let store = Arc::new(open_store(&old.home));
    assert_eq!(run(&old, &store).await.failed, vec![]);
    let driver = thread("v05-s3-1");
    let mut derivers = Derivers::new();
    derivers.add(Arc::new(TreeKinds));
    derivers.add(Arc::new(ThreadDeriver::new(Arc::new(SchemaFacts))));
    let tree = Replicator::new(
        node_types().unwrap(),
        derivers,
        Arc::new(store.logs().clone()),
        ReplicatorConfig::default(),
    );
    // Logged, and not in the tree yet: nothing pumps it here.
    tree.appended(&driver);
    let opener = StoredChats::new(
        store.clone(),
        old.claude.clone(),
        Arc::new(|log| panic!("wrote {log}")),
        Arc::new(OnceLock::from(tree)),
    );
    let opened = opener.open(stored(&old, "chat-claude")).await.unwrap();
    assert_eq!(opened, driver);
    let second = thread("cli-claude-chat-claude").to_string();
    assert!(store.index().thread(&second).unwrap().is_none());
}

/// Another agent's chat is refused, not looked for in this CLI's folder,
/// where one with the same id may be.
#[tokio::test]
async fn a_chat_of_another_backend_is_not_opened() {
    let old = old_home();
    let store = Arc::new(open_store(&old.home));
    let opener = StoredChats::new(
        store.clone(),
        old.claude.clone(),
        Arc::new(|log| panic!("wrote {log}")),
        Arc::default(),
    );
    let mut other = stored(&old, "chat-claude");
    other.chat.backend = "codex".into();
    let refused = opener.open(other).await.unwrap_err();
    assert_eq!(refused.why, "only claude chats can be opened");
}

/// `history.open`: the chat the CLI stored becomes a thread that goes on
/// with it, one however often it is opened, listed at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_only_the_cli_has_opens_as_one_thread_that_resumes_it() {
    let old = old_home();
    let before = tree(&old.claude);
    let store = Arc::new(open_store(&old.home));
    let told = Arc::new(Mutex::new(Vec::new()));
    let hook = told.clone();
    let opener = StoredChats::new(
        store.clone(),
        old.claude.clone(),
        Arc::new(move |log| hook.lock().unwrap().push(log.clone())),
        Arc::default(),
    );
    let chat = |id: &str| stored(&old, id);

    // Two windows at once.
    let (one, two) = tokio::join!(
        opener.open(chat("chat-claude")),
        opener.open(chat("chat-claude"))
    );
    let me = one.unwrap();
    assert_eq!(two.unwrap(), me);
    assert_eq!(me, thread("cli-claude-chat-claude"));
    assert!(store.index().thread(&me.to_string()).unwrap().is_some());

    let entries = log(&store, &me).await;
    assert_eq!(
        kinds(&entries),
        [
            "thread.created",
            "thread.user_message",
            "thread.tool_call",
            "thread.tool_result",
            "thread.text",
            "thread.session_started",
        ]
    );
    let state = fold(&me, &entries);
    assert_eq!(state.session_id.as_deref(), Some("chat-claude"));
    assert_eq!(state.title, "List the files");
    assert!(!state.turn_open);

    assert_eq!(opener.open(chat("chat-claude")).await.unwrap(), me);
    assert_eq!(log(&store, &me).await.len(), entries.len());

    let missing = opener.open(chat("no-such-chat")).await.unwrap_err();
    assert!(missing.why.contains("no-such-chat"), "{missing}");
    let none = store
        .index()
        .thread(&thread("cli-claude-no-such-chat").to_string());
    assert!(none.unwrap().is_none());
    assert_eq!(*told.lock().unwrap(), [me], "the state tree is told once");
    assert_eq!(tree(&old.claude), before, "the CLI's files changed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_run_writes_nothing_twice() {
    let old = old_home();
    let store = open_store(&old.home);
    let first = run(&old, &store).await;
    let before = log(&store, &thread("v05-s3-1")).await;
    let second = run(&old, &store).await;
    assert_eq!((first.threads, second.threads, second.already), (3, 0, 3));
    assert_eq!(second.failed, vec![]);
    let after = log(&store, &thread("v05-s3-1")).await;
    assert_eq!(
        before.iter().map(|e| e.hash).collect::<Vec<_>>(),
        after.iter().map(|e| e.hash).collect::<Vec<_>>()
    );
}

fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(p.clone(), std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_run_is_recorded_and_the_backup_is_never_changed() {
    let old = old_home();
    let backup_before = tree(&old.backup);
    assert_eq!(pending(&old.home).unwrap(), vec![old.backup.clone()]);
    let store = open_store(&old.home);
    let node = node();
    let limits = limits();
    let target = Target {
        home: &old.home,
        store: &store,
        node: &node,
        limits: &limits,
        claude_dir: Some(&old.claude),
        now_ms: NOW_MS,
    };
    let reports = run_pending(&target).await.unwrap();
    assert_eq!(reports.len(), 1);
    assert!(marker(&old.home, &old.backup).is_file());
    assert_eq!(pending(&old.home).unwrap(), Vec::<PathBuf>::new());
    assert!(run_pending(&target).await.unwrap().is_empty());
    assert_eq!(tree(&old.backup), backup_before);
    let recorded: Report =
        serde_json::from_slice(&std::fs::read(marker(&old.home, &old.backup)).unwrap()).unwrap();
    assert_eq!(recorded, reports[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thread_that_cannot_be_read_is_reported_and_the_others_are_imported() {
    let old = old_home();
    // A thread with no folder does not parse; another names a snapshot
    // that is gone.
    write_json(
        &old.backup,
        "backend-threads.json",
        &json!({"threads": [
            {"id": "s3-8", "backend": "codex", "chat_id": "x"},
            {"id": "s3-9", "backend": "codex", "chat_id": "gone", "cwd": old.cwd, "transcript_file": "transcript-ffff.json"}
        ]}),
    );
    let store = open_store(&old.home);
    let report = run(&old, &store).await;
    assert_eq!(report.threads, 3);
    assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
    assert_eq!(report.failed[0].item, "backend-threads.json, thread 1");
    assert_eq!(report.failed[0].code, codes::PARTIAL);
    let notice = report.notice(&node());
    assert_eq!(notice.code, codes::PARTIAL);
    assert!(
        notice.detail.contains("backend-threads.json, thread 1"),
        "{}",
        notice.detail
    );
    let got = log(&store, &thread("v05-s3-9")).await;
    let n = notices(&got);
    assert_eq!(n[0].code.as_deref(), Some(codes::TRANSCRIPT));
    assert_eq!(
        fold(&thread("v05-s3-9"), &got).session_id.as_deref(),
        Some("gone")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_run_ends_in_a_done_notice_naming_what_stays_in_the_backup() {
    let old = old_home();
    let store = open_store(&old.home);
    let report = run(&old, &store).await;
    let notice = report.notice(&node());
    assert_eq!(notice.code, codes::DONE);
    assert!(
        notice.detail.contains("3 thread(s) imported"),
        "{}",
        notice.detail
    );
    assert!(notice.detail.contains("weather"), "{}", notice.detail);
    assert!(!notice.detail.contains("api_key"), "{}", notice.detail);
    // The 0.5 plugin secret is in the 0.6 secrets.toml, for that plugin only.
    let secrets = old.home.join("secrets.toml");
    assert_eq!(
        h7_svc_secrets::plugin_value(&secrets, "weather", "api_key")
            .unwrap()
            .unwrap()
            .as_str(),
        "x"
    );
    assert!(
        h7_svc_secrets::plugin_value(&secrets, "other", "api_key")
            .unwrap()
            .is_none()
    );
    let weather: toml::Table = toml::from_str(
        &std::fs::read_to_string(old.home.join("plugins/weather/settings.toml")).unwrap(),
    )
    .unwrap();
    assert_eq!(weather["city"].as_str(), Some("Dublin"));
}

#[test]
fn kept_rules_carry_into_the_06_rules_file_once() {
    let old = old_home();
    let carried = settings::carry_rules(&old.backup, &old.home).unwrap();
    assert_eq!(carried, settings::Carried::Written("2 kept rule(s)".into()));
    let file: RulesFile =
        serde_json::from_slice(&std::fs::read(old.home.join(RULES_FILE)).unwrap()).unwrap();
    assert_eq!(
        file.global,
        vec![Rule::parse_spec("Bash(cargo check)").unwrap()]
    );
    assert_eq!(
        settings::carry_rules(&old.backup, &old.home).unwrap(),
        settings::Carried::Kept
    );
}

/// 0.5 kept rules for a folder that 0.6 always asks about.
#[test]
fn a_kept_rule_for_a_codex_folder_does_not_hold_up_the_others() {
    let old = old_home();
    let edit = json!({"files": {"tool": "Edit", "dir": "/work/app/.codex"}});
    let rules = json!({"format": 1, "global": [{"tool": "Glob"}, edit]});
    write_json(&old.backup, "rules.json", &rules);
    let carried = settings::carry_rules(&old.backup, &old.home).unwrap();
    assert_eq!(carried, settings::Carried::Written("1 kept rule(s)".into()));
}

#[test]
fn a_rules_file_06_would_refuse_is_not_carried() {
    let old = old_home();
    write_json(
        &old.backup,
        "rules.json",
        &json!({"format": 1, "global": [{"files": {"tool": "Edit", "dir": "src"}}]}),
    );
    let err = settings::carry_rules(&old.backup, &old.home).unwrap_err();
    assert_eq!(err.item, "rules.json");
    assert!(!old.home.join(RULES_FILE).exists());
}

#[test]
fn config_carries_only_what_06_reads_the_same_way() {
    let old = old_home();
    let carried = settings::carry_config(&old.backup, &old.home).unwrap();
    assert_eq!(carried, settings::Carried::Written("[approvals]".into()));
    let text = std::fs::read_to_string(old.home.join("config.toml")).unwrap();
    let table: toml::Table = toml::from_str(&text).unwrap();
    let allow = table["approvals"]["allow"].as_array().unwrap();
    assert_eq!(allow, &vec![toml::Value::String("Bash(cargo fmt)".into())]);
    // Plugin settings never go to config.toml: they have their own file.
    assert!(table.get("plugins").is_none());
    assert!(table.get("model").is_none());
    // 0.6 reads the result.
    h7_threads::approval::kept::ApprovalsConfig::load(&old.home).unwrap();
    h7_config::Config::load(&old.home).unwrap();
}

#[test]
fn plugin_settings_carry_into_their_own_file_and_06_values_win() {
    let old = old_home();
    write(
        &old.backup,
        "config.toml",
        "[plugins.allowed]\nweather = [\"http\"]\n[plugins.weather]\ncity = \"Dublin\"\nunits = \"metric\"\n[plugins.clock]\nformat = \"24h\"\n",
    );
    write(
        &old.home,
        "plugins/clock/settings.toml",
        "format = \"12h\"\n",
    );
    let carried = settings::carry_plugin_settings(&old.backup, &old.home).unwrap();
    assert_eq!(carried.written, vec!["weather".to_string()]);
    assert_eq!(carried.kept, vec!["clock".to_string()]);
    assert!(carried.failed.is_empty());
    let read = |p: &str| -> toml::Table {
        toml::from_str(&std::fs::read_to_string(old.home.join(p)).unwrap()).unwrap()
    };
    let weather = read("plugins/weather/settings.toml");
    assert_eq!(weather["city"].as_str(), Some("Dublin"));
    assert_eq!(weather["units"].as_str(), Some("metric"));
    assert_eq!(
        read("plugins/clock/settings.toml")["format"].as_str(),
        Some("12h")
    );
    // The 0.5 grants are not a plugin's settings.
    assert!(!old.home.join("plugins/allowed").exists());
    assert!(!old.home.join("config.toml").exists());
}

#[test]
fn a_06_config_is_never_changed() {
    let old = old_home();
    write(&old.home, "config.toml", "[limits]\n");
    assert_eq!(
        settings::carry_config(&old.backup, &old.home).unwrap(),
        settings::Carried::Kept
    );
    assert_eq!(
        std::fs::read_to_string(old.home.join("config.toml")).unwrap(),
        "[limits]\n"
    );
}

#[test]
fn long_text_is_cut_and_says_how_long_it_was() {
    let long = "é".repeat(TEXT_MAX);
    let cut = import05::thread::cut(&long);
    assert!(cut.len() < long.len());
    assert!(cut.ends_with(&format!("\n[cut: {} bytes]", long.len())));
    assert!(cut.len() <= TEXT_MAX + 32);
    assert_eq!(import05::thread::cut("short"), "short");
}

#[test]
fn a_thread_without_a_usable_id_gets_the_same_hashed_id_every_run() {
    let old = import05::old::OldThread {
        id: Some("not/a segment".into()),
        backend: "codex".into(),
        chat_id: "c".into(),
        cwd: PathBuf::from("/w"),
        ..Default::default()
    };
    let a = import05::thread::thread_id(&node(), &old);
    assert!(a.starts_with("v05-h-"), "{a}");
    assert_eq!(a, import05::thread::thread_id(&node(), &old));
    assert!(node().child("thread", &a).is_ok());
}

#[test]
fn import_takes_a_backup_folder_and_a_home() {
    use h7_server::args::{Command, parse};
    let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        parse(words(&["import-0.5", "backup-0.5-1", "--home", "h"])).unwrap(),
        Command::Import05 {
            home: Some(PathBuf::from("h")),
            backup: PathBuf::from("backup-0.5-1"),
        }
    );
    assert!(parse(words(&["import-0.5"])).is_err());
    assert!(parse(words(&["import-0.5", "--home", "h"])).is_err());
}

/// Layer 2: a big 0.5 home (many threads, long transcripts, text past the
/// cut) imports whole, twice without writing twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "nightly"]
async fn a_big_home_imports_whole_and_once() {
    let old = old_home();
    let threads: Vec<Value> = (0..2_000)
        .map(|i| {
            json!({"id": format!("s9-{i}"), "backend": "codex", "chat_id": format!("c{i}"),
                "cwd": old.cwd, "transcript_file": format!("transcript-{i:04x}.json")})
        })
        .collect();
    write_json(
        &old.backup,
        "backend-threads.json",
        &json!({"threads": threads}),
    );
    let big = "x".repeat(3 * TEXT_MAX);
    for i in 0..2_000 {
        // Every 100th thread has text past the cut in each tool result.
        let output = if i % 100 == 0 {
            big.clone()
        } else {
            format!("out {i}")
        };
        let events: Vec<Value> = (0..50)
            .flat_map(|j| {
                [
                    json!({"kind": "user", "text": format!("question {j}")}),
                    json!({"kind": "tool_result", "id": format!("t{j}"), "output": output, "is_error": false}),
                    json!({"kind": "text", "text": format!("answer {j}")}),
                ]
            })
            .collect();
        write_json(
            &old.backup,
            &format!("transcript-{i:04x}.json"),
            &Value::Array(events),
        );
    }
    let store = open_store(&old.home);
    let first = run(&old, &store).await;
    assert_eq!(first.failed, vec![]);
    assert_eq!(first.threads, 2_002);
    let second = run(&old, &store).await;
    assert_eq!((second.threads, second.already), (0, 2_002));
    let got = log(&store, &thread("v05-s9-1999")).await;
    assert_eq!(got.len(), 1 + 150 + 1);
}
