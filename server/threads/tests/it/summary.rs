#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Routes spec 8: when a full seed does not fit its target, the model the
//! thread moves away from summarizes the turns left out. First in a
//! summary turn of its own session, read-only and with every tool call
//! denied; then through its helper CLI; then H7 cuts. Each summary is
//! logged once as `context_summary`, and a new one rolls in the prior.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use h7_backend_contract::{Approval, BackendEvent, BackendManifest, EventBody, ToolKind, ToolView};
use h7_backend_runtime::handoff::without_frame;
use h7_backend_runtime::helper::{HelperAnswer, HelperAsk, HelperError, HelperUsage, Helpers};
use h7_backend_runtime::mirror::MirrorState;
use h7_backend_runtime::warm::WarmState;
use h7_backend_runtime::{BoxFuture, EngineError, Input, RunEnd, SessionEvent, SessionStart};
use h7_kernel::store::{ActorStore, NewEntry};
use h7_kernel::{Address, MsgId};
use h7_services_api::pb;
use h7_services_api::pb::thread as t;
use h7_threads::ThreadError;
use h7_threads::approval::gate::SUMMARY_TURN;
use h7_threads::msg::{ThreadMsg, ThreadReply};
use h7_threads::route::{Route, RouteFollower};
use h7_threads::seed::{self, Body, Entry, summary};
use h7_threads::session::{HeatRequest, HotSession, SessionHost};
use prost::Message;
use tokio::sync::mpsc;

use crate::settings::{call, created_on, state, turn};
use crate::support::{self, Rig, a, rig_with};

/// A reply long enough to count as a summary.
fn good(by: &str) -> String {
    format!("Goal: {by} {}", "word ".repeat(60))
}

/// What the backends did and were sent.
#[derive(Default)]
struct World {
    /// Backends that cannot switch modes live.
    fixed: BTreeSet<String>,
    /// Backends whose sessions do not start.
    cold: BTreeSet<String>,
    next: u32,
    starts: Vec<SessionStart>,
    /// Each mode a running session was switched to: backend and mode.
    modes: Vec<(String, String)>,
    /// Each summary prompt: backend and text.
    prompts: Vec<(String, String)>,
    /// The approvals the sessions got.
    approvals: Vec<Approval>,
    /// What summary turns answer, in order; then a good summary.
    replies: VecDeque<String>,
    /// A summary turn calls a tool before it answers.
    tool: bool,
    /// A mode switched to whose `mode_changed` is not logged yet: as a
    /// real backend's, it comes later (the next turn's start, or the
    /// session's end).
    unlogged: Option<String>,
}

/// `claude` and `codex`, each with a `default` and a `plan` mode.
#[derive(Clone)]
struct Host {
    store: Arc<dyn ActorStore>,
    world: Arc<Mutex<World>>,
}

impl SessionHost for Host {
    fn manifest(&self, backend: &str) -> Option<BackendManifest> {
        if !["claude", "codex"].contains(&backend) {
            return None;
        }
        let live = !self.world.lock().unwrap().fixed.contains(backend);
        let text = format!(
            "[backend]\nid = \"{backend}\"\nname = \"{backend}\"\nkind = \"cli\"\n\
             protocol = \"fake-json\"\n\n[capabilities]\nresume = true\nmode_live = {live}\n\n\
             [seed]\nreserve_tokens = 1000\n\n\
             [[modes]]\nid = \"default\"\nname = \"Default\"\n\n\
             [[modes]]\nid = \"plan\"\nname = \"Plan\"\n"
        );
        Some(BackendManifest::parse(&text).unwrap())
    }

