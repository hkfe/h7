//! An in-process scripted backend for tests. It echoes every message back;
//! the messages `slow` and `crash` trigger the interrupt and crash scripts.
//! The message `approve` asks for approval [`APPROVAL_ID`] (tool `shell`, kind
//! `shell`, input `{"command":"echo hi"}`), waits for the answer, then replies
//! `approved` or `denied` and ends the turn; an interrupt ends the turn in
//! error instead.
//! The message `tool` reads `note.txt`: a `ToolCall` (name `read`, kind
//! `read`, ids `t1`, `t2`, ... in the session), its `ToolResult` `hi`, a
//! final text and the end of the turn.
//! The message `burst N` is answered with N whole texts, `line 1` to
//! `line N`, as fast as they are taken, then the end of the turn; commands
//! that arrive meanwhile wait until it is over. `drip N` is the same turn
//! with a short pause after every 50th text, so that it lasts long enough
//! for a test to do something in the middle of it. `hold N` is the same turn
//! without pauses that stops after the text `N / 2` to ask for approval
//! [`APPROVAL_ID`] and goes on once it is answered, so a test can count on
//! the turn being unfinished until it answers.
//! The message `call <tool> [<json>]` (needs plugin tools) makes the call an
//! MCP-capable agent would: a `ToolCall` named `mcp__h7__<tool>`, kind
//! `plugin`, id [`CALL_ID`], its approval under the same id, then on approval
//! the host's result, `tool: <text>` and the end of the turn (in error if the
//! tool failed). Denied: an error result `denied`. Without tools: `no tools`.
//! The message `ask <kind>` makes a `ToolCall` and an approval with id
//! [`ASK_ID`] for `Read`, `Grep`, `Edit`, `Bash`, `WebFetch` or `Other`, then
//! replies `approved` or `denied` as `approve` does.
//! The message `question` asks [`QUESTION_TOOL`]'s two questions under id
//! [`QUESTION_ID`] (a `ToolCall` and its approval): answered, the result is
//! the answers as Claude Code words them and the reply `answered`; denied,
//! an error result `The user dismissed the questions.` and `dismissed`.
//! The message `become <mode>` changes the fake's permission mode as an
//! agent may do by itself (Claude Code leaving plan mode): a `ModeChanged`
//! then the end of the turn.
//! After the message `stubborn` it takes [`STUBBORN_DELAY`] to obey
//! `Shutdown`, ignoring every command meanwhile, so closing it takes time.
//!
//! Its resume token is the H7 session id (`backend_session_id` of its
//! `SessionStarted`). `resume` takes any token, announces it as its
//! `SessionStarted` and adds `Notice "resumed <token>"`, then runs as after
//! `spawn`; the token [`LOST_TOKEN`] makes it answer `ResumeError::Lost`. A
//! model given in the config is the one it announces.
//! The message `script <json>` emits the JSON array of `AgentEvent`s as given,
//! then ends the turn unless the last one did; a bad array is an error turn.
//! `h7 plugin test` uses it for scripted agent events.

use std::time::Duration;

use std::collections::BTreeMap;

use h7_protocol::event::{AgentEvent, QUESTION_TOOL, ToolKind};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::instrument::WithSubscriber;

use h7_protocol::event::NoticeLevel;

use super::{
    AgentCommand, Backend, BackendHandle, BackendInfo, PluginTools, ResumeError, SessionConfig,
};

/// The resume token the fake no longer has a conversation for.
pub const LOST_TOKEN: &str = "lost";

/// The models the fake can switch to.
pub const MODELS: &[&str] = &["fake-1", "fake-2"];
/// The modes the fake can switch to.
pub const MODES: &[&str] = &["default", "plan"];

const CHANNEL_CAPACITY: usize = 64;
/// How long a `slow` turn waits between its partial and final text.
const SLOW_DELAY: Duration = Duration::from_millis(500);
/// How long a session told `stubborn` waits before it obeys `Shutdown`.
/// Shorter than the fake's close timeout of 5 s, so the close still succeeds.
pub const STUBBORN_DELAY: Duration = Duration::from_secs(2);
/// How many texts a `drip` turn emits between two pauses of `DRIP_PAUSE`.
const DRIP_BATCH: u32 = 50;
const DRIP_PAUSE: Duration = Duration::from_millis(5);
/// The id of the approval the `approve` script asks for.
pub const APPROVAL_ID: &str = "a1";
/// The id of the tool call (and its approval) a `call` turn makes.
pub const CALL_ID: &str = "c1";
/// The id of the tool call (and its approval) an `ask` turn makes.
pub const ASK_ID: &str = "k1";
/// The id of the tool call (and its approval) a `question` turn makes.
pub const QUESTION_ID: &str = "q1";

pub struct FakeBackend;

#[async_trait::async_trait]
impl Backend for FakeBackend {
    fn name(&self) -> &'static str {
        "fake"
    }

    /// Scripted, so it can stand in for a backend that takes extra tools.
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: "fake",
            tool_injection: true,
            gate_tools: false,
            models: MODELS,
            modes: MODES,
            asking_modes: MODES,
            resumable: true,
        }
    }

    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle> {
        start(config, None)
    }

    async fn resume(
        &self,
        config: SessionConfig,
        token: &str,
    ) -> Result<BackendHandle, ResumeError> {
        if token == LOST_TOKEN {
            return Err(ResumeError::Lost(token.to_owned()));
        }
        Ok(start(config, Some(token))?)
    }
}

