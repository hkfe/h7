//! Every message against the JSON the spec shows, both ways.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use h7_protocol::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// `value` serializes to `expected` and `expected` parses back to `value`.
fn check<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(value: T, expected: Value) {
    assert_eq!(serde_json::to_value(&value).unwrap(), expected);
    assert_eq!(serde_json::from_value::<T>(expected).unwrap(), value);
}

#[test]
fn client_messages() {
    use ClientMessage as C;
    check(
        C::Hello {
            id: 1,
            protocol: PROTOCOL,
            client: "h7-tui".into(),
            version: "0.1.0".into(),
            nonce: String::new(),
            min_protocol: None,
            declaration: None,
        },
        json!({"type":"hello","id":1,"protocol":PROTOCOL,"client":"h7-tui","version":"0.1.0"}),
    );
    check(
        C::Hello {
            id: 1,
            protocol: PROTOCOL,
            client: "h7-tui".into(),
            version: "0.1.0".into(),
            nonce: "ab12".into(),
            min_protocol: None,
            declaration: None,
        },
        json!({"type":"hello","id":1,"protocol":PROTOCOL,"client":"h7-tui","version":"0.1.0","nonce":"ab12"}),
    );
    check(
        C::Hello {
            id: 1,
            protocol: 7,
            client: "h7-tui".into(),
            version: "0.3.0".into(),
            nonce: String::new(),
            min_protocol: Some(6),
            declaration: Some(Box::new(ClientDeclaration {
                kind: ClientKind::Tui,
                name: "h7-tui".into(),
                version: "0.3.0".into(),
                platform: Platform {
                    os: "windows".into(),
                    arch: "x86_64".into(),
                    runtime: Some("bun 1.3.4".into()),
                    terminal: None,
                },
                caps: vec!["ui.list".into()],
                instance: "7f3a9c1e7f3a9c1e".into(),
                pid: None,
                label: None,
                view: None,
            })),
        },
        json!({"type":"hello","id":1,"protocol":7,"client":"h7-tui","version":"0.3.0","min_protocol":6,
               "declaration":{"kind":"tui","name":"h7-tui","version":"0.3.0",
                              "platform":{"os":"windows","arch":"x86_64","runtime":"bun 1.3.4"},
                              "caps":["ui.list"],"instance":"7f3a9c1e7f3a9c1e"}}),
    );
    check(
        C::ChatsList {
            id: 2,
            cwd: "/w".into(),
            scope: Scope::Here,
        },
        json!({"type":"chats.list","id":2,"cwd":"/w","scope":"here"}),
    );
    check(
        C::SessionOpen {
            id: 3,
            session_id: None,
            chat_id: None,
            cwd: "/w".into(),
            env: None,
            full: false,
        },
        json!({"type":"session.open","id":3,"cwd":"/w"}),
    );
    check(
        C::SessionOpen {
            id: 3,
            session_id: None,
            chat_id: None,
            cwd: "/w".into(),
            env: Some(BTreeMap::from([("PATH".into(), "/w/bin".into())])),
            full: false,
        },
        json!({"type":"session.open","id":3,"cwd":"/w","env":{"PATH":"/w/bin"}}),
    );
    check(
        C::SessionOpen {
            id: 3,
            session_id: None,
            chat_id: Some("c1".into()),
            cwd: "/w".into(),
            env: None,
            full: false,
        },
        json!({"type":"session.open","id":3,"chat_id":"c1","cwd":"/w"}),
    );
    check(
        C::SessionOpen {
            id: 4,
            session_id: Some("s2-1".into()),
            chat_id: Some("c1".into()),
            cwd: "/w".into(),
            env: None,
            full: false,
        },
        json!({"type":"session.open","id":4,"session_id":"s2-1","chat_id":"c1","cwd":"/w"}),
    );
    check(
        C::SessionOpen {
            id: 5,
            session_id: Some("s2-1".into()),
            chat_id: None,
            cwd: "/w".into(),
            env: None,
            full: true,
        },
        json!({"type":"session.open","id":5,"session_id":"s2-1","cwd":"/w","full":true}),
    );
    // Gone in protocol 5: one `session.open` moves the window.
    assert!(
        serde_json::from_value::<ClientMessage>(
            json!({"type":"session.attach","id":4,"session_id":"s1"})
        )
        .is_err()
    );
    check(
        C::SessionDetach {
            id: 5,
            session_id: "s1".into(),
        },
        json!({"type":"session.detach","id":5,"session_id":"s1"}),
    );
    check(
        C::SessionClose {
            id: 5,
            session_id: "s1".into(),
        },
        json!({"type":"session.close","id":5,"session_id":"s1"}),
    );
    check(
        C::SessionSend {
            id: 6,
            session_id: "s1".into(),
            text: "hi".into(),
            attachments: None,
            send_id: None,
            steer: false,
        },
        json!({"type":"session.send","id":6,"session_id":"s1","text":"hi"}),
    );
    check(
        C::SessionSend {
            id: 6,
            session_id: "s1".into(),
            text: "hi".into(),
            attachments: None,
            send_id: Some("w1-42".into()),
            steer: false,
        },
        json!({"type":"session.send","id":6,"session_id":"s1","text":"hi","send_id":"w1-42"}),
    );
    check(
        C::SessionSend {
            id: 6,
            session_id: "s1".into(),
            text: "also this".into(),
            attachments: None,
            send_id: None,
            steer: true,
        },
        json!({"type":"session.send","id":6,"session_id":"s1","text":"also this","steer":true}),
    );
    check(
        C::SessionSend {
            id: 7,
            session_id: "s1".into(),
            text: "what is in [Image #1]?".into(),
            attachments: Some(vec![Attachment::Image {
                media_type: "image/png".into(),
                data: "iVBORw0K".into(),
            }]),
            send_id: None,
            steer: false,
        },
        json!({"type":"session.send","id":7,"session_id":"s1","text":"what is in [Image #1]?",
               "attachments":[{"kind":"image","media_type":"image/png","data":"iVBORw0K"}]}),
    );
    check(
        C::SessionApprove {
            id: 7,
            session_id: "s1".into(),
            request_id: "r1".into(),
            decision: Decision::Allow,
            input: Some(json!({"a": 1})),
            reason: None,
            scope: None,
        },
        json!({"type":"session.approve","id":7,"session_id":"s1","request_id":"r1",
               "decision":"allow","input":{"a":1}}),
    );
    check(
        C::SessionApprove {
            id: 7,
            session_id: "s1".into(),
            request_id: "r1".into(),
            decision: Decision::Deny,
            input: None,
            reason: Some("no".into()),
            scope: None,
        },
        json!({"type":"session.approve","id":7,"session_id":"s1","request_id":"r1",
               "decision":"deny","reason":"no"}),
    );
    check(
        C::SessionApprove {
            id: 7,
            session_id: "s1".into(),
            request_id: "r1".into(),
            decision: Decision::Always,
            input: None,
            reason: None,
            scope: None,
        },
        json!({"type":"session.approve","id":7,"session_id":"s1","request_id":"r1",
               "decision":"always"}),
    );
    check(
        C::SessionApprove {
            id: 7,
            session_id: "s1".into(),
            request_id: "r1".into(),
            decision: Decision::Always,
            input: None,
            reason: None,
            scope: Some(ApproveScope::Global),
        },
        json!({"type":"session.approve","id":7,"session_id":"s1","request_id":"r1",
               "decision":"always","scope":"global"}),
    );
    check(
        C::SessionAnswer {
            id: 8,
            session_id: "s1".into(),
            request_id: "r2".into(),
            answers: BTreeMap::from([("Which?".into(), "A".into())]),
        },
        json!({"type":"session.answer","id":8,"session_id":"s1","request_id":"r2",
               "answers":{"Which?":"A"}}),
    );
    check(
        C::SessionInterrupt {
            id: 9,
            session_id: "s1".into(),
        },
        json!({"type":"session.interrupt","id":9,"session_id":"s1"}),
    );
    check(
        C::SessionSetModel {
            id: 10,
            session_id: "s1".into(),
            model: "haiku".into(),
        },
        json!({"type":"session.set_model","id":10,"session_id":"s1","model":"haiku"}),
    );
    check(
        C::SessionSetMode {
            id: 11,
            session_id: "s1".into(),
            mode: "plan".into(),
        },
        json!({"type":"session.set_mode","id":11,"session_id":"s1","mode":"plan"}),
    );
    check(
        C::SessionsList { id: 12 },
        json!({"type":"sessions.list","id":12}),
    );
    check(
        C::BackendsList { id: 31 },
        json!({"type":"backends.list","id":31}),
    );
    check(
        C::DebugTap {
            id: 32,
            filter: Some(debug::TapFilter {
                kinds: vec![debug::TapKind::WireIn],
                conns: vec![3],
                client_kinds: vec![ClientKind::Tui],
                sessions: vec!["s1-2".into()],
                types: vec!["session.*".into()],
                include_self: true,
            }),
        },
        json!({"type":"debug.tap","id":32,"filter":{"kinds":["wire_in"],"conns":[3],
               "client_kinds":["tui"],"sessions":["s1-2"],"types":["session.*"],
               "include_self":true}}),
    );
    check(
        C::DebugTap {
            id: 36,
            filter: Some(debug::TapFilter {
                kinds: vec![debug::TapKind::Lock, debug::TapKind::Plugin],
                ..debug::TapFilter::default()
            }),
        },
        json!({"type":"debug.tap","id":36,"filter":{"kinds":["lock","plugin"],"conns":[],
               "client_kinds":[],"sessions":[],"types":[],"include_self":false}}),
    );
    check(
        C::DebugTap {
            id: 33,
            filter: None,
        },
        json!({"type":"debug.tap","id":33}),
    );
    check(
        C::DebugUntap { id: 34 },
        json!({"type":"debug.untap","id":34}),
    );
    check(
        C::DebugState { id: 35 },
        json!({"type":"debug.state","id":35}),
    );
    check(
        C::CommandsList {
            id: 13,
            session_id: None,
            cwd: "/w".into(),
        },
        json!({"type":"commands.list","id":13,"cwd":"/w"}),
    );
    check(
        C::CommandRun {
            id: 14,
            session_id: Some("s1".into()),
            cwd: "/w".into(),
            name: "model".into(),
            args: "haiku".into(),
        },
        json!({"type":"command.run","id":14,"session_id":"s1","cwd":"/w","name":"model",
               "args":"haiku"}),
    );
    check(
        C::UiReply {
            id: 15,
            ui_id: "u1".into(),
            value: Some(2),
        },
        json!({"type":"ui.reply","id":15,"ui_id":"u1","value":2}),
    );
    check(
        C::UiReply {
            id: 15,
            ui_id: "u1".into(),
            value: None,
        },
        json!({"type":"ui.reply","id":15,"ui_id":"u1","value":null}),
    );
    check(
        C::UiFormReply {
            id: 17,
            ui_id: "u2".into(),
            rev: "r1".into(),
            op: FormOp::Save,
            values: BTreeMap::from([
                ("every".to_string(), json!(5)),
                ("id".to_string(), Value::Null),
            ]),
        },
        json!({"type":"ui.form.reply","id":17,"ui_id":"u2","rev":"r1","op":{"kind":"save"},
               "values":{"every":5,"id":null}}),
    );
    check(
        C::UiFormReply {
            id: 18,
            ui_id: "u2".into(),
            rev: "r1".into(),
            op: FormOp::Reset {
                field: "every".into(),
            },
            values: BTreeMap::new(),
        },
        json!({"type":"ui.form.reply","id":18,"ui_id":"u2","rev":"r1",
               "op":{"kind":"reset","field":"every"}}),
    );
    check(
        C::ServerStop { id: 16 },
        json!({"type":"server.stop","id":16}),
    );
    check(
        C::ServerUpdateReady {
            id: 17,
            version: "0.5.1".into(),
        },
        json!({"type":"server.update_ready","id":17,"version":"0.5.1"}),
    );
}

