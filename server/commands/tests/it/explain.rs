#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `/explain <code>` (error codes spec 12): a server built-in that asks
//! the `problems` service and answers with a `reply` intent.

use h7_commands::explain::{USAGE, render};
use h7_commands::parse::{Line, parse};
use h7_commands::service::{Caller, Commands};
use h7_commands::{About, COMMANDS};
use h7_errors::codes;
use h7_services_api::pb::commands::{Action, RunRequest};
use h7_services_api::pb::intents::{IntentKind, Outcome, Tone};
use h7_services_api::pb::problems::{CodeInfo, ExplainReply, ExplainRequest};
use h7_services_api::problem::{class_to_wire, fixer_to_wire, retry_to_wire, severity_to_wire};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;

/// Answers `problems.explain` from H7's registry, as the service does for
/// a core code; any other code is unknown.
struct Problems;

fn info(code: &str) -> Option<CodeInfo> {
    let spec = h7_errors::global().by_text(code)?;
    Some(CodeInfo {
        code: spec.code.as_str().to_string(),
        area: spec.area.to_string(),
        title: spec.title.to_string(),
        message: spec.message.to_string(),
        next: spec.next.to_string(),
        fix: spec.fix.to_string(),
        doc: spec.doc.to_string(),
        class: class_to_wire(spec.class) as i32,
        severity: severity_to_wire(spec.severity) as i32,
        fixer: fixer_to_wire(spec.fixer) as i32,
        retry: retry_to_wire(spec.retry) as i32,
        since: spec.since.to_string(),
        ..CodeInfo::default()
    })
}

impl Caller for Problems {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        Box::pin(async move {
            assert_eq!((service, method), ("problems", "explain"));
            let req = ExplainRequest::decode(args.as_slice()).unwrap();
            match info(&req.code) {
                Some(info) => Ok(ExplainReply { info: Some(info) }.encode_to_vec()),
                None => Err(ServiceError::new(
                    codes::PROBLEMS_UNKNOWN_CODE.as_str(),
                    format!("{} is not a code H7 or a loaded plugin knows", req.code),
                    "check the spelling",
                )),
            }
        })
    }
}

fn commands() -> Commands {
    let about = About {
        version: "0.6.0".into(),
        build_ref: String::new(),
        os: "linux".into(),
        arch: "x86_64".into(),
    };
    Commands::new(about, std::path::PathBuf::from("unused-log-dir"))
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
fn explain_takes_one_code() {
    assert_eq!(
        parse("/explain h7/busy"),
        Ok(Line::Explain("h7/busy".into()))
    );
    for line in ["/explain", "/explain a b"] {
        let err = parse(line).unwrap_err().into_error();
        assert_eq!(err.code(), codes::COMMAND_USAGE.as_str(), "{line}");
    }
    assert!(
        COMMANDS
            .iter()
            .any(|c| c.name == "explain" && c.usage == USAGE)
    );
}

/// `/explain h7/busy` replies with what `h7 explain h7/busy` prints.
#[tokio::test]
async fn explain_h7_busy_replies() {
    let reply = commands()
        .run_line(run("/explain h7/busy"), &Problems)
        .await
        .unwrap();
    assert_eq!(reply.action(), Action::Show);
    let spec = h7_errors::global().get(codes::BUSY).unwrap();
    let want = render("h7/busy", &info("h7/busy").unwrap());
    assert!(
        want.starts_with(&format!("h7/busy: {}", spec.title)),
        "{want}"
    );
    assert_eq!(reply.text, want);
    let r = reply.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    let [it] = r.intents.as_slice() else {
        panic!("one intent: {:?}", r.intents)
    };
    assert_eq!(it.kind, IntentKind::Reply as i32);
    let text = it.reply.as_ref().unwrap();
    assert_eq!(text.text, want);
    assert_eq!(text.tone, Tone::Normal as i32);
}

/// A bare name is an `h7/` code.
#[tokio::test]
async fn a_bare_name_is_explained_as_an_h7_code() {
    let reply = commands()
        .run_line(run("/explain busy"), &Problems)
        .await
        .unwrap();
    assert!(reply.text.starts_with("h7/busy: "), "{}", reply.text);
}

/// A code nobody knows is the service's own error.
#[tokio::test]
async fn an_unknown_code_is_the_services_error() {
    let err = commands()
        .run_line(run("/explain h7/no_such_code"), &Problems)
        .await
        .unwrap_err();
    assert_eq!(err.code(), codes::PROBLEMS_UNKNOWN_CODE.as_str());
}