    fn heat(
        &self,
        req: HeatRequest,
    ) -> BoxFuture<'static, Result<Box<dyn HotSession>, ThreadError>> {
        let me = self.clone();
        Box::pin(async move {
            let id = {
                let mut w = me.world.lock().unwrap();
                w.starts.push(req.start.clone());
                if w.cold.contains(&req.start.backend) {
                    return Err(ThreadError::BadMessage {
                        addr: req.thread,
                        what: "the backend does not start",
                    });
                }
                match req.start.resume.clone() {
                    Some(id) => id,
                    None => {
                        w.next += 1;
                        format!("{}-{}", req.start.backend, w.next)
                    }
                }
            };
            Ok(Box::new(Session {
                store: me.store.clone(),
                world: me.world.clone(),
                thread: req.thread,
                start: req.start,
                id,
                named: AtomicBool::new(false),
                tap: req.tap,
            }) as Box<dyn HotSession>)
        })
    }
}

struct Session {
    store: Arc<dyn ActorStore>,
    world: Arc<Mutex<World>>,
    thread: Address,
    start: SessionStart,
    id: String,
    named: AtomicBool,
    tap: mpsc::Sender<SessionEvent>,
}

impl Session {
    async fn log(&self, kind: &str, payload: impl Message) {
        let e = NewEntry::new(
            self.thread.clone(),
            kind,
            Bytes::from(payload.encode_to_vec()),
        );
        self.store.append(&self.thread, &e).await.unwrap();
    }

    async fn name(&self) {
        if self.named.swap(true, Ordering::SeqCst) {
            return;
        }
        let ev = t::SessionStartedEvent {
            session_id: self.id.clone(),
            ..Default::default()
        };
        self.log("thread.session_started", ev).await;
    }

    /// Logs the mode switched to last, once.
    async fn echo(&self) {
        let mode = self.world.lock().unwrap().unlogged.take();
        if let Some(mode) = mode {
            let ev = t::ModeChangedEvent { mode };
            self.log("thread.mode_changed", ev).await;
        }
    }

    async fn emit(&self, body: EventBody) {
        let e = BackendEvent { agent: None, body };
        let _ = self.tap.send(SessionEvent::Backend(e)).await;
    }

    async fn ended(&self) {
        let ended = t::TurnEndedEvent {
            status: t::TurnStatus::Completed as i32,
            ..Default::default()
        };
        self.log("thread.turn_ended", ended).await;
        self.emit(support::fake_turn_ended()).await;
    }

    /// As the real session: the person's message and the answer.
    async fn user(&self, text: String) {
        let said = without_frame(&text).to_owned();
        let ev = t::UserMessageEvent {
            text: said.clone(),
            images: 0,
        };
        self.log("thread.user_message", ev).await;
        self.name().await;
        self.log("thread.turn_started", t::TurnStartedEvent::default())
            .await;
        self.emit(support::fake_turn_started()).await;
        let answer = t::TextEvent {
            text: format!("re[{said}]"),
            origin: None,
        };
        self.log("thread.text", answer).await;
        self.ended().await;
    }

    /// As the real session's summary turn: the prompt is not logged, the
    /// turn starts with purpose `summary`, and its text goes only to the
    /// tap.
    async fn summary(&self, prompt: String) {
        let (tool, reply) = {
            let mut w = self.world.lock().unwrap();
            w.prompts.push((self.start.backend.clone(), prompt));
            let reply = w.replies.pop_front();
            (w.tool, reply.unwrap_or_else(|| good(&self.start.backend)))
        };
        self.name().await;
        self.echo().await;
        let started = t::TurnStartedEvent {
            route: None,
            purpose: Some(t::TurnPurpose::Summary as i32),
        };
        self.log("thread.turn_started", started).await;
        self.emit(support::fake_turn_started()).await;
        if tool {
            self.emit(EventBody::ApprovalNeeded {
                request_id: "r1".into(),
                tool: "Bash".into(),
                input: serde_json::json!({"command": "rm -rf build"}),
                tool_use_id: None,
            })
            .await;
        }
        self.emit(EventBody::Text { text: reply }).await;
        self.ended().await;
    }
}

impl HotSession for Session {
    fn pid(&self) -> Option<u32> {
        None
    }