#[test]
fn server_messages() {
    use ServerMessage as S;
    check(
        S::HelloOk {
            id: 1,
            protocol: 2,
            server_version: "0.1.0".into(),
            epoch: 7,
            proof: String::new(),
            conn: None,
            caps: vec![],
            limits: None,
        },
        json!({"type":"hello_ok","id":1,"protocol":2,"server_version":"0.1.0","epoch":7}),
    );
    check(
        S::HelloOk {
            id: 1,
            protocol: 2,
            server_version: "0.1.0".into(),
            epoch: 7,
            proof: "cd34".into(),
            conn: None,
            caps: vec![],
            limits: None,
        },
        json!({"type":"hello_ok","id":1,"protocol":2,"server_version":"0.1.0","epoch":7,"proof":"cd34"}),
    );
    check(
        S::HelloOk {
            id: 1,
            protocol: 7,
            server_version: "0.3.0".into(),
            epoch: 7,
            proof: String::new(),
            conn: Some(17),
            caps: vec!["ui.list".into()],
            limits: Some(Limits {
                max_line: 16,
                backlog: 4,
                max_backlog: 64,
                in_flight: None,
                in_flight_bytes: None,
            }),
        },
        json!({"type":"hello_ok","id":1,"protocol":7,"server_version":"0.3.0","epoch":7,"conn":17,
               "caps":["ui.list"],"limits":{"max_line":16,"backlog":4,"max_backlog":64}}),
    );
    check(
        Limits {
            max_line: 16,
            backlog: 4,
            max_backlog: 64,
            in_flight: Some(64),
            in_flight_bytes: Some(32),
        },
        json!({"max_line":16,"backlog":4,"max_backlog":64,"in_flight":64,"in_flight_bytes":32}),
    );
    check(S::ServerStopping {}, json!({"type":"server_stopping"}));
    check(
        S::UpdateReady {
            version: Some("0.5.1".into()),
        },
        json!({"type":"update_ready","version":"0.5.1"}),
    );
    // No version: the update no longer waits.
    check(
        S::UpdateReady { version: None },
        json!({"type":"update_ready"}),
    );
    check(
        S::Ok {
            id: 7,
            result: json!({}),
        },
        json!({"type":"ok","id":7,"result":{}}),
    );
    check(
        S::Error {
            id: Some(1),
            code: ErrorCode::ProtocolMismatch,
            message: "m".into(),
            retry: false,
            after_ms: None,
            details: None,
        },
        json!({"type":"error","id":1,"code":"protocol_mismatch","message":"m"}),
    );
    check(
        S::Error {
            id: None,
            code: ErrorCode::BadRequest,
            message: "m".into(),
            retry: false,
            after_ms: None,
            details: None,
        },
        json!({"type":"error","code":"bad_request","message":"m"}),
    );
    for (code, name) in [
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::Busy, "busy"),
        (ErrorCode::ClaudeFailed, "claude_failed"),
        (ErrorCode::Internal, "internal"),
        (ErrorCode::Unauthorized, "unauthorized"),
        (ErrorCode::Forbidden, "forbidden"),
        (ErrorCode::Overloaded, "overloaded"),
        (ErrorCode::DeadlineExceeded, "deadline_exceeded"),
        (ErrorCode::Cancelled, "cancelled"),
        (ErrorCode::TooLarge, "too_large"),
        (ErrorCode::Unavailable, "unavailable"),
    ] {
        check(code, json!(name));
    }
    // errors.v2: a hint to try again, and what the code is about.
    check(
        S::Error {
            id: Some(3),
            code: ErrorCode::TooLarge,
            message: "m".into(),
            retry: true,
            after_ms: Some(250),
            details: Some(json!({"limit": 16})),
        },
        json!({"type":"error","id":3,"code":"too_large","message":"m","retry":true,
               "after_ms":250,"details":{"limit":16}}),
    );
    // A code from a newer server decodes, as unknown.
    let later: ErrorCode = serde_json::from_value(json!("a_code_from_later")).unwrap();
    assert_eq!(later, ErrorCode::Unknown);
    for (new, old) in [
        (ErrorCode::Overloaded, ErrorCode::Busy),
        (ErrorCode::DeadlineExceeded, ErrorCode::Busy),
        (ErrorCode::Unavailable, ErrorCode::Busy),
        (ErrorCode::Unauthorized, ErrorCode::BadRequest),
        (ErrorCode::Forbidden, ErrorCode::BadRequest),
        (ErrorCode::Cancelled, ErrorCode::BadRequest),
        (ErrorCode::TooLarge, ErrorCode::BadRequest),
        (ErrorCode::Unknown, ErrorCode::Internal),
        (ErrorCode::NotFound, ErrorCode::NotFound),
    ] {
        assert_eq!(new.older(), old, "{new:?}");
    }
    check(
        S::Event {
            session_id: "s1".into(),
            seq: 42,
            event: Event::TextDelta { text: "…".into() },
        },
        json!({"type":"event","session_id":"s1","seq":42,"event":{"kind":"text_delta","text":"…"}}),
    );
    check(
        S::Ui {
            ui_id: "u1".into(),
            session_id: None,
            piece: UiPiece::Action {
                name: Action::ClearScreen,
                arg: None,
                session_id: None,
                back: None,
            },
        },
        json!({"type":"ui","ui_id":"u1","piece":{"kind":"action","name":"clear_screen"}}),
    );
    check(
        S::ChatsChanged {
            chat: Chat {
                id: "c1".into(),
                title: "Release prep".into(),
                cwd: "/w".into(),
                updated_at: 5,
                pinned: false,
                name: Some("Release prep".into()),
                backend: None,
            },
        },
        json!({"type":"chats_changed","chat":{"id":"c1","title":"Release prep","cwd":"/w",
               "updated_at":5,"pinned":false,"name":"Release prep"}}),
    );
    check(
        S::Transcript {
            id: 4,
            session_id: "s1".into(),
            events: vec![Event::User {
                text: "hi".into(),
                send_id: None,
                context: vec![],
            }],
            last: true,
        },
        json!({"type":"transcript","id":4,"session_id":"s1",
               "events":[{"kind":"user","text":"hi"}],"last":true}),
    );
    check(
        S::Tap {
            record: debug::TapRecord {
                ts_us: 7,
                kind: debug::TapKind::WireOut,
                conn: Some(2),
                client_kind: Some(ClientKind::Qa),
                session: None,
                bytes: Some(40),
                sensitive: true,
                body: json!({"type":"ok","id":1,"result":{}}),
            },
        },
        json!({"type":"tap","record":{"ts_us":7,"kind":"wire_out","conn":2,"client_kind":"qa",
               "bytes":40,"sensitive":true,"body":{"type":"ok","id":1,"result":{}}}}),
    );
    check(
        S::Tap {
            record: debug::TapRecord {
                ts_us: 8,
                kind: debug::TapKind::Lock,
                conn: None,
                client_kind: None,
                session: None,
                bytes: None,
                sensitive: false,
                body: json!({"type":"lock.held","lock":"hub.state",
                             "site":"server/h7-server/src/hub.rs:1363",
                             "wait_ns":1200,"hold_ns":45000}),
            },
        },
        json!({"type":"tap","record":{"ts_us":8,"kind":"lock","sensitive":false,
               "body":{"type":"lock.held","lock":"hub.state",
                       "site":"server/h7-server/src/hub.rs:1363",
                       "wait_ns":1200,"hold_ns":45000}}}),
    );
}