/// Starts the script; `resumed`: the token of the conversation it picks up.
fn start(config: SessionConfig, resumed: Option<&str>) -> anyhow::Result<BackendHandle> {
    let (commands, command_rx) = mpsc::channel(CHANNEL_CAPACITY);
    let (event_tx, events) = mpsc::channel(CHANNEL_CAPACITY);
    // Queued before `spawn` returns, so it is always the first event a caller sees.
    event_tx.try_send(AgentEvent::SessionStarted {
        backend: "fake".into(),
        model: Some(config.model.clone().unwrap_or_else(|| "fake-1".into())),
        backend_session_id: Some(resumed.map_or_else(|| config.session_id.clone(), str::to_owned)),
    })?;
    if let Some(token) = resumed {
        event_tx.try_send(AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("resumed {token}"),
        })?;
    }
    tokio::spawn(
        script(command_rx, event_tx, config.tools, config.session_id).with_current_subscriber(),
    );
    Ok(BackendHandle { commands, events })
}

/// Runs until `Shutdown`, `crash`, or the command channel closes, then emits
/// `SessionExited` and drops `events`, which closes the stream.
async fn script(
    mut commands: mpsc::Receiver<AgentCommand>,
    events: mpsc::Sender<AgentEvent>,
    tools: Option<PluginTools>,
    session_id: String,
) {
    let mut stubborn = false;
    let mut tool_calls = 0u32;
    let code = 'turns: loop {
        let text = match commands.recv().await {
            Some(AgentCommand::UserMessage(text)) => text,
            // Nothing to interrupt between turns.
            Some(AgentCommand::Interrupt) => continue,
            // Nothing pending between turns.
            Some(AgentCommand::Approval { .. } | AgentCommand::Answer { .. }) => continue,
            Some(AgentCommand::SetModel(name)) => {
                echo_switch(&events, "set_model", name).await;
                continue;
            }
            Some(AgentCommand::SetMode(name)) => {
                echo_switch(&events, "set_mode", name).await;
                continue;
            }
            Some(AgentCommand::Shutdown) => {
                if stubborn {
                    tokio::time::sleep(STUBBORN_DELAY).await;
                }
                break Some(0);
            }
            None => break None,
        };
        stubborn |= text == "stubborn";
        if text == "crash" {
            let _ = events
                .send(AgentEvent::BackendError {
                    message: "crashed".into(),
                })
                .await;
            break Some(1);
        }
        if let Some(json) = text.strip_prefix("script ") {
            for event in scripted(json) {
                let _ = events.send(event).await;
            }
            continue;
        }
        if text == "tool" {
            tool_calls += 1;
            for event in tool_turn(format!("t{tool_calls}")) {
                let _ = events.send(event).await;
            }
            continue;
        }
        if let Some(spec) = text
            .strip_prefix("call ")
            .or((text == "call").then_some(""))
        {
            match call_tool(spec, tools.as_ref(), &events, &mut commands, &session_id).await {
                Flow::Next => continue,
                Flow::Exit(code) => break code,
            }
        }
        if let Some(kind) = text.strip_prefix("ask ") {
            match ask(kind, &events, &mut commands).await {
                Flow::Next => continue,
                Flow::Exit(code) => break code,
            }
        }
        if text == "question" {
            match question(&events, &mut commands).await {
                Flow::Next => continue,
                Flow::Exit(code) => break code,
            }
        }
        if text == "approve" {
            let _ = events
                .send(AgentEvent::ApprovalRequested {
                    id: APPROVAL_ID.into(),
                    tool: "shell".into(),
                    kind: ToolKind::Shell,
                    input: serde_json::json!({"command": "echo hi"}),
                })
                .await;
            let reply = match wait_answer(&mut commands, &events, APPROVAL_ID).await {
                ApprovalOutcome::Answered(true) => "approved",
                ApprovalOutcome::Answered(false) => "denied",
                ApprovalOutcome::Interrupted => {
                    let _ = events
                        .send(AgentEvent::TurnCompleted {
                            is_error: true,
                            result: None,
                            turn: None,
                        })
                        .await;
                    continue;
                }
                ApprovalOutcome::Exit(code) => break code,
            };
            for event in [
                AgentEvent::AssistantText {
                    text: reply.into(),
                    partial: false,
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some(reply.into()),
                    turn: None,
                },
            ] {
                let _ = events.send(event).await;
            }
            continue;
        }
        if let Some(mode) = text.strip_prefix("become ") {
            for event in [
                AgentEvent::ModeChanged { mode: mode.into() },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: None,
                    turn: None,
                },
            ] {
                let _ = events.send(event).await;
            }
            continue;
        }
        if let Some((count, paced, hold)) = burst_count(&text) {
            for line in 1..=count {
                let _ = events
                    .send(AgentEvent::AssistantText {
                        text: format!("line {line}"),
                        partial: false,
                    })
                    .await;
                if paced && line % DRIP_BATCH == 0 {
                    tokio::time::sleep(DRIP_PAUSE).await;
                }
                if hold && line == count / 2 {
                    let _ = events
                        .send(AgentEvent::ApprovalRequested {
                            id: APPROVAL_ID.into(),
                            tool: "shell".into(),
                            kind: ToolKind::Shell,
                            input: serde_json::json!({"command": "echo hi"}),
                        })
                        .await;
                    match wait_answer(&mut commands, &events, APPROVAL_ID).await {
                        ApprovalOutcome::Answered(_) => {}
                        ApprovalOutcome::Interrupted => {
                            let _ = events
                                .send(AgentEvent::TurnCompleted {
                                    is_error: true,
                                    result: None,
                                    turn: None,
                                })
                                .await;
                            continue 'turns;
                        }
                        ApprovalOutcome::Exit(code) => break 'turns code,
                    }
                }
            }
            let _ = events
                .send(AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some(format!("burst of {count}")),
                    turn: None,
                })
                .await;
            continue;
        }
        for chunk in ["echo: ", text.as_str()] {
            let _ = events
                .send(AgentEvent::AssistantText {
                    text: chunk.into(),
                    partial: true,
                })
                .await;
        }
        if text == "slow" {
            match wait_slow(&mut commands, &events).await {
                SlowOutcome::Finished => {}
                SlowOutcome::Interrupted => {
                    let _ = events
                        .send(AgentEvent::TurnCompleted {
                            is_error: true,
                            result: None,
                            turn: None,
                        })
                        .await;
                    continue;
                }
                SlowOutcome::Exit(code) => break code,
            }
        }
        let reply = format!("echo: {text}");
        for event in [
            AgentEvent::AssistantText {
                text: reply.clone(),
                partial: false,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some(reply),
                turn: None,
            },
        ] {
            let _ = events.send(event).await;
        }
    };
    let _ = events.send(AgentEvent::SessionExited { code }).await;
}