    fn send(&self, input: Input, _cause: Option<MsgId>) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            match input {
                Input::User { text, .. } => self.user(text).await,
                Input::SetMode { mode } => {
                    let backend = self.start.backend.clone();
                    let mut w = self.world.lock().unwrap();
                    w.modes.push((backend, mode.clone()));
                    w.unlogged = Some(mode);
                }
                Input::Approval { approval, .. } => {
                    self.world.lock().unwrap().approvals.push(approval);
                }
                _ => {}
            }
            Ok(())
        })
    }

    fn send_summary(&self, prompt: String) -> BoxFuture<'_, Result<(), EngineError>> {
        Box::pin(async move {
            self.summary(prompt).await;
            Ok(())
        })
    }

    fn stop(
        self: Box<Self>,
        _grace: Duration,
    ) -> BoxFuture<'static, Result<WarmState, ThreadError>> {
        let end = RunEnd {
            session_id: Some(self.id.clone()),
            ..RunEnd::default()
        };
        let warm = WarmState::new(self.start.clone(), end, MirrorState::default(), 1);
        Box::pin(async move {
            self.echo().await;
            Ok(warm)
        })
    }
}

/// A catalog that lists `claude` and `codex`, each with one model of
/// 30,000 tokens: four long turns do not fit.
struct Small;

impl RouteFollower for Small {
    fn follow(&self, _: &Address, _: &Route, _: Option<String>, _: Option<String>) {}

    fn catalog(&self) -> BoxFuture<'_, seed::Catalog> {
        let provider = |id: &str, label: &str| pb::catalog::ProviderSetEvent {
            id: id.into(),
            label: label.into(),
            enabled: true,
            models: vec![pb::catalog::ModelEntry {
                id: "m".into(),
                label: "M".into(),
                default: true,
                context_window: Some(30_000),
                ..Default::default()
            }],
            ..Default::default()
        };
        let providers = vec![provider("claude", "Claude"), provider("codex", "Codex")];
        Box::pin(async move {
            seed::Catalog {
                providers,
                fill: None,
            }
        })
    }
}

/// Helper CLIs for some backends; each answers in order, then well.
#[derive(Default)]
struct Helper {
    backends: BTreeSet<String>,
    answers: Mutex<VecDeque<String>>,
    asked: Mutex<Vec<(String, HelperAsk)>>,
}

impl Helpers for Helper {
    fn has(&self, backend: &str) -> bool {
        self.backends.contains(backend)
    }

    fn ask<'a>(
        &'a self,
        backend: &'a str,
        ask: &'a HelperAsk,
    ) -> BoxFuture<'a, Result<HelperAnswer, HelperError>> {
        self.asked
            .lock()
            .unwrap()
            .push((backend.to_owned(), ask.clone()));
        let text = self.answers.lock().unwrap().pop_front();
        let text = text.unwrap_or_else(|| good("helper"));
        Box::pin(async move {
            Ok(HelperAnswer {
                text,
                usage: HelperUsage::default(),
            })
        })
    }
}

struct Shop {
    rig: Rig,
    at: Address,
    world: Arc<Mutex<World>>,
    helper: Arc<Helper>,
}

/// A thread on `claude`; `helpers` names the backends with a helper CLI.
async fn shop(helpers: &[&str]) -> Shop {
    let world = Arc::new(Mutex::new(World::default()));
    let helper = Arc::new(Helper {
        backends: helpers.iter().map(|b| (*b).to_owned()).collect(),
        ..Helper::default()
    });
    let (held, asks) = (world.clone(), helper.clone());
    let mut rig = rig_with(move |mut d| {
        d.host = Arc::new(Host {
            store: Arc::new(d.store.logs().clone()),
            world: held,
        });
        d.with_follower(Arc::new(Small))
            .with_helpers(asks)
            .with_open_wait(Duration::from_millis(20))
    })
    .await;
    let at = a("h7://you/laptop/thread/1");
    created_on(&mut rig, &at, "claude").await;
    Shop {
        rig,
        at,
        world,
        helper,
    }
}

