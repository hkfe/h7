#![allow(clippy::unwrap_used, clippy::expect_used)]

//! `thread.set_route` (routes spec 6.2 and 6.3): checked, applied at once
//! when the thread is idle or the backend takes a model live, else left
//! waiting until the thread is not busy. The fake host's backends:
//! `launch` and `turn` take models and modes live and `low` and `high`
//! efforts; `listed` lists the models `m1` and `m2` and takes a model
//! only at launch; `fake` has no manifest; `offbackend` is off and
//! `missing` is not here.

use crate::settings::{call, created_on, notices, state, turn};
use crate::support;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use h7_config::Level;
use h7_identity::Tools;
use h7_kernel::Address;
use h7_services_api::pb;
use h7_services_api::pb::thread as t;
use h7_threads::kinds::backend;
use h7_threads::kinds::thread as tk;
use h7_threads::msg::{ChildAsk, Say, SpawnChild, ThreadKind, ThreadMsg};
use h7_threads::route::{Route, RouteFollower, asked_by};
use prost::Message;
use support::{Rig, a, create, create_with, rig_with};

/// What the thread told the catalog: `route mode effort`.
#[derive(Default)]
struct Followed(Mutex<Vec<String>>);

impl RouteFollower for Followed {
    fn follow(&self, _: &Address, route: &Route, mode: Option<String>, effort: Option<String>) {
        let line = format!(
            "{} {} {}",
            route.label(),
            mode.as_deref().unwrap_or("-"),
            effort.as_deref().unwrap_or("-")
        );
        self.0.lock().unwrap().push(line);
    }
}

