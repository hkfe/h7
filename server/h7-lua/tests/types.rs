//! Keep the editor's definitions in step with what a plugin actually sees.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use h7_core::{Core, Open};
use h7_lua::{ClientView, Level, Scripts, Setup, Size, TYPES, UiPiece};
use h7_protocol::{
    Agent, AgentState, ApproveScope, ClientKind, Event, GoalState, Platform, ToolKind, ToolView,
};
use serde_json::json;

/// One field per line. Only a bare opening brace starts a nested table,
/// so function arguments, return types and arrays stay inside their field.
fn fields(header: &str) -> BTreeMap<String, &'static str> {
    let mut lines = TYPES.lines().map(str::trim);
    assert!(lines.any(|line| line == header), "missing {header}");
    let mut path = Vec::new();
    let mut fields = BTreeMap::new();
    for line in lines {
        if line.is_empty() || line.starts_with("--") {
            continue;
        }
        if line.starts_with('}') {
            if path.pop().is_none() {
                return fields;
            }
            continue;
        }
        let (key, ty) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("expected field: {line}"));
        let ty = ty.trim().trim_end_matches(',');
        path.push(key.trim());
        assert!(
            fields.insert(path.join("."), ty).is_none(),
            "duplicate {line}"
        );
        if ty != "{" {
            path.pop();
        }
    }
    panic!("unclosed {header}");
}

#[test]
fn definitions_are_well_formed() {
    // The script compiler understands type aliases. Turn the sole global
    // declaration into one so it checks delimiters and nested fields too.
    assert!(!fields("declare h7: {").is_empty());
    let source = TYPES.replacen("declare h7: {", "type H7 = {", 1);
    let mut exports = BTreeSet::new();
    for line in source.lines().map(str::trim) {
        assert!(
            !line.starts_with("declare "),
            "unexpected declaration: {line}"
        );
        if let Some(alias) = line.strip_prefix("export type ") {
            let name = alias.split([' ', '<']).next().unwrap();
            assert!(exports.insert(name), "duplicate type {name}");
        }
    }
    mlua::chunk::Compiler::new()
        .compile(&source)
        .expect("invalid syntax in h7.d.luau");

    // Compilation doesn't resolve types. Outside comments and string literals,
    // capitalized names are exports, apart from Handler's type parameter T.
    for line in TYPES.lines() {
        let code = line.split("--").next().unwrap();
        for part in code.split('"').step_by(2) {
            for name in part.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                if name.starts_with(char::is_uppercase) && name != "T" {
                    assert!(exports.contains(name), "unknown type {name} in {line}");
                }
            }
        }
    }
}

/// Report just the differences, including the table or event each key belongs to.
fn check_names(scripts: &mut Scripts, declared: BTreeSet<String>) {
    let mut live = BTreeSet::new();
    for ui in scripts.take_output() {
        if let UiPiece::Notice { text, level } = ui.piece {
            assert_eq!(level, Level::Info, "{text}");
            live.insert(text);
        }
    }
    assert!(
        live == declared,
        "missing from h7.d.luau: {:?}, missing from the plugin: {:?}",
        live.difference(&declared).collect::<Vec<_>>(),
        declared.difference(&live).collect::<Vec<_>>()
    );
}

