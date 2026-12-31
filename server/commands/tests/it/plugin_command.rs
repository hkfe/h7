//! A name that is not built in, but that the catalog lists for a plugin,
//! runs as that plugin's `plugin.command`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_commands::About;
use h7_commands::plugin_command::{PluginCommands, split};
use h7_commands::service::{Caller, Commands};
use h7_services_api::pb::commands::{Action, RunRequest};
use h7_services_api::pb::intents::{self as i, CallerKind, IntentKind, Outcome, Tone};
use h7_services_api::pb::plugin::{CommandReply, CommandRequest};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;

/// The catalog's plugin commands (name to plugin), agent skills (thread to
/// the skills of its provider; `None` for no thread) and shadowed names
/// (listed name to the name its owner knows).
#[derive(Default)]
struct FakeCatalog {
    plugins: BTreeMap<&'static str, &'static str>,
    skills: BTreeMap<Option<&'static str>, Vec<&'static str>>,
    own: BTreeMap<&'static str, &'static str>,
}

impl PluginCommands for FakeCatalog {
    fn owner<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<String>> {
        let owner = self.plugins.get(name).map(|p| p.to_string());
        Box::pin(async move { owner })
    }

    fn is_skill<'a>(&'a self, thread: Option<&'a str>, name: &'a str) -> BoxFuture<'a, bool> {
        let skill = self
            .skills
            .iter()
            .any(|(t, names)| *t == thread && names.contains(&name));
        Box::pin(async move { skill })
    }

    fn own_name<'a>(&'a self, name: &'a str) -> BoxFuture<'a, String> {
        let own = self.own.get(name).copied().unwrap_or(name).to_owned();
        Box::pin(async move { own })
    }
}

fn fake_catalog(entries: &[(&'static str, &'static str)]) -> Arc<FakeCatalog> {
    Arc::new(FakeCatalog {
        plugins: entries.iter().copied().collect(),
        ..FakeCatalog::default()
    })
}

/// The thread's provider offers the skills `review` and `lint`; plugins
/// offer `usage` and `lint`.
fn with_skills() -> Arc<FakeCatalog> {
    Arc::new(FakeCatalog {
        plugins: BTreeMap::from([("usage", "usage"), ("lint", "lint")]),
        skills: BTreeMap::from([(Some(THREAD), vec!["review", "lint"])]),
        ..FakeCatalog::default()
    })
}

const THREAD: &str = "h7://o/n/thread/t1";

/// How the fake plugin answers `plugin.command`.
#[derive(Clone)]
enum Answer {
    Ran(bool),
    Replies(i::CommandReply),
    Fails(&'static str),
}

/// Records each plugin call and answers with `answer`.
struct FakePlugins {
    calls: Mutex<Vec<(String, String, CommandRequest)>>,
    answer: Answer,
}

fn fake_plugins(answer: Answer) -> FakePlugins {
    FakePlugins {
        calls: Mutex::default(),
        answer,
    }
}

impl Caller for FakePlugins {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        _args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        panic!("a plugin command called {service}.{method}");
    }

    fn call_plugin<'a>(
        &'a self,
        plugin: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        let req = CommandRequest::decode(args.as_slice()).unwrap();
        self.calls
            .lock()
            .unwrap()
            .push((plugin.into(), method.into(), req));
        let out = match &self.answer {
            Answer::Ran(ran) => Ok(CommandReply {
                ran: *ran,
                reply: None,
            }
            .encode_to_vec()),
            Answer::Replies(r) => Ok(CommandReply {
                ran: true,
                reply: Some(r.clone()),
            }
            .encode_to_vec()),
            Answer::Fails(code) => Err(ServiceError::new(code, "usage is stopped", "wait")),
        };
        Box::pin(async move { out })
    }
}

fn commands(catalog: Arc<FakeCatalog>) -> Commands {
    Commands::new(
        About::of_this_build("0.6.0"),
        std::path::PathBuf::from("unused-log-dir"),
    )
    .with_plugins(catalog)
}

fn run(line: &str, thread: Option<&str>) -> RunRequest {
    RunRequest {
        line: line.into(),
        thread: thread.map(str::to_owned),
        client: None,
        caller: None,
    }
}