#[test]
fn events() {
    check(
        Event::Started {
            session_id: "c1".into(),
            model: "m".into(),
            cwd: "/w".into(),
            tools: vec!["Bash".into()],
            mcp_servers: vec![],
            slash_commands: vec!["review".into()],
        },
        json!({"kind":"started","session_id":"c1","model":"m","cwd":"/w","tools":["Bash"],
               "mcp_servers":[],"slash_commands":["review"]}),
    );
    check(
        Event::User {
            text: "hi".into(),
            send_id: None,
            context: vec![],
        },
        json!({"kind":"user","text":"hi"}),
    );
    check(
        Event::ThinkingDelta { text: "t".into() },
        json!({"kind":"thinking_delta","text":"t"}),
    );
    check(
        Event::Text { text: "a".into() },
        json!({"kind":"text","text":"a"}),
    );
    check(
        Event::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            view: None,
        },
        json!({"kind":"tool_call","id":"t1","name":"Bash","input":{"command":"ls"}}),
    );
    check(
        Event::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            view: Some(ToolView {
                kind: ToolKind::Run,
                verb: "Run".into(),
                target: "ls".into(),
                summary: "Run ls".into(),
            }),
        },
        json!({"kind":"tool_call","id":"t1","name":"Bash","input":{"command":"ls"},
               "view":{"kind":"run","verb":"Run","target":"ls","summary":"Run ls"}}),
    );
    check(
        Event::ToolResult {
            id: "t1".into(),
            output: "x".into(),
            is_error: false,
        },
        json!({"kind":"tool_result","id":"t1","output":"x","is_error":false}),
    );
    check(
        Event::Thinking {
            id: "t1".into(),
            text: String::new(),
            duration_ms: Some(4200),
        },
        json!({"kind":"thinking","id":"t1","text":"","duration_ms":4200}),
    );
    check(
        Event::Usage {
            output_tokens: 1200,
        },
        json!({"kind":"usage","output_tokens":1200}),
    );
    check(
        Event::ToolOutput {
            id: "x".into(),
            text: "ok".into(),
        },
        json!({"kind":"tool_output","id":"x","text":"ok"}),
    );
    check(
        Event::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Write".into(),
            input: json!({}),
            view: None,
            always: None,
            always_scopes: None,
            agent_id: None,
            tool_use_id: None,
            cut: false,
        },
        json!({"kind":"approval_needed","request_id":"r1","tool":"Write","input":{}}),
    );
    check(
        Event::ApprovalNeeded {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: json!({"command": "psql -f x.sql"}),
            view: Some(ToolView {
                kind: ToolKind::Run,
                verb: "Run".into(),
                target: "psql -f x.sql".into(),
                summary: "Run psql -f x.sql".into(),
            }),
            always: Some("psql".into()),
            always_scopes: Some(vec![ApproveScope::Session, ApproveScope::Folder]),
            agent_id: Some("toolu_t".into()),
            tool_use_id: Some("toolu_b".into()),
            cut: true,
        },
        json!({"kind":"approval_needed","request_id":"r1","tool":"Bash",
               "input":{"command":"psql -f x.sql"},
               "view":{"kind":"run","verb":"Run","target":"psql -f x.sql","summary":"Run psql -f x.sql"},
               "always":"psql",
               "always_scopes":["session","folder"],"agent_id":"toolu_t",
               "tool_use_id":"toolu_b","cut":true}),
    );
    check(
        Event::Question {
            request_id: "r2".into(),
            questions: vec![Question {
                question: "Which?".into(),
                header: "H".into(),
                multi_select: false,
                options: vec![QuestionOption {
                    label: "A".into(),
                    description: "d".into(),
                }],
            }],
            agent_id: None,
            tool_use_id: None,
            cut: false,
        },
        json!({"kind":"question","request_id":"r2","questions":[{"question":"Which?","header":"H",
               "multi_select":false,"options":[{"label":"A","description":"d"}]}]}),
    );
    let agent = Agent {
        id: "toolu_t".into(),
        n: 1,
        name: "audit".into(),
        kind: String::new(),
        state: AgentState::Waiting,
        action: Some("Bash cargo test".into()),
        started_at: 5,
        ended_at: None,
        tools: 2,
        tokens: 90,
        todos: vec![Todo {
            content: "read".into(),
            status: "completed".into(),
            active_form: None,
        }],
        result: None,
        todo: None,
        parent: None,
    };
    check(
        Event::Agent {
            agent: agent.clone(),
        },
        json!({"kind":"agent","agent":{"id":"toolu_t","n":1,"name":"audit","kind":"","state":"waiting",
               "action":"Bash cargo test","started_at":5,"tools":2,"tokens":90,
               "todos":[{"content":"read","status":"completed"}]}}),
    );
    check(
        Event::Agent {
            agent: Agent {
                parent: Some("toolu_p".into()),
                ..agent.clone()
            },
        },
        json!({"kind":"agent","agent":{"id":"toolu_t","n":1,"name":"audit","kind":"","state":"waiting",
               "action":"Bash cargo test","started_at":5,"tools":2,"tokens":90,
               "todos":[{"content":"read","status":"completed"}],"parent":"toolu_p"}}),
    );
    check(
        Event::AgentEvent {
            agent_id: "toolu_t".into(),
            index: 3,
            event: Box::new(Event::Text { text: "hi".into() }),
        },
        json!({"kind":"agent_event","agent_id":"toolu_t","index":3,"event":{"kind":"text","text":"hi"}}),
    );
    check(
        Event::Todos { todos: vec![] },
        json!({"kind":"todos","todos":[]}),
    );
    check(
        Event::Goal {
            condition: "tests pass".into(),
            state: GoalState::Unmet,
            reason: Some("one fails".into()),
        },
        json!({"kind":"goal","condition":"tests pass","state":"unmet","reason":"one fails"}),
    );
    check(
        Event::Goal {
            condition: "tests pass".into(),
            state: GoalState::Met,
            reason: None,
        },
        json!({"kind":"goal","condition":"tests pass","state":"met"}),
    );
    check(
        Event::ApprovalCancelled {
            request_id: "r1".into(),
        },
        json!({"kind":"approval_cancelled","request_id":"r1"}),
    );
    check(
        Event::ApprovalResolved {
            request_id: "r1".into(),
        },
        json!({"kind":"approval_resolved","request_id":"r1"}),
    );
    check(
        Event::TurnEnded {
            usage: json!({"output_tokens": 3}),
            cost_usd: 0.5,
            duration_ms: 10,
            context_used: 100,
            context_window: 200,
            is_error: false,
        },
        json!({"kind":"turn_ended","usage":{"output_tokens":3},"cost_usd":0.5,"duration_ms":10,
               "context_used":100,"context_window":200}),
    );
    check(
        Event::TurnEnded {
            usage: json!({}),
            cost_usd: 0.5,
            duration_ms: 10,
            context_used: 100,
            context_window: 200,
            is_error: true,
        },
        json!({"kind":"turn_ended","usage":{},"cost_usd":0.5,"duration_ms":10,
               "context_used":100,"context_window":200,"is_error":true}),
    );
    check(
        Event::Status {
            model: Some("m".into()),
            mode: "default".into(),
            effort: Some("high".into()),
            busy: true,
        },
        json!({"kind":"status","model":"m","mode":"default","effort":"high","busy":true}),
    );
    check(
        Event::Ended {
            reason: "exit".into(),
        },
        json!({"kind":"ended","reason":"exit"}),
    );
    check(
        Event::Notice {
            text: "n".into(),
            level: Level::Warn,
        },
        json!({"kind":"notice","text":"n","level":"warn"}),
    );
}