#[test]
fn h7_and_context_names_match_both_ways() {
    // A core supplies the chat functions. Opening a session starts no process.
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("config.toml"), "claude = 'fake-claude'\n").unwrap();
    let core = Core::new(
        home.path().into(),
        home.path().join("claude"),
        std::sync::Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let session = core.open(Open::New(home.path().into())).unwrap();
    let probe = r#"
local function report(ctx, prefix, t)
  for key, value in t do
    local name = prefix .. "." .. key
    ctx.notify(name)
    if type(value) == "table" then report(ctx, name, value) end
  end
end

h7.command("probe", "Probe", function(_, ctx)
  report(ctx, "h7", h7)
  report(ctx, "ctx", ctx)
  ctx.list("list", {rows = {{id = "one"}}}, function(_, keyCtx)
    report(keyCtx, "ctx", keyCtx)
  end)
end)
"#;
    // A client with every optional field, so each shows up. No caps: a
    // list's entries are not field names.
    let client = ClientView {
        conn: 1,
        kind: ClientKind::Qa,
        name: "probe".into(),
        version: "0".into(),
        label: Some("probe".into()),
        platform: Platform {
            os: "linux".into(),
            arch: "x86_64".into(),
            runtime: Some("rust".into()),
            terminal: Some("xterm".into()),
        },
        caps: Vec::new(),
        instance: "0123456789abcdef".into(),
        protocol: 7,
        session: Some("s1".into()),
        window: true,
        since: 1,
    };
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![("probe.luau", probe)],
        core: Some(Arc::new(core)),
        client: Some(std::rc::Rc::new(move |conn| {
            (conn == client.conn).then(|| client.clone())
        })),
        ..Setup::default()
    });
    let window = Some(1);
    assert!(scripts.run_command_from(window, "probe", "", Some(&session)));
    // A key on a list also gives the context a size and a selected row.
    assert!(scripts.view_key_from(
        window,
        "list",
        "enter",
        Some(&session),
        Size::default(),
        Some("one".into())
    ));

    let mut declared = BTreeSet::new();
    for (prefix, header) in [
        ("h7", "declare h7: {"),
        ("ctx", "export type Context = {"),
        ("ctx.size", "export type Size = {"),
        ("ctx.client", "export type H7Client = {"),
        ("ctx.client.platform", "export type Platform = {"),
    ] {
        declared.extend(fields(header).keys().map(|name| format!("{prefix}.{name}")));
    }
    check_names(&mut scripts, declared);
}

#[test]
fn handlers_see_the_fields_of_their_event_types() {
    let probe = r#"
local function report(event, ctx)
  for key in event do ctx.notify(event.kind .. "." .. key) end
end
h7.on("*", report)
h7.on("text_delta", report)
h7.on("thinking_delta", report)
h7.on("agent_event", report)
h7.on("session_opened", report)
h7.on("session_closed", report)
h7.on("client_joined", report)
h7.on("client_left", report)
"#;
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![("events.luau", probe)],
        ..Setup::default()
    });
    // The server adds session_id unless the event already has one (started),
    // and at_ms to every event.
    for event in protocol_events() {
        let mut payload = serde_json::to_value(event).unwrap();
        let fields = payload.as_object_mut().unwrap();
        fields.entry("session_id").or_insert(json!("s1"));
        fields.insert("at_ms".into(), json!(1));
        scripts.dispatch(&payload, None);
    }
    // And a turn's facts to turn_ended.
    scripts.dispatch(
        &json!({"kind": "turn_ended", "session_id": "s1", "at_ms": 1, "usage": {},
                "cost_usd": 0.1, "duration_ms": 10, "context_used": 1, "context_window": 2,
                "is_error": false, "cost_delta_usd": 0.1, "model": "sonnet", "chat_id": "c1",
                "turn": 1, "id": "s1:1:1"}),
        None,
    );
    // The server sends these directly, outside the protocol. Dispatch also
    // delivers opened and closed under their aliases to named handlers.
    for kind in [
        "opened", "attached", "detached", "dormant", "woke", "closed",
    ] {
        scripts.dispatch(
            &json!({"kind": kind, "cwd": "dir", "session_id": "s1", "at_ms": 1}),
            None,
        );
    }
    // And this one when config.toml [keys] changes.
    scripts.dispatch(
        &json!({"kind": "keys_changed", "session_id": "s1", "at_ms": 1}),
        None,
    );
    // Global plugins hear windows join and leave.
    for kind in ["client_joined", "client_left"] {
        scripts.dispatch(&json!({"kind": kind, "client": {"conn": 1}}), None);
    }
    for end in [
        json!({"reason": "turn_ended", "cost_usd": 0.1, "duration_ms": 10, "usage": {}}),
        json!({"reason": "ended", "text": "exited"}),
        json!({"reason": "dropped", "text": "idle"}),
    ] {
        let mut event = json!({
            "kind": "background_ended", "cwd": "dir", "session_id": "s2",
            "name": "task", "by": "probe", "started_at": 1, "tools": 0, "at_ms": 1
        });
        event
            .as_object_mut()
            .unwrap()
            .extend(end.as_object().unwrap().clone());
        scripts.dispatch(&event, None);
    }

    // Together the samples populate every optional field. Match each table
    // by its literal kind and check that h7.on selects that type.
    let mut declared = BTreeSet::new();
    for header in TYPES.lines().map(str::trim) {
        if let Some(name) = header
            .strip_prefix("export type ")
            .and_then(|line| line.strip_suffix(" = {"))
            && name.ends_with("Event")
        {
            let fields = fields(header);
            let kind = fields["kind"].trim_matches('"');
            let signature = format!(r#"(kind: "{kind}", callback: Handler<{name}>)"#);
            assert!(
                TYPES.contains(&signature),
                "missing h7.on overload {signature}"
            );
            declared.extend(fields.keys().map(|key| format!("{kind}.{key}")));
        }
    }
    check_names(&mut scripts, declared);
}