impl Followed {
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

async fn rig() -> (Rig, Arc<Followed>) {
    let followed = Arc::new(Followed::default());
    let follower = followed.clone();
    let r = rig_with(move |d| d.with_follower(follower)).await;
    (r, followed)
}

fn route(backend: &str, model: Option<&str>) -> Route {
    Route::new(backend, model.map(str::to_owned))
}

/// A call's reply, or its error.
fn result(body: h7_kernel::Body) -> Result<Vec<u8>, pb::common::ServiceError> {
    let reply = pb::common::Reply::decode(body.as_wire().expect("a wire reply").as_ref()).unwrap();
    match reply.result.expect("a result") {
        pb::common::reply::Result::Ok(bytes) => Ok(bytes),
        pb::common::reply::Result::Error(e) => Err(e),
    }
}

/// `set_route` with a mode and effort.
async fn set_route_with(
    r: &mut Rig,
    at: &Address,
    to: &Route,
    mode: Option<&str>,
    effort: Option<&str>,
) -> Result<t::SetRouteReply, pb::common::ServiceError> {
    let req = t::SetRouteRequest {
        route: Some(to.to_pb()),
        mode: mode.map(str::to_owned),
        effort: effort.map(str::to_owned),
        caller: None,
        keep_account: None,
        keep_login: None,
    };
    let body = r
        .call_body(at, call("set_route", req.encode_to_vec()))
        .await;
    result(body).map(|b| t::SetRouteReply::decode(b.as_slice()).unwrap())
}

async fn set_route(
    r: &mut Rig,
    at: &Address,
    to: &Route,
) -> Result<t::SetRouteReply, pb::common::ServiceError> {
    set_route_with(r, at, to, None, None).await
}

/// The test client's grant with only `tools`.
fn grant_with(r: &Rig, tools: Tools) -> h7_kernel::Grant {
    let limits = h7_identity::Limits {
        tools,
        ..support::root_chain()[0].clone()
    };
    let issued = r.deps.grants.issue(&Rig::client(), &limits).unwrap();
    h7_kernel::Grant::Token(bytes::Bytes::from(issued.token.as_bytes().to_vec()))
}

/// `set_route` from a caller with `grant`.
async fn set_route_as(
    r: &mut Rig,
    at: &Address,
    to: &Route,
    grant: h7_kernel::Grant,
) -> Result<t::SetRouteReply, pb::common::ServiceError> {
    let req = t::SetRouteRequest {
        route: Some(to.to_pb()),
        mode: None,
        effort: None,
        caller: None,
        keep_account: None,
        keep_login: None,
    };
    let body = r
        .call_body_as(at, call("set_route", req.encode_to_vec()), grant)
        .await;
    result(body).map(|b| t::SetRouteReply::decode(b.as_slice()).unwrap())
}

/// The tools the person's own window pairs with (`LOCAL_TOOLS`).
fn window_tools() -> Tools {
    Tools::from_list(["*", "logs:read", "server:stop", "accounts:use"])
}

fn reply(changed: bool, pending: bool) -> t::SetRouteReply {
    t::SetRouteReply {
        changed,
        pending,
        asked: false,
    }
}

/// `swap_backend`'s `swapped`.
pub(crate) async fn swap(r: &mut Rig, at: &Address, backend: &str) -> bool {
    let req = t::SwapBackendRequest {
        backend: backend.into(),
        model: None,
    };
    let body = r
        .call_body(at, call("swap_backend", req.encode_to_vec()))
        .await;
    let bytes = result(body).unwrap();
    t::SwapBackendReply::decode(bytes.as_slice())
        .unwrap()
        .swapped
}

/// Sends `text` and does not wait for its turn.
async fn say(r: &mut Rig, at: &Address, text: &str) {
    let msg = ThreadMsg::Say(Say {
        text: text.into(),
        images: vec![],
    });
    r.call(at, msg).await;
}

/// Polls (at most 5 s) until `at`'s log holds an entry of `kind`.
async fn wait_kind(r: &Rig, at: &Address, kind: &str) {
    for _ in 0..500 {
        if r.kinds(at).await.iter().any(|k| k == kind) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {kind} in {at}");
}

/// Polls (at most 5 s) until the thread runs on `backend`.
pub(crate) async fn wait_on(r: &Rig, at: &Address, backend: &str) {
    for _ in 0..500 {
        if state(r, at)
            .await
            .route()
            .is_some_and(|x| x.backend == backend)
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{at} never moved to {backend}");
}

/// The `thread.route_changed` entries, oldest first.
async fn changes(r: &Rig, at: &Address) -> Vec<t::RouteChangedEvent> {
    let got = r
        .store
        .logs()
        .catch_up(at, 0, h7_kernel::genesis_hash(at), 10_000)
        .await
        .unwrap();
    let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
        panic!("entries")
    };
    entries
        .iter()
        .filter(|e| e.entry.kind == tk::ROUTE_CHANGED)
        .map(|e| t::RouteChangedEvent::decode(e.entry.payload.as_ref()).unwrap())
        .collect()
}

fn last_start(r: &Rig) -> h7_backend_runtime::SessionStart {
    r.host.seen.starts.lock().unwrap().last().cloned().unwrap()
}

#[tokio::test]
async fn a_late_pick_is_refused_and_the_selection_hears_where_the_thread_is() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/1");
    created_on(&mut r, &at, "launch").await;
    let before = followed.all().len();
    let req = t::SetRouteRequest {
        route: Some(route("turn", None).to_pb()),
        effort: Some("high".into()),
        keep_login: Some(true),
        ..Default::default()
    };
    let body = r
        .call_body(&at, call("set_route", req.encode_to_vec()))
        .await;
    assert_eq!(result(body).unwrap_err().code, "h7/thread_route_changed");
    assert!(changes(&r, &at).await.is_empty());
    let told = followed.all().split_off(before);
    let [line] = told.as_slice() else {
        panic!("told once: {told:?}")
    };
    assert!(line.starts_with("launch"), "{line}");
}

#[tokio::test]
async fn a_route_the_server_cannot_run_is_refused_and_nothing_is_logged() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/1");
    created_on(&mut r, &at, "launch").await;
    let off = set_route(&mut r, &at, &route("offbackend", None))
        .await
        .unwrap_err();
    assert_eq!(off.code, "h7/thread_route_unknown");
    assert!(
        off.message
            .contains("enabled = true under [backends.offbackend]"),
        "{}",
        off.message
    );
    let missing = set_route(&mut r, &at, &route("missing", None))
        .await
        .unwrap_err();
    assert_eq!(missing.code, "h7/thread_route_unknown");
    assert!(missing.message.contains("no backend named missing"));
    let account = Route {
        account: Some("work".into()),
        ..route("turn", None)
    };
    let window = grant_with(&r, window_tools());
    let got = set_route_as(&mut r, &at, &account, window)
        .await
        .unwrap_err();
    assert_eq!(got.code, "h7/thread_route_unknown");
    let empty = set_route(&mut r, &at, &route(" ", None)).await.unwrap_err();
    assert_eq!(empty.code, "h7/bad_argument");
    let none = a("h7://you/laptop/thread/2");
    let got = set_route(&mut r, &none, &route("turn", None))
        .await
        .unwrap_err();
    assert_eq!(got.code, "h7/thread_not_created");
    let kinds = r.kinds(&at).await;
    for kind in [tk::ROUTE_CHANGED, tk::ROUTE_REQUESTED] {
        assert!(!kinds.contains(&kind.to_string()), "{kind}");
    }
    assert!(followed.all().is_empty());
}