/// N, whether the turn pauses on its way and whether it holds for an
/// approval halfway, if `text` is `burst N`, `drip N` or `hold N`.
fn burst_count(text: &str) -> Option<(u32, bool, bool)> {
    let (count, paced, hold) = if let Some(count) = text.strip_prefix("burst ") {
        (count, false, false)
    } else if let Some(count) = text.strip_prefix("drip ") {
        (count, true, false)
    } else {
        (text.strip_prefix("hold ")?, false, true)
    };
    Some((count.parse().ok()?, paced, hold))
}

/// The events of a `tool` turn, with tool call `id`.
fn tool_turn(id: String) -> [AgentEvent; 4] {
    let reply = "note.txt says hi";
    [
        AgentEvent::ToolCall {
            id: id.clone(),
            name: "read".into(),
            kind: ToolKind::Read,
            input: serde_json::json!({"file_path": "note.txt"}),
        },
        AgentEvent::ToolResult {
            id,
            output: serde_json::json!("hi"),
            is_error: false,
        },
        AgentEvent::AssistantText {
            text: reply.into(),
            partial: false,
        },
        AgentEvent::TurnCompleted {
            is_error: false,
            result: Some(reply.into()),
            turn: None,
        },
    ]
}

/// The fake's answer to a model or mode switch.
async fn echo_switch(events: &mpsc::Sender<AgentEvent>, key: &str, name: String) {
    let mut data = serde_json::Map::new();
    data.insert(key.to_owned(), Value::String(name));
    let _ = events
        .send(AgentEvent::Raw {
            backend: "fake".into(),
            data: Value::Object(data),
        })
        .await;
}

enum SlowOutcome {
    Finished,
    Interrupted,
    Exit(Option<i32>),
}

/// Waits `SLOW_DELAY`, watching for commands. Messages that arrive meanwhile
/// are dropped: the fake handles one turn at a time.
async fn wait_slow(
    commands: &mut mpsc::Receiver<AgentCommand>,
    events: &mpsc::Sender<AgentEvent>,
) -> SlowOutcome {
    let delay = tokio::time::sleep(SLOW_DELAY);
    tokio::pin!(delay);
    loop {
        tokio::select! {
            () = &mut delay => return SlowOutcome::Finished,
            command = commands.recv() => match command {
                Some(AgentCommand::Interrupt) => return SlowOutcome::Interrupted,
                Some(AgentCommand::Shutdown) => return SlowOutcome::Exit(Some(0)),
                Some(AgentCommand::SetModel(name)) => echo_switch(events, "set_model", name).await,
                Some(AgentCommand::SetMode(name)) => echo_switch(events, "set_mode", name).await,
                Some(
                    AgentCommand::UserMessage(_)
                    | AgentCommand::Approval { .. }
                    | AgentCommand::Answer { .. },
                ) => {}
                None => return SlowOutcome::Exit(None),
            },
        }
    }
}

enum ApprovalOutcome {
    Answered(bool),
    Interrupted,
    Exit(Option<i32>),
}