impl Shop {
    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    async fn say(&mut self, text: &str) {
        let at = self.at.clone();
        turn(&mut self.rig, &at, text).await;
    }

    /// Long turns `from` to `to`, more than a 30,000 token window takes.
    async fn long(&mut self, from: u32, to: u32) {
        for n in from..to {
            self.say(&format!("m{n} {}", "x".repeat(12_000))).await;
        }
    }

    async fn swap(&mut self, backend: &str) {
        let args = t::SwapBackendRequest {
            backend: backend.into(),
            model: None,
        };
        let at = self.at.clone();
        let body = self
            .rig
            .call_body(&at, call("swap_backend", args.encode_to_vec()))
            .await;
        let reply = pb::common::Reply::decode(body.as_wire().unwrap().as_ref()).unwrap();
        let Some(pb::common::reply::Result::Ok(bytes)) = reply.result else {
            panic!("swap_backend failed: {reply:?}");
        };
        assert!(
            t::SwapBackendReply::decode(bytes.as_slice())
                .unwrap()
                .swapped
        );
        // A switch that needs a summary is answered first and applies
        // right after: a later call waits for it.
        let info = self.rig.call(&at, ThreadMsg::Status).await;
        assert!(matches!(info, ThreadReply::Info(_)), "{info:?}");
    }

    /// The `route_changed` entries, oldest first.
    async fn changes(&self) -> Vec<t::RouteChangedEvent> {
        (self.entries().await.into_iter())
            .filter(|(_, k, _)| k == "thread.route_changed")
            .map(|(_, _, p)| t::RouteChangedEvent::decode(p.as_slice()).unwrap())
            .collect()
    }

    async fn cool(&mut self) {
        let at = self.at.clone();
        let cooled = self.rig.call(&at, ThreadMsg::Cool).await;
        assert!(matches!(cooled, ThreadReply::Cooled { .. }), "{cooled:?}");
    }

    async fn entries(&self) -> Vec<(u64, String, Vec<u8>)> {
        let got = self
            .rig
            .store
            .logs()
            .catch_up(&self.at, 0, h7_kernel::genesis_hash(&self.at), 10_000)
            .await
            .unwrap();
        let h7_store::catchup::CatchUp::Entries { entries, .. } = got else {
            panic!("entries")
        };
        entries
            .into_iter()
            .map(|e| (e.entry.seq, e.entry.kind, e.entry.payload.to_vec()))
            .collect()
    }

    /// The `context_summary` entries with their seqs, oldest first.
    async fn summaries(&self) -> Vec<(u64, t::ContextSummaryEvent)> {
        (self.entries().await.into_iter())
            .filter(|(_, k, _)| k == "thread.context_summary")
            .map(|(seq, _, p)| (seq, t::ContextSummaryEvent::decode(p.as_slice()).unwrap()))
            .collect()
    }

    async fn only_summary(&self) -> t::ContextSummaryEvent {
        let mut all = self.summaries().await;
        assert_eq!(all.len(), 1, "{all:?}");
        all.pop().unwrap().1
    }

    fn helper_asks(&self) -> Vec<(String, HelperAsk)> {
        self.helper.asked.lock().unwrap().clone()
    }
}

fn maker(m: t::SummaryMaker) -> i32 {
    m as i32
}

#[tokio::test]
async fn a_summary_turn_runs_read_only_and_its_tool_calls_are_denied() {
    let mut s = shop(&["claude"]).await;
    s.world().tool = true;
    s.long(0, 4).await;
    s.swap("codex").await;
    let w = s.world();
    let [(by, prompt)] = &w.prompts[..] else {
        panic!("one summary turn: {:?}", w.prompts);
    };
    assert_eq!(by, "claude");
    assert!(
        prompt.starts_with("This thread is moving to Codex, M. Write a summary"),
        "{prompt}"
    );
    assert!(
        prompt.contains("up to and including turn 2, the turn that began \"m1 x"),
        "{prompt}"
    );
    assert!(prompt.contains("Do not call tools."), "{prompt}");
    let plan = ("claude".to_owned(), "plan".to_owned());
    let back = ("claude".to_owned(), "default".to_owned());
    assert_eq!(w.modes, [plan, back]);
    let [Approval::Deny(why)] = &w.approvals[..] else {
        panic!("one denial: {:?}", w.approvals);
    };
    assert!(why.contains(SUMMARY_TURN), "{why}");
    drop(w);
    assert!(s.helper_asks().is_empty());
}