#[test]
fn ui_pieces() {
    check(
        UiPiece::Status {
            key: "cost".into(),
            text: "$1".into(),
            style: Some(Style {
                fg: Some("green".into()),
                bold: Some(true),
                ..Style::default()
            }),
            spans: None,
            slot: None,
        },
        json!({"kind":"status","key":"cost","text":"$1","style":{"fg":"green","bold":true}}),
    );
    check(
        UiPiece::Notice {
            text: "n".into(),
            level: Level::Info,
        },
        json!({"kind":"notice","text":"n","level":"info"}),
    );
    check(
        UiPiece::Pick {
            title: "T".into(),
            options: vec![
                PickOption {
                    label: "a".into(),
                    description: None,
                    current: None,
                },
                PickOption {
                    label: "b".into(),
                    description: Some("d".into()),
                    current: Some(true),
                },
            ],
        },
        json!({"kind":"pick","title":"T","options":[{"label":"a"},{"label":"b","description":"d","current":true}]}),
    );
    check(
        UiPiece::Panel {
            key: "p".into(),
            title: "P".into(),
            lines: vec![vec![Span {
                text: "x".into(),
                style: Some(Style {
                    dim: Some(true),
                    italic: Some(true),
                    fg: Some("accent".into()),
                    ..Style::default()
                }),
            }]],
        },
        json!({"kind":"panel","key":"p","title":"P",
               "lines":[[{"text":"x","style":{"fg":"accent","dim":true,"italic":true}}]]}),
    );
    check(
        UiPiece::Status {
            key: "s".into(),
            text: "2/5 tasks".into(),
            style: None,
            spans: Some(vec![Span {
                text: "⠹".into(),
                style: Some(Style {
                    fg: Some("#ff8f40".into()),
                    bg: Some("head_bg".into()),
                    underline: Some(true),
                    spin: Some(true),
                    ..Style::default()
                }),
            }]),
            slot: Some(Slot::Top),
        },
        json!({"kind":"status","key":"s","text":"2/5 tasks","spans":[{"text":"⠹",
               "style":{"fg":"#ff8f40","bg":"head_bg","underline":true,"spin":true}}],
               "slot":"top"}),
    );
    check(
        UiPiece::Action {
            name: Action::OpenAgent,
            arg: Some("toolu_1".into()),
            session_id: None,
            back: None,
        },
        json!({"kind":"action","name":"open_agent","arg":"toolu_1"}),
    );
    check(
        UiPiece::Theme {
            name: "ember".into(),
            colors: [("accent".to_string(), "#ff8f40".to_string())].into(),
        },
        json!({"kind":"theme","name":"ember","colors":{"accent":"#ff8f40"}}),
    );
    check(
        UiPiece::Keys {
            bindings: vec![
                KeyBinding {
                    key: "idle".into(),
                    description: "screensaver".into(),
                    after_ms: Some(300000),
                    action: None,
                },
                KeyBinding {
                    key: "ctrl+space t".into(),
                    description: "threads".into(),
                    after_ms: None,
                    action: Some("agents.threads".into()),
                },
            ],
        },
        json!({"kind":"keys","bindings":[
            {"key":"idle","description":"screensaver","after_ms":300000},
            {"key":"ctrl+space t","description":"threads","action":"agents.threads"}
        ]}),
    );
    check(
        UiPiece::Screen {
            key: "agents".into(),
            lines: vec![],
            view: Some(ScreenView {
                agent_id: "toolu_1".into(),
            }),
            hint: None,
            tick_ms: Some(330),
            transition: Some(Transition {
                kind: TransitionKind::Dissolve,
                ms: 330,
                ease: Some("standard".into()),
                first_only: None,
            }),
        },
        json!({"kind":"screen","key":"agents","lines":[],"view":{"agent_id":"toolu_1"},"tick_ms":330,
               "transition":{"kind":"dissolve","ms":330,"ease":"standard"}}),
    );
    check(
        UiPiece::Popup {
            key: "tasks".into(),
            title: "tasks".into(),
            right: None,
            footer: Some("esc".into()),
            lines: vec![],
            width: Some(76),
            transition: None,
        },
        json!({"kind":"popup","key":"tasks","title":"tasks","footer":"esc","lines":[],"width":76}),
    );
    check(
        UiPiece::Close {
            key: "tasks".into(),
        },
        json!({"kind":"close","key":"tasks"}),
    );
    check(
        UiPiece::Label {
            target: "t1".into(),
            text: "argv".into(),
            style: None,
        },
        json!({"kind":"label","target":"t1","text":"argv"}),
    );
    let sweep = Anim {
        kind: Some(AnimKind::Sweep),
        ms: Some(2200),
        ease: Some("sine".into()),
        looping: Some(true),
        delay_ms: Some(3800),
        to: Some("forge_light".into()),
        strength: Some(0.9),
        width: Some(4),
        ..Anim::default()
    };
    check(
        UiPiece::Motion {
            tokens: BTreeMap::from([("fast".into(), 120), ("normal".into(), 240)]),
            easings: BTreeMap::from([("standard".into(), [0.4, 0.0, 0.2, 1.0])]),
            presets: BTreeMap::from([("ember_sweep".into(), sweep)]),
            reduced: false,
            fps: Some(60),
        },
        json!({"kind":"motion","tokens":{"fast":120,"normal":240},"easings":{"standard":[0.4,0.0,0.2,1.0]},
               "presets":{"ember_sweep":{"kind":"sweep","ms":2200,"ease":"sine","loop":true,"delay_ms":3800,
                                         "to":"forge_light","strength":0.9,"width":4}},
               "reduced":false,"fps":60}),
    );
    check(
        Span {
            text: "⠋".into(),
            style: Some(Style {
                fg: Some("agent".into()),
                anim: Some(Anim {
                    preset: Some("spinner".into()),
                    frames: Some(vec!["a".into(), "b".into()]),
                    ..Anim::default()
                }),
                ..Style::default()
            }),
        },
        json!({"text":"⠋","style":{"fg":"agent","anim":{"preset":"spinner","frames":["a","b"]}}}),
    );
    check(
        ClientMessage::UiKey {
            id: 3,
            session_id: None,
            cwd: "/w".into(),
            key: "tick".into(),
            view: Some("saver".into()),
            columns: 80,
            rows: 24,
            row: None,
        },
        json!({"type":"ui.key","id":3,"cwd":"/w","key":"tick","view":"saver","columns":80,"rows":24}),
    );
    check(
        ClientMessage::UiLoad {
            id: 4,
            cwd: "/w".into(),
        },
        json!({"type":"ui.load","id":4,"cwd":"/w"}),
    );
    check(UiKeyResult { handled: true }, json!({"handled":true}));
    for (action, name) in [
        (Action::OpenAgent, "open_agent"),
        (Action::Resume, "resume"),
        (Action::Help, "help"),
        (Action::Quit, "quit"),
        (Action::Compose, "compose"),
        (Action::Toast, "toast"),
    ] {
        check(action, json!(name));
    }
}