/// Waits for the answer to approval `id`. Answers to other ids and
/// messages that arrive meanwhile are dropped.
async fn wait_answer(
    commands: &mut mpsc::Receiver<AgentCommand>,
    events: &mpsc::Sender<AgentEvent>,
    id: &str,
) -> ApprovalOutcome {
    loop {
        match commands.recv().await {
            Some(AgentCommand::Approval {
                id: answered,
                approved,
            }) if answered == id => {
                return ApprovalOutcome::Answered(approved);
            }
            Some(AgentCommand::Answer { id: answered, .. }) if answered == id => {
                return ApprovalOutcome::Answered(true);
            }
            Some(AgentCommand::SetModel(name)) => echo_switch(events, "set_model", name).await,
            Some(AgentCommand::SetMode(name)) => echo_switch(events, "set_mode", name).await,
            Some(
                AgentCommand::Approval { .. }
                | AgentCommand::Answer { .. }
                | AgentCommand::UserMessage(_),
            ) => {}
            Some(AgentCommand::Interrupt) => return ApprovalOutcome::Interrupted,
            Some(AgentCommand::Shutdown) => return ApprovalOutcome::Exit(Some(0)),
            None => return ApprovalOutcome::Exit(None),
        }
    }
}

enum Flow {
    Next,
    Exit(Option<i32>),
}

/// `call <tool> [<json>]`: what Claude does with an MCP tool: a call, a
/// permission request, then (if allowed) the result and a reply.
async fn call_tool(
    spec: &str,
    tools: Option<&PluginTools>,
    events: &mpsc::Sender<AgentEvent>,
    commands: &mut mpsc::Receiver<AgentCommand>,
    session_id: &str,
) -> Flow {
    let Some(tools) = tools else {
        send_all(events, [say("no tools"), turn_end(true, "no tools")]).await;
        return Flow::Next;
    };
    let (name, input) = match spec.trim().split_once(' ') {
        Some((name, json)) => (
            name,
            serde_json::from_str(json).unwrap_or_else(|_| json!({})),
        ),
        None => (spec.trim(), json!({})),
    };
    let tool = format!("mcp__h7__{name}");
    let kind = if crate::tunnel::tools::is_builtin(name) {
        ToolKind::Tunnel
    } else {
        ToolKind::Plugin
    };
    send_all(
        events,
        [
            AgentEvent::ToolCall {
                id: CALL_ID.into(),
                name: tool.clone(),
                kind,
                input: input.clone(),
            },
            AgentEvent::ApprovalRequested {
                id: CALL_ID.into(),
                tool,
                kind,
                input: input.clone(),
            },
        ],
    )
    .await;
    match wait_answer(commands, events, CALL_ID).await {
        ApprovalOutcome::Answered(true) => {
            let result = tools.call(session_id, name, input).await;
            let reply = format!("tool: {}", result.text);
            send_all(
                events,
                [
                    AgentEvent::ToolResult {
                        id: CALL_ID.into(),
                        output: Value::String(result.text),
                        is_error: result.is_error,
                    },
                    say(&reply),
                    turn_end(result.is_error, &reply),
                ],
            )
            .await;
        }
        ApprovalOutcome::Answered(false) => {
            send_all(
                events,
                [
                    AgentEvent::ToolResult {
                        id: CALL_ID.into(),
                        output: json!("denied"),
                        is_error: true,
                    },
                    say("denied"),
                    turn_end(true, "denied"),
                ],
            )
            .await;
        }
        ApprovalOutcome::Interrupted => send_all(events, [turn_end_none(true)]).await,
        ApprovalOutcome::Exit(code) => return Flow::Exit(code),
    }
    Flow::Next
}

/// `ask <kind>`: one of the agent's own tools, of that kind, asks for
/// approval under its usual Claude name; then the turn ends as `approve`'s.
async fn ask(
    kind: &str,
    events: &mpsc::Sender<AgentEvent>,
    commands: &mut mpsc::Receiver<AgentCommand>,
) -> Flow {
    let (name, kind) = match kind.trim() {
        "read" => ("Read", ToolKind::Read),
        "search" => ("Grep", ToolKind::Search),
        "edit" => ("Edit", ToolKind::Edit),
        "shell" => ("Bash", ToolKind::Shell),
        "web" => ("WebFetch", ToolKind::Web),
        _ => ("Other", ToolKind::Other),
    };
    let input = json!({"path": "notes.txt"});
    send_all(
        events,
        [
            AgentEvent::ToolCall {
                id: ASK_ID.into(),
                name: name.into(),
                kind,
                input: input.clone(),
            },
            AgentEvent::ApprovalRequested {
                id: ASK_ID.into(),
                tool: name.into(),
                kind,
                input,
            },
        ],
    )
    .await;
    let reply = match wait_answer(commands, events, ASK_ID).await {
        ApprovalOutcome::Answered(true) => "approved",
        ApprovalOutcome::Answered(false) => "denied",
        ApprovalOutcome::Interrupted => {
            send_all(events, [turn_end_none(true)]).await;
            return Flow::Next;
        }
        ApprovalOutcome::Exit(code) => return Flow::Exit(code),
    };
    send_all(events, [say(reply), turn_end(false, reply)]).await;
    Flow::Next
}