#[tokio::test]
async fn the_target_keeps_the_mode_from_before_the_summary_turn() {
    let mut s = shop(&["claude"]).await;
    s.long(0, 4).await;
    s.swap("codex").await;
    assert_eq!(s.world().prompts.len(), 1);
    // The summary turn's read-only mode is logged, and the switch back
    // only when the session ends: the target never carries it.
    let modes: Vec<String> = (s.entries().await.into_iter())
        .filter(|(_, k, _)| k == "thread.mode_changed")
        .map(|(_, _, p)| t::ModeChangedEvent::decode(p.as_slice()).unwrap().mode)
        .collect();
    assert_eq!(modes, ["plan", "default"]);
    let changes = s.changes().await;
    let [change] = &changes[..] else {
        panic!("one route_changed: {changes:?}");
    };
    assert_eq!(change.route.clone().unwrap().backend, "codex");
    assert_eq!(change.mode, None);
    assert_eq!(state(&s.rig, &s.at).await.mode, None);
}

#[tokio::test]
async fn a_switch_that_needs_a_summary_answers_before_it_runs() {
    let mut s = shop(&["claude"]).await;
    s.long(0, 4).await;
    let args = t::SetRouteRequest {
        route: Some(Route::new("codex", None).to_pb()),
        ..Default::default()
    };
    let at = s.at.clone();
    let body = s
        .rig
        .call_body(&at, call("set_route", args.encode_to_vec()))
        .await;
    let reply = pb::common::Reply::decode(body.as_wire().unwrap().as_ref()).unwrap();
    let Some(pb::common::reply::Result::Ok(bytes)) = reply.result else {
        panic!("set_route failed: {reply:?}");
    };
    let got = t::SetRouteReply::decode(bytes.as_slice()).unwrap();
    assert!(got.changed && got.pending, "{got:?}");
    // It applies right after the answer, with its summary.
    let info = s.rig.call(&at, ThreadMsg::Status).await;
    assert!(matches!(info, ThreadReply::Info(_)), "{info:?}");
    assert_eq!(
        s.only_summary().await.maker,
        maker(t::SummaryMaker::OutgoingSession)
    );
    let st = state(&s.rig, &s.at).await;
    assert_eq!(st.route().unwrap().backend, "codex");
    assert!(st.pending_route.is_none());
}

#[tokio::test]
async fn the_summary_is_logged_once_as_context_summary_and_never_as_text() {
    let mut s = shop(&["claude"]).await;
    s.long(0, 4).await;
    s.swap("codex").await;
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::OutgoingSession));
    assert_eq!(sum.text, good("claude"));
    assert_eq!(sum.made_by.unwrap().backend, "claude");
    assert_eq!(sum.for_route.unwrap().backend, "codex");
    assert_eq!(sum.prior_seq, None);
    let entries = s.entries().await;
    for (_, kind, payload) in &entries {
        if kind == "thread.text" {
            let text = t::TextEvent::decode(payload.as_slice()).unwrap().text;
            assert!(!text.contains("Goal: "), "{text}");
        }
    }
    let summary_turns = (entries.iter())
        .filter(|(_, k, _)| k == "thread.turn_started")
        .map(|(_, _, p)| t::TurnStartedEvent::decode(p.as_slice()).unwrap())
        .filter(|e| e.purpose == Some(t::TurnPurpose::Summary as i32))
        .count();
    assert_eq!(summary_turns, 1);
    // The covered turns end before the summary's seq; the next message
    // carries it first.
    s.say("next").await;
    let seeds: Vec<t::SeedSentEvent> = (s.entries().await.into_iter())
        .filter(|(_, k, _)| k == "thread.seed_sent")
        .map(|(_, _, p)| t::SeedSentEvent::decode(p.as_slice()).unwrap())
        .collect();
    let [seed] = &seeds[..] else {
        panic!("one seed: {seeds:?}");
    };
    assert!(seed.summary_seq.is_some());
    assert_eq!(s.summaries().await.len(), 1, "no second summary");
}

