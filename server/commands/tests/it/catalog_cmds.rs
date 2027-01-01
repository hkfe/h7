//! The catalog's built-ins: `/model`, `/mode`, `/effort` and `/backend`
//! (contract spec 6.5).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_commands::About;
use h7_commands::catalog_cmds::{
    BACKEND_USAGE, CatalogFacts, CatalogLine, Confirmer, MODEL_USAGE, ThreadFacts, new_title,
    tokens,
};
use h7_commands::parse::{Line, ParseError, parse};
use h7_commands::service::{Caller, Commands};
use h7_services_api::pb::catalog::{
    Choice, ModelEntry, Option as CatOption, OptionKind, ProviderSetEvent, Risk, SelectReply,
    SelectRequest, SelectedEvent,
};
use h7_services_api::pb::commands::RunRequest;
use h7_services_api::pb::intents::{
    self as i, AskForm, CallerKind, IntentKind, Outcome, Tone, ViewKind,
};
use h7_services_api::pb::thread::{Route, SetRouteReply, SetRouteRequest};
use h7_services_api::pb::threads::{CreateReply, CreateRequest};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;

const THREAD: &str = "h7://o/n/thread/t1";
const NEW_THREAD: &str = "h7://o/n/thread/t2";

fn choice(value: &str, label: &str, risk: Option<Risk>) -> Choice {
    Choice {
        value: value.into(),
        label: label.into(),
        help: String::new(),
        risk: risk.map(|r| r as i32),
    }
}

fn option(id: &str, choices: Vec<Choice>) -> CatOption {
    CatOption {
        id: id.into(),
        label: id.into(),
        kind: OptionKind::Choice as i32,
        choices,
        enabled: true,
        source: "provider:claude".into(),
        ..Default::default()
    }
}

fn model(id: &str, label: &str, default: bool) -> ModelEntry {
    ModelEntry {
        id: id.into(),
        label: label.into(),
        default,
        options: vec![
            option(
                "effort",
                vec![choice("low", "Low", None), choice("high", "High", None)],
            ),
            option(
                "mode",
                vec![
                    choice("default", "Ask first", Some(Risk::Normal)),
                    choice("acceptEdits", "Accept edits", Some(Risk::Elevated)),
                    choice("bypassPermissions", "Bypass", Some(Risk::Bypass)),
                ],
            ),
        ],
        ..ModelEntry::default()
    }
}

fn provider(id: &str, label: &str, order: u32, takes_over: Option<bool>) -> ProviderSetEvent {
    ProviderSetEvent {
        id: id.into(),
        label: label.into(),
        enabled: true,
        order,
        models: vec![
            model("opus", "Opus", true),
            model("sonnet", "Sonnet", false),
        ],
        takes_over,
        ..Default::default()
    }
}

/// Claude and Codex take a thread over; Gemini cannot. Only Codex has
/// `gpt`, its default.
fn providers() -> Vec<ProviderSetEvent> {
    let mut codex = provider("codex", "Codex", 2, Some(true));
    codex.models[0].default = false;
    codex.models.insert(0, model("gpt", "GPT", true));
    vec![
        provider("claude", "Claude Code", 1, Some(true)),
        codex,
        provider("gemini", "Gemini CLI", 3, None),
    ]
}

/// One thread on Claude, started or not; and what was done, in order,
/// shared with the caller and the confirmer. A pick of another provider
/// moves the thread and its Selection to it, as the catalog does; while
/// the thread is busy only the Selection moves, and the route waits.
struct Fake {
    thread: Mutex<ThreadFacts>,
    selection: Mutex<Option<SelectedEvent>>,
    providers: Vec<ProviderSetEvent>,
    /// `None`: the confirmer cannot ask.
    answer: Option<bool>,
    done: Mutex<Vec<String>>,
    selects: Mutex<Vec<SelectRequest>>,
    routes: Mutex<Vec<SetRouteRequest>>,
    creates: Mutex<Vec<CreateRequest>>,
    asks: Mutex<Vec<i::Intent>>,
    /// What a move answers: waits for the turn, or asks the person first.
    moved: Mutex<SelectReply>,
}