// A pick answered in one window is withdrawn from the others by its id.
#[test]
fn answered_serialises_as_type_answered() {
    check(
        UiPiece::Answered {
            ui_id: "ui-7".into(),
        },
        json!({"kind":"answered","ui_id":"ui-7"}),
    );
    check(
        ServerMessage::Ui {
            ui_id: "ui-8".into(),
            session_id: Some("s1".into()),
            piece: UiPiece::Answered {
                ui_id: "ui-7".into(),
            },
        },
        json!({"type":"ui","ui_id":"ui-8","session_id":"s1","piece":{"kind":"answered","ui_id":"ui-7"}}),
    );
}

#[test]
fn shapes_and_results() {
    check(
        SendResult {
            send_id: "w1-42".into(),
            state: SendState::Accepted,
            duplicate: false,
        },
        json!({"send_id":"w1-42","state":"accepted"}),
    );
    check(
        SendResult {
            send_id: "w1-42".into(),
            state: SendState::Unknown,
            duplicate: true,
        },
        json!({"send_id":"w1-42","state":"unknown","duplicate":true}),
    );
    for (state, name) in [
        (SendState::Sending, "sending"),
        (SendState::Queued, "queued"),
        (SendState::Interrupted, "interrupted"),
        (SendState::Withdrawn, "withdrawn"),
    ] {
        assert_eq!(serde_json::to_value(state).unwrap(), json!(name));
    }
    let chat = Chat {
        id: "c1".into(),
        title: "T".into(),
        cwd: "/w".into(),
        updated_at: 1_700_000_000_000,
        pinned: true,
        name: Some("T".into()),
        backend: None,
    };
    let codex = BackendTag {
        id: "codex".into(),
        name: "Codex".into(),
    };
    check(
        Chat {
            backend: Some(codex.clone()),
            ..chat.clone()
        },
        json!({"id":"c1","title":"T","cwd":"/w","updated_at":1_700_000_000_000u64,"pinned":true,
               "name":"T","backend":{"id":"codex","name":"Codex"}}),
    );
    check(
        SessionInfo {
            session_id: "s1".into(),
            cwd: "/w".into(),
            mode: "default".into(),
            backend: Some(codex),
            may_bypass: Some(false),
            ..SessionInfo::default()
        },
        json!({"session_id":"s1","rev":0,"title":"","pinned":false,"cwd":"/w","mode":"default",
               "may_bypass":false,"busy":false,"waiting":false,"attached_clients":0,
               "backend":{"id":"codex","name":"Codex"}}),
    );
    check(
        ChatsListResult {
            chats: vec![chat.clone()],
        },
        json!({"chats":[{"id":"c1","title":"T","cwd":"/w","updated_at":1_700_000_000_000u64,
               "pinned":true,"name":"T"}]}),
    );
    check(
        BackendsListResult {
            backends: vec![
                BackendEntry {
                    id: "claude".into(),
                    name: "Claude Code".into(),
                    enabled: true,
                    experimental: false,
                    why: None,
                },
                BackendEntry {
                    id: "codex".into(),
                    name: "Codex CLI".into(),
                    enabled: false,
                    experimental: true,
                    why: Some("off".into()),
                },
            ],
        },
        json!({"backends":[
            {"id":"claude","name":"Claude Code","enabled":true,"experimental":false},
            {"id":"codex","name":"Codex CLI","enabled":false,"experimental":true,"why":"off"}]}),
    );
    let session = SessionInfo {
        session_id: "s1".into(),
        chat_id: None,
        cwd: "/w".into(),
        model: None,
        mode: "default".into(),
        busy: false,
        waiting: false,
        attached_clients: 1,
        ..SessionInfo::default()
    };
    check(
        SessionResult {
            session: session.clone(),
            transcript: vec![Event::User {
                text: "hi".into(),
                send_id: None,
                context: vec![],
            }],
            more: false,
            seq: 7,
        },
        json!({"session":{"session_id":"s1","rev":0,"title":"","pinned":false,"cwd":"/w",
               "mode":"default","busy":false,"waiting":false,"attached_clients":1},"transcript":[{"kind":"user","text":"hi"}],
               "more":false,"seq":7}),
    );
    check(
        ServerMessage::SessionsChanged {
            sessions: vec![session.clone()],
            removed: vec!["s2".into()],
            full: false,
        },
        json!({"type":"sessions_changed","sessions":[{"session_id":"s1","rev":0,"title":"",
               "pinned":false,"cwd":"/w","mode":"default","busy":false,"waiting":false,
               "attached_clients":1}],"removed":["s2"]}),
    );
    check(
        ServerMessage::SessionsChanged {
            sessions: vec![],
            removed: vec![],
            full: true,
        },
        json!({"type":"sessions_changed","sessions":[],"full":true}),
    );
    check(
        Event::SessionUpdated {
            session: Box::new(SessionInfo {
                rev: 3,
                chat_id: Some("c1".into()),
                title: "Release prep".into(),
                name: Some("Release prep".into()),
                pinned: true,
                effort: Some("high".into()),
                ..session.clone()
            }),
        },
        json!({"kind":"session_updated","session":{"session_id":"s1","rev":3,"chat_id":"c1",
               "title":"Release prep","name":"Release prep","pinned":true,"cwd":"/w",
               "mode":"default","effort":"high","busy":false,"waiting":false,
               "attached_clients":1}}),
    );
    // A background session a plugin started.
    check(
        Event::SessionUpdated {
            session: Box::new(SessionInfo {
                background: Some(h7_protocol::Background {
                    by: "dispatch".into(),
                    name: "dispatch #7".into(),
                    started_at: 5,
                    action: Some("Bash cargo test".into()),
                    tools: 2,
                    ended: false,
                }),
                ..session.clone()
            }),
        },
        json!({"kind":"session_updated","session":{"session_id":"s1","rev":0,"title":"",
               "pinned":false,"cwd":"/w","mode":"default","busy":false,"waiting":false,
               "attached_clients":1,"background":{"by":"dispatch","name":"dispatch #7",
               "started_at":5,"action":"Bash cargo test","tools":2,"ended":false}}}),
    );
    check(
        SessionsListResult {
            sessions: vec![session],
        },
        json!({"sessions":[{"session_id":"s1","rev":0,"title":"","pinned":false,"cwd":"/w",
               "mode":"default","busy":false,"waiting":false,"attached_clients":1}]}),
    );
    check(
        CommandsListResult {
            commands: vec![Command {
                name: "hello".into(),
                description: "d".into(),
                source: Source::Script,
                detail: Some("hello.luau".into()),
                runs: true,
                sends: None,
            }],
        },
        json!({"commands":[{"name":"hello","description":"d","source":"script",
               "detail":"hello.luau","runs":true}]}),
    );
    check(
        CommandsListResult {
            commands: vec![Command {
                name: "claude:usage".into(),
                description: "d".into(),
                source: Source::Claude,
                detail: None,
                runs: true,
                sends: Some("usage".into()),
            }],
        },
        json!({"commands":[{"name":"claude:usage","description":"d","source":"claude",
               "runs":true,"sends":"usage"}]}),
    );
    for (source, name) in [
        (Source::H7, "h7"),
        (Source::Claude, "claude"),
        (Source::User, "user"),
        (Source::Project, "project"),
        (Source::Skill, "skill"),
        (Source::Plugin, "plugin"),
    ] {
        check(source, json!(name));
    }
    check(
        CommandRunResult { handled: false },
        json!({"handled": false}),
    );
}

