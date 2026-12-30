//! A name that is not built in, but that the catalog lists for a plugin,
//! runs as that plugin's `plugin.command`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use h7_commands::About;
use h7_commands::plugin_command::{PluginCommands, split};
use h7_commands::service::{Caller, Commands};
use h7_services_api::pb::commands::{Action, RunRequest};
use h7_services_api::pb::plugin::{CommandReply, CommandRequest};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;

/// The catalog's plugin commands: name to plugin.
struct FakeCatalog(BTreeMap<&'static str, &'static str>);

impl PluginCommands for FakeCatalog {
    fn owner<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<String>> {
        let owner = self.0.get(name).map(|p| p.to_string());
        Box::pin(async move { owner })
    }
}

fn fake_catalog(entries: &[(&'static str, &'static str)]) -> Arc<FakeCatalog> {
    Arc::new(FakeCatalog(entries.iter().copied().collect()))
}

/// How the fake plugin answers `plugin.command`.
#[derive(Clone)]
enum Answer {
    Ran(bool),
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
        let out = match self.answer {
            Answer::Ran(ran) => Ok(CommandReply { ran, reply: None }.encode_to_vec()),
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
        .run_line(run("/model opus", None), &plugins)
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
async fn a_plugin_with_no_handler_for_it_is_command_failed() {
    let svc = commands(fake_catalog(&[("usage", "usage")]));
    let err = svc
        .run_line(run("/usage", None), &fake_plugins(Answer::Ran(false)))
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/command_failed");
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
