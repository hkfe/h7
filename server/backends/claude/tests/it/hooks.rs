#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Claude's `PreToolUse` from H7's hook chain (plugin API v3 8.6): the
//! driver registers it, asks H7 about each call, and answers the CLI
//! with what H7's hooks said.

use h7_backend_claude::{ClaudeBackend, ClaudeDriver};
use h7_backend_contract::{Backend, EventBody, Precheck};
use h7_backend_runtime::{CliDriver, DriverError, Input, RpcOutbox, SessionStart};
use serde_json::{Value, json};

fn driver() -> ClaudeDriver {
    let backend = ClaudeBackend::new().unwrap();
    let mut d = ClaudeDriver::new(backend.manifest(), &SessionStart::new("claude", "/w")).unwrap();
    d.hello(&mut RpcOutbox::new(false));
    d
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

/// The CLI's `PreToolUse` callback for `Bash` `rm -rf build`, call `tool_use_id`.
fn pre_tool_use(request_id: &str, tool_use_id: &str) -> String {
    json!({"type": "control_request", "request_id": request_id, "request": {
        "subtype": "hook_callback", "callback_id": "h7-PreToolUse",
        "input": {"hook_event_name": "PreToolUse", "tool_name": "Bash",
                  "tool_input": {"command": "rm -rf build"}, "tool_use_id": tool_use_id},
        "tool_use_id": tool_use_id}})
    .to_string()
}

/// What the driver reads of `line`.
fn feed(d: &mut ClaudeDriver, line: &str) -> Vec<EventBody> {
    let events = d.feed(format!("{line}\n").as_bytes());
    events.into_iter().map(|e| e.body).collect()
}

/// The driver's answer to the precheck `request_id`.
fn answer(d: &mut ClaudeDriver, request_id: &str, precheck: Precheck) -> Value {
    let reaction = d
        .input(
            Input::Precheck {
                request_id: request_id.into(),
                precheck,
            },
            &mut RpcOutbox::new(false),
        )
        .unwrap();
    assert_eq!(reaction.lines.len(), 1);
    let v = parse(&reaction.lines[0]);
    assert_eq!(v["type"], "control_response");
    assert_eq!(v["response"]["subtype"], "success");
    assert_eq!(v["response"]["request_id"], request_id);
    v["response"]["response"].clone()
}

#[test]
fn hello_registers_pre_tool_use_for_every_tool() {
    let backend = ClaudeBackend::new().unwrap();
    let mut d = ClaudeDriver::new(backend.manifest(), &SessionStart::new("claude", "/w")).unwrap();
    let lines = d.hello(&mut RpcOutbox::new(false));
    let hooks = &parse(&lines[0])["request"]["hooks"];
    assert_eq!(
        hooks,
        &json!({"PreToolUse": [{"matcher": null, "hookCallbackIds": ["h7-PreToolUse"]}]})
    );
}

#[test]
fn a_deny_from_the_chain_denies_the_call_with_its_reason() {
    let mut d = driver();
    let events = feed(&mut d, &pre_tool_use("cli-1", "toolu_1"));
    assert_eq!(
        events,
        [EventBody::ToolPrecheck {
            request_id: "cli-1".into(),
            tool: "Bash".into(),
            input: json!({"command": "rm -rf build"}),
            tool_use_id: Some("toolu_1".into()),
        }]
    );
    assert!(d.take_lines().is_empty(), "the CLI waits for H7's hooks");
    let got = answer(&mut d, "cli-1", Precheck::Deny("guard: no rm".into()));
    assert_eq!(
        got,
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse",
               "permissionDecision": "deny", "permissionDecisionReason": "guard: no rm"}})
    );
    // Answered once.
    assert!(matches!(
        d.input(
            Input::Precheck {
                request_id: "cli-1".into(),
                precheck: Precheck::Pass,
            },
            &mut RpcOutbox::new(false),
        ),
        Err(DriverError::NoRequest(_))
    ));
}

#[test]
fn an_ask_makes_claude_ask_about_the_same_call() {
    let mut d = driver();
    feed(&mut d, &pre_tool_use("cli-2", "toolu_2"));
    let got = answer(&mut d, "cli-2", Precheck::Ask);
    assert_eq!(
        got["hookSpecificOutput"]["permissionDecision"], "ask",
        "{got}"
    );
    // Claude then asks for approval of the same call: it reaches the gate
    // with the same tool use id, which reuses the chain's verdict.
    let can_use_tool = json!({"type": "control_request", "request_id": "cli-3", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash",
        "input": {"command": "rm -rf build"}, "tool_use_id": "toolu_2"}});
    // The approval opens the turn the precheck did not.
    let events: Vec<_> = feed(&mut d, &can_use_tool.to_string())
        .into_iter()
        .filter(|b| !matches!(b, EventBody::TurnStarted))
        .collect();
    assert_eq!(
        events,
        [EventBody::ApprovalNeeded {
            request_id: "cli-3".into(),
            tool: "Bash".into(),
            input: json!({"command": "rm -rf build"}),
            tool_use_id: Some("toolu_2".into()),
        }]
    );
}

#[test]
fn a_pass_answers_no_change() {
    let mut d = driver();
    feed(&mut d, &pre_tool_use("cli-4", "toolu_4"));
    assert_eq!(answer(&mut d, "cli-4", Precheck::Pass), json!({}));
}

#[test]
fn a_precheck_of_the_lost_chat_is_not_answered_after_a_relaunch() {
    let mut d = driver();
    feed(&mut d, &pre_tool_use("cli-5", "toolu_5"));
    d.relaunched();
    assert!(matches!(
        d.input(
            Input::Precheck {
                request_id: "cli-5".into(),
                precheck: Precheck::Pass,
            },
            &mut RpcOutbox::new(false),
        ),
        Err(DriverError::NoRequest(_))
    ));
}