fn fake(started: bool) -> Arc<Fake> {
    Arc::new(Fake {
        thread: Mutex::new(ThreadFacts {
            title: "Fix the build · Claude Code".into(),
            cwd: "/home/me/h7".into(),
            backend: "claude".into(),
            started,
            route: Some(Route {
                backend: "claude".into(),
                model: None,
                account: None,
            }),
            pending: None,
            history_tokens: started.then_some(182_400),
        }),
        selection: Mutex::new(Some(SelectedEvent {
            thread: THREAD.into(),
            provider: "claude".into(),
            model: "opus".into(),
            options: BTreeMap::from([("mode".to_owned(), "default".to_owned())]),
            ..Default::default()
        })),
        providers: providers(),
        answer: Some(true),
        done: Mutex::default(),
        selects: Mutex::default(),
        routes: Mutex::default(),
        creates: Mutex::default(),
        asks: Mutex::default(),
        moved: Mutex::default(),
    })
}

/// A started thread whose moves answer `pending` and `asked`.
fn moving(pending: bool, asked: bool) -> Arc<Fake> {
    let f = fake(true);
    *f.moved.lock().unwrap() = SelectReply {
        pending: Some(pending),
        asked: Some(asked),
    };
    f
}

fn answering(answer: Option<bool>) -> Arc<Fake> {
    let mut f = Arc::into_inner(fake(true)).unwrap();
    f.answer = answer;
    Arc::new(f)
}

impl CatalogFacts for Fake {
    fn thread<'a>(&'a self, thread: &'a str) -> BoxFuture<'a, Option<ThreadFacts>> {
        let facts = (thread == THREAD).then(|| self.thread.lock().unwrap().clone());
        Box::pin(async move { facts })
    }

    fn providers(&self) -> BoxFuture<'_, Vec<ProviderSetEvent>> {
        let all = self.providers.clone();
        Box::pin(async move { all })
    }

    fn selection<'a>(&'a self, thread: &'a str) -> BoxFuture<'a, Option<SelectedEvent>> {
        let picked = self
            .selection
            .lock()
            .unwrap()
            .clone()
            .filter(|_| thread == THREAD);
        Box::pin(async move { picked })
    }
}

impl Confirmer for Fake {
    fn confirm<'a>(
        &'a self,
        caller: Option<&'a i::Caller>,
        ask: i::Intent,
    ) -> BoxFuture<'a, Option<bool>> {
        assert_eq!(caller, Some(&window()));
        self.done.lock().unwrap().push("ask".into());
        self.asks.lock().unwrap().push(ask);
        let answer = self.answer;
        Box::pin(async move { answer })
    }
}

/// A wrapper that is only the caller, so the fake's other traits do not
/// clash with it in method calls.
struct Calls(Arc<Fake>);

impl Caller for Calls {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        let f = &self.0;
        f.done.lock().unwrap().push(format!("{service}.{method}"));
        let out = match (service, method) {
            ("catalog", "select") => {
                let req = SelectRequest::decode(args.as_slice()).unwrap();
                let changed = f.picked(&req);
                f.selects.lock().unwrap().push(req);
                if changed {
                    f.moved.lock().unwrap().encode_to_vec()
                } else {
                    // A pick of what the Selection names already applies.
                    Vec::new()
                }
            }
            ("threads", "create") => {
                f.creates
                    .lock()
                    .unwrap()
                    .push(CreateRequest::decode(args.as_slice()).unwrap());
                CreateReply {
                    thread: NEW_THREAD.into(),
                }
                .encode_to_vec()
            }
            _ => panic!("a catalog built-in called {service}.{method}"),
        };
        Box::pin(async move { Ok(out) })
    }

    fn call_thread<'a>(
        &'a self,
        thread: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        assert_eq!((thread, method), (THREAD, "set_route"));
        let f = &self.0;
        f.done.lock().unwrap().push("thread.set_route".into());
        f.routes
            .lock()
            .unwrap()
            .push(SetRouteRequest::decode(args.as_slice()).unwrap());
        let moved = *f.moved.lock().unwrap();
        let out = SetRouteReply {
            changed: true,
            pending: moved.pending.unwrap_or(false),
            asked: moved.asked.unwrap_or(false),
        }
        .encode_to_vec();
        Box::pin(async move { Ok(out) })
    }
}

