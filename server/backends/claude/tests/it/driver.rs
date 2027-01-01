#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_claude::{ClaudeBackend, ClaudeDriver, ClaudeTaint};
use h7_backend_contract::{Approval, Backend, EventBody, codes};
use h7_backend_runtime::{
    CliBackend, CliDriver, DriverError, Input, RpcOutbox, SessionStart, TaintPolicy, taint,
};
use serde_json::{Value, json};

fn backend() -> ClaudeBackend {
    ClaudeBackend::new().unwrap()
}

fn driver(start: &SessionStart) -> ClaudeDriver {
    ClaudeDriver::new(backend().manifest(), start).unwrap()
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

#[test]
fn default_arguments_ask_for_stream_json_and_the_stdio_permission_tool() {
    let d = driver(&SessionStart::new("claude", "/w"));
    assert_eq!(
        d.args().join(" "),
        "-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio"
    );
    let spec = d.launch().unwrap();
    assert_eq!(spec.program, std::path::PathBuf::from("claude"));
    assert_eq!(spec.cwd, std::path::PathBuf::from("/w"));
    assert!(
        spec.hint.is_some(),
        "the manifest's install hint, for a missing program"
    );
}

#[test]
fn resume_model_mode_effort_and_fork_become_flags() {
    let mut start = SessionStart::new("claude", "/w");
    start.resume = Some("s-1".into());
    start.model = Some("opus".into());
    start.mode = Some("plan".into());
    start.effort = Some("high".into());
    start.fork = true;
    start.program = Some("/opt/fake-claude".into());
    start.args = vec!["--extra".into()];
    let d = driver(&start);
    let args = d.args();
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert_eq!(after("--resume"), "s-1");
    assert_eq!(after("--model"), "opus");
    assert_eq!(after("--permission-mode"), "plan");
    assert_eq!(after("--effort"), "high");
    assert!(args.contains(&"--fork-session".to_owned()));
    assert_eq!(args.last().unwrap(), "--extra");
    assert_eq!(
        d.launch().unwrap().program,
        std::path::PathBuf::from("/opt/fake-claude")
    );
    let mut plain = SessionStart::new("claude", "/w");
    plain.model = Some("default".into());
    plain.effort = Some("default".into());
    plain.fork = true;
    let args = driver(&plain).args();
    assert!(!args.contains(&"--model".to_owned()) && !args.contains(&"--effort".to_owned()));
    assert!(
        !args.contains(&"--fork-session".to_owned()),
        "nothing to fork without --resume"
    );
}

#[test]
fn only_a_bypass_mode_skips_permission_prompts() {
    let skips = |mode: &str| {
        let mut start = SessionStart::new("claude", "/w");
        start.mode = Some(mode.into());
        driver(&start)
            .args()
            .contains(&"--dangerously-skip-permissions".to_owned())
    };
    assert!(skips("bypassPermissions"));
    for mode in ["default", "acceptEdits", "plan", "auto"] {
        assert!(!skips(mode), "{mode}");
    }
    let plain = driver(&SessionStart::new("claude", "/w")).args();
    assert!(!plain.contains(&"--dangerously-skip-permissions".to_owned()));
}

#[test]
fn an_unknown_mode_is_refused() {
    let mut start = SessionStart::new("claude", "/w");
    start.mode = Some("yolo".into());
    assert!(matches!(
        ClaudeDriver::new(backend().manifest(), &start),
        Err(DriverError::UnknownMode { .. })
    ));
}

#[test]
fn hello_is_the_initialize_control_request() {
    let mut d = driver(&SessionStart::new("claude", "/w"));
    let lines = d.hello(&mut RpcOutbox::new(false));
    assert_eq!(lines.len(), 1);
    let v = parse(&lines[0]);
    assert_eq!(v["type"], "control_request");
    assert_eq!(v["request"]["subtype"], "initialize");
}

#[test]
fn an_approval_answers_the_request_the_driver_saw() {
    let mut d = driver(&SessionStart::new("claude", "/w"));
    let mut rpc = RpcOutbox::new(false);
    let line = r#"{"type":"control_request","request_id":"req-1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"toolu_1"}}"#;
    let events = d.feed(format!("{line}\n").as_bytes());
    let request_id = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ApprovalNeeded { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .expect("the parser asks");
    let reaction = d
        .input(
            Input::Approval {
                request_id: request_id.clone(),
                approval: Approval::Allow,
                mode: None,
            },
            &mut rpc,
        )
        .unwrap();
    let v = parse(&reaction.lines[0]);
    assert_eq!(v["type"], "control_response");
    assert_eq!(v["response"]["response"]["behavior"], "allow");
    assert_eq!(
        v["response"]["response"]["updatedInput"],
        json!({"command": "ls"})
    );
    // Answered once.
    assert!(matches!(
        d.input(
            Input::Approval {
                request_id,
                approval: Approval::Allow,
                mode: None
            },
            &mut rpc
        ),
        Err(DriverError::NoRequest(_))
    ));
}

#[test]
fn user_interrupt_model_and_mode_become_lines_and_the_rest_is_unsupported() {
    let mut d = driver(&SessionStart::new("claude", "/w"));
    let mut rpc = RpcOutbox::new(false);
    let user = d
        .input(
            Input::User {
                text: "hi".into(),
                images: vec![],
            },
            &mut rpc,
        )
        .unwrap();
    assert_eq!(parse(&user.lines[0])["type"], "user");
    let interrupt = d.input(Input::Interrupt, &mut rpc).unwrap();
    assert_eq!(
        parse(&interrupt.lines[0])["request"]["subtype"],
        "interrupt"
    );
    let model = d
        .input(
            Input::SetModel {
                model: "opus".into(),
            },
            &mut rpc,
        )
        .unwrap();
    assert_eq!(
        parse(&model.lines[0])["request"],
        json!({"subtype": "set_model", "model": "opus"})
    );
    let mode = d
        .input(
            Input::SetMode {
                mode: "plan".into(),
            },
            &mut rpc,
        )
        .unwrap();
    assert_eq!(
        parse(&mode.lines[0])["request"],
        json!({"subtype": "set_permission_mode", "mode": "plan"})
    );
    assert_ne!(
        parse(&interrupt.lines[0])["request_id"],
        parse(&model.lines[0])["request_id"]
    );
    assert!(matches!(
        d.input(
            Input::SetMode {
                mode: "yolo".into()
            },
            &mut rpc
        ),
        Err(DriverError::UnknownMode { .. })
    ));
    assert!(matches!(
        d.input(
            Input::SetEffort {
                effort: "high".into()
            },
            &mut rpc
        ),
        Err(DriverError::Unsupported(_))
    ));
    assert!(matches!(
        d.input(
            Input::ToolResult {
                id: "t".into(),
                output: String::new(),
                is_error: false
            },
            &mut rpc
        ),
        Err(DriverError::Unsupported(_))
    ));
}

#[test]
fn web_tools_taint_their_results() {
    assert_eq!(ClaudeTaint.tool_result("WebFetch"), taint::WEB);
    assert_eq!(ClaudeTaint.tool_result("WebSearch"), taint::WEB);
    assert_eq!(ClaudeTaint.tool_result("Read"), taint::CLEAN);
    let backend = backend();
    assert_eq!(
        CliBackend::taint(&backend).tool_result("WebFetch"),
        taint::WEB
    );
    assert!(backend.driver(&SessionStart::new("claude", "/w")).is_ok());
}

/// The code of each notice, for a driver told to resume `s-1`.
fn notices(out: &[&str], stderr: &str) -> Vec<String> {
    let mut start = SessionStart::new("claude", "/w");
    start.resume = Some("s-1".into());
    let mut d = driver(&start);
    let mut events = Vec::new();
    for line in out {
        events.extend(d.feed(format!("{line}\n").as_bytes()));
    }
    events.extend(d.finish());
    events.extend(d.exited(stderr));
    let notices = events.into_iter().filter_map(|e| match e.body {
        EventBody::Notice { code, .. } => code,
        _ => None,
    });
    notices.collect()
}

#[test]
fn only_a_missing_chat_is_a_session_not_found() {
    let lost = "No conversation found with session ID: s-1";
    let result = |why: &str| {
        json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
               "errors": [why]})
        .to_string()
    };
    let not_found = codes::SESSION_NOT_FOUND;
    // On stderr, in the stream, and in both: said once.
    assert_eq!(notices(&[], &format!("a warning\n{lost}\n")), [not_found]);
    assert_eq!(notices(&[&result(lost)], ""), [not_found]);
    assert_eq!(notices(&[&result(lost)], lost), [not_found]);
    // Anything else keeps the chat.
    for other in [
        "Invalid API key. Please run /login",
        "No conversation found with session ID: s-2",
        "EACCES: permission denied",
        "",
    ] {
        assert!(notices(&[], other).is_empty(), "{other}");
        assert_eq!(
            notices(&[&result(other)], ""),
            [codes::TURN_FAILED],
            "{other}"
        );
    }
    // Once the chat is open the words are only words.
    let init = json!({"type": "system", "subtype": "init", "session_id": "s-1"}).to_string();
    assert_eq!(notices(&[&init, &result(lost)], lost), [codes::TURN_FAILED]);
}

#[test]
fn a_refused_login_is_told_apart_from_other_failed_turns() {
    let said = |error: Option<&str>| {
        json!({"type": "assistant", "error": error,
               "message": {"model": "<synthetic>", "content": []}})
        .to_string()
    };
    let failed = json!({"type": "result", "is_error": true, "result": "401"}).to_string();
    let refused = said(Some("authentication_failed"));
    // The next turn starts afresh.
    assert_eq!(
        notices(&[&refused, &failed, &failed], ""),
        [codes::LOGIN_REFUSED, codes::TURN_FAILED]
    );
    for other in [None, Some("rate_limit")] {
        assert_eq!(notices(&[&said(other), &failed], ""), [codes::TURN_FAILED]);
    }
}

#[test]
fn without_a_chat_to_resume_none_can_be_missing() {
    let mut d = driver(&SessionStart::new("claude", "/w"));
    let said = d.exited("No conversation found with session ID: s-1");
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn claude_takes_slash_commands() {
    // A thread that moved here sends them without the conversation.
    assert!(backend().manifest().capabilities.commands);
}