#[tokio::test]
async fn a_mirrored_agent_follows_its_parents_route() {
    let (mut r, _) = rig().await;
    let p = a("h7://you/laptop/thread/3");
    let x = a("h7://you/laptop/thread/3/agent/x");
    let ThreadMsg::Create(mut c) = create_with("parent", Some(1), Level::I0) else {
        panic!("a create")
    };
    c.backend = "launch".into();
    r.call(&p, ThreadMsg::Create(c)).await;
    say(&mut r, &p, "sub").await;
    wait_kind(&r, &x, tk::CREATED).await;
    let got = set_route(&mut r, &x, &route("turn", None))
        .await
        .unwrap_err();
    assert_eq!(got.code, "h7/thread_route_mirrored");
    assert!(!got.next.is_empty());
}

#[tokio::test]
async fn a_child_keeps_its_backend_and_may_change_its_model() {
    let (mut r, _) = rig().await;
    let p = a("h7://you/laptop/thread/4");
    let c = a("h7://you/laptop/thread/4/agent/a1");
    r.call(&p, create("parent")).await;
    let spawn = ThreadMsg::Spawn(SpawnChild {
        kind: ThreadKind::Agent,
        id: "a1".into(),
        title: "helper".into(),
        backend: "fake".into(),
        model: None,
        prompt: "go".into(),
        ask: ChildAsk::default(),
    });
    r.call(&p, spawn).await;
    wait_kind(&r, &c, backend::TURN_ENDED).await;
    let got = set_route(&mut r, &c, &route("turn", None))
        .await
        .unwrap_err();
    assert_eq!(got.code, "h7/thread_route_child");
    let model = route("fake", Some("m2"));
    assert_eq!(set_route(&mut r, &c, &model).await, Ok(reply(true, false)));
    assert_eq!(state(&r, &c).await.route(), Some(&model));
}

#[tokio::test]
async fn the_applied_route_clears_one_that_waits() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/5");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    let to = route("turn", None);
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, true)));
    assert_eq!(state(&r, &at).await.pending_route.unwrap().route, to);
    let here = route("launch", None);
    assert_eq!(set_route(&mut r, &at, &here).await, Ok(reply(false, false)));
    let s = state(&r, &at).await;
    assert_eq!(s.route(), Some(&here));
    assert!(s.pending_route.is_none());
    assert_eq!(followed.all(), ["turn - -", "launch - -"]);
}

#[tokio::test]
async fn the_applied_route_with_new_settings_follows_with_them() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/60");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    let to = route("turn", None);
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, true)));
    // A pick back to the running route with a new mode and effort clears
    // the waiting one, and the catalog hears the new values, not the old.
    let here = route("launch", None);
    let got = set_route_with(&mut r, &at, &here, Some("default"), Some("high")).await;
    assert_eq!(got, Ok(reply(false, false)));
    assert!(state(&r, &at).await.pending_route.is_none());
    assert_eq!(followed.all(), ["turn - -", "launch default high"]);
}