#[test]
fn unknown_fields_are_ignored_and_a_missing_reply_value_is_null() {
    let message: ClientMessage =
        serde_json::from_value(json!({"type":"ui.reply","id":1,"ui_id":"u","extra":true})).unwrap();
    assert_eq!(
        message,
        ClientMessage::UiReply {
            id: 1,
            ui_id: "u".into(),
            value: None
        }
    );
    assert_eq!(message.id(), 1);
}

#[test]
fn an_unknown_tool_kind_reads_as_other() {
    let kind: ToolKind = serde_json::from_value(json!("teleport")).unwrap();
    assert_eq!(kind, ToolKind::Other);
}

#[test]
fn the_queue_its_changes_and_its_items() {
    use ClientMessage as C;
    let change = |id, item: &str, rev, op| C::SessionQueue {
        id,
        session_id: "s1-2".into(),
        item: item.into(),
        rev,
        op,
    };
    check(
        change(40, "q1", 2, QueueOp::Edit { text: "new".into() }),
        json!({"type":"session.queue","id":40,"session_id":"s1-2","item":"q1","rev":2,
               "op":{"kind":"edit","text":"new"}}),
    );
    check(
        change(41, "q1", 3, QueueOp::Withdraw),
        json!({"type":"session.queue","id":41,"session_id":"s1-2","item":"q1","rev":3,
               "op":{"kind":"withdraw"}}),
    );
    check(
        change(42, "q2", 1, QueueOp::Move { to: 0 }),
        json!({"type":"session.queue","id":42,"session_id":"s1-2","item":"q2","rev":1,
               "op":{"kind":"move","to":0}}),
    );
    check(
        change(43, "q2", 1, QueueOp::SendNow),
        json!({"type":"session.queue","id":43,"session_id":"s1-2","item":"q2","rev":1,
               "op":{"kind":"send_now"}}),
    );
    assert_eq!(change(44, "q1", 1, QueueOp::SendNow).id(), 44);
    check(
        change(45, "q2", 1, QueueOp::Get),
        json!({"type":"session.queue","id":45,"session_id":"s1-2","item":"q2","rev":1,
               "op":{"kind":"get"}}),
    );
    check(
        QueueGetResult {
            rev: 1,
            text: "see the picture".into(),
            attachments: vec![Attachment::Image {
                media_type: "image/png".into(),
                data: "AAAA".into(),
            }],
        },
        json!({"rev":1,"text":"see the picture",
               "attachments":[{"kind":"image","media_type":"image/png","data":"AAAA"}]}),
    );
    check(
        QueueGetResult {
            rev: 2,
            text: "plain".into(),
            attachments: Vec::new(),
        },
        json!({"rev":2,"text":"plain"}),
    );

    let session = SessionInfo {
        session_id: "s1".into(),
        cwd: "/w".into(),
        mode: "default".into(),
        queued: vec![
            Queued {
                id: "q1".into(),
                rev: 2,
                text: "after this".into(),
                images: 0,
                cut: false,
                waits: false,
            },
            Queued {
                id: "q3".into(),
                rev: 1,
                text: "see the picture".into(),
                images: 2,
                cut: true,
                waits: true,
            },
        ],
        ..SessionInfo::default()
    };
    check(
        session,
        json!({"session_id":"s1","rev":0,"title":"","pinned":false,"cwd":"/w",
               "mode":"default","busy":false,"waiting":false,"attached_clients":0,
               "queued":[{"id":"q1","rev":2,"text":"after this"},
                         {"id":"q3","rev":1,"text":"see the picture","images":2,"cut":true,
                          "waits":true}]}),
    );
    // A record from a server before the queue has none.
    let old: SessionInfo = serde_json::from_value(json!({"session_id":"s1","cwd":"/w",
        "mode":"default","busy":false,"attached_clients":0}))
    .unwrap();
    assert!(old.queued.is_empty());
}

