#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_identity::Level;

use h7_services_api::pb::history as h;
use h7_services_api::{registry, rt};
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted, check_requires};
use h7_svc_history::{
    ChatOpener, DEFAULT_LIMIT, History, HistorySource, MAX_LIMIT, MAX_LIST, MAX_SCAN, OpenChat,
    SOURCE_CALLS, SourceError,
};
use h7_warden::{PathAccess, Paths, Taint};
use prost::Message;

fn chat(backend: &str, id: &str, here: bool, ms: u64) -> h::HistoryChat {
    h::HistoryChat {
        id: id.into(),
        backend: backend.into(),
        title: id.into(),
        cwd: None,
        modified_ms: ms,
        here,
    }
}

fn entry(text: &str) -> h::HistoryEntry {
    h::HistoryEntry {
        kind: "user".into(),
        text: text.into(),
        tool: None,
        is_error: false,
    }
}

fn row(day: &str, model: &str, input: u64, messages: u64) -> h::UsageRow {
    h::UsageRow {
        day: day.into(),
        model: model.into(),
        input_tokens: input,
        output_tokens: input * 2,
        cache_creation_tokens: 1,
        cache_read_tokens: 3,
        messages,
    }
}

async fn call(
    svc: &History,
    ctx: &CallCtx,
    method: &str,
    args: Vec<u8>,
) -> Result<Vec<u8>, rt::ServiceError> {
    unary(svc.dispatch(ctx, method, &args)).await
}

/// The plan's source: one backend, `claude`, whose usage always fails.
/// It records the `cwd` each `list` was asked about.
struct Fake {
    asked: Mutex<Vec<Option<PathBuf>>>,
}

impl Fake {
    fn new() -> Fake {
        Fake {
            asked: Mutex::new(Vec::new()),
        }
    }
    fn asked(&self) -> Vec<Option<PathBuf>> {
        self.asked.lock().unwrap().clone()
    }
}