#[tokio::test]
async fn the_default_models_id_keeps_a_thread_on_the_default() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/61");
    created_on(&mut r, &at, "turn").await;
    // The thread names no model; its session says it runs `m1`.
    let started = t::SessionStartedEvent {
        session_id: "s-1".into(),
        model: "m1".into(),
        ..Default::default()
    };
    let entry = h7_kernel::store::NewEntry::new(
        at.clone(),
        backend::stored::SESSION_STARTED,
        bytes::Bytes::from(started.encode_to_vec()),
    );
    r.host.store.append(&at, &entry).await.unwrap();
    let got = set_route(&mut r, &at, &route("turn", Some("m1"))).await;
    assert_eq!(got, Ok(reply(false, false)));
    assert_eq!(state(&r, &at).await.route(), Some(&route("turn", None)));
    assert!(changes(&r, &at).await.is_empty());
}

#[tokio::test]
async fn a_model_the_backend_takes_live_changes_mid_turn() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/6");
    created_on(&mut r, &at, "turn").await;
    say(&mut r, &at, "wait").await;
    let to = route("turn", Some("m2"));
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, false)));
    assert_eq!(r.host.seen.settings.lock().unwrap().clone(), ["model:m2"]);
    let s = state(&r, &at).await;
    assert_eq!(s.route(), Some(&to));
    assert!(s.pending_route.is_none());
    let change = changes(&r, &at).await.pop().unwrap();
    assert_eq!(change.kind, t::RouteChange::Model as i32);
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0);
    assert_eq!(followed.all(), ["turn m2 - -"]);
}

#[tokio::test]
async fn a_live_model_change_mid_turn_tells_the_catalog_the_mode_sent_with_it() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/62");
    created_on(&mut r, &at, "turn").await;
    say(&mut r, &at, "wait").await;
    let to = route("turn", Some("m2"));
    let got = set_route_with(&mut r, &at, &to, Some("default"), Some("high")).await;
    assert_eq!(got, Ok(reply(true, false)));
    // The running session takes the mode live; it is logged only once the
    // backend reports it, so the state does not have it yet.
    assert_eq!(
        r.host.seen.settings.lock().unwrap().clone(),
        ["model:m2", "mode:default", "effort:high"]
    );
    assert_eq!(state(&r, &at).await.mode, None);
    // The catalog's Selection still gets it now, as it did before routes.
    assert_eq!(followed.all(), ["turn m2 default high"]);
}

#[tokio::test]
async fn a_busy_thread_keeps_the_newest_route_waiting() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/7");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    let first = route("turn", None);
    let got = set_route_with(&mut r, &at, &first, Some("default"), Some("high")).await;
    assert_eq!(got, Ok(reply(true, true)));
    let p = state(&r, &at).await.pending_route.unwrap();
    assert_eq!(
        (p.route, p.mode.as_deref(), p.effort.as_deref()),
        (first, Some("default"), Some("high"))
    );
    let newer = route("fake", None);
    assert_eq!(set_route(&mut r, &at, &newer).await, Ok(reply(true, true)));
    let s = state(&r, &at).await;
    assert_eq!(s.route(), Some(&route("launch", None)));
    assert_eq!(s.pending_route.unwrap().route, newer);
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_interrupt_keeps_the_route_and_the_turns_end_applies_it() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/8");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    let to = route("turn", None);
    set_route(&mut r, &at, &to).await.unwrap();
    r.call(&at, ThreadMsg::Interrupt).await;
    wait_on(&r, &at, "turn").await;
    let s = state(&r, &at).await;
    assert!(s.pending_route.is_none());
    assert!(s.handoff(), "the next message carries the conversation");
    let change = changes(&r, &at).await.pop().unwrap();
    assert_eq!(change.kind, t::RouteChange::Session as i32);
    assert_eq!(change.by, "person");
    assert_eq!(r.host.seen.stops.load(Ordering::SeqCst), 1);
    assert_eq!(followed.all(), ["turn - -", "turn - -"]);
}

