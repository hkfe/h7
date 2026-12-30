#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_commands::builtin::{self, About, COMMANDS};
use h7_commands::service::{Caller, Commands, NoCaller};
use h7_services_api::commands::{CommandsService, dispatch};
use h7_services_api::pb::commands::{Action, Client, ListRequest, RunRequest};
use h7_services_api::pb::intents::{IntentKind, Outcome, ViewKind};
use h7_services_api::rt::Dispatched;
use prost::Message;

fn about() -> About {
    About {
        version: "0.6.0".into(),
        build_ref: "core-0.6".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
    }
}

/// No test here reads the log folder (/log has its own tests), so it is a
/// path nothing creates, not a folder shared between tests.
fn commands() -> Commands {
    Commands::new(about(), std::path::PathBuf::from("unused-log-dir"))
}

fn run(line: &str) -> RunRequest {
    RunRequest {
        line: line.into(),
        thread: None,
        client: None,
        caller: None,
    }
}

#[test]
fn list_names_every_builtin_in_order() {
    let names: Vec<String> = builtin::list()
        .commands
        .into_iter()
        .map(|c| c.name)
        .collect();
    let table: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
    assert_eq!(names, table);
    for name in ["help", "quit", "version"] {
        assert!(table.contains(&name), "{name}");
    }
}

#[tokio::test]
async fn help_lists_the_commands_and_asks_for_the_help_view() {
    let reply = commands().run_line(run("/help"), &NoCaller).await.unwrap();
    assert_eq!(reply.action(), Action::Help);
    for c in COMMANDS {
        assert!(reply.text.contains(c.usage), "{}", c.usage);
        assert!(reply.text.contains(c.summary), "{}", c.summary);
    }
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    assert!(r.request.starts_with("commands/"), "{}", r.request);
    let [it] = r.intents.as_slice() else {
        panic!("one intent: {:?}", r.intents)
    };
    assert_eq!(it.kind, IntentKind::Open as i32);
    assert_eq!(it.from, "server");
    assert!(it.sent_ms > 0);
    assert_eq!(it.view.as_ref().unwrap().kind, ViewKind::Help as i32);
}

#[tokio::test]
async fn quit_asks_the_client_to_leave() {
    let reply = commands().run_line(run("/quit"), &NoCaller).await.unwrap();
    assert_eq!(reply.action(), Action::Quit);
    assert_eq!(reply.text, "");
    // A server command through 0.6.x: handled, nothing for the window.
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    assert!(r.intents.is_empty());
}

#[tokio::test]
async fn version_names_the_build_the_system_the_client_and_the_thread() {
    let mut req = run("/version");
    req.client = Some(Client {
        kind: "tui".into(),
        name: "tui-1".into(),
        version: "0.6.0".into(),
        os: "windows".into(),
        arch: "x86_64".into(),
        terminal: Some("wezterm".into()),
    });
    req.thread = Some("h7://o/n/thread/42".into());
    let reply = commands().run_line(req, &NoCaller).await.unwrap();
    assert_eq!(reply.action(), Action::Show);
    assert_eq!(
        reply.text,
        "H7 0.6.0 (built from core-0.6)\nSystem: linux x86_64\nThis window: tui tui-1 0.6.0 on windows/x86_64 (wezterm)\nThread: h7://o/n/thread/42"
    );
    let bare = commands()
        .run_line(run("/version"), &NoCaller)
        .await
        .unwrap();
    assert_eq!(
        bare.text,
        "H7 0.6.0 (built from core-0.6)\nSystem: linux x86_64\nThread: none open"
    );
    let r = bare.reply.unwrap();
    let [it] = r.intents.as_slice() else {
        panic!("one intent: {:?}", r.intents)
    };
    assert_eq!(it.kind, IntentKind::Reply as i32);
    assert_eq!(it.reply.as_ref().unwrap().text, bare.text);
}

#[tokio::test]
async fn each_run_gets_its_own_request_and_intent_ids() {
    let a = commands().run_line(run("/help"), &NoCaller).await.unwrap();
    let b = commands().run_line(run("/help"), &NoCaller).await.unwrap();
    let (a, b) = (a.reply.unwrap(), b.reply.unwrap());
    assert_ne!(a.request, b.request);
    assert_ne!(a.intents[0].id, b.intents[0].id);
}

#[tokio::test]
async fn text_that_is_no_command_goes_to_the_agent() {
    for line in [
        "fix the failing test",
        "help me with this",
        "  what is /help?",
    ] {
        let reply = commands().run_line(run(line), &NoCaller).await.unwrap();
        let r = reply.reply.as_ref().unwrap();
        assert_eq!(r.outcome, Outcome::SendToAgent as i32, "{line}");
        assert_eq!(r.message.as_deref(), Some(line));
        assert!(r.intents.is_empty());
        assert!(!r.request.is_empty());
        // The old fields show nothing.
        assert_eq!((reply.text.as_str(), reply.action()), ("", Action::Show));
    }
}

#[tokio::test]
async fn unknown_lines_fail_with_the_schema_error() {
    let err = commands()
        .run_line(run("/model opus"), &NoCaller)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/command_unknown");
    for line in ["", "   ", "/"] {
        let err = commands().run_line(run(line), &NoCaller).await.unwrap_err();
        assert_eq!(err.code(), "h7/command_usage", "{line:?}");
    }
}

#[tokio::test]
async fn the_generated_dispatch_reaches_the_service() {
    let svc = commands();
    let ctx = NoCaller;
    let payload = ListRequest {}.encode_to_vec();
    let Dispatched::Unary(fut) = dispatch(
        &svc as &dyn CommandsService<NoCaller>,
        &ctx,
        "list",
        &payload,
    )
    .unwrap() else {
        panic!("list is unary");
    };
    let bytes = fut.await.unwrap();
    let reply = h7_services_api::pb::commands::ListReply::decode(bytes.as_slice()).unwrap();
    assert_eq!(reply.commands.len(), COMMANDS.len());
    let payload = run("/nope").encode_to_vec();
    let Dispatched::Unary(fut) = dispatch(
        &svc as &dyn CommandsService<NoCaller>,
        &ctx,
        "run",
        &payload,
    )
    .unwrap() else {
        panic!("run is unary");
    };
    assert_eq!(fut.await.unwrap_err().code, "h7/command_unknown");
}

#[tokio::test]
async fn no_caller_fails_with_a_coded_error() {
    let err = NoCaller
        .call("plugins", "list", Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.code, "h7/command_failed");
    assert_eq!(err.message, "plugins.list did not answer");
}

#[test]
fn about_of_this_build_reads_the_platform() {
    let a = About::of_this_build("9.9.9");
    assert_eq!(a.version, "9.9.9");
    assert_eq!(a.os, std::env::consts::OS);
    assert_eq!(a.arch, std::env::consts::ARCH);
}

/// A client command must not take a server built-in's name, or the window
/// would run it in the server's place. `quit` is the one overlap: it stays
/// a server command for one release beside the client one.
#[test]
fn no_builtin_name_is_a_client_command() {
    let names = COMMANDS.iter().map(|c| c.name).chain(["plugins"]);
    for name in names.filter(|n| *n != "quit") {
        assert!(
            h7_services_api::registry::client_command(name).is_none(),
            "/{name} is a server built-in and a client command"
        );
    }
}