impl Fake {
    /// What the catalog does with a pick: another provider moves the
    /// thread to it, with the model named or the provider's default.
    /// Whether the Selection changed.
    fn picked(&self, req: &SelectRequest) -> bool {
        let mut selection = self.selection.lock().unwrap();
        let Some(s) = selection.as_mut() else {
            return false;
        };
        let before = s.clone();
        if let Some(to) = req.provider.as_ref().filter(|p| **p != s.provider) {
            let default = self
                .providers
                .iter()
                .find(|p| p.id == *to)
                .and_then(|p| p.models.iter().find(|m| m.default))
                .map(|m| m.id.clone())
                .unwrap();
            s.provider = to.clone();
            s.model = req.model.clone().unwrap_or(default);
            s.options.clear();
            let moved = self.moved.lock().unwrap();
            let mut thread = self.thread.lock().unwrap();
            let route = Route {
                backend: to.clone(),
                model: Some(s.model.clone()),
                account: None,
            };
            if moved.pending == Some(true) {
                thread.pending = Some(route);
            } else if moved.asked != Some(true) {
                thread.backend = to.clone();
                thread.route = Some(route);
            }
        } else if let Some(model) = &req.model {
            s.model = model.clone();
        }
        *s != before || !req.options.is_empty()
    }
}

fn window() -> i::Caller {
    i::Caller {
        kind: CallerKind::Window as i32,
        client: Some("h7://o/n/client/c1".into()),
        thread: Some(THREAD.into()),
        token: "tok".into(),
    }
}

fn commands(f: &Arc<Fake>) -> Commands {
    Commands::new(
        About::of_this_build("0.6.0"),
        std::path::PathBuf::from("unused-log-dir"),
    )
    .with_catalog(f.clone())
    .with_confirmer(f.clone())
}

fn run(line: &str) -> RunRequest {
    RunRequest {
        line: line.into(),
        thread: Some(THREAD.into()),
        client: None,
        caller: Some(window()),
    }
}

/// Runs `line` in the thread and returns the reply and what was done.
async fn ran(f: &Arc<Fake>, line: &str) -> (i::CommandReply, String, Vec<String>) {
    let reply = commands(f)
        .run_line(run(line), &Calls(f.clone()))
        .await
        .unwrap();
    let done = f.done.lock().unwrap().clone();
    (reply.reply.unwrap(), reply.text, done)
}

#[test]
fn the_words_parse_into_each_form() {
    let model = |m: Option<&str>, e: Option<&str>| -> Result<Line, ParseError> {
        Ok(Line::Catalog(CatalogLine::Model {
            model: m.map(str::to_owned),
            effort: e.map(str::to_owned),
        }))
    };
    assert_eq!(parse("/model"), model(None, None));
    assert_eq!(parse("/Model opus"), model(Some("opus"), None));
    assert_eq!(parse("/model opus high"), model(Some("opus"), Some("high")));
    assert_eq!(parse("/model a b c"), Err(ParseError::Usage(MODEL_USAGE)));
    assert_eq!(
        parse("/mode Accept edits"),
        Ok(Line::Catalog(CatalogLine::Mode(Some(
            "Accept edits".into()
        ))))
    );
    assert_eq!(
        parse("/effort"),
        Ok(Line::Catalog(CatalogLine::Effort(None)))
    );
    let backend = |id: Option<&str>, new: bool| -> Result<Line, ParseError> {
        Ok(Line::Catalog(CatalogLine::Backend {
            id: id.map(str::to_owned),
            new,
        }))
    };
    assert_eq!(parse("/backend"), backend(None, false));
    assert_eq!(parse("/backend codex"), backend(Some("codex"), false));
    assert_eq!(parse("/backend --new codex"), backend(Some("codex"), true));
    assert_eq!(
        parse("/backend Gemini CLI --new"),
        backend(Some("Gemini CLI"), true)
    );
    for line in ["/backend --new", "/backend codex -x"] {
        assert_eq!(parse(line), Err(ParseError::Usage(BACKEND_USAGE)), "{line}");
    }
}