/// The input of the `question` turn: one single-choice and one
/// multiple-choice question.
pub fn question_input() -> Value {
    json!({"questions": [
        {
            "question": "What should the project be?",
            "header": "Project",
            "multiSelect": false,
            "options": [
                {"label": "Generative art", "description": "Patterns drawn in a canvas"},
                {"label": "A game", "description": "Something small to play"},
            ],
        },
        {
            "question": "Which tools?",
            "header": "Stack",
            "multiSelect": true,
            "options": [
                {"label": "plain JS", "description": "No build step"},
                {"label": "TypeScript", "description": "Types and a compiler"},
            ],
        },
    ]})
}

/// The `question` turn (see the module docs).
async fn question(
    events: &mpsc::Sender<AgentEvent>,
    commands: &mut mpsc::Receiver<AgentCommand>,
) -> Flow {
    let input = question_input();
    send_all(
        events,
        [
            AgentEvent::ToolCall {
                id: QUESTION_ID.into(),
                name: QUESTION_TOOL.into(),
                kind: ToolKind::Other,
                input: input.clone(),
            },
            AgentEvent::ApprovalRequested {
                id: QUESTION_ID.into(),
                tool: QUESTION_TOOL.into(),
                kind: ToolKind::Other,
                input,
            },
        ],
    )
    .await;
    let answers: Option<BTreeMap<String, String>> = loop {
        match commands.recv().await {
            Some(AgentCommand::Answer { id, answers }) if id == QUESTION_ID => break Some(answers),
            Some(AgentCommand::Approval { id, approved }) if id == QUESTION_ID => {
                break approved.then(BTreeMap::new);
            }
            Some(AgentCommand::SetModel(name)) => echo_switch(events, "set_model", name).await,
            Some(AgentCommand::SetMode(name)) => echo_switch(events, "set_mode", name).await,
            Some(AgentCommand::Interrupt) => {
                send_all(events, [turn_end_none(true)]).await;
                return Flow::Next;
            }
            Some(AgentCommand::Shutdown) => return Flow::Exit(Some(0)),
            None => return Flow::Exit(None),
            Some(_) => {}
        }
    };
    let (output, is_error, reply) = match answers {
        Some(answers) => {
            let pairs: Vec<String> = answers
                .iter()
                .map(|(q, a)| format!("\"{q}\"=\"{a}\""))
                .collect();
            let text = format!(
                "User has answered your questions: {}. You can now continue with the user's answers in mind.",
                pairs.join(", ")
            );
            (text, false, "answered")
        }
        None => (
            "The user dismissed the questions.".to_owned(),
            true,
            "dismissed",
        ),
    };
    send_all(
        events,
        [
            AgentEvent::ToolResult {
                id: QUESTION_ID.into(),
                output: Value::from(output),
                is_error,
            },
            say(reply),
            turn_end(false, reply),
        ],
    )
    .await;
    Flow::Next
}

async fn send_all<const N: usize>(events: &mpsc::Sender<AgentEvent>, batch: [AgentEvent; N]) {
    for event in batch {
        let _ = events.send(event).await;
    }
}

/// A whole assistant text. (Not `text`: `script` has a local of that name.)
fn say(text: &str) -> AgentEvent {
    AgentEvent::AssistantText {
        text: text.into(),
        partial: false,
    }
}

fn turn_end(is_error: bool, result: &str) -> AgentEvent {
    AgentEvent::TurnCompleted {
        is_error,
        result: Some(result.into()),
        turn: None,
    }
}

/// The events of a `script <json>` turn: the array as given, then `turn_completed` unless it
/// ends with one.
fn scripted(json: &str) -> Vec<AgentEvent> {
    match serde_json::from_str::<Vec<AgentEvent>>(json) {
        Ok(mut list) => {
            if !matches!(list.last(), Some(AgentEvent::TurnCompleted { .. })) {
                list.push(turn_end(false, "script"));
            }
            list
        }
        Err(error) => vec![say(&format!("script: {error}")), turn_end(true, "script")],
    }
}

fn turn_end_none(is_error: bool) -> AgentEvent {
    AgentEvent::TurnCompleted {
        is_error,
        result: None,
        turn: None,
    }
}

#[cfg(test)]
mod tests {
    use h7_protocol::event::NoticeLevel;
    use serde_json::json;

    use super::*;
    use crate::backend::{PluginTools, stub_host};

    async fn spawn() -> BackendHandle {
        spawn_with(None).await
    }

    async fn spawn_with(tools: Option<PluginTools>) -> BackendHandle {
        let config = SessionConfig {
            session_id: "test".into(),
            cwd: std::env::temp_dir(),
            permission_mode: None,
            model: None,
            tools,
            instructions: None,
        };
        let mut handle = FakeBackend.spawn(config).await.unwrap();
        assert_eq!(
            next(&mut handle).await,
            Some(AgentEvent::SessionStarted {
                backend: "fake".into(),
                model: Some("fake-1".into()),
                backend_session_id: Some("test".into()),
            })
        );
        handle
    }