#[tokio::test]
async fn the_last_approval_closing_applies_the_route_and_the_queue_goes_on_there() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/9");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "ask:Bash").await;
    wait_kind(&r, &at, "tree.prompt_open").await;
    let to = route("turn", None);
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, true)));
    // Queued behind the turn and the route.
    say(&mut r, &at, "two").await;
    let approve = t::ApproveRequest {
        request_id: "r1".into(),
        decision: "allow".into(),
        ..Default::default()
    };
    let body = r
        .call_body(&at, call("approve", approve.encode_to_vec()))
        .await;
    result(body).unwrap();
    wait_on(&r, &at, "turn").await;
    r.until("the queued message", || {
        let inputs = r.host.seen.inputs.lock().unwrap();
        inputs.last().is_some_and(|i| i.ends_with("two"))
    })
    .await;
    assert_eq!(last_start(&r).backend, "turn");
}

#[tokio::test]
async fn the_last_mirrored_agent_ending_applies_the_route() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/10");
    let ThreadMsg::Create(mut c) = create_with("x", Some(1), Level::I0) else {
        panic!("a create")
    };
    c.backend = "launch".into();
    r.call(&at, ThreadMsg::Create(c)).await;
    // The CLI starts a subagent that runs on after the turn.
    turn(&mut r, &at, "sub").await;
    let to = route("turn", None);
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, true)));
    let ended = serde_json::json!({"record": "agent_ended",
        "child": "h7://you/laptop/thread/10/agent/x", "status": "completed", "result": ""});
    let entry = h7_kernel::store::NewEntry::new(
        at.clone(),
        backend::AGENT_ENDED,
        bytes::Bytes::from(serde_json::to_vec(&ended).unwrap()),
    );
    r.host.store.append(&at, &entry).await.unwrap();
    // The next letter reads it.
    r.call(&at, ThreadMsg::Status).await;
    wait_on(&r, &at, "turn").await;
}

#[tokio::test]
async fn a_restart_applies_the_route_after_the_lost_turns_end() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/11");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    set_route(&mut r, &at, &route("turn", None)).await.unwrap();
    r.kernel.park(&at).await.unwrap();
    // Any letter wakes the thread from its log.
    r.call(&at, ThreadMsg::Status).await;
    wait_on(&r, &at, "turn").await;
    let kinds = r.kinds(&at).await;
    let ended = kinds.iter().rposition(|k| k == backend::stored::TURN_ENDED);
    let changed = kinds.iter().position(|k| k == tk::ROUTE_CHANGED);
    assert!(ended.unwrap() < changed.unwrap(), "{kinds:?}");
}

#[tokio::test]
async fn the_mode_and_effort_asked_for_come_with_the_route() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/12");
    created_on(&mut r, &at, "launch").await;
    let to = route("turn", Some("m2"));
    let got = set_route_with(&mut r, &at, &to, Some("default"), Some("high")).await;
    assert_eq!(got, Ok(reply(true, false)));
    let s = state(&r, &at).await;
    assert_eq!(
        (s.mode.as_deref(), s.effort.as_deref()),
        (Some("default"), Some("high"))
    );
    turn(&mut r, &at, "one").await;
    let start = last_start(&r);
    assert_eq!(
        (
            start.backend.as_str(),
            start.model.as_deref(),
            start.mode.as_deref(),
            start.effort.as_deref()
        ),
        ("turn", Some("m2"), Some("default"), Some("high"))
    );
    // A bypass mode and an effort the target does not take are not
    // carried.
    let to = route("noeffort", None);
    let got = set_route_with(&mut r, &at, &to, Some("bypassPermissions"), Some("high")).await;
    assert_eq!(got, Ok(reply(true, false)));
    let s = state(&r, &at).await;
    assert_eq!(
        (s.mode.as_deref(), s.effort.as_deref()),
        (Some("default"), None)
    );
    assert_eq!(
        followed.all(),
        ["turn m2 default high", "noeffort default -"]
    );
}