#[tokio::test]
async fn a_parked_outgoing_session_is_heated_for_the_summary_turn() {
    let mut s = shop(&["claude"]).await;
    s.long(0, 4).await;
    let claude = state(&s.rig, &s.at).await.session_id().unwrap().to_owned();
    s.cool().await;
    let before = s.world().starts.len();
    s.swap("codex").await;
    let start = s.world().starts[before].clone();
    assert_eq!(start.backend, "claude");
    assert_eq!(start.resume, Some(claude));
    assert_eq!(s.world().prompts.len(), 1);
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::OutgoingSession));
}

#[tokio::test]
async fn a_failed_heat_goes_to_the_helper() {
    let mut s = shop(&["claude"]).await;
    s.long(0, 4).await;
    s.cool().await;
    s.world().cold.insert("claude".into());
    s.swap("codex").await;
    assert!(s.world().prompts.is_empty());
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::OutgoingHelper));
    assert_eq!(sum.text, good("helper"));
    assert_eq!(sum.made_by.unwrap().backend, "claude");
    let asks = s.helper_asks();
    assert!(!asks.is_empty());
    let (backend, ask) = &asks[0];
    assert_eq!(backend, "claude");
    // It reads the turns the summary stands for, and no later one.
    assert!(ask.prompt.contains("User: m0 x"), "{}", ask.prompt);
    assert!(!ask.prompt.contains("User: m3 x"), "{}", ask.prompt);
}

#[tokio::test]
async fn a_short_summary_turn_goes_to_the_helper() {
    let mut s = shop(&["claude"]).await;
    s.world().replies.push_back("Goal: ship.".into());
    s.long(0, 4).await;
    s.swap("codex").await;
    assert_eq!(s.world().prompts.len(), 1);
    assert_eq!(s.helper_asks().len(), 1);
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::OutgoingHelper));
}

#[tokio::test]
async fn a_refused_summary_and_a_refused_helper_go_to_the_cut() {
    let mut s = shop(&["claude"]).await;
    let refusal = format!("I can't do that. {}", "word ".repeat(60));
    s.world().replies.push_back(refusal.clone());
    s.helper.answers.lock().unwrap().push_back(refusal);
    s.long(0, 4).await;
    s.swap("codex").await;
    assert_eq!(s.world().prompts.len(), 1);
    assert_eq!(s.helper_asks().len(), 1);
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::Cut));
    assert_eq!(sum.made_by, None);
}

#[tokio::test]
async fn a_backend_without_a_helper_goes_from_the_summary_turn_to_the_cut() {
    let mut s = shop(&[]).await;
    s.world().replies.push_back(String::new());
    s.long(0, 4).await;
    s.swap("codex").await;
    assert_eq!(s.world().prompts.len(), 1);
    assert!(s.helper_asks().is_empty());
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::Cut));
    assert!(
        sum.text.starts_with("2 earlier turns are not included."),
        "{}",
        sum.text
    );
    assert!(sum.text.contains("The first message was:\nm0 x"));
}

#[tokio::test]
async fn a_backend_that_cannot_switch_modes_live_goes_to_the_helper() {
    let mut s = shop(&["claude"]).await;
    s.world().fixed.insert("claude".into());
    s.long(0, 4).await;
    s.swap("codex").await;
    assert!(s.world().prompts.is_empty());
    assert!(s.world().modes.is_empty());
    let sum = s.only_summary().await;
    assert_eq!(sum.maker, maker(t::SummaryMaker::OutgoingHelper));
}

