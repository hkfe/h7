#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_identity::Level;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_services_api::pb::notices as n;
use h7_services_api::pb::problems;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_notices::{AppendHook, Notices, NoticesSink, TEXT_CHARS, open_notices, valid_code};
use prost::Message;

async fn call<R: Message + Default>(
    svc: &Notices,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

fn raise_req(level: &str, code: &str, message: &str) -> n::RaiseRequest {
    n::RaiseRequest {
        level: level.into(),
        code: code.into(),
        message: message.into(),
        next: String::new(),
        problem: None,
    }
}

async fn raise(svc: &Notices, ctx: &CallCtx, code: &str) -> Result<n::RaiseReply, String> {
    call(
        svc,
        ctx,
        "raise",
        raise_req("warn", code, "something happened"),
    )
    .await
}

async fn list(svc: &Notices, ctx: &CallCtx, limit: Option<u32>) -> Vec<n::Notice> {
    call::<n::ListReply>(svc, ctx, "list", n::ListRequest { limit })
        .await
        .unwrap()
        .notices
}

fn plugin_notes(env: &TestEnv) -> CallCtx {
    env.ctx("plugin/notes", env.limits(Level::I1, &["*"], false))
}

#[test]
fn codes_are_owner_slash_name() {
    assert!(valid_code("h7/disk_full") && valid_code("notes/sync_failed") && valid_code("a1/b_2"));
    // The owner is a plugin's name as written, dashes and all.
    assert!(valid_code("git-sync/no_remote") && valid_code("git_sync/no_remote"));
    assert!(!valid_code("git-sync/no-remote") && !valid_code("Git-sync/x"));
    assert!(!valid_code("h7") && !valid_code("H7/x") && !valid_code("h7/x/y") && !valid_code("/x"));
    assert!(!valid_code("h7/") && !valid_code("h7/X") && !valid_code("h7/a-b") && !valid_code(""));
}

#[tokio::test(flavor = "multi_thread")]
async fn raise_list_clear() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let ctx = plugin_notes(&env);
    let a: n::RaiseReply = call(
        &svc,
        &ctx,
        "raise",
        n::RaiseRequest {
            level: "warn".into(),
            code: "notes/sync_failed".into(),
            message: "sync failed".into(),
            next: "check the network".into(),
            problem: None,
        },
    )
    .await
    .unwrap();
    let _b: n::RaiseReply = call(
        &svc,
        &ctx,
        "raise",
        raise_req("info", "notes/synced", "synced"),
    )
    .await
    .unwrap();
    let open = list(&svc, &ctx, None).await;
    assert_eq!(
        open.iter().map(|x| x.code.as_str()).collect::<Vec<_>>(),
        ["notes/synced", "notes/sync_failed"]
    );
    assert_eq!(open[1].source, "h7://you/laptop/plugin/notes");
    assert_eq!(
        (
            open[1].id.as_str(),
            open[1].level.as_str(),
            open[1].next.as_str()
        ),
        (a.id.as_str(), "warn", "check the network")
    );
    assert!(open[1].at_ms > 0);
    let cleared: n::ClearReply = call(&svc, &ctx, "clear", n::ClearRequest { id: a.id.clone() })
        .await
        .unwrap();
    assert!(cleared.cleared);
    let cleared: n::ClearReply = call(&svc, &ctx, "clear", n::ClearRequest { id: a.id })
        .await
        .unwrap();
    assert!(!cleared.cleared);
    assert_eq!(list(&svc, &ctx, Some(10)).await.len(), 1);
    let unknown: n::ClearReply = call(&svc, &ctx, "clear", n::ClearRequest { id: "nope".into() })
        .await
        .unwrap();
    assert!(!unknown.cleared);
    let bad = raise_req("loud", "notes/x", "m");
    assert_eq!(
        call::<n::RaiseReply>(&svc, &ctx, "raise", bad)
            .await
            .unwrap_err(),
        "h7/notices_bad_notice"
    );
    assert_eq!(
        raise(&svc, &ctx, "notes").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn area_rules() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let plugin = plugin_notes(&env);
    assert_eq!(
        raise(&svc, &plugin, "other/x").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
    assert_eq!(
        raise(&svc, &plugin, "h7/x").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
    raise(&svc, &plugin, "notes/x").await.unwrap();
    let core = env.i0(&["*"]);
    raise(&svc, &core, "h7/disk_full").await.unwrap();
    let agent = env.i1(&["*"]);
    assert_eq!(
        raise(&svc, &agent, "h7/x").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
    raise(&svc, &agent, "agent/x").await.unwrap();
    let plugin_i0 = env.ctx("plugin/notes", env.limits(Level::I0, &["*"], false));
    assert_eq!(
        raise(&svc, &plugin_i0, "h7/x").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
    assert_eq!(list(&svc, &core, None).await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn text_is_one_line_and_cut() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let ctx = plugin_notes(&env);
    call::<n::RaiseReply>(
        &svc,
        &ctx,
        "raise",
        n::RaiseRequest {
            level: "info".into(),
            code: "notes/a".into(),
            message: " a\r\nb ".into(),
            next: "c\nd".into(),
            problem: None,
        },
    )
    .await
    .unwrap();
    let long = "\u{e9}".repeat(1000);
    call::<n::RaiseReply>(&svc, &ctx, "raise", raise_req("error", "notes/b", &long))
        .await
        .unwrap();
    let open = list(&svc, &ctx, None).await;
    assert_eq!(open[0].message.chars().count(), TEXT_CHARS);
    assert_eq!(
        (open[1].message.as_str(), open[1].next.as_str()),
        ("a b", "c d")
    );
    assert_eq!(
        call::<n::RaiseReply>(&svc, &ctx, "raise", raise_req("info", "notes/c", "  \n "))
            .await
            .unwrap_err(),
        "h7/notices_bad_notice"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn list_limit() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let ctx = plugin_notes(&env);
    for code in ["notes/one", "notes/two", "notes/three"] {
        raise(&svc, &ctx, code).await.unwrap();
    }
    let two = list(&svc, &ctx, Some(2)).await;
    assert_eq!(
        two.iter().map(|x| x.code.as_str()).collect::<Vec<_>>(),
        ["notes/three", "notes/two"]
    );
    assert_eq!(list(&svc, &ctx, None).await.len(), 3);
    assert_eq!(list(&svc, &ctx, Some(0)).await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn fold_survives_a_new_service() {
    let env = TestEnv::new();
    let store = env.store();
    let ctx = plugin_notes(&env);
    let first = Notices::new(Arc::clone(&store));
    let a = raise(&first, &ctx, "notes/a").await.unwrap();
    raise(&first, &ctx, "notes/b").await.unwrap();
    assert!(
        call::<n::ClearReply>(&first, &ctx, "clear", n::ClearRequest { id: a.id })
            .await
            .unwrap()
            .cleared
    );
    drop(first);
    let second = Notices::new(store);
    let open = list(&second, &ctx, None).await;
    assert_eq!(
        open.iter().map(|x| x.code.as_str()).collect::<Vec<_>>(),
        ["notes/b"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_clears_only_its_own() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let core = env.i0(&["*"]);
    let plugin = plugin_notes(&env);
    let other = env.ctx("plugin/other", env.limits(Level::I1, &["*"], false));
    let core_notice = raise(&svc, &core, "h7/disk_full").await.unwrap();
    let own = raise(&svc, &plugin, "notes/x").await.unwrap();
    let clear = |ctx: &CallCtx, id: &str| {
        let req = n::ClearRequest { id: id.to_owned() };
        let (svc, ctx) = (&svc, ctx.clone());
        async move {
            call::<n::ClearReply>(svc, &ctx, "clear", req)
                .await
                .unwrap()
                .cleared
        }
    };
    assert!(!clear(&plugin, &core_notice.id).await);
    assert!(!clear(&other, &own.id).await);
    assert!(clear(&plugin, &own.id).await);
    assert!(clear(&core, &core_notice.id).await);
    assert!(list(&svc, &core, None).await.is_empty());
}

async fn wait_for(store: &h7_store::store::Store, log: &h7_kernel::Address, n: usize) -> usize {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let got = read_all(store, log, 10_000).await.unwrap().len();
        if got >= n || Instant::now() > deadline {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn kernel_notices_become_tree_notices() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let sink = NoticesSink::new(
        Arc::clone(&store),
        log.clone(),
        tokio::runtime::Handle::current(),
    );
    sink.notice(Notice::new(
        "h7/actor_restarted",
        env.addr("thread/1"),
        "restarted\ntwice",
        "see /log",
    ));
    assert_eq!(wait_for(&store, &log, 1).await, 1);
    let open = open_notices(&read_all(&store, &log, 10).await.unwrap());
    assert_eq!(
        (open.len(), open[0].code.as_str(), open[0].level.as_str()),
        (1, "h7/actor_restarted", "warn")
    );
    assert_eq!(
        (open[0].message.as_str(), open[0].next.as_str()),
        ("restarted twice", "see /log")
    );
    assert_eq!(open[0].source, env.addr("thread/1").to_string());
    let p = open[0]
        .problem
        .as_ref()
        .expect("a kernel notice carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str()),
        ("h7/actor_restarted", "server")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_notice_about_a_plugin_is_from_that_plugin() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let sink = NoticesSink::new(
        Arc::clone(&store),
        log.clone(),
        tokio::runtime::Handle::current(),
    );
    sink.notice(Notice::new(
        "h7/plugin_error",
        env.addr("plugin/notes"),
        "notes stopped",
        "see the plugin log",
    ));
    assert_eq!(wait_for(&store, &log, 1).await, 1);
    let open = open_notices(&read_all(&store, &log, 10).await.unwrap());
    // It agrees with the plugin's other carriers, and its old level is its
    // severity's (`h7/plugin_error` is an error).
    let p = open[0]
        .problem
        .as_ref()
        .expect("a kernel notice carries problem");
    assert_eq!(
        (p.code.as_str(), p.from.as_str()),
        ("h7/plugin_error", "plugin:notes")
    );
    assert_eq!(
        (open[0].code.as_str(), open[0].level.as_str()),
        ("h7/plugin_error", "error")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_once_key_is_one_notice_updated_in_place() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let sink = NoticesSink::new(
        Arc::clone(&store),
        log.clone(),
        tokio::runtime::Handle::current(),
    );
    let plugin = env.addr("plugin/git");
    let refused = |detail: &str| {
        Notice::new("h7/plugin_refused", plugin.clone(), detail, "update it").with_id("once-1")
    };
    for (n, detail) in ["first", "second", "third"].into_iter().enumerate() {
        sink.notice(refused(detail));
        wait_for(&store, &log, n + 1).await;
    }
    // Another key, and a notice with no key: each is its own.
    sink.notice(refused("other").with_id("once-2"));
    wait_for(&store, &log, 4).await;
    sink.notice(Notice::new(
        "h7/plugin_error",
        plugin.clone(),
        "stopped",
        "wait",
    ));
    wait_for(&store, &log, 5).await;
    let open = open_notices(&read_all(&store, &log, 10).await.unwrap());
    let ids: Vec<&str> = open.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(open.len(), 3, "{ids:?}");
    let once = open.iter().find(|n| n.id == "once-1").unwrap();
    assert_eq!(once.message, "third", "the open notice takes the new words");
    // Once it is cleared (a start, a revive), the key raises it again.
    sink.recovered(&plugin);
    wait_for(&store, &log, 8).await;
    sink.notice(refused("again"));
    wait_for(&store, &log, 9).await;
    let open = open_notices(&read_all(&store, &log, 20).await.unwrap());
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0].id.as_str(), open[0].message.as_str()),
        ("once-1", "again")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_that_works_again_has_the_core_s_notices_about_it_cleared() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let sink = || {
        NoticesSink::new(
            Arc::clone(&store),
            log.clone(),
            tokio::runtime::Handle::current(),
        )
    };
    let first = sink();
    // The second stands for one the plugin raised itself: it stays.
    let raised = [
        ("h7/plugin_error", "plugin/a"),
        ("a/low_disk", "plugin/a"),
        ("h7/plugin_error", "plugin/ab"),
    ];
    for (n, (code, who)) in raised.into_iter().enumerate() {
        first.notice(Notice::new(code, env.addr(who), "it stopped", "wait"));
        wait_for(&store, &log, n + 1).await;
    }
    // Another run of the server, which raised none of them.
    let next = sink();
    next.recovered(&env.addr("plugin/a"));
    wait_for(&store, &log, 4).await;
    next.recovered(&env.addr("plugin/a"));
    next.recovered(&env.addr("plugin/none"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let entries = read_all(&store, &log, 10).await.unwrap();
    assert_eq!(entries.len(), 4, "nothing is cleared twice");
    let left: Vec<(String, String)> = (open_notices(&entries).into_iter())
        .map(|n| (n.code, n.source))
        .collect();
    let of = |code: &str, who: &str| (code.to_owned(), env.addr(who).to_string());
    assert_eq!(
        left,
        [
            of("h7/plugin_error", "plugin/ab"),
            of("a/low_disk", "plugin/a")
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sink_does_not_block() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let sink = Arc::new(NoticesSink::new(
        Arc::clone(&store),
        log.clone(),
        tokio::runtime::Handle::current(),
    ));
    let addr = env.addr("thread/1");
    let fired = {
        let sink = Arc::clone(&sink);
        std::thread::spawn(move || {
            let start = Instant::now();
            for i in 0..200 {
                sink.notice(Notice::new(
                    "h7/actor_failed",
                    addr.clone(),
                    format!("fault {i}"),
                    "see /log",
                ));
            }
            start.elapsed()
        })
        .join()
        .unwrap()
    };
    assert!(fired < Duration::from_secs(2), "200 notices took {fired:?}");
    let got = wait_quiet(&store, &log).await;
    assert!((1..=200).contains(&got), "{got} entries");
}

/// The entry count once two reads 100 ms apart agree.
async fn wait_quiet(store: &h7_store::store::Store, log: &h7_kernel::Address) -> usize {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last = usize::MAX;
    loop {
        let got = read_all(store, log, 10_000).await.unwrap().len();
        if got == last || Instant::now() > deadline {
            return got;
        }
        last = got;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dashed_plugin_raises_under_its_name() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let plugin = env.ctx("plugin/git-sync", env.limits(Level::I1, &["*"], false));
    let own = raise(&svc, &plugin, "git-sync/x").await.unwrap();
    // Through 0.6.x the old underscore owner is taken and rewritten.
    let old = raise(&svc, &plugin, "git_sync/y").await.unwrap();
    let core = env.i0(&["*"]);
    let mut codes: Vec<String> = (list(&svc, &core, None).await.into_iter())
        .map(|x| x.code)
        .collect();
    codes.sort();
    assert_eq!(codes, ["git-sync/x", "git-sync/y"]);
    assert_eq!(
        raise(&svc, &plugin, "other/x").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
    assert_eq!(
        raise(&svc, &plugin, "h7/x").await.unwrap_err(),
        "h7/notices_bad_notice"
    );
    for id in [own.id, old.id] {
        assert!(
            call::<n::ClearReply>(&svc, &plugin, "clear", n::ClearRequest { id })
                .await
                .unwrap()
                .cleared
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_cannot_clear_kernel_notices_about_itself() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Notices::new(Arc::clone(&store));
    let plugin = plugin_notes(&env);
    let core = env.i0(&["*"]);
    let sink = NoticesSink::new(
        Arc::clone(&store),
        plugin.service().clone(),
        tokio::runtime::Handle::current(),
    );
    for addr in ["plugin/notes", "plugin/notes/agent/2"] {
        sink.notice(Notice::new("h7/actor_cold", env.addr(addr), "held", "wait"));
    }
    assert_eq!(wait_for(&store, plugin.service(), 2).await, 2);
    let open = list(&svc, &core, None).await;
    assert_eq!(open.len(), 2);
    for x in &open {
        let req = n::ClearRequest { id: x.id.clone() };
        let by_plugin: n::ClearReply = call(&svc, &plugin, "clear", req.clone()).await.unwrap();
        assert!(!by_plugin.cleared, "plugin cleared {}", x.source);
        let by_core: n::ClearReply = call(&svc, &core, "clear", req).await.unwrap();
        assert!(by_core.cleared);
    }
    assert!(list(&svc, &core, None).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn kernel_notice_with_no_detail_shows_its_code() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let sink = NoticesSink::new(
        Arc::clone(&store),
        log.clone(),
        tokio::runtime::Handle::current(),
    );
    sink.notice(Notice::new(
        "h7/actor_failed",
        env.addr("thread/1"),
        " \n",
        "x",
    ));
    assert_eq!(wait_for(&store, &log, 1).await, 1);
    let open = open_notices(&read_all(&store, &log, 10).await.unwrap());
    assert_eq!(open[0].message, "h7/actor_failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn entries_carry_the_call_taint_and_cause() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Notices::new(Arc::clone(&store));
    let ctx = plugin_notes(&env);
    let a = raise(&svc, &ctx, "notes/a").await.unwrap();
    call::<n::ClearReply>(&svc, &ctx, "clear", n::ClearRequest { id: a.id })
        .await
        .unwrap();
    let entries = read_all(&store, ctx.service(), 10).await.unwrap();
    assert_eq!(entries.len(), 2);
    for e in &entries {
        assert_eq!(e.entry.taint, ctx.taint().bits());
        assert!(e.entry.cause == Some(ctx.msg_id()));
        assert_eq!(e.entry.actor, *ctx.caller());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_fold_is_rebuilt_from_the_log() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Notices::new(Arc::clone(&store));
    let ctx = plugin_notes(&env);
    let a = raise(&svc, &ctx, "notes/a").await.unwrap();
    raise(&svc, &ctx, "notes/b").await.unwrap();
    call::<n::ClearReply>(&svc, &ctx, "clear", n::ClearRequest { id: a.id })
        .await
        .unwrap();
    let cached = list(&svc, &ctx, None).await;
    let key = format!("notices/open/{}", ctx.service());
    store.index().put_state(&key, b"not a fold").unwrap();
    let refolded = list(&svc, &ctx, None).await;
    assert_eq!(refolded, cached);
    let from_log = open_notices(&read_all(&store, ctx.service(), 10).await.unwrap());
    assert_eq!(from_log, cached);
    assert_eq!(
        refolded.iter().map(|x| x.code.as_str()).collect::<Vec<_>>(),
        ["notes/b"]
    );
}

/// Each entry is told of, so the replicator catches up: one raised or
/// cleared by a call, and one of the kernel's. What writes nothing is not.
#[tokio::test(flavor = "multi_thread")]
async fn the_hook_hears_of_every_entry() {
    let env = TestEnv::new();
    let store = env.store();
    let log = env.addr("svc/notices");
    let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let hook: AppendHook = Arc::new(move |log| tx.send(log.clone()).unwrap());

    let svc = Notices::new(store.clone()).with_hook(hook.clone());
    let ctx = plugin_notes(&env);
    let id = raise(&svc, &ctx, "notes/sync_failed").await.unwrap().id;
    assert_eq!(heard.try_recv().unwrap(), *ctx.service());
    for cleared in [true, false] {
        let req = n::ClearRequest { id: id.clone() };
        let reply: n::ClearReply = call(&svc, &ctx, "clear", req).await.unwrap();
        assert_eq!(reply.cleared, cleared);
        assert_eq!(heard.try_recv().is_ok(), cleared);
    }

    let handle = tokio::runtime::Handle::current();
    let sink = NoticesSink::new(store, log.clone(), handle).with_hook(hook);
    let thread = env.addr("thread/1");
    sink.notice(Notice::new("h7/actor_restarted", thread, "x", "y"));
    let told = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await;
    assert_eq!(told.unwrap().unwrap(), log);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_known_code_gets_the_envelope_and_keeps_the_old_name() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let core = env.i0(&["*"]);
    raise(&svc, &core, "h7/backend_limited").await.unwrap();
    let open = list(&svc, &core, None).await;
    assert_eq!(
        open[0].code, "h7/limited",
        "the old field keeps the old name"
    );
    let p = open[0].problem.clone().unwrap();
    assert_eq!(p.code, "h7/backend_limited");
    assert_eq!(p.from, "server");
    assert_eq!(p.message, "something happened");
    // A code H7 does not know goes without one.
    let plugin = plugin_notes(&env);
    raise(&svc, &plugin, "notes/x").await.unwrap();
    let open = list(&svc, &plugin, None).await;
    assert!(open[0].problem.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_raised_problem_fills_the_old_fields() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let plugin = plugin_notes(&env);
    let req = n::RaiseRequest {
        problem: Some(problems::Problem {
            code: "notes/synced".into(),
            message: "synced\nall of it".into(),
            next: "nothing to do".into(),
            severity: problems::Severity::Info as i32,
            from: "server".into(),
            ..problems::Problem::default()
        }),
        ..raise_req("error", "ignored/x", "ignored")
    };
    call::<n::RaiseReply>(&svc, &plugin, "raise", req)
        .await
        .unwrap();
    let open = list(&svc, &plugin, None).await;
    let x = &open[0];
    assert_eq!(
        (
            x.level.as_str(),
            x.code.as_str(),
            x.message.as_str(),
            x.next.as_str()
        ),
        ("info", "notes/synced", "synced all of it", "nothing to do")
    );
    assert_eq!(
        x.problem.as_ref().unwrap().from,
        "plugin:notes",
        "the server stamps from"
    );
    // Its area is checked like a code's.
    let other = n::RaiseRequest {
        problem: Some(problems::Problem {
            code: "other/x".into(),
            message: "m".into(),
            ..problems::Problem::default()
        }),
        ..raise_req("warn", "notes/x", "m")
    };
    assert_eq!(
        call::<n::RaiseReply>(&svc, &plugin, "raise", other)
            .await
            .unwrap_err(),
        "h7/notices_bad_notice"
    );
}

/// A `show = "title"` code: the raise site's text reaches no window, in
/// the envelope or the old fields (error codes spec 6.6).
#[tokio::test(flavor = "multi_thread")]
async fn a_title_codes_notice_shows_its_title() {
    let env = TestEnv::new();
    let svc = Notices::new(env.store());
    let core = env.i0(&["*"]);
    let req = raise_req("error", "h7/internal", "the map at 0x7f00 is empty");
    call::<n::RaiseReply>(&svc, &core, "raise", req)
        .await
        .unwrap();
    let title = h7_errors::global()
        .get(h7_errors::codes::INTERNAL)
        .unwrap()
        .title;
    let open = list(&svc, &core, None).await;
    assert_eq!(open[0].message, title);
    assert_eq!(open[0].problem.as_ref().unwrap().message, title);
    assert!(!format!("{open:?}").contains("0x7f00"), "{open:?}");
}

/// A `show = "log"` code raised as a notice is dropped to the log: no
/// entry is written, by a call or by the kernel.
#[tokio::test(flavor = "multi_thread")]
async fn a_log_codes_notice_is_dropped_to_the_log() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Notices::new(Arc::clone(&store));
    let core = env.i0(&["*"]);
    let reply = raise(&svc, &core, "h7/gateway_client_gone").await.unwrap();
    assert_eq!(reply.id, "");
    assert!(list(&svc, &core, None).await.is_empty());
    assert!(
        read_all(&store, core.service(), 10)
            .await
            .unwrap()
            .is_empty()
    );

    let log = env.addr("svc/notices");
    let sink = NoticesSink::new(
        Arc::clone(&store),
        log.clone(),
        tokio::runtime::Handle::current(),
    );
    sink.notice(Notice::new(
        "h7/keeper_lagging",
        env.addr("keeper/main"),
        "a tick took 3 s",
        "nothing to do",
    ));
    sink.notice(Notice::new(
        "h7/actor_restarted",
        env.addr("thread/1"),
        "restarted",
        "see /log",
    ));
    assert_eq!(wait_for(&store, &log, 1).await, 1);
    assert_eq!(wait_quiet(&store, &log).await, 1);
    let open = open_notices(&read_all(&store, &log, 10).await.unwrap());
    assert_eq!(open[0].code, "h7/actor_restarted");
}
