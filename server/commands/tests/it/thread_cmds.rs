//! The thread's own commands: `/rename`, `/pin`, `/unpin` and `/fork`,
//! built in since the chats and fork plugins (#2098).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Mutex;

use h7_commands::About;
use h7_commands::parse::{Line, ParseError, parse};
use h7_commands::service::{Caller, Commands};
use h7_commands::thread_cmds::{PIN_USAGE, RENAME_USAGE, ThreadLine, UNPIN_USAGE};
use h7_services_api::pb::commands::RunRequest;
use h7_services_api::pb::intents::{IntentKind, Outcome, ViewKind};
use h7_services_api::pb::thread::{ForkReply, ForkRequest, PinRequest, RenameRequest};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;

const THREAD: &str = "h7://o/n/thread/t1";
const FORKED: &str = "h7://o/n/thread/t2";

/// The thread calls made, as `method: args`; a fork answers `FORKED`, or
/// the refusal in `refuse`.
#[derive(Default)]
struct Thread {
    calls: Mutex<Vec<String>>,
    refuse: Option<(&'static str, &'static str)>,
}

impl Caller for Thread {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        _args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        panic!("a thread command called {service}.{method}")
    }

    fn call_thread<'a>(
        &'a self,
        thread: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        assert_eq!(thread, THREAD);
        let said = match method {
            "rename" => RenameRequest::decode(args.as_slice()).unwrap().title,
            "pin" => PinRequest::decode(args.as_slice())
                .unwrap()
                .pinned
                .to_string(),
            "fork" => format!("{:?}", ForkRequest::decode(args.as_slice()).unwrap().title),
            other => panic!("thread.{other}"),
        };
        self.calls.lock().unwrap().push(format!("{method}: {said}"));
        let out = match (method, self.refuse) {
            (_, Some((code, message))) => Err(ServiceError::new(code, message, "wait")),
            ("fork", None) => Ok(ForkReply {
                thread: FORKED.into(),
            }
            .encode_to_vec()),
            _ => Ok(Vec::new()),
        };
        Box::pin(async move { out })
    }
}

fn commands() -> Commands {
    Commands::new(
        About::of_this_build("0.6.2"),
        std::path::PathBuf::from("unused-log-dir"),
    )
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
fn the_words_parse_to_a_thread_command() {
    let thread = |l: ThreadLine| -> Result<Line, ParseError> { Ok(Line::Thread(l)) };
    assert_eq!(
        parse("/rename  Fix the build  \nand more"),
        thread(ThreadLine::Rename("Fix the build".into()))
    );
    assert_eq!(parse("/RENAME x"), thread(ThreadLine::Rename("x".into())));
    assert_eq!(parse("/pin"), thread(ThreadLine::Pin(true)));
    assert_eq!(parse("/unpin"), thread(ThreadLine::Pin(false)));
    assert_eq!(parse("/fork"), thread(ThreadLine::Fork(None)));
    assert_eq!(
        parse("/fork try two"),
        thread(ThreadLine::Fork(Some("try two".into())))
    );
    assert_eq!(parse("/rename"), Err(ParseError::Usage(RENAME_USAGE)));
    assert_eq!(parse("/rename   "), Err(ParseError::Usage(RENAME_USAGE)));
    assert_eq!(parse("/pin now"), Err(ParseError::Usage(PIN_USAGE)));
    assert_eq!(parse("/unpin now"), Err(ParseError::Usage(UNPIN_USAGE)));
}

#[tokio::test]
async fn rename_pin_and_unpin_call_the_thread_and_reply() {
    let t = Thread::default();
    for (line, said) in [
        ("/rename Fix the build", "Renamed to Fix the build"),
        ("/pin", "Pinned"),
        ("/unpin", "Unpinned"),
    ] {
        let reply = commands()
            .run_line(run(line, Some(THREAD)), &t)
            .await
            .unwrap();
        assert_eq!(reply.text, said);
        let r = reply.reply.unwrap();
        assert_eq!(r.outcome, Outcome::Handled as i32);
        let [it] = r.intents.as_slice() else {
            panic!("one intent: {:?}", r.intents)
        };
        assert_eq!(it.kind, IntentKind::Reply as i32);
    }
    assert_eq!(
        *t.calls.lock().unwrap(),
        ["rename: Fix the build", "pin: true", "pin: false"]
    );
}

#[tokio::test]
async fn fork_opens_the_new_thread_in_the_window() {
    let t = Thread::default();
    let reply = commands()
        .run_line(run("/fork try two", Some(THREAD)), &t)
        .await
        .unwrap();
    let r = reply.reply.unwrap();
    let [open, said] = r.intents.as_slice() else {
        panic!("two intents: {:?}", r.intents)
    };
    assert_eq!(open.kind, IntentKind::Open as i32);
    let view = open.view.as_ref().unwrap();
    assert_eq!(view.kind, ViewKind::Thread as i32);
    assert_eq!(view.thread.as_deref(), Some(FORKED));
    assert_eq!(said.kind, IntentKind::Reply as i32);
    commands()
        .run_line(run("/fork", Some(THREAD)), &t)
        .await
        .unwrap();
    assert_eq!(
        *t.calls.lock().unwrap(),
        ["fork: Some(\"try two\")", "fork: None"]
    );
}

#[tokio::test]
async fn the_threads_refusal_comes_back_as_it_is() {
    let t = Thread {
        refuse: Some(("h7/thread_cannot_fork", "a turn is running")),
        ..Thread::default()
    };
    let err = commands()
        .run_line(run("/fork", Some(THREAD)), &t)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/thread_cannot_fork");
}

#[tokio::test]
async fn each_needs_an_open_chat() {
    let t = Thread::default();
    for line in ["/rename x", "/pin", "/unpin", "/fork"] {
        let err = commands().run_line(run(line, None), &t).await.unwrap_err();
        assert_eq!(err.code(), "h7/command_usage", "{line}");
    }
    assert!(t.calls.lock().unwrap().is_empty());
}