#[test]
fn view_messages() {
    use h7_protocol::view::{EventKind, Node, Op, Surface};
    let tree = Node::new("Row").child(
        Node::new("Text")
            .key("branch")
            .prop("text", json!("main"))
            .prop("color", json!("accent")),
    );
    let wire = json!({"t":"Row","p":{},"c":[{"t":"Text","k":"branch","p":{"color":"accent","text":"main"}}]});
    check(tree.clone(), wire.clone());
    // `p` and `c` may be left out.
    let bare: Node = serde_json::from_value(json!({"t":"Spacer"})).unwrap();
    assert_eq!(bare, Node::new("Spacer"));

    check(
        ServerMessage::ViewMount {
            view: "git/branch#w3".into(),
            window: 3,
            surface: Surface::Segment {
                bar: "top".into(),
                order: 100,
            },
            rev: 1,
            tree: tree.clone(),
        },
        json!({"type":"view.mount","view":"git/branch#w3","window":3,
               "surface":{"kind":"segment","bar":"top","order":100},"rev":1,"tree":wire}),
    );
    let node = Node::new("Badge").prop("text", json!("3"));
    check(
        ServerMessage::ViewPatch {
            view: "git/branch#w3".into(),
            rev: 2,
            ops: vec![
                Op::Set {
                    path: vec![0, 2],
                    props: [("text".to_string(), json!("main ●3"))].into(),
                },
                Op::Insert {
                    path: vec![1],
                    index: 4,
                    node: node.clone(),
                },
                Op::Remove { path: vec![1, 4] },
                Op::Move {
                    path: vec![1],
                    from: 2,
                    to: 0,
                },
                Op::Replace {
                    path: vec![0],
                    node: node.clone(),
                },
            ],
            surface: None,
        },
        json!({"type":"view.patch","view":"git/branch#w3","rev":2,"ops":[
            {"op":"set","path":[0,2],"props":{"text":"main ●3"}},
            {"op":"insert","path":[1],"index":4,"node":{"t":"Badge","p":{"text":"3"}}},
            {"op":"remove","path":[1,4]},
            {"op":"move","path":[1],"from":2,"to":0},
            {"op":"replace","path":[0],"node":{"t":"Badge","p":{"text":"3"}}}]}),
    );
    // A new surface alone: a float's title changed, no node moved.
    check(
        ServerMessage::ViewPatch {
            view: "git/log#w3".into(),
            rev: 3,
            ops: vec![],
            surface: Some(Surface::Screen {
                title: Some("Log (2)".into()),
                keys: Vec::new(),
            }),
        },
        json!({"type":"view.patch","view":"git/log#w3","rev":3,"ops":[],
               "surface":{"kind":"screen","title":"Log (2)"}}),
    );
    check(
        ServerMessage::ViewUnmount {
            view: "git/branch#w3".into(),
        },
        json!({"type":"view.unmount","view":"git/branch#w3"}),
    );
    for (surface, wire) in [
        (
            Surface::Decoration {
                session_id: "s1".into(),
                row: "e12".into(),
                place: "below".into(),
            },
            json!({"kind":"decoration","session_id":"s1","row":"e12","place":"below"}),
        ),
        (
            Surface::Row {
                session_id: "s1".into(),
                after: Some("e12".into()),
            },
            json!({"kind":"row","session_id":"s1","after":"e12"}),
        ),
        (
            Surface::Split {
                side: "right".into(),
                size: Some(40.0),
                min_columns: None,
                title: None,
            },
            json!({"kind":"split","side":"right","size":40.0}),
        ),
        // A fraction of the window, and a float below 100 columns.
        (
            Surface::Split {
                side: "bottom".into(),
                size: Some(0.3),
                min_columns: Some(100),
                title: Some("Log".into()),
            },
            json!({"kind":"split","side":"bottom","size":0.3,"min_columns":100,"title":"Log"}),
        ),
        (
            Surface::Float {
                anchor: None,
                width: None,
                height: None,
                title: Some("Agents".into()),
                right: None,
                footer: None,
                focus: true,
                keys: Vec::new(),
            },
            json!({"kind":"float","title":"Agents","focus":true}),
        ),
        (
            Surface::Float {
                anchor: Some("bottom-right".into()),
                width: Some(60),
                height: Some(12),
                title: Some("Agents".into()),
                right: Some("3 running".into()),
                footer: Some("esc closes".into()),
                focus: false,
                keys: vec!["r".into(), "enter".into()],
            },
            json!({"kind":"float","anchor":"bottom-right","width":60,"height":12,
                   "title":"Agents","right":"3 running","footer":"esc closes","focus":false,
                   "keys":["r","enter"]}),
        ),
        (
            Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
            json!({"kind":"screen"}),
        ),
        (
            Surface::Screen {
                title: Some("usage".into()),
                keys: vec!["tab".into(), "r".into()],
            },
            json!({"kind":"screen","title":"usage","keys":["tab","r"]}),
        ),
    ] {
        check(surface, wire);
    }
    // A surface kind from a newer server is read, not refused.
    let newer: Surface = serde_json::from_value(json!({"kind":"hologram","depth":3})).unwrap();
    assert_eq!(newer, Surface::Other);

    check(
        ClientMessage::ViewEvent {
            id: 4,
            view: "git/branch#w3".into(),
            node: vec![1, 2],
            event: EventKind::Select,
            value: Some(json!(2)),
            rev: 7,
        },
        json!({"type":"view.event","id":4,"view":"git/branch#w3","node":[1,2],
               "event":"select","value":2,"rev":7}),
    );
    check(
        ClientMessage::ViewEvent {
            id: 5,
            view: "v".into(),
            node: vec![],
            event: EventKind::Activate,
            value: None,
            rev: 1,
        },
        json!({"type":"view.event","id":5,"view":"v","node":[],"event":"activate","rev":1}),
    );
    // `value: null` and no `value` are the same: no value (a `change`
    // without one clears the field), written without one.
    let cleared = |value: Option<Value>| {
        let mut event = json!({"type":"view.event","id":9,"view":"v","node":[0],
                               "event":"change","rev":2});
        if let Some(value) = value {
            event["value"] = value;
        }
        serde_json::from_value::<ClientMessage>(event).unwrap()
    };
    assert_eq!(cleared(Some(Value::Null)), cleared(None));
    let ClientMessage::ViewEvent { value, .. } = cleared(Some(Value::Null)) else {
        unreachable!()
    };
    assert_eq!(value, None);
    assert!(
        serde_json::to_value(cleared(Some(Value::Null)))
            .unwrap()
            .get("value")
            .is_none()
    );
    for (kind, name) in [
        (EventKind::Activate, "activate"),
        (EventKind::Select, "select"),
        (EventKind::Toggle, "toggle"),
        (EventKind::Submit, "submit"),
        (EventKind::Change, "change"),
        (EventKind::Key, "key"),
    ] {
        check(kind, json!(name));
    }
    check(
        ClientMessage::ViewResync {
            id: 6,
            view: "v".into(),
        },
        json!({"type":"view.resync","id":6,"view":"v"}),
    );
    assert_eq!(
        serde_json::from_value::<ClientMessage>(json!({"type":"view.resync","id":6,"view":"v"}))
            .unwrap()
            .id(),
        6
    );
    // A key path is not a node: keys are free text, so `a/b` or `2` would
    // read as another node.
    assert!(
        serde_json::from_value::<ClientMessage>(json!({"type":"view.event","id":7,"view":"v",
            "node":"a/b","event":"activate","rev":1}))
        .is_err()
    );
    let size = ClientMessage::ViewSize {
        id: 8,
        window: 3,
        columns: 120,
        rows: 40,
    };
    assert_eq!(size.id(), 8);
    check(
        size,
        json!({"type":"view.size","id":8,"window":3,"columns":120,"rows":40}),
    );
}