#[test]
fn a_line_splits_into_its_lowercase_name_and_the_rest_as_typed() {
    for (line, want) in [
        ("/usage", Some(("usage", ""))),
        ("  /Usage  7   days ", Some(("usage", "7   days"))),
        ("usage 7", Some(("usage", "7"))),
        ("/", None),
        ("   ", None),
    ] {
        let got = split(line);
        assert_eq!(
            got.as_ref().map(|(n, a)| (n.as_str(), *a)),
            want,
            "{line:?}"
        );
    }
}

#[tokio::test]
async fn a_plugin_command_runs_in_its_plugin_with_args_and_thread() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let plugins = fake_plugins(Answer::Ran(true));
    let reply = svc
        .run_line(run("/usage 7 days", Some("h7://o/n/thread/t1")), &plugins)
        .await
        .unwrap();
    assert_eq!(reply.action, Action::Show as i32);
    let calls = plugins.calls.lock().unwrap();
    let (plugin, method, req) = &calls[0];
    assert_eq!((plugin.as_str(), method.as_str()), ("usage", "command"));
    assert_eq!(
        (req.name.as_str(), req.args.as_str(), req.thread.as_deref()),
        ("usage", "7 days", Some("h7://o/n/thread/t1"))
    );
}

#[tokio::test]
async fn a_name_no_plugin_offers_is_command_unknown() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let plugins = fake_plugins(Answer::Ran(true));
    let err = svc
        .run_line(run("/nope opus", None), &plugins)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/command_unknown");
    assert!(plugins.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_built_in_name_never_reaches_a_plugin() {
    let svc = commands(fake_catalog(&[("help", "usage")]));
    let plugins = fake_plugins(Answer::Ran(true));
    let reply = svc.run_line(run("/help", None), &plugins).await.unwrap();
    assert_eq!(reply.action, Action::Help as i32);
    assert!(plugins.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_plugin_with_no_handler_for_it_is_unhandled() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let err = svc
        .run_line(run("/usage", None), &fake_plugins(Answer::Ran(false)))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/plugin_command_unhandled");
    assert_eq!(
        err.to_string(),
        "usage did not answer /usage: it has no handler for it"
    );
}

fn window() -> i::Caller {
    i::Caller {
        kind: CallerKind::Window as i32,
        client: Some("h7://o/n/client/c1".into()),
        thread: Some(THREAD.into()),
        token: "tok".into(),
    }
}

fn plugin_reply(outcome: Outcome, text: &str) -> i::CommandReply {
    i::CommandReply {
        outcome: outcome as i32,
        request: String::new(),
        intents: vec![
            i::Intent {
                id: "usage/1-1".into(),
                kind: IntentKind::Open as i32,
                from: "plugin:usage".into(),
                ..i::Intent::default()
            },
            i::Intent {
                id: "usage/1-2".into(),
                kind: IntentKind::Reply as i32,
                from: "plugin:usage".into(),
                reply: Some(i::Reply {
                    text: text.into(),
                    tone: Tone::Ok as i32,
                    code: None,
                    next: None,
                }),
                ..i::Intent::default()
            },
        ],
        message: None,
    }
}

#[tokio::test]
async fn the_plugin_gets_the_caller_and_a_request_and_its_reply_comes_back() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let plugins = fake_plugins(Answer::Replies(plugin_reply(Outcome::Handled, "Saved")));
    let mut req = run("/usage", Some(THREAD));
    req.caller = Some(window());
    let reply = svc.run_line(req, &plugins).await.unwrap();
    let calls = plugins.calls.lock().unwrap();
    let sent = &calls[0].2;
    assert_eq!(sent.caller, Some(window()));
    let request = sent.request.clone().unwrap();
    assert!(!request.is_empty());
    let r = reply.reply.clone().unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    assert_eq!(r.request, request, "the request the plugin was given");
    assert_eq!(r.intents, plugin_reply(Outcome::Handled, "Saved").intents);
    // The old fields: the reply's text, to show.
    assert_eq!(
        (reply.text.as_str(), reply.action()),
        ("Saved", Action::Show)
    );
}

#[tokio::test]
async fn a_pending_plugin_reply_passes_through() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let mut pending = plugin_reply(Outcome::Pending, "x");
    pending.intents.clear();
    pending.request = "the plugin's".into();
    let reply = svc
        .run_line(run("/usage", None), &fake_plugins(Answer::Replies(pending)))
        .await
        .unwrap();
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Pending as i32);
    assert_eq!(r.request, "the plugin's");
    assert_eq!(reply.text, "");
}