#[tokio::test]
async fn with_no_words_each_opens_its_picker() {
    for (line, option) in [
        ("/model", "model"),
        ("/mode", "mode"),
        ("/effort", "effort"),
        ("/backend", "backend"),
    ] {
        let f = fake(true);
        let (r, _, done) = ran(&f, line).await;
        assert_eq!(r.outcome, Outcome::Handled as i32, "{line}");
        let [it] = r.intents.as_slice() else {
            panic!("{line}: one intent: {:?}", r.intents)
        };
        assert_eq!(it.kind, IntentKind::Open as i32, "{line}");
        let view = it.view.as_ref().unwrap();
        assert_eq!(view.kind, ViewKind::Picker as i32, "{line}");
        assert_eq!(view.option.as_deref(), Some(option), "{line}");
        assert!(done.is_empty(), "{line}: {done:?}");
    }
}

#[tokio::test]
async fn each_needs_an_open_thread() {
    let f = fake(true);
    for line in [
        "/model",
        "/mode bypassPermissions",
        "/effort high",
        "/backend codex",
    ] {
        let mut req = run(line);
        req.thread = None;
        let err = commands(&f)
            .run_line(req, &Calls(f.clone()))
            .await
            .unwrap_err();
        assert_eq!(err.code(), "h7/command_usage", "{line}");
    }
    assert!(f.done.lock().unwrap().is_empty());
}

#[tokio::test]
async fn model_with_an_effort_sets_both_in_one_pick() {
    let f = fake(true);
    let (r, text, done) = ran(&f, "/model OPUS high").await;
    assert_eq!(done, ["catalog.select"]);
    let selects = f.selects.lock().unwrap();
    let [s] = selects.as_slice() else {
        panic!("one select: {selects:?}")
    };
    assert_eq!(s.thread, THREAD);
    assert_eq!(s.provider.as_deref(), Some("claude"));
    assert_eq!(s.model.as_deref(), Some("opus"));
    assert_eq!(s.options.get("effort").map(String::as_str), Some("high"));
    assert_eq!(s.options.len(), 1);
    assert_eq!(text, "Model: Opus, effort High");
    assert_eq!(r.intents[0].reply.as_ref().unwrap().text, text);
}

#[tokio::test]
async fn model_alone_keeps_the_options() {
    let f = fake(true);
    let (_, text, _) = ran(&f, "/model Sonnet").await;
    let selects = f.selects.lock().unwrap();
    assert_eq!(selects[0].model.as_deref(), Some("sonnet"));
    assert!(selects[0].options.is_empty());
    assert_eq!(text, "Model: Sonnet");
}

#[tokio::test]
async fn effort_and_a_normal_mode_pick_without_asking() {
    let f = fake(true);
    let (_, text, done) = ran(&f, "/effort low").await;
    assert_eq!(done, ["catalog.select"]);
    assert_eq!(text, "Effort: Low");
    let f = fake(true);
    let (_, text, done) = ran(&f, "/mode Ask first").await;
    assert_eq!(done, ["catalog.select"]);
    assert_eq!(text, "Mode: Ask first");
    let selects = f.selects.lock().unwrap();
    assert_eq!(
        selects[0].options.get("mode").map(String::as_str),
        Some("default")
    );
}

#[tokio::test]
async fn a_risky_mode_asks_before_it_picks() {
    for (line, value) in [
        ("/mode acceptEdits", "acceptEdits"),
        ("/mode bypass", "bypassPermissions"),
    ] {
        let f = answering(Some(true));
        let (_, text, done) = ran(&f, line).await;
        assert_eq!(done, ["ask", "catalog.select"], "{line}");
        let asks = f.asks.lock().unwrap();
        let ask = asks[0].ask.as_ref().unwrap();
        assert_eq!(asks[0].kind, IntentKind::Ask as i32);
        assert_eq!(ask.form, AskForm::Confirm as i32);
        assert!(ask.question.contains("without asking"), "{}", ask.question);
        let selects = f.selects.lock().unwrap();
        assert_eq!(
            selects[0].options.get("mode").map(String::as_str),
            Some(value)
        );
        assert!(text.starts_with("Mode: "), "{text}");
    }
}

#[tokio::test]
async fn a_risky_mode_said_no_to_is_not_picked() {
    let f = answering(Some(false));
    let (r, text, done) = ran(&f, "/mode bypassPermissions").await;
    assert_eq!(done, ["ask"]);
    assert_eq!(r.outcome, Outcome::Handled as i32);
    assert!(text.contains("not confirmed"), "{text}");
}