fn view() -> ToolView {
    ToolView {
        kind: ToolKind::Look,
        verb: "Read".into(),
        target: "a.rs".into(),
        summary: "Read a.rs".into(),
    }
}

/// Protocol events forwarded to scripts. SessionUpdated goes only to clients.
fn protocol_events() -> Vec<Event> {
    vec![
        Event::Started {
            session_id: "chat".into(),
            model: "sonnet".into(),
            cwd: "dir".into(),
            tools: vec![],
            mcp_servers: vec![],
            slash_commands: vec![],
        },
        Event::User {
            text: "hi".into(),
            send_id: None,
            context: vec![],
        },
        Event::TextDelta { text: "a".into() },
        Event::ThinkingDelta { text: "b".into() },
        Event::Text {
            text: "answer".into(),
        },
        Event::Thinking {
            id: "t1".into(),
            text: "thought".into(),
            duration_ms: Some(1),
        },
        Event::Usage { output_tokens: 1 },
        Event::ToolOutput {
            id: "t".into(),
            text: "progress".into(),
        },
        Event::ToolCall {
            id: "t".into(),
            name: "Read".into(),
            input: json!({}),
            view: Some(view()),
        },
        Event::ToolResult {
            id: "t".into(),
            output: "done".into(),
            is_error: false,
        },
        Event::ApprovalNeeded {
            request_id: "r".into(),
            tool: "Read".into(),
            input: json!({}),
            view: Some(view()),
            always: Some("Read".into()),
            always_scopes: Some(vec![ApproveScope::Session]),
            agent_id: Some("a".into()),
            tool_use_id: Some("t".into()),
            cut: true,
        },
        Event::Question {
            request_id: "q".into(),
            questions: vec![],
            agent_id: Some("a".into()),
            tool_use_id: Some("t".into()),
            cut: true,
        },
        Event::ApprovalCancelled {
            request_id: "q".into(),
        },
        Event::ApprovalResolved {
            request_id: "r".into(),
        },
        Event::TurnEnded {
            usage: json!({}),
            cost_usd: 0.1,
            duration_ms: 10,
            context_used: 1,
            context_window: 2,
            is_error: true,
        },
        Event::Status {
            model: Some("sonnet".into()),
            mode: "default".into(),
            effort: Some("low".into()),
            busy: false,
        },
        Event::Ended {
            reason: "exit".into(),
        },
        Event::Notice {
            text: "note".into(),
            level: Level::Info,
        },
        Event::Agent {
            agent: Agent {
                id: "a".into(),
                n: 1,
                name: "task".into(),
                kind: "general-purpose".into(),
                state: AgentState::Running,
                action: None,
                started_at: 1,
                ended_at: None,
                tools: 0,
                tokens: 0,
                todos: vec![],
                result: None,
                todo: None,
                parent: None,
            },
        },
        Event::AgentEvent {
            agent_id: "a".into(),
            index: 0,
            event: Box::new(Event::Text { text: "hi".into() }),
        },
        Event::Todos { todos: vec![] },
        Event::Goal {
            condition: "tests pass".into(),
            state: GoalState::Unmet,
            reason: Some("one fails".into()),
        },
    ]
}