    #[tokio::test]
    async fn resume_announces_the_token_and_runs_as_before() {
        let config = SessionConfig {
            session_id: "new".into(),
            cwd: std::env::temp_dir(),
            permission_mode: None,
            model: Some("fake-2".into()),
            tools: None,
            instructions: None,
        };
        let mut h = FakeBackend.resume(config.clone(), "old").await.unwrap();
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![
                AgentEvent::SessionStarted {
                    backend: "fake".into(),
                    model: Some("fake-2".into()),
                    backend_session_id: Some("old".into()),
                },
                AgentEvent::Notice {
                    level: NoticeLevel::Info,
                    text: "resumed old".into(),
                },
            ]
        );
        send(&h, AgentCommand::UserMessage("hi".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
        assert!(matches!(
            FakeBackend.resume(config, LOST_TOKEN).await,
            Err(ResumeError::Lost(token)) if token == LOST_TOKEN
        ));
        assert!(FakeBackend.describe().resumable);
    }

    async fn next(handle: &mut BackendHandle) -> Option<AgentEvent> {
        tokio::time::timeout(Duration::from_secs(5), handle.events.recv())
            .await
            .expect("timed out waiting for a fake event")
    }

    async fn next_n(handle: &mut BackendHandle, n: usize) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        for _ in 0..n {
            out.push(next(handle).await.expect("event stream ended early"));
        }
        out
    }

    async fn send(handle: &BackendHandle, command: AgentCommand) {
        handle.commands.send(command).await.unwrap();
    }

    #[tokio::test]
    async fn set_model_and_mode_are_echoed_as_raw() {
        // `spawn()` has already taken the `SessionStarted`.
        let mut h = spawn().await;
        send(&h, AgentCommand::SetModel("fake-2".into())).await;
        send(&h, AgentCommand::SetMode("plan".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![
                AgentEvent::Raw {
                    backend: "fake".into(),
                    data: json!({"set_model": "fake-2"})
                },
                AgentEvent::Raw {
                    backend: "fake".into(),
                    data: json!({"set_mode": "plan"})
                },
            ]
        );
    }

    fn partial(text: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial: true,
        }
    }