#[tokio::test]
async fn a_risky_mode_with_no_way_to_ask_opens_the_picker() {
    let f = answering(None);
    let (r, _, done) = ran(&f, "/mode bypassPermissions").await;
    assert_eq!(done, ["ask"]);
    let [open, note] = r.intents.as_slice() else {
        panic!("two intents: {:?}", r.intents)
    };
    assert_eq!(open.view.as_ref().unwrap().option.as_deref(), Some("mode"));
    assert_eq!(note.reply.as_ref().unwrap().tone, Tone::Warn as i32);
    // No confirmer at all: the same, and nothing is asked.
    let f = fake(true);
    let svc = Commands::new(
        About::of_this_build("0.6.0"),
        std::path::PathBuf::from("unused-log-dir"),
    )
    .with_catalog(f.clone());
    let reply = svc
        .run_line(run("/mode acceptEdits"), &Calls(f.clone()))
        .await
        .unwrap();
    let r = reply.reply.unwrap();
    assert_eq!(r.intents[0].kind, IntentKind::Open as i32);
    assert!(f.done.lock().unwrap().is_empty());
}

#[tokio::test]
async fn backend_before_the_first_session_is_a_pick() {
    let f = fake(false);
    let (_, text, done) = ran(&f, "/backend codex").await;
    assert_eq!(done, ["catalog.select"]);
    let selects = f.selects.lock().unwrap();
    assert_eq!(selects[0].provider.as_deref(), Some("codex"));
    assert_eq!(selects[0].model, None);
    assert_eq!(text, "Now on Codex");
}

#[tokio::test]
async fn backend_on_a_started_thread_selects_instead_of_swapping() {
    let f = fake(true);
    let (r, text, done) = ran(&f, "/backend Codex").await;
    // A pick of the agent: the catalog moves the thread with set_route.
    assert_eq!(done, ["catalog.select"]);
    assert!(f.routes.lock().unwrap().is_empty());
    {
        let selects = f.selects.lock().unwrap();
        assert_eq!(selects[0].provider.as_deref(), Some("codex"));
        assert_eq!(selects[0].model, None);
    }
    assert_eq!(
        text,
        "Now on Codex. Your next message also sends this thread's history, about 182k tokens."
    );
    assert_eq!(r.outcome, Outcome::Handled as i32);
    // With the history's size not known yet, the reply says less.
    let f = fake(true);
    f.thread.lock().unwrap().history_tokens = None;
    let (_, text, _) = ran(&f, "/backend codex").await;
    assert_eq!(text, "Now on Codex, with this conversation");
}

#[tokio::test]
async fn backend_of_the_agent_it_is_on_leaves_a_waiting_account_move() {
    let f = moving(true, false);
    let on = |account: Option<&str>| Route {
        backend: "claude".into(),
        model: None,
        account: account.map(str::to_owned),
    };
    {
        let mut thread = f.thread.lock().unwrap();
        thread.route = Some(on(None));
        thread.pending = Some(on(Some("work")));
    }
    let (_, text, done) = ran(&f, "/backend claude").await;
    assert_eq!((text.as_str(), done.len()), ("Already on Claude Code", 0));
    assert!(f.routes.lock().unwrap().is_empty());
    // A move to another agent is dropped, from an added account too.
    {
        let mut thread = f.thread.lock().unwrap();
        thread.route = Some(on(Some("work")));
        thread.pending = Some(Route {
            backend: "codex".into(),
            ..on(None)
        });
    }
    let (_, text, _) = ran(&f, "/backend claude").await;
    assert_eq!(text, "Staying on Claude Code");
}