#[tokio::test]
async fn a_new_summary_rolls_in_the_prior_one() {
    let mut s = shop(&["claude", "codex"]).await;
    s.long(0, 4).await;
    s.swap("codex").await;
    s.long(4, 7).await;
    s.swap("claude").await;
    let all = s.summaries().await;
    let [(first_seq, first), (_, second)] = &all[..] else {
        panic!("two summaries: {all:?}");
    };
    assert_eq!(second.prior_seq, Some(*first_seq));
    assert!(second.covers_to_seq > first.covers_to_seq);
    assert_eq!(second.maker, maker(t::SummaryMaker::OutgoingSession));
    assert_eq!(second.made_by.clone().unwrap().backend, "codex");
    assert_eq!(second.for_route.clone().unwrap().backend, "claude");
    let by: Vec<String> = (s.world().prompts.iter()).map(|(b, _)| b.clone()).collect();
    assert_eq!(by, ["claude", "codex"]);
}

#[tokio::test]
async fn a_cut_rolls_in_the_prior_summary() {
    let mut s = shop(&[]).await;
    // Claude writes the first summary; Codex's reply does not count and
    // it has no helper, so H7 cuts.
    s.world().replies.push_back(good("claude"));
    s.world().replies.push_back(String::new());
    s.long(0, 4).await;
    s.swap("codex").await;
    s.long(4, 7).await;
    s.swap("claude").await;
    let all = s.summaries().await;
    let [(first_seq, first), (_, cut)] = &all[..] else {
        panic!("two summaries: {all:?}");
    };
    assert_eq!(first.maker, maker(t::SummaryMaker::OutgoingSession));
    assert_eq!(cut.maker, maker(t::SummaryMaker::Cut));
    assert_eq!(cut.prior_seq, Some(*first_seq));
    assert!(cut.covers_to_seq > first.covers_to_seq);
    let (before, after) = cut
        .text
        .split_once("\n\nAfter that summary: ")
        .expect("the prior summary, then the cut");
    assert_eq!(before, first.text.trim_end());
    assert!(after.contains("earlier turn"), "{after}");
    // Only the turns after the prior summary are cut.
    assert!(!after.contains("m0 x"), "{after}");
}

#[test]
fn a_rolled_cut_without_a_prior_is_the_plain_cut() {
    let entries = [entry(1, Body::User { text: "one".into() })];
    assert_eq!(
        seed::rolled_cut(&entries, None, 1),
        seed::cut_text(&entries, 1)
    );
}

#[tokio::test]
async fn a_stored_summary_whose_tail_fits_is_used_again() {
    let mut s = shop(&["claude"]).await;
    s.long(0, 4).await;
    s.swap("codex").await;
    assert_eq!(s.summaries().await.len(), 1);
    s.swap("claude").await;
    assert_eq!(s.summaries().await.len(), 1);
    assert_eq!(s.world().prompts.len(), 1);
    assert!(s.helper_asks().is_empty());
}

fn entry(seq: u64, body: Body) -> Entry {
    Entry { seq, body }
}

fn view(kind: ToolKind, target: &str) -> ToolView {
    ToolView {
        kind,
        verb: String::new(),
        target: target.into(),
        summary: String::new(),
        command: None,
        paths: Vec::new(),
    }
}