#[tokio::test]
async fn a_plugin_that_ran_with_no_reply_is_handled_with_nothing() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let reply = svc
        .run_line(run("/usage", None), &fake_plugins(Answer::Ran(true)))
        .await
        .unwrap();
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    assert!(r.intents.is_empty());
    assert!(!r.request.is_empty());
}

#[tokio::test]
async fn a_skill_of_the_threads_provider_goes_to_the_agent() {
    let svc = commands(with_skills());
    let plugins = fake_plugins(Answer::Ran(true));
    let reply = svc
        .run_line(run("/review src/lib.rs", Some(THREAD)), &plugins)
        .await
        .unwrap();
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::SendToAgent as i32);
    assert_eq!(r.message.as_deref(), Some("/review src/lib.rs"));
    assert!(plugins.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_plugin_command_wins_over_a_skill_of_the_same_name() {
    let svc = commands(with_skills());
    let plugins = fake_plugins(Answer::Ran(true));
    let reply = svc
        .run_line(run("/lint", Some(THREAD)), &plugins)
        .await
        .unwrap();
    assert_eq!(reply.reply.unwrap().outcome, Outcome::Handled as i32);
    assert_eq!(plugins.calls.lock().unwrap()[0].0, "lint");
}

#[tokio::test]
async fn a_name_that_is_no_command_and_no_skill_is_command_unknown() {
    let svc = commands(with_skills());
    let plugins = fake_plugins(Answer::Ran(true));
    for (line, thread) in [
        ("/nope", Some(THREAD)),
        // Another thread's provider does not offer review.
        ("/review", Some("h7://o/n/thread/t2")),
    ] {
        let err = svc.run_line(run(line, thread), &plugins).await.unwrap_err();
        assert_eq!(err.code(), "h7/command_unknown", "{line} {thread:?}");
    }
    // Text that is no command still goes to the agent.
    let reply = svc
        .run_line(run("nope at all", Some(THREAD)), &plugins)
        .await
        .unwrap();
    assert_eq!(reply.reply.unwrap().outcome, Outcome::SendToAgent as i32);
}

#[tokio::test]
async fn a_plugin_error_comes_back_with_its_own_code() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let err = svc
        .run_line(
            run("/usage", None),
            &fake_plugins(Answer::Fails("h7/plugin_stopped")),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/plugin_stopped");
}

/// A shadowed plugin command is listed as `<plugin>:<name>`: the plugin
/// still gets the name it declared.
#[tokio::test]
async fn a_shadowed_plugin_command_runs_by_its_own_name() {
    let svc = commands(Arc::new(FakeCatalog {
        plugins: BTreeMap::from([("usage:usage", "usage")]),
        own: BTreeMap::from([("usage:usage", "usage")]),
        ..FakeCatalog::default()
    }));
    let plugins = fake_plugins(Answer::Ran(true));
    svc.run_line(run("/usage:usage 7", None), &plugins)
        .await
        .unwrap();
    let calls = plugins.calls.lock().unwrap();
    let (plugin, _, req) = &calls[0];
    assert_eq!(
        (plugin.as_str(), req.name.as_str(), req.args.as_str()),
        ("usage", "usage", "7")
    );
}

/// A shadowed skill is listed as `<provider>:<name>`: the agent gets
/// `/<name>` and the words, never the prefix.
#[tokio::test]
async fn a_shadowed_skill_goes_to_the_agent_by_its_own_name() {
    let svc = commands(Arc::new(FakeCatalog {
        skills: BTreeMap::from([(Some(THREAD), vec!["claude:review"])]),
        own: BTreeMap::from([("claude:review", "review")]),
        ..FakeCatalog::default()
    }));
    let plugins = fake_plugins(Answer::Ran(true));
    for (line, sent) in [
        ("/claude:review src/lib.rs", "/review src/lib.rs"),
        ("/claude:review", "/review"),
    ] {
        let reply = svc.run_line(run(line, Some(THREAD)), &plugins).await;
        let r = reply.unwrap().reply.unwrap();
        assert_eq!(r.outcome, Outcome::SendToAgent as i32, "{line}");
        assert_eq!(r.message.as_deref(), Some(sent), "{line}");
    }
    assert!(plugins.calls.lock().unwrap().is_empty());
}