#[tokio::test]
async fn backend_on_a_busy_thread_waits_for_the_turn() {
    let f = moving(true, false);
    let (_, text, done) = ran(&f, "/backend codex").await;
    assert_eq!(done, ["catalog.select"]);
    assert_eq!(text, "Moving to Codex, after this turn.");
    assert_eq!(f.thread.lock().unwrap().backend, "claude");
    // Asked again while it waits: nothing more to do.
    let (_, text, done) = ran(&f, "/backend codex").await;
    assert_eq!(done, ["catalog.select"]);
    assert_eq!(text, "Moving to Codex, after this turn.");
    // The agent it runs on drops the waiting move.
    let (_, text, done) = ran(&f, "/backend claude").await;
    assert_eq!(done, ["catalog.select", "thread.set_route"]);
    assert_eq!(
        f.routes.lock().unwrap()[0].route,
        Some(Route {
            backend: "claude".into(),
            model: None,
            account: None,
        })
    );
    assert_eq!(text, "Staying on Claude Code");
    let f = moving(false, true);
    let (_, text, _) = ran(&f, "/backend codex").await;
    assert_eq!(text, "Moving to Codex, once you confirm.");
}

#[tokio::test]
async fn model_of_another_provider_moves_the_thread() {
    let f = fake(true);
    let (_, text, done) = ran(&f, "/model GPT high").await;
    assert_eq!(done, ["catalog.select"]);
    {
        let selects = f.selects.lock().unwrap();
        let [s] = selects.as_slice() else {
            panic!("one select: {selects:?}")
        };
        assert_eq!(s.provider.as_deref(), Some("codex"));
        assert_eq!(s.model.as_deref(), Some("gpt"));
        assert_eq!(s.options.get("effort").map(String::as_str), Some("high"));
    }
    assert_eq!(
        text,
        "Model: GPT (Codex), effort High. Your next message also sends this thread's history, about 182k tokens."
    );
    assert_eq!(f.thread.lock().unwrap().backend, "codex");
    // A model both have is the thread's own provider's.
    let (_, text, _) = ran(&f, "/model opus").await;
    assert_eq!(
        f.selects.lock().unwrap()[1].provider.as_deref(),
        Some("codex")
    );
    assert_eq!(text, "Model: Opus");
    // Before its first session there is no history to send.
    let f = fake(false);
    let (_, text, _) = ran(&f, "/model gpt").await;
    assert_eq!(text, "Model: GPT (Codex)");
}

#[tokio::test]
async fn model_of_another_provider_on_a_busy_thread_says_when() {
    let f = moving(true, false);
    let (_, text, _) = ran(&f, "/model gpt").await;
    assert_eq!(text, "Model: GPT (Codex), after this turn.");
    assert_eq!(f.thread.lock().unwrap().backend, "claude");
    let f = moving(false, true);
    let (_, text, _) = ran(&f, "/model gpt").await;
    assert_eq!(text, "Model: GPT (Codex), once you confirm.");
    // The thread's own model waits too.
    let f = moving(true, false);
    let (_, text, _) = ran(&f, "/model sonnet").await;
    assert_eq!(text, "Model: Sonnet, after this turn.");
    // The model a move waits for already: it still waits.
    let f = moving(true, false);
    ran(&f, "/backend codex").await;
    let (_, text, _) = ran(&f, "/model gpt").await;
    assert_eq!(text, "Model: GPT (Codex), after this turn.");
    assert_eq!(f.thread.lock().unwrap().backend, "claude");
}

#[tokio::test]
async fn after_a_swap_picks_are_of_the_new_agent() {
    let f = fake(true);
    ran(&f, "/backend codex").await;
    let (_, text, _) = ran(&f, "/model gpt high").await;
    let selects = f.selects.lock().unwrap();
    let s = &selects[1];
    assert_eq!(s.provider.as_deref(), Some("codex"));
    assert_eq!(s.model.as_deref(), Some("gpt"));
    assert_eq!(text, "Model: GPT, effort High");
}

#[tokio::test]
async fn the_thread_agent_wins_over_a_stale_selection() {
    // The thread moved to Codex, but its Selection still names Claude.
    let f = fake(true);
    f.thread.lock().unwrap().backend = "codex".into();
    let (_, _, done) = ran(&f, "/model gpt").await;
    assert_eq!(done, ["catalog.select"]);
    {
        let selects = f.selects.lock().unwrap();
        assert_eq!(selects[0].provider.as_deref(), Some("codex"));
        assert_eq!(selects[0].model.as_deref(), Some("gpt"));
    }
    // /backend claude moves it back. The Selection already says Claude, so
    // a pick would change nothing: the thread is asked directly.
    let f = fake(true);
    f.thread.lock().unwrap().backend = "codex".into();
    let (_, text, done) = ran(&f, "/backend claude").await;
    assert_eq!(done, ["thread.set_route"]);
    let route = f.routes.lock().unwrap()[0].route.clone().unwrap();
    assert_eq!(route.backend, "claude");
    assert_eq!(route.model.as_deref(), Some("opus"));
    assert_eq!(
        text,
        "Now on Claude Code. Your next message also sends this thread's history, about 182k tokens."
    );
}