impl HistorySource for Fake {
    fn backend(&self) -> &str {
        "claude"
    }
    fn list(&self, cwd: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError> {
        self.asked.lock().unwrap().push(cwd.map(Path::to_path_buf));
        Ok(vec![
            chat("claude", "old", false, 1),
            chat("claude", "here", true, 0),
            chat("claude", "new", false, 9),
        ])
    }
    fn read(
        &self,
        id: &str,
        limit: Option<u32>,
    ) -> Result<Option<Vec<h::HistoryEntry>>, SourceError> {
        Ok((id == "here").then(|| vec![entry(&format!("limit {limit:?}"))]))
    }
    fn scan(&self, cursor: Option<&str>, max_bytes: u64) -> Result<h::ScanReply, SourceError> {
        Ok(h::ScanReply {
            cursor: format!("{cursor:?}/{max_bytes}"),
            done: true,
            ..Default::default()
        })
    }
    fn usage(&self, _: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError> {
        Err("disk on fire".into())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_reads_scans_through_the_source() {
    let env = TestEnv::new();
    let fake = Arc::new(Fake::new());
    let svc = History::new(vec![fake.clone()]);
    let ctx = env.i1(&["history:read"]);
    let full = env.i0(&["history:read"]);

    let list = h::ListReply::decode(
        call(
            &svc,
            &full,
            "list",
            h::ListRequest {
                backend: None,
                cwd: Some(".".into()),
            }
            .encode_to_vec(),
        )
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(
        list.chats.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["here", "new", "old"]
    );
    assert_eq!(fake.asked(), [Some(env.root())]);

    let read = h::ReadReply::decode(
        call(
            &svc,
            &full,
            "read",
            h::ReadRequest {
                backend: "claude".into(),
                id: "here".into(),
                limit: Some(5),
            }
            .encode_to_vec(),
        )
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(read.entries[0].text, "limit Some(5)");

    let missing = call(
        &svc,
        &full,
        "read",
        h::ReadRequest {
            backend: "claude".into(),
            id: "nope".into(),
            limit: None,
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.code, "h7/history_not_found");

    let scan = h::ScanReply::decode(
        call(
            &svc,
            &full,
            "scan",
            h::ScanRequest {
                backend: "claude".into(),
                cursor: None,
                max_bytes: None,
            }
            .encode_to_vec(),
        )
        .await
        .unwrap()
        .as_slice(),
    )
    .unwrap();
    assert_eq!(scan.cursor, "None/4194304");

    let unknown = call(
        &svc,
        &full,
        "scan",
        h::ScanRequest {
            backend: "codex".into(),
            cursor: None,
            max_bytes: None,
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.code, "h7/history_unknown_backend");

    let failed = call(
        &svc,
        &ctx,
        "usage",
        h::UsageRequest {
            backend: None,
            since_ms: None,
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(failed.code, "h7/history_failed");

    let outside = call(
        &svc,
        &ctx,
        "list",
        h::ListRequest {
            backend: None,
            cwd: Some("..".into()),
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(outside.code, "h7/path_outside_workspace");
}

/// A source that records what it was asked and answers with set data.
struct Rec {
    name: &'static str,
    chats: Vec<h::HistoryChat>,
    entries: usize,
    rows: Vec<h::UsageRow>,
    seen: Mutex<Vec<String>>,
}

impl Rec {
    fn new(name: &'static str) -> Rec {
        Rec {
            name,
            chats: Vec::new(),
            entries: 0,
            rows: Vec::new(),
            seen: Mutex::new(Vec::new()),
        }
    }
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl HistorySource for Rec {
    fn backend(&self) -> &str {
        self.name
    }
    fn list(&self, cwd: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError> {
        self.seen
            .lock()
            .unwrap()
            .push(format!("list {}", cwd.is_some()));
        Ok(self.chats.clone())
    }
    fn read(
        &self,
        _id: &str,
        limit: Option<u32>,
    ) -> Result<Option<Vec<h::HistoryEntry>>, SourceError> {
        self.seen.lock().unwrap().push(format!("read {limit:?}"));
        Ok(Some(
            (0..self.entries).map(|i| entry(&i.to_string())).collect(),
        ))
    }
    fn scan(&self, cursor: Option<&str>, max_bytes: u64) -> Result<h::ScanReply, SourceError> {
        Ok(h::ScanReply {
            cursor: format!("{cursor:?}/{max_bytes}"),
            ..Default::default()
        })
    }
    fn usage(&self, since_ms: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError> {
        self.seen
            .lock()
            .unwrap()
            .push(format!("usage {since_ms:?}"));
        Ok(self.rows.clone())
    }
}

async fn read_texts(
    svc: &History,
    ctx: &CallCtx,
    limit: Option<u32>,
) -> Result<Vec<String>, rt::ServiceError> {
    let bytes = call(
        svc,
        ctx,
        "read",
        h::ReadRequest {
            backend: "claude".into(),
            id: "c".into(),
            limit,
        }
        .encode_to_vec(),
    )
    .await?;
    Ok(h::ReadReply::decode(bytes.as_slice())
        .unwrap()
        .entries
        .into_iter()
        .map(|e| e.text)
        .collect())
}

#[tokio::test(flavor = "multi_thread")]
async fn read_limits_default_cap_and_keep_newest() {
    let env = TestEnv::new();
    let ctx = env.i0(&["history:read"]);
    let mut rec = Rec::new("claude");
    rec.entries = 10;
    let rec = Arc::new(rec);
    let svc = History::new(vec![rec.clone()]);

    assert_eq!(read_texts(&svc, &ctx, None).await.unwrap().len(), 10);
    read_texts(&svc, &ctx, Some(9_999)).await.unwrap();
    assert_eq!(
        rec.seen(),
        [
            format!("read Some({DEFAULT_LIMIT})"),
            format!("read Some({MAX_LIMIT})")
        ]
    );
    assert_eq!((DEFAULT_LIMIT, MAX_LIMIT), (500, 5_000));

    // A source that ignores the limit still yields only the newest ones.
    assert_eq!(
        read_texts(&svc, &ctx, Some(3)).await.unwrap(),
        ["7", "8", "9"]
    );

    let zero = read_texts(&svc, &ctx, Some(0)).await.unwrap_err();
    assert_eq!(zero.code, "h7/bad_argument");
    assert_eq!(rec.seen().len(), 3, "a bad limit never reaches the source");
}

#[tokio::test(flavor = "multi_thread")]
async fn scan_bytes_are_capped() {
    let env = TestEnv::new();
    let ctx = env.i0(&["history:read"]);
    let svc = History::new(vec![Arc::new(Rec::new("claude"))]);
    let scan = |cursor: Option<&str>, max_bytes: Option<u64>| {
        call(
            &svc,
            &ctx,
            "scan",
            h::ScanRequest {
                backend: "claude".into(),
                cursor: cursor.map(str::to_owned),
                max_bytes,
            }
            .encode_to_vec(),
        )
    };
    let cursor = |b: Vec<u8>| h::ScanReply::decode(b.as_slice()).unwrap().cursor;
    assert_eq!(
        cursor(scan(None, Some(10 * 1024 * 1024)).await.unwrap()),
        format!("None/{MAX_SCAN}")
    );
    assert_eq!(
        cursor(scan(Some("at 7"), Some(1)).await.unwrap()),
        "Some(\"at 7\")/1"
    );
    assert_eq!(
        scan(None, Some(0)).await.unwrap_err().code,
        "h7/bad_argument"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_and_usage_merge_every_source() {
    let env = TestEnv::new();
    let ctx = env.i0(&["history:read", "history:usage"]);
    let mut claude = Rec::new("claude");
    claude.chats = vec![
        chat("claude", "a", false, 5),
        chat("claude", "dup", false, 7),
        chat("claude", "dup", false, 3),
    ];
    claude.rows = vec![
        row("2026-12-02", "m1", 10, 1),
        row("2026-12-01", "m1", 1, 1),
    ];
    let mut codex = Rec::new("codex");
    codex.chats = vec![chat("codex", "a", false, 5), chat("codex", "b", true, 1)];
    codex.rows = vec![row("2026-12-02", "m1", 5, 2), row("2026-12-02", "m0", 4, 1)];
    let (claude, codex) = (Arc::new(claude), Arc::new(codex));
    let svc = History::new(vec![claude.clone(), codex.clone()]);

    let list = |backend: Option<&str>| {
        call(
            &svc,
            &ctx,
            "list",
            h::ListRequest {
                backend: backend.map(str::to_owned),
                cwd: None,
            }
            .encode_to_vec(),
        )
    };
    let ids = |b: Vec<u8>| {
        h::ListReply::decode(b.as_slice())
            .unwrap()
            .chats
            .into_iter()
            .map(|c| format!("{}/{}", c.backend, c.id))
            .collect::<Vec<_>>()
    };
    // here first, then newest, then (backend, id); duplicates dropped.
    assert_eq!(
        ids(list(None).await.unwrap()),
        ["codex/b", "claude/dup", "claude/a", "codex/a"]
    );
    assert_eq!(
        ids(list(Some("codex")).await.unwrap()),
        ["codex/b", "codex/a"]
    );
    // Only the main login's chats are read: an account never gets those.
    for id in ["gemini", "claude.k7fm2q9x"] {
        let refused = list(Some(id)).await.unwrap_err();
        assert_eq!(refused.code, "h7/history_unknown_backend", "{id}");
    }
    assert_eq!(
        claude.seen(),
        ["list false"],
        "no cwd reaches the source as None"
    );

    let usage = |backend: Option<&str>| {
        call(
            &svc,
            &ctx,
            "usage",
            h::UsageRequest {
                backend: backend.map(str::to_owned),
                since_ms: Some(42),
            }
            .encode_to_vec(),
        )
    };
    let rows = h::UsageReply::decode(usage(None).await.unwrap().as_slice())
        .unwrap()
        .rows;
    assert_eq!(
        rows,
        [
            row("2026-12-01", "m1", 1, 1),
            row("2026-12-02", "m0", 4, 1),
            h::UsageRow {
                cache_creation_tokens: 2,
                cache_read_tokens: 6,
                ..row("2026-12-02", "m1", 15, 3)
            }
        ]
    );
    assert_eq!(claude.seen().last().unwrap(), "usage Some(42)");
    assert_eq!(codex.seen().last().unwrap(), "usage Some(42)");

    let only = h::UsageReply::decode(usage(Some("codex")).await.unwrap().as_slice())
        .unwrap()
        .rows;
    assert_eq!(
        only,
        [row("2026-12-02", "m0", 4, 1), row("2026-12-02", "m1", 5, 2)]
    );
    assert_eq!(
        usage(Some("gemini")).await.unwrap_err().code,
        "h7/history_unknown_backend"
    );
}

struct Broken {
    panics: bool,
}

impl HistorySource for Broken {
    fn backend(&self) -> &str {
        "claude"
    }
    fn list(&self, _: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError> {
        if self.panics {
            panic!("source bug");
        }
        Err("disk on fire".into())
    }
    fn read(&self, _: &str, _: Option<u32>) -> Result<Option<Vec<h::HistoryEntry>>, SourceError> {
        Err("disk on fire".into())
    }
    fn scan(&self, _: Option<&str>, _: u64) -> Result<h::ScanReply, SourceError> {
        Err("disk on fire".into())
    }
    fn usage(&self, _: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError> {
        Err("disk on fire".into())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_or_panicking_source_is_history_failed() {
    let env = TestEnv::new();
    let ctx = env.i0(&["history:read"]);
    let svc = History::new(vec![Arc::new(Broken { panics: false })]);
    let err = call(
        &svc,
        &ctx,
        "list",
        h::ListRequest::default().encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/history_failed");
    assert!(
        err.message.contains("claude: disk on fire"),
        "{}",
        err.message
    );
    let err = call(
        &svc,
        &ctx,
        "read",
        h::ReadRequest {
            backend: "claude".into(),
            id: "x".into(),
            limit: None,
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/history_failed");
    let err = call(
        &svc,
        &ctx,
        "scan",
        h::ScanRequest {
            backend: "claude".into(),
            cursor: None,
            max_bytes: None,
        }
        .encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/history_failed");

    let svc = History::new(vec![Arc::new(Broken { panics: true })]);
    let err = call(
        &svc,
        &ctx,
        "list",
        h::ListRequest::default().encode_to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "h7/history_failed");
    assert!(
        err.message.contains("claude: the history source panicked"),
        "{}",
        err.message
    );
    assert!(
        !err.message.contains("source bug"),
        "a panic's text stays on the server: {}",
        err.message
    );
}

#[test]
fn read_and_scan_need_i0() {
    let env = TestEnv::new();
    let req = |m: &str| &registry::method("history", m).unwrap().requires;
    let i1 = env.i1(&["history:read", "history:usage"]);
    let i0 = env.i0(&["history:read", "history:usage"]);
    for m in ["read", "scan"] {
        assert!(
            check_requires(req(m), i1.limits(), i1.runs_as()).is_err(),
            "{m} at I1"
        );
        assert!(
            check_requires(req(m), i0.limits(), i0.runs_as()).is_ok(),
            "{m} at I0"
        );
    }
    for m in ["list", "usage"] {
        assert!(
            check_requires(req(m), i1.limits(), i1.runs_as()).is_ok(),
            "{m} at I1"
        );
    }
    let none = env.i0(&["files:read"]);
    for (m, tool) in [
        ("list", "history:read"),
        ("read", "history:read"),
        ("scan", "history:read"),
        ("usage", "history:usage"),
    ] {
        assert_eq!(req(m).tool, tool, "{m}");
        assert_eq!(
            check_requires(req(m), none.limits(), none.runs_as())
                .unwrap_err()
                .code,
            "h7/tool_not_granted",
            "{m}"
        );
    }
}

#[test]
fn hosted_key_and_paths() {
    let svc = History::new(Vec::new());
    assert_eq!(svc.key(), "history");
    let with_cwd = h::ListRequest {
        backend: None,
        cwd: Some(".".into()),
    }
    .encode_to_vec();
    assert_eq!(
        svc.paths("list", &with_cwd),
        Paths::Listed(vec![PathAccess::read(".")])
    );
    assert_eq!(
        svc.paths("list", &h::ListRequest::default().encode_to_vec()),
        Paths::None
    );
    assert_eq!(svc.paths("list", &[0xff, 0xff, 0xff]), Paths::Unknown);
    assert_eq!(svc.paths("read", &[]), Paths::None);
}

fn list_req(cwd: Option<&str>) -> Vec<u8> {
    h::ListRequest {
        backend: None,
        cwd: cwd.map(str::to_owned),
    }
    .encode_to_vec()
}

fn list_ids(bytes: Vec<u8>) -> Vec<String> {
    h::ListReply::decode(bytes.as_slice())
        .unwrap()
        .chats
        .into_iter()
        .map(|c| c.id)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1_lists_only_its_own_folder() {
    let env = TestEnv::new();
    let ctx = env.i1(&["history:read"]);
    let mut rec = Rec::new("claude");
    rec.chats = vec![
        h::HistoryChat {
            cwd: Some("/elsewhere".into()),
            ..chat("claude", "elsewhere", false, 9)
        },
        h::HistoryChat {
            cwd: Some(env.root().display().to_string()),
            ..chat("claude", "mine", true, 1)
        },
    ];
    let rec = Arc::new(rec);
    let svc = History::new(vec![rec.clone()]);

    for cwd in [None, Some(".")] {
        assert_eq!(
            list_ids(call(&svc, &ctx, "list", list_req(cwd)).await.unwrap()),
            ["mine"],
            "cwd {cwd:?}"
        );
    }
    assert_eq!(
        rec.seen(),
        ["list true", "list true"],
        "an I1 caller with no cwd asks about its workspace"
    );

    // I0 still sees every chat.
    let full = env.i0(&["history:read"]);
    assert_eq!(
        list_ids(call(&svc, &full, "list", list_req(None)).await.unwrap()),
        ["mine", "elsewhere"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i0_list_cwd_goes_through_the_warden() {
    let env = TestEnv::new();
    let fake = Arc::new(Fake::new());
    let svc = History::new(vec![fake.clone()]);

    // An absolute folder outside the workspace passes at I0, tainted.
    let ctx = env.i0(&["history:read"]);
    let outside = env.dir.path().join("other");
    std::fs::create_dir_all(&outside).unwrap();
    let outside = std::fs::canonicalize(outside).unwrap();
    let ids = list_ids(
        call(
            &svc,
            &ctx,
            "list",
            list_req(Some(outside.to_str().unwrap())),
        )
        .await
        .unwrap(),
    );
    assert_eq!(ids.len(), 3, "I0 keeps chats from other folders");
    assert!(
        ctx.taint().contains(Taint::OUTSIDE_WORKSPACE),
        "{:?}",
        ctx.taint()
    );
    assert_eq!(fake.asked().len(), 1);

    // A relative cwd with no workspace has nothing to resolve against.
    let mut limits = env.limits(Level::I0, &["history:read"], false);
    limits.workspace = None;
    let bare = env.ctx("thread/t1", limits);
    let err = call(&svc, &bare, "list", list_req(Some(".")))
        .await
        .unwrap_err();
    assert_eq!(err.code, "h7/no_workspace");
    assert_eq!(
        fake.asked().len(),
        1,
        "a refused cwd never reaches the source"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_is_capped_newest_kept() {
    let env = TestEnv::new();
    let ctx = env.i0(&["history:read"]);
    let mut rec = Rec::new("claude");
    rec.chats = (0..MAX_LIST as u64 + 5)
        .map(|i| chat("claude", &format!("c{i}"), false, i))
        .collect();
    let svc = History::new(vec![Arc::new(rec)]);
    let ids = list_ids(call(&svc, &ctx, "list", list_req(None)).await.unwrap());
    assert_eq!(ids.len(), MAX_LIST);
    assert_eq!(ids[0], format!("c{}", MAX_LIST + 4), "newest first");
    assert!(!ids.contains(&"c0".to_string()), "oldest dropped");
}

/// A source whose `list` is slow and counts the calls running at once.
struct Slow {
    running: AtomicUsize,
    most: AtomicUsize,
    started: AtomicUsize,
}

impl HistorySource for Slow {
    fn backend(&self) -> &str {
        "claude"
    }
    fn list(&self, _: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(300));
        self.running.fetch_sub(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    fn read(&self, _: &str, _: Option<u32>) -> Result<Option<Vec<h::HistoryEntry>>, SourceError> {
        Ok(None)
    }
    fn scan(&self, _: Option<&str>, _: u64) -> Result<h::ScanReply, SourceError> {
        Ok(h::ScanReply::default())
    }
    fn usage(&self, _: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError> {
        Ok(Vec::new())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn callers_that_give_up_do_not_free_source_slots() {
    let env = TestEnv::new();
    let slow = Arc::new(Slow {
        running: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
        started: AtomicUsize::new(0),
    });
    let svc = Arc::new(History::new(vec![slow.clone()]));
    let ctx = env.i0(&["history:read"]);

    // Twice the slots, each caller giving up long before the source ends
    // (as the host's call timeout does).
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..SOURCE_CALLS * 2 {
        let (svc, ctx) = (Arc::clone(&svc), ctx.clone());
        tasks.spawn(async move {
            let gave_up = tokio::time::timeout(
                Duration::from_millis(50),
                call(&svc, &ctx, "list", list_req(None)),
            )
            .await
            .is_err();
            assert!(gave_up);
        });
    }
    while let Some(done) = tasks.join_next().await {
        done.unwrap();
    }
    // The started calls finish in the background, still holding their slots.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(slow.running.load(Ordering::SeqCst), 0);
    assert_eq!(slow.started.load(Ordering::SeqCst), SOURCE_CALLS);
    assert!(slow.most.load(Ordering::SeqCst) <= SOURCE_CALLS);

    // The slots come back once the work ends.
    let ids = list_ids(call(&svc, &ctx, "list", list_req(None)).await.unwrap());
    assert!(ids.is_empty());
}

/// Three chats: one whose folder is `cwd`, one whose folder is gone, one
/// that names none.
struct Folders(PathBuf);

impl HistorySource for Folders {
    fn backend(&self) -> &str {
        "claude"
    }
    fn list(&self, _: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError> {
        let at = |id: &str, cwd: Option<PathBuf>| h::HistoryChat {
            cwd: cwd.map(|c| c.display().to_string()),
            ..chat("claude", id, false, 1)
        };
        Ok(vec![
            at("there", Some(self.0.clone())),
            at("gone", Some(self.0.join("gone"))),
            at("nowhere", None),
        ])
    }
    fn read(&self, _: &str, _: Option<u32>) -> Result<Option<Vec<h::HistoryEntry>>, SourceError> {
        Ok(None)
    }
    fn scan(&self, _: Option<&str>, _: u64) -> Result<h::ScanReply, SourceError> {
        Err("unused".into())
    }
    fn usage(&self, _: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError> {
        Err("unused".into())
    }
}

#[derive(Default)]
struct Opener(Mutex<Vec<OpenChat>>);

impl ChatOpener for Opener {
    fn open(&self, chat: OpenChat) -> rt::BoxFuture<'_, Result<h7_kernel::Address, SourceError>> {
        let made = chat.node.child("thread", &chat.chat.id);
        self.0.lock().unwrap().push(chat);
        Box::pin(async move { made.map_err(|e| e.to_string().into()) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn open_gives_a_listed_chat_and_the_callers_limits_to_the_opener() {
    let env = TestEnv::new();
    let source = Arc::new(Folders(env.root()));
    let opener = Arc::new(Opener::default());
    let svc = History::new(vec![source.clone()]).with_opener(opener.clone());
    let ctx = env.i0(&["history:open"]);
    let ask = |backend: &str, id: &str| {
        h::OpenRequest {
            backend: backend.into(),
            id: id.into(),
        }
        .encode_to_vec()
    };

    let made = call(&svc, &ctx, "open", ask("claude", "there"))
        .await
        .unwrap();
    let made = h::OpenReply::decode(made.as_slice()).unwrap();
    assert!(made.thread.ends_with("/thread/there"), "{made:?}");
    {
        let opened = opener.0.lock().unwrap();
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].cwd, env.root());
        assert_eq!(&opened[0].limits, ctx.limits());
    }

    for (backend, id, code) in [
        ("other", "there", "h7/history_unknown_backend"),
        // An id is looked up in the list, never used as a file name.
        ("claude", "../there", "h7/history_not_found"),
        ("claude", "gone", "h7/history_no_folder"),
        ("claude", "nowhere", "h7/history_no_folder"),
    ] {
        let e = call(&svc, &ctx, "open", ask(backend, id))
            .await
            .unwrap_err();
        assert_eq!(e.code, code, "{backend} {id}");
    }
    assert_eq!(opener.0.lock().unwrap().len(), 1);

    let without = History::new(vec![source]);
    let e = call(&without, &ctx, "open", ask("claude", "there")).await;
    assert_eq!(e.unwrap_err().code, "h7/history_failed");
}