#[tokio::test]
async fn a_switch_back_resumes_the_warm_state_it_left() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/13");
    created_on(&mut r, &at, "launch").await;
    turn(&mut r, &at, "one").await;
    // The session names its chat: the fake's warm state holds `s-1`.
    let started = t::SessionStartedEvent {
        session_id: "s-1".into(),
        ..Default::default()
    };
    let entry = h7_kernel::store::NewEntry::new(
        at.clone(),
        backend::stored::SESSION_STARTED,
        bytes::Bytes::from(started.encode_to_vec()),
    );
    r.host.store.append(&at, &entry).await.unwrap();
    set_route(&mut r, &at, &route("turn", None)).await.unwrap();
    turn(&mut r, &at, "two").await;
    set_route(&mut r, &at, &route("launch", None))
        .await
        .unwrap();
    turn(&mut r, &at, "three").await;
    let warms = r.host.seen.warms.lock().unwrap().clone();
    assert_eq!(warms, [false, false, true], "launch's warm state came back");
    assert_eq!(last_start(&r).backend, "launch");
    assert_eq!(last_start(&r).resume.as_deref(), Some("s-1"));
}

#[tokio::test]
async fn swap_backend_on_a_busy_thread_answers_swapped_and_waits() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/14");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    assert!(swap(&mut r, &at, "turn").await);
    let s = state(&r, &at).await;
    assert_eq!(s.route(), Some(&route("launch", None)));
    assert_eq!(s.pending_route.unwrap().route, route("turn", None));
    r.call(&at, ThreadMsg::Interrupt).await;
    wait_on(&r, &at, "turn").await;
    let s = state(&r, &at).await;
    assert_eq!(s.route(), Some(&route("turn", None)));
    assert!(s.handoff(), "the next message carries the conversation");
    // The log's `route_changed` says it: 0.5's notice is gone.
    assert!(notices(&r, &at).await.is_empty());
}

#[tokio::test]
async fn a_model_the_backend_does_not_list_is_refused() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/15");
    created_on(&mut r, &at, "launch").await;
    let got = set_route(&mut r, &at, &route("listed", Some("m9")))
        .await
        .unwrap_err();
    assert_eq!(got.code, "h7/thread_route_unknown");
    assert!(got.message.contains("no model m9"), "{}", got.message);
    assert!(changes(&r, &at).await.is_empty());
    assert!(followed.all().is_empty());
    let to = route("listed", Some("m2"));
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, false)));
    // A backend that lists none checks the model itself.
    let to = route("turn", Some("any"));
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, false)));
}

#[tokio::test]
async fn a_mode_or_effort_refused_with_a_model_changes_nothing() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/16");
    created_on(&mut r, &at, "turn").await;
    let to = route("turn", Some("m2"));
    let got = set_route_with(&mut r, &at, &to, Some("bypassPermissions"), None).await;
    assert_eq!(got.unwrap_err().code, "h7/bad_argument");
    // Mid-turn, the running session gets no model either.
    say(&mut r, &at, "wait").await;
    let got = set_route_with(&mut r, &at, &to, None, Some("huge")).await;
    assert_eq!(got.unwrap_err().code, "h7/bad_argument");
    assert!(r.host.seen.settings.lock().unwrap().is_empty());
    assert!(changes(&r, &at).await.is_empty());
    assert_eq!(state(&r, &at).await.route(), Some(&route("turn", None)));
    assert!(followed.all().is_empty());
}

#[tokio::test]
async fn set_model_while_a_switch_waits_changes_the_route_that_waits() {
    let (mut r, _) = rig().await;
    let at = a("h7://you/laptop/thread/17");
    created_on(&mut r, &at, "launch").await;
    say(&mut r, &at, "wait").await;
    let to = route("turn", None);
    let got = set_route_with(&mut r, &at, &to, Some("default"), Some("high")).await;
    assert_eq!(got, Ok(reply(true, true)));
    let req = t::SetModelRequest { model: "m2".into() };
    let body = r
        .call_body(&at, call("set_model", req.encode_to_vec()))
        .await;
    result(body).unwrap();
    // The session on launch got nothing; the switch still waits, now
    // for m2.
    assert!(r.host.seen.settings.lock().unwrap().is_empty());
    let s = state(&r, &at).await;
    assert_eq!(s.route(), Some(&route("launch", None)));
    let p = s.pending_route.unwrap();
    assert_eq!(
        (p.route, p.mode.as_deref(), p.effort.as_deref()),
        (route("turn", Some("m2")), Some("default"), Some("high"))
    );
    assert!(changes(&r, &at).await.is_empty());
}