/// Context chips (`chips`): the list a window shows, the user's remove,
/// and the sources a user message carries. An older message without
/// `context` still parses.
#[test]
fn chips() {
    let chip = Chip {
        id: 3,
        plugin: "git".into(),
        title: "PR #212 · 2 failing checks".into(),
        body: "error: tail".into(),
        kind: "log".into(),
        sticky: false,
    };
    check(
        ServerMessage::Chips {
            session_id: "s1".into(),
            chips: vec![chip],
        },
        json!({"type":"chips","session_id":"s1","chips":[{"id":3,"plugin":"git",
               "title":"PR #212 · 2 failing checks","body":"error: tail","kind":"log",
               "sticky":false}]}),
    );
    check(
        ServerMessage::Chips {
            session_id: "s1".into(),
            chips: vec![],
        },
        json!({"type":"chips","session_id":"s1","chips":[]}),
    );
    check(
        ClientMessage::SessionChipRemove {
            id: 9,
            session_id: "s1".into(),
            chip: 3,
        },
        json!({"type":"session.chip_remove","id":9,"session_id":"s1","chip":3}),
    );
    assert_eq!(
        ClientMessage::SessionChipRemove {
            id: 9,
            session_id: "s1".into(),
            chip: 3
        }
        .id(),
        9
    );
    let text = "<context source=\"git: x\">\nbody\n</context>\n\nfix it";
    check(
        Event::User {
            text: text.into(),
            send_id: None,
            context: vec!["git: x".into()],
        },
        json!({"kind":"user","text":text,"context":["git: x"]}),
    );
    assert!(caps::ALL.contains(&caps::CHIPS));
}

#[test]
fn view_caps() {
    use h7_protocol::view::{Color, ViewCaps};
    let caps = ViewCaps {
        components: vec!["Text".into(), "Row".into(), "Diff".into()],
        surfaces: vec!["segment".into(), "float".into()],
        anim: true,
        color: Color::Truecolor,
        min_columns: Some(50),
    };
    check(
        caps.clone(),
        json!({"components":["Text","Row","Diff"],"surfaces":["segment","float"],
               "anim":true,"color":"truecolor","min_columns":50}),
    );
    for (color, name) in [
        (Color::None, "none"),
        (Color::Ansi16, "16"),
        (Color::Ansi256, "256"),
        (Color::Truecolor, "truecolor"),
        (Color::Other, "other"),
    ] {
        check(color, json!(name));
    }
    // The declaration carries them; one without `view` still parses.
    let declared: ClientDeclaration = serde_json::from_value(json!({
        "kind":"tui","name":"h7-tui","version":"0.5.0","caps":["view"],"instance":"7f3a9c1e7f3a9c1e",
        "view":{"components":["Text"],"surfaces":["segment"],"anim":false,"color":"256"}}))
    .unwrap();
    assert_eq!(declared.view.unwrap().components, ["Text"]);
    let older: ClientDeclaration = serde_json::from_value(json!({
        "kind":"tui","name":"h7-tui","version":"0.4.0","instance":"7f3a9c1e7f3a9c1e"}))
    .unwrap();
    assert_eq!(older.view, None);
    // `view` is an object: a list (which serde reads as a struct's fields)
    // or a string is not one; `null` is no view.
    let with_view = |view: Value| {
        serde_json::from_value::<ClientDeclaration>(json!({
            "kind":"tui","name":"h7-tui","version":"0.5.0","instance":"7f3a9c1e7f3a9c1e",
            "view":view}))
    };
    for view in [json!([]), json!([["Text"]]), json!("Text")] {
        assert!(with_view(view.clone()).is_err(), "{view}");
    }
    assert_eq!(with_view(Value::Null).unwrap().view, None);
    assert_eq!(
        with_view(json!({})).unwrap().view,
        Some(ViewCaps::default())
    );
}

#[test]
fn clipboard_messages() {
    check(
        ServerMessage::ClipboardCopy {
            req: 4,
            text: "hello".into(),
        },
        json!({"type":"clipboard.copy","req":4,"text":"hello"}),
    );
    check(
        ServerMessage::ClipboardRead { req: 5 },
        json!({"type":"clipboard.read","req":5}),
    );
    let copied = ClientMessage::ClipboardReply {
        id: 9,
        req: 4,
        ok: true,
        text: None,
    };
    assert_eq!(copied.id(), 9);
    check(
        copied,
        json!({"type":"clipboard.reply","id":9,"req":4,"ok":true}),
    );
    check(
        ClientMessage::ClipboardReply {
            id: 10,
            req: 5,
            ok: true,
            text: Some("pasted".into()),
        },
        json!({"type":"clipboard.reply","id":10,"req":5,"ok":true,"text":"pasted"}),
    );
    assert!(caps::ALL.contains(&caps::CLIPBOARD));
}

#[test]
fn approvals_seen() {
    let seen = ClientMessage::SessionSeen {
        id: 3,
        session_id: "s1".into(),
        request_id: "req-1".into(),
    };
    assert_eq!(seen.id(), 3);
    check(
        seen,
        json!({"type":"session.seen","id":3,"session_id":"s1","request_id":"req-1"}),
    );
    assert!(caps::ALL.contains(&caps::APPROVALS_SEEN));
}

#[test]
fn window_state() {
    let both = ClientMessage::WindowState {
        id: 4,
        window: 3,
        focused: Some(false),
        idle_ms: Some(1500),
    };
    assert_eq!(both.id(), 4);
    check(
        both,
        json!({"type":"window.state","id":4,"window":3,"focused":false,"idle_ms":1500}),
    );
    // A field left out says nothing new.
    check(
        ClientMessage::WindowState {
            id: 5,
            window: 3,
            focused: None,
            idle_ms: Some(0),
        },
        json!({"type":"window.state","id":5,"window":3,"idle_ms":0}),
    );
    assert!(caps::ALL.contains(&caps::WINDOW_STATE));
}