    #[tokio::test]
    async fn a_script_emits_its_events_then_ends_the_turn() {
        let mut h = spawn().await;
        let script = r#"script [{"type":"assistant_text","text":"from the script","partial":false},{"type":"notice","level":"warn","text":"careful"}]"#;
        send(&h, AgentCommand::UserMessage(script.into())).await;
        assert_eq!(
            next_n(&mut h, 3).await,
            vec![
                AgentEvent::AssistantText {
                    text: "from the script".into(),
                    partial: false
                },
                AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: "careful".into()
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some("script".into()),
                    turn: None
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_script_that_ends_its_own_turn_is_not_ended_twice() {
        let mut h = spawn().await;
        send(
            &h,
            AgentCommand::UserMessage(
                r#"script [{"type":"turn_completed","is_error":true,"result":"x"}]"#.into(),
            ),
        )
        .await;
        send(&h, AgentCommand::UserMessage("hi".into())).await;
        let events = next_n(&mut h, 2).await;
        assert_eq!(
            events[0],
            AgentEvent::TurnCompleted {
                is_error: true,
                result: Some("x".into()),
                turn: None
            }
        );
        assert_eq!(events[1], partial("echo: "));
    }

    #[tokio::test]
    async fn a_bad_script_is_an_error_turn() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("script {not json".into())).await;
        let events = next_n(&mut h, 2).await;
        assert!(
            matches!(&events[0], AgentEvent::AssistantText { text, .. } if text.starts_with("script: "))
        );
        assert_eq!(events[1], turn_end(true, "script"));
    }

    #[tokio::test]
    async fn echoes_a_message() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("hi".into())).await;
        assert_eq!(
            next_n(&mut h, 5).await,
            vec![
                partial("echo: "),
                partial("hi"),
                AgentEvent::AssistantText {
                    text: "echo: hi".into(),
                    partial: false
                },
                AgentEvent::Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                    cost_usd: None,
                    context_tokens: None,
                    context_window: None,
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some("echo: hi".into()),
                    turn: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn burst_emits_that_many_texts_and_ends_the_turn() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("burst 300".into())).await;
        let events = next_n(&mut h, 301).await;
        for (i, event) in events[..300].iter().enumerate() {
            let expected = AgentEvent::AssistantText {
                text: format!("line {}", i + 1),
                partial: false,
            };
            assert_eq!(event, &expected);
        }
        assert_eq!(
            events[300],
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("burst of 300".into()),
                turn: None,
            }
        );
        // `drip` is the same turn, with pauses.
        send(&h, AgentCommand::UserMessage("drip 120".into())).await;
        let events = next_n(&mut h, 121).await;
        assert_eq!(
            events[119],
            AgentEvent::AssistantText {
                text: "line 120".into(),
                partial: false,
            }
        );
        assert_eq!(
            events[120],
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("burst of 120".into()),
                turn: None,
            }
        );
        // Not a number: an ordinary message.
        send(&h, AgentCommand::UserMessage("burst x".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn slow_turn_can_be_interrupted() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("slow".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![partial("echo: "), partial("slow")]
        );
        send(&h, AgentCommand::Interrupt).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
        // The session survives the interrupt.
        send(&h, AgentCommand::UserMessage("again".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn slow_turn_completes_without_interrupt() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("slow".into())).await;
        assert_eq!(
            next_n(&mut h, 5).await,
            vec![
                partial("echo: "),
                partial("slow"),
                AgentEvent::AssistantText {
                    text: "echo: slow".into(),
                    partial: false
                },
                AgentEvent::Usage {
                    input_tokens: 1,
                    output_tokens: 1,
                    cost_usd: None,
                    context_tokens: None,
                    context_window: None,
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some("echo: slow".into()),
                    turn: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn crash_exits_with_code_1() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("crash".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![
                AgentEvent::BackendError {
                    message: "crashed".into()
                },
                AgentEvent::SessionExited { code: Some(1) },
            ]
        );
        assert_eq!(next(&mut h).await, None, "the event channel must close");
    }

    #[tokio::test]
    async fn stubborn_takes_its_time_to_shut_down() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("stubborn".into())).await;
        let turn = next_n(&mut h, 5).await;
        assert!(matches!(turn[4], AgentEvent::TurnCompleted { .. }));
        let asked = tokio::time::Instant::now();
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
        assert!(asked.elapsed() >= STUBBORN_DELAY, "{:?}", asked.elapsed());
    }

    fn approval_requested() -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "shell".into(),
            kind: ToolKind::Shell,
            input: serde_json::json!({"command": "echo hi"}),
        }
    }

    fn answered(text: &str) -> Vec<AgentEvent> {
        vec![
            AgentEvent::AssistantText {
                text: text.into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some(text.into()),
                turn: None,
            },
        ]
    }

    fn approval(id: &str, approved: bool) -> AgentCommand {
        AgentCommand::Approval {
            id: id.into(),
            approved,
        }
    }

    /// What a `tool` turn with tool call `id` must emit, spelled out.
    fn expected_tool_turn(id: &str) -> Vec<AgentEvent> {
        vec![
            AgentEvent::ToolCall {
                id: id.into(),
                name: "read".into(),
                kind: ToolKind::Read,
                input: serde_json::json!({"file_path": "note.txt"}),
            },
            AgentEvent::ToolResult {
                id: id.into(),
                output: serde_json::json!("hi"),
                is_error: false,
            },
            AgentEvent::AssistantText {
                text: "note.txt says hi".into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("note.txt says hi".into()),
                turn: None,
            },
        ]
    }

    #[tokio::test]
    async fn tool_reads_a_file_with_a_fresh_call_id_each_time() {
        let mut h = spawn().await;
        for id in ["t1", "t2"] {
            send(&h, AgentCommand::UserMessage("tool".into())).await;
            assert_eq!(next_n(&mut h, 4).await, expected_tool_turn(id));
        }
    }

    #[tokio::test]
    async fn approve_waits_for_the_answer() {
        for (approved, reply) in [(true, "approved"), (false, "denied")] {
            let mut h = spawn().await;
            send(&h, AgentCommand::UserMessage("approve".into())).await;
            assert_eq!(next(&mut h).await, Some(approval_requested()));
            // Nothing more until the answer; another id is not the answer.
            send(&h, approval("other", true)).await;
            let early = tokio::time::timeout(Duration::from_millis(100), h.events.recv()).await;
            assert!(early.is_err(), "emitted before the answer: {early:?}");
            send(&h, approval("a1", approved)).await;
            assert_eq!(next_n(&mut h, 2).await, answered(reply));
        }
    }

    #[tokio::test]
    async fn a_pending_approval_can_be_interrupted() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("approve".into())).await;
        assert_eq!(next(&mut h).await, Some(approval_requested()));
        send(&h, AgentCommand::Interrupt).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None,
            })
        );
        // A late answer is ignored; the session goes on.
        send(&h, approval("a1", true)).await;
        send(&h, AgentCommand::UserMessage("again".into())).await;
        assert_eq!(next(&mut h).await, Some(partial("echo: ")));
    }

    #[tokio::test]
    async fn a_pending_approval_ends_at_shutdown() {
        let mut h = spawn().await;
        send(&h, AgentCommand::UserMessage("approve".into())).await;
        assert_eq!(next(&mut h).await, Some(approval_requested()));
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
    }

    #[tokio::test]
    async fn shutdown_exits_with_code_0() {
        let mut h = spawn().await;
        send(&h, AgentCommand::Shutdown).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::SessionExited { code: Some(0) })
        );
        assert_eq!(next(&mut h).await, None, "the event channel must close");
    }

    fn tools() -> Option<PluginTools> {
        Some(PluginTools {
            launch: None,
            host: Some(stub_host()),
            builtins: None,
        })
    }

    /// The two events a `call <name>` turn starts with.
    fn call_events(name: &str, input: serde_json::Value) -> Vec<AgentEvent> {
        let tool = format!("mcp__h7__{name}");
        vec![
            AgentEvent::ToolCall {
                id: CALL_ID.into(),
                name: tool.clone(),
                kind: ToolKind::Plugin,
                input: input.clone(),
            },
            AgentEvent::ApprovalRequested {
                id: CALL_ID.into(),
                tool,
                kind: ToolKind::Plugin,
                input,
            },
        ]
    }

    #[tokio::test]
    async fn call_passes_the_session_id() {
        let mut h = spawn_with(tools()).await;
        send(&h, AgentCommand::UserMessage("call whoami".into())).await;
        assert_eq!(next_n(&mut h, 2).await, call_events("whoami", json!({})));
        send(&h, approval(CALL_ID, true)).await;
        let events = next_n(&mut h, 3).await;
        assert_eq!(
            events[0],
            AgentEvent::ToolResult {
                id: CALL_ID.into(),
                output: json!("test"),
                is_error: false
            }
        );
    }

    #[tokio::test]
    async fn call_asks_then_runs_the_tool() {
        let mut h = spawn_with(tools()).await;
        send(
            &h,
            AgentCommand::UserMessage(r#"call echo {"text":"hi"}"#.into()),
        )
        .await;
        assert_eq!(
            next_n(&mut h, 2).await,
            call_events("echo", json!({"text": "hi"}))
        );
        send(&h, approval(CALL_ID, true)).await;
        assert_eq!(
            next_n(&mut h, 3).await,
            vec![
                AgentEvent::ToolResult {
                    id: CALL_ID.into(),
                    output: json!("hi"),
                    is_error: false
                },
                AgentEvent::AssistantText {
                    text: "tool: hi".into(),
                    partial: false
                },
                AgentEvent::TurnCompleted {
                    is_error: false,
                    result: Some("tool: hi".into()),
                    turn: None
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_denied_call_runs_nothing() {
        let mut h = spawn_with(tools()).await;
        send(
            &h,
            AgentCommand::UserMessage(r#"call echo {"text":"hi"}"#.into()),
        )
        .await;
        assert_eq!(
            next_n(&mut h, 2).await,
            call_events("echo", json!({"text": "hi"}))
        );
        send(&h, approval(CALL_ID, false)).await;
        assert_eq!(
            next_n(&mut h, 3).await,
            vec![
                AgentEvent::ToolResult {
                    id: CALL_ID.into(),
                    output: json!("denied"),
                    is_error: true
                },
                AgentEvent::AssistantText {
                    text: "denied".into(),
                    partial: false
                },
                AgentEvent::TurnCompleted {
                    is_error: true,
                    result: Some("denied".into()),
                    turn: None
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_failing_tool_ends_the_turn_in_error() {
        let mut h = spawn_with(tools()).await;
        send(&h, AgentCommand::UserMessage("call fail".into())).await;
        assert_eq!(next_n(&mut h, 2).await, call_events("fail", json!({})));
        send(&h, approval(CALL_ID, true)).await;
        assert_eq!(
            next_n(&mut h, 3).await,
            vec![
                AgentEvent::ToolResult {
                    id: CALL_ID.into(),
                    output: json!("nope"),
                    is_error: true
                },
                AgentEvent::AssistantText {
                    text: "tool: nope".into(),
                    partial: false
                },
                AgentEvent::TurnCompleted {
                    is_error: true,
                    result: Some("tool: nope".into()),
                    turn: None
                },
            ]
        );
    }

    #[tokio::test]
    async fn call_without_json_sends_an_empty_object() {
        let mut h = spawn_with(tools()).await;
        send(&h, AgentCommand::UserMessage("call echo".into())).await;
        assert_eq!(next_n(&mut h, 2).await, call_events("echo", json!({})));
    }

    #[tokio::test]
    async fn call_without_tools_says_so() {
        let mut h = spawn_with(None).await;
        send(&h, AgentCommand::UserMessage("call echo".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![
                AgentEvent::AssistantText {
                    text: "no tools".into(),
                    partial: false
                },
                AgentEvent::TurnCompleted {
                    is_error: true,
                    result: Some("no tools".into()),
                    turn: None
                },
            ]
        );
    }

    #[tokio::test]
    async fn ask_requests_approval_for_a_kind() {
        let mut h = spawn_with(None).await;
        let kinds = [
            ("read", "Read", ToolKind::Read),
            ("search", "Grep", ToolKind::Search),
            ("edit", "Edit", ToolKind::Edit),
            ("shell", "Bash", ToolKind::Shell),
            ("web", "WebFetch", ToolKind::Web),
            ("delegate", "Other", ToolKind::Other),
        ];
        for (asked, name, kind) in kinds {
            send(&h, AgentCommand::UserMessage(format!("ask {asked}"))).await;
            let input = json!({"path": "notes.txt"});
            assert_eq!(
                next_n(&mut h, 2).await,
                vec![
                    AgentEvent::ToolCall {
                        id: ASK_ID.into(),
                        name: name.into(),
                        kind,
                        input: input.clone()
                    },
                    AgentEvent::ApprovalRequested {
                        id: ASK_ID.into(),
                        tool: name.into(),
                        kind,
                        input
                    },
                ]
            );
            send(&h, approval(ASK_ID, asked != "shell")).await;
            let reply = if asked == "shell" {
                "denied"
            } else {
                "approved"
            };
            assert_eq!(next_n(&mut h, 2).await, answered(reply));
        }
    }

    #[tokio::test]
    async fn an_interrupted_call_ends_the_turn_in_error() {
        let mut h = spawn_with(tools()).await;
        send(&h, AgentCommand::UserMessage("call echo".into())).await;
        next_n(&mut h, 2).await;
        send(&h, AgentCommand::Interrupt).await;
        assert_eq!(
            next(&mut h).await,
            Some(AgentEvent::TurnCompleted {
                is_error: true,
                result: None,
                turn: None
            })
        );
    }
}