#[test]
fn the_cut_names_the_turns_left_out_their_files_and_tools() {
    let user = |text: &str| Body::User { text: text.into() };
    let tool = |id: &str, name: &str, v: ToolView| Body::ToolCall {
        id: id.into(),
        name: name.into(),
        input_json: "{}".into(),
        view: v,
        origin: None,
    };
    let entries = [
        entry(1, user("fix the parser")),
        entry(2, tool("t1", "Edit", view(ToolKind::Edit, "src/parse.rs"))),
        entry(3, tool("t2", "Bash", view(ToolKind::Run, "cargo test"))),
        entry(4, user("and the lexer")),
        entry(
            5,
            Body::FileDiff {
                path: "src/lex.rs".into(),
                before: None,
                after: None,
                before_text: None,
                after_text: None,
            },
        ),
        entry(6, user("now the docs")),
        entry(7, tool("t3", "Write", view(ToolKind::Create, "README.md"))),
    ];
    let text = seed::cut_text(&entries, 5);
    assert!(
        text.starts_with("2 earlier turns are not included."),
        "{text}"
    );
    assert!(text.contains("The first message was:\nfix the parser"));
    assert!(text.contains("Files they changed: src/lex.rs, src/parse.rs"));
    assert!(text.contains("Tools they used: Bash, Edit"));
    assert!(!text.contains("README.md") && !text.contains("Write"));
}

#[test]
fn a_reply_counts_only_when_it_is_long_enough_and_no_refusal() {
    assert!(summary::usable(&good("x")));
    assert!(!summary::usable(""));
    assert!(!summary::usable("Goal: ship it. Work done: the parser."));
    let refusals = ["I can't", "I\u{2019}m sorry,", "Sorry, I", "I am unable to"];
    for r in refusals {
        let text = format!("{r} {}", "word ".repeat(60));
        assert!(!summary::usable(&text), "{r}");
    }
}

#[test]
fn the_prompt_quotes_the_last_turn_it_covers() {
    let first = format!("fix \"the\" parser\nplease {}", "y".repeat(100));
    let p = summary::prompt("Claude, Opus", 11, &first, 8_000);
    assert_eq!(
        p,
        "This thread is moving to Claude, Opus. Write a summary of this conversation from its \
         start up to and including turn 11, the turn that began \"fix 'the' parser\". Later \
         turns will be sent in full, so cover only what came before. Use plain text with \
         these headings: Goal, Decisions and why, Work done, Current state, Open items, \
         Files, The person's preferences. Do not call tools. At most 8000 words."
    );
    // The summary cap in tokens divided by 1.5.
    assert_eq!(summary::words(776_000), 8_000);
    assert_eq!(summary::words(23_000), 1_533);
}

#[test]
fn chunks_keep_blocks_whole_and_in_order() {
    let blocks: Vec<String> = ["a".repeat(30), "b".repeat(30), "c".repeat(30)].into();
    // 11 tokens a block: two fit in 25.
    let got = summary::chunks(&blocks, 25);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0], format!("{}\n\n{}", blocks[0], blocks[1]));
    assert_eq!(got[1], blocks[2]);
    // A block bigger than a chunk is cut, alone.
    let big = vec!["z".repeat(600), "w".repeat(3)];
    let got = summary::chunks(&big, 50);
    assert_eq!(got.len(), 2);
    assert!(got[0].starts_with(&"z".repeat(150)) && got[0].contains("chars left out"));
    assert_eq!(got[1], "www");
}

#[test]
fn the_helper_reads_what_follows_the_prior_summary() {
    let user = |text: &str| Body::User { text: text.into() };
    let text = |text: &str| Body::Text {
        text: text.into(),
        origin: None,
    };
    let entries = [
        entry(1, user("one")),
        entry(2, text("re one")),
        entry(3, user("two")),
        entry(4, text("re two")),
        entry(5, user("three")),
    ];
    let label = |r: &seed::Route| r.backend.clone();
    let part = seed::old_part(&entries, Some(2), 4, &label);
    assert_eq!(part.len(), 1);
    assert!(part[0].contains("User: two\nAgent: re two"), "{}", part[0]);
    assert_eq!(seed::covered(&entries, 4), Some((2, "two".into())));
    let p = summary::helper_prompt("Codex, M", Some("Goal: one."), &part[0], 100);
    assert!(p.contains("<summary>\nGoal: one.\n</summary>"), "{p}");
    assert!(p.ends_with(&part[0]), "{p}");
}