#[tokio::test]
async fn a_route_the_backend_reached_by_itself_is_cleared_and_the_catalog_told() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/18");
    created_on(&mut r, &at, "listed").await;
    say(&mut r, &at, "wait").await;
    // `listed` takes a model only at launch: it waits for the turn.
    let to = route("listed", Some("m2"));
    assert_eq!(set_route(&mut r, &at, &to).await, Ok(reply(true, true)));
    // The backend reports the model by itself.
    let reported = t::ModelChangedEvent {
        model: "m2".into(),
        asked: None,
    };
    let entry = h7_kernel::store::NewEntry::new(
        at.clone(),
        backend::stored::MODEL_CHANGED,
        bytes::Bytes::from(reported.encode_to_vec()),
    );
    r.host.store.append(&at, &entry).await.unwrap();
    r.call(&at, ThreadMsg::Interrupt).await;
    for _ in 0..500 {
        if state(&r, &at).await.pending_route.is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let s = state(&r, &at).await;
    assert!(s.pending_route.is_none());
    assert_eq!(s.route(), Some(&to));
    assert!(changes(&r, &at).await.is_empty());
    assert_eq!(followed.all(), ["listed m2 - -", "listed m2 - -"]);
}

#[test]
fn a_plugin_asks_by_its_name_and_anyone_else_is_the_person() {
    assert_eq!(asked_by(&a("h7://you/laptop/plugin/guard")), "plugin:guard");
    assert_eq!(asked_by(&a("h7://you/laptop/client/test")), "person");
    assert_eq!(asked_by(&a("h7://you/laptop/svc/catalog")), "person");
}

/// Changing a thread's account needs accounts:use besides
/// thread:control (owner decision, 31 Dec). A plugin holds only what its
/// manifest lists and an agent's grant is `*`, which leaves it out, so
/// both are refused; a model change still needs only thread:control; the
/// person's window names accounts:use, so its move passes this check.
#[tokio::test]
async fn changing_the_account_needs_accounts_use() {
    let (mut r, followed) = rig().await;
    let at = a("h7://you/laptop/thread/40");
    created_on(&mut r, &at, "turn").await;
    let work = Route {
        account: Some("work".into()),
        ..route("turn", None)
    };
    for tools in [Tools::only(["thread:control"]), Tools::All] {
        let grant = grant_with(&r, tools.clone());
        let got = set_route_as(&mut r, &at, &work, grant).await.unwrap_err();
        assert_eq!(got.code, "h7/thread_route_account", "{tools:?}");
        assert!(got.message.contains("accounts:use"), "{}", got.message);
        assert!(!got.next.is_empty());
    }
    let kinds = r.kinds(&at).await;
    for kind in [tk::ROUTE_CHANGED, tk::ROUTE_REQUESTED] {
        assert!(!kinds.contains(&kind.to_string()), "{kind}");
    }
    assert!(followed.all().is_empty());

    let plugin = grant_with(&r, Tools::only(["thread:control"]));
    let model = route("turn", Some("any"));
    assert_eq!(
        set_route_as(&mut r, &at, &model, plugin).await,
        Ok(reply(true, false))
    );
    assert_eq!(state(&r, &at).await.route(), Some(&model));

    // Accounts come with the accounts config, so the route itself is not
    // there yet: the window's move is refused for that, not for the grant.
    let window = grant_with(&r, window_tools());
    let got = set_route_as(&mut r, &at, &work, window).await.unwrap_err();
    assert_eq!(got.code, "h7/thread_route_unknown");
    assert!(got.message.contains("no account work"), "{}", got.message);
}