#[tokio::test]
async fn backend_that_cannot_take_over_opens_a_new_thread() {
    for line in ["/backend gemini", "/backend codex --new"] {
        let f = fake(true);
        let (r, _, done) = ran(&f, line).await;
        assert_eq!(done, ["threads.create"], "{line}");
        let creates = f.creates.lock().unwrap();
        let c = &creates[0];
        assert_eq!(c.cwd, "/home/me/h7", "{line}");
        let agent = if line.contains("gemini") {
            "Gemini CLI"
        } else {
            "Codex"
        };
        assert_eq!(
            c.title.as_deref(),
            Some(format!("Fix the build · {agent}").as_str()),
            "{line}"
        );
        let view = r.intents[0].view.as_ref().unwrap();
        assert_eq!(r.intents[0].kind, IntentKind::Open as i32, "{line}");
        assert_eq!(view.kind, ViewKind::Thread as i32, "{line}");
        assert_eq!(view.thread.as_deref(), Some(NEW_THREAD), "{line}");
    }
}

#[tokio::test]
async fn backend_on_its_own_agent_or_an_unknown_one_does_nothing() {
    let f = fake(true);
    let (_, text, done) = ran(&f, "/backend claude").await;
    assert_eq!(text, "Already on Claude Code");
    assert!(done.is_empty());
    // An agent that cannot take a thread over says so too.
    let f = fake(true);
    f.thread.lock().unwrap().backend = "gemini".into();
    let (_, text, done) = ran(&f, "/backend gemini").await;
    assert_eq!(text, "Already on Gemini CLI");
    assert!(done.is_empty());
    // --new still opens a new thread on it.
    let (_, _, done) = ran(&f, "/backend gemini --new").await;
    assert_eq!(done, ["threads.create"]);
    let f = fake(true);
    let err = commands(&f)
        .run_line(run("/backend nope"), &Calls(f.clone()))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/catalog_bad_value");
    assert!(f.done.lock().unwrap().is_empty());
}

#[tokio::test]
async fn on_an_added_account_they_are_its_agents_and_never_change_the_account() {
    for line in ["/backend claude", "/backend Claude Code"] {
        let f = fake(true);
        f.thread.lock().unwrap().backend = "claude.k7fm2q9x".into();
        let (_, text, done) = ran(&f, line).await;
        assert_eq!(text, "Already on Claude Code", "{line}");
        assert!(done.is_empty(), "{line}: {done:?}");
    }
    let f = fake(true);
    f.thread.lock().unwrap().backend = "claude.k7fm2q9x".into();
    let (_, _, done) = ran(&f, "/model sonnet high").await;
    assert_eq!(done, ["catalog.select"]);
    let picks = f.selects.lock().unwrap().clone();
    assert_eq!(picks[0].model.as_deref(), Some("sonnet"));
    // The provider, never the account.
    assert!(picks[0].provider.as_deref().is_none_or(|p| p == "claude"));
}

#[test]
fn token_counts_are_rounded() {
    assert_eq!(tokens(950), "950");
    assert_eq!(tokens(182_400), "182k");
    assert_eq!(tokens(999_499), "999k");
    assert_eq!(tokens(999_500), "1M");
    assert_eq!(tokens(1_240_000), "1.2M");
}

#[test]
fn a_new_title_names_the_agent_once() {
    let all = providers();
    assert_eq!(new_title("Fix it", "/x", &all, "Codex"), "Fix it · Codex");
    assert_eq!(
        new_title("Fix it · Claude Code", "/x", &all, "Codex"),
        "Fix it · Codex"
    );
    assert_eq!(new_title("", "C:\\work\\h7\\", &all, "Codex"), "h7 · Codex");
}
