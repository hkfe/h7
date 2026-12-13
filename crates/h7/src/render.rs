//! Plain-text rendering of agent events for the terminal commands.

use std::borrow::Cow;
use std::io::{self, Write};

use h7_protocol::event::{AgentEvent, NoticeLevel};

/// `text` with its control characters written as escapes (`\n`, `\u{1b}`).
/// These values come from the server, the backend and directory names:
/// printed as they are, a newline would break a table or a one-line field and
/// an escape sequence would be carried out by the terminal. The same goes for
/// the bidirectional formatting characters, which reorder what follows them
/// on screen, and the Unicode line and paragraph separators.
pub(crate) fn printable(text: &str) -> String {
    escaped(text, |_| false)
}

/// Like [`printable`], but keeps line breaks and tabs: for multi-line text
/// such as the assistant's.
pub(crate) fn printable_text(text: &str) -> String {
    escaped(text, |c| matches!(c, '\n' | '\t'))
}

fn escaped(text: &str, keep: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if (c.is_control() || is_bidi_or_separator(c)) && !keep(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// The bidirectional formatting characters (marks, embeddings, overrides and
/// isolates) and U+2028/U+2029.
fn is_bidi_or_separator(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Which of the two streams `render` writes to are terminals, and whether
/// reasoning is printed (`--reasoning`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Terminals {
    pub out: bool,
    pub err: bool,
    pub reasoning: bool,
}

/// `--reasoning` of the command this process runs.
static SHOW_REASONING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sets whether the events this process prints include reasoning.
pub fn show_reasoning(on: bool) {
    SHOW_REASONING.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether `--reasoning` was given.
pub fn reasoning_shown() -> bool {
    SHOW_REASONING.load(std::sync::atomic::Ordering::Relaxed)
}

/// Writes one event: normal output to `out`, errors to `err`. Events the
/// plain-text view does not show print nothing. Text from the server written
/// to a terminal has its control characters escaped (see [`printable`]), so
/// the backend cannot drive the terminal; written elsewhere it is passed on
/// as it is.
pub fn render(
    event: &AgentEvent,
    out: &mut impl Write,
    err: &mut impl Write,
    terminals: Terminals,
) -> io::Result<()> {
    let on_out = terminals.out;
    let on_err = terminals.err;
    match event {
        AgentEvent::AssistantText {
            text: said,
            partial: false,
        } => writeln!(out, "{}", text(said, on_out)),
        AgentEvent::UserMessage { text: said, .. } => writeln!(out, "> {}", text(said, on_out)),
        AgentEvent::ToolCall { name, .. } => writeln!(out, "[tool] {}", field(name, on_out)),
        AgentEvent::ToolResult { is_error: true, .. } => writeln!(out, "[tool error]"),
        AgentEvent::BackendError { message } => {
            writeln!(err, "[error] {}", text(message, on_err))
        }
        // From H7 or a plugin: warnings and errors go where errors go.
        AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: said,
        } => writeln!(out, "[notice] {}", text(said, on_out)),
        AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: said,
        } => writeln!(err, "[warning] {}", text(said, on_err)),
        AgentEvent::Notice {
            level: NoticeLevel::Error,
            text: said,
        } => writeln!(err, "[error] {}", text(said, on_err)),
        // The input as compact JSON, so a script can answer with `h7 approve`.
        AgentEvent::ApprovalRequested { id, tool, input, .. } => writeln!(
            out,
            "[approval {}] {} {}",
            field(id, on_out),
            field(tool, on_out),
            field(&input.to_string(), on_out)
        ),
        AgentEvent::ApprovalResolved { id, approved: true } => {
            writeln!(out, "[approved {}]", field(id, on_out))
        }
        AgentEvent::ApprovalResolved {
            id,
            approved: false,
        } => writeln!(out, "[denied {}]", field(id, on_out)),
        // Why a turn failed, when the turn says: a message dropped before it
        // reached the backend, a session that exited mid-turn.
        AgentEvent::TurnCompleted {
            is_error: true,
            result: Some(result),
            ..
        } => writeln!(err, "[error] {}", text(result, on_err)),
        // A recorded block, with `--reasoning`: dimmed on a terminal without `NO_COLOR`.
        AgentEvent::Reasoning {
            text: said,
            partial: false,
            ..
        } if terminals.reasoning && !said.trim().is_empty() => {
            let said = text(said.trim_end(), on_out).replace('\n', "\n  ");
            // `NO_COLOR` (no-color.org) keeps it plain, as in the TUI.
            if on_out && std::env::var_os("NO_COLOR").is_none() {
                writeln!(out, "\x1b[2m∴ {said}\x1b[0m")
            } else {
                writeln!(out, "∴ {said}")
            }
        }
        AgentEvent::SessionExited { code: Some(code) } => writeln!(out, "[exited {code}]"),
        AgentEvent::SessionExited { code: None } => writeln!(out, "[exited]"),
        // Partial chunks are ignored in M1; the final text carries the whole message.
        AgentEvent::AssistantText { partial: true, .. }
        | AgentEvent::ToolResult {
            is_error: false, ..
        }
        | AgentEvent::SessionStarted { .. }
        | AgentEvent::Usage { .. }
        | AgentEvent::TurnCompleted { .. }
        | AgentEvent::Raw { .. }
        // A refused switch comes with a notice of its own.
        | AgentEvent::ModeChanged { .. }
        // Reasoning without `--reasoning`; live output never reaches here.
        | AgentEvent::Reasoning { .. }
        | AgentEvent::ToolProgress { .. }
        | AgentEvent::TunnelStatus { .. }
        | AgentEvent::SessionSuspended { .. }
        | AgentEvent::SessionResumed { .. }
        // An event type from a newer server.
        | AgentEvent::Unknown => Ok(()),
        AgentEvent::Context { text: said, from } => writeln!(
            out,
            "⊕ context from {}: {}",
            field(from, on_out),
            field(first_line(said), on_out)
        ),
        AgentEvent::Relay {
            from,
            to,
            hop,
            text: said,
        } => writeln!(
            out,
            "⇄ {} → {} (hop {hop}): {}",
            field(&short_id(from), on_out),
            field(&short_id(to), on_out),
            field(first_line(said), on_out)
        ),
        // An AgentTunnel message: who from (or to), then its first line.
        AgentEvent::Tunnel { dir, envelope, .. } => {
            let (arrow, peer) = match dir {
                h7_protocol::tunnel::Direction::In => ("\u{21e0}", &envelope.from),
                h7_protocol::tunnel::Direction::Out => ("\u{21e2}", &envelope.to),
            };
            let peer = peer.strip_prefix("session:").map_or_else(|| peer.clone(), short_id);
            writeln!(
                out,
                "{arrow} {}: {}",
                field(&peer, on_out),
                field(first_line(&envelope.body), on_out)
            )
        }
        AgentEvent::Custom {
            plugin, name, view, ..
        } => match view.as_ref().and_then(|v| v.lines.first()) {
            Some(span) => writeln!(
                out,
                "[{}/{}] {}",
                field(plugin, on_out),
                field(name, on_out),
                field(first_line(&span.text), on_out)
            ),
            None => writeln!(out, "[{}/{}]", field(plugin, on_out), field(name, on_out)),
        },
    }
}

/// A session id as shown next to others: its first 8 characters.
pub(crate) fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("")
}

/// A one-line field as written to a terminal (`terminal`) or elsewhere.
fn field(text: &str, terminal: bool) -> Cow<'_, str> {
    if terminal {
        Cow::Owned(printable(text))
    } else {
        Cow::Borrowed(text)
    }
}

/// Multi-line text as written to a terminal (`terminal`) or elsewhere.
fn text(text: &str, terminal: bool) -> Cow<'_, str> {
    if terminal {
        Cow::Owned(printable_text(text))
    } else {
        Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use h7_protocol::event::ToolKind;
    use serde_json::json;

    use super::*;

    /// Renders one event and returns what went to (stdout, stderr).
    fn rendered(event: &AgentEvent) -> (String, String) {
        rendered_to(event, Terminals::default())
    }

    /// Renders one event as if `terminals` said which streams are terminals.
    fn rendered_to(event: &AgentEvent, terminals: Terminals) -> (String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        render(event, &mut out, &mut err, terminals).unwrap();
        (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    fn text(text: &str, partial: bool) -> AgentEvent {
        AgentEvent::AssistantText {
            text: text.into(),
            partial,
        }
    }

    #[test]
    fn final_assistant_text_prints_with_newline() {
        assert_eq!(
            rendered(&text("hi\nthere", false)),
            ("hi\nthere\n".into(), String::new())
        );
    }

    #[test]
    fn partial_assistant_text_is_ignored() {
        assert_eq!(rendered(&text("hi", true)), (String::new(), String::new()));
    }

    #[test]
    fn user_message_is_prefixed() {
        let event = AgentEvent::UserMessage {
            text: "ask".into(),
            turn: Some(1),
        };
        assert_eq!(rendered(&event), ("> ask\n".into(), String::new()));
    }

    #[test]
    fn tool_call_prints_its_name() {
        let event = AgentEvent::ToolCall {
            id: "1".into(),
            name: "Read".into(),
            kind: ToolKind::Other,
            input: json!({"path": "x"}),
        };
        assert_eq!(rendered(&event), ("[tool] Read\n".into(), String::new()));
    }

    #[test]
    fn tool_result_prints_only_errors() {
        let result = |is_error| AgentEvent::ToolResult {
            id: "1".into(),
            output: json!("out"),
            is_error,
        };
        assert_eq!(
            rendered(&result(true)),
            ("[tool error]\n".into(), String::new())
        );
        assert_eq!(rendered(&result(false)), (String::new(), String::new()));
    }

    #[test]
    fn backend_error_goes_to_stderr() {
        let event = AgentEvent::BackendError {
            message: "boom".into(),
        };
        assert_eq!(rendered(&event), (String::new(), "[error] boom\n".into()));
    }

    #[test]
    fn a_failed_turn_with_a_reason_prints_it_to_stderr() {
        let failed = AgentEvent::TurnCompleted {
            is_error: true,
            result: Some("session exited".into()),
            turn: Some(2),
        };
        assert_eq!(
            rendered(&failed),
            (String::new(), "[error] session exited\n".into())
        );
        let interrupted = AgentEvent::TurnCompleted {
            is_error: true,
            result: None,
            turn: Some(2),
        };
        assert_eq!(rendered(&interrupted), (String::new(), String::new()));
    }

    #[test]
    fn session_exited_prints_the_code() {
        let exited = |code| AgentEvent::SessionExited { code };
        assert_eq!(
            rendered(&exited(Some(0))),
            ("[exited 0]\n".into(), String::new())
        );
        assert_eq!(
            rendered(&exited(Some(3))),
            ("[exited 3]\n".into(), String::new())
        );
        assert_eq!(
            rendered(&exited(None)),
            ("[exited]\n".into(), String::new())
        );
    }

    #[test]
    fn approvals_print_their_id_tool_input_and_answer() {
        let requested = AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "shell".into(),
            kind: ToolKind::Other,
            input: json!({"command": "echo hi"}),
        };
        assert_eq!(
            rendered(&requested),
            (
                "[approval a1] shell {\"command\":\"echo hi\"}\n".into(),
                String::new()
            )
        );
        let resolved = |approved| AgentEvent::ApprovalResolved {
            id: "a1".into(),
            approved,
        };
        assert_eq!(
            rendered(&resolved(true)),
            ("[approved a1]\n".into(), String::new())
        );
        assert_eq!(
            rendered(&resolved(false)),
            ("[denied a1]\n".into(), String::new())
        );
    }

    #[test]
    fn everything_else_prints_nothing() {
        let silent = [
            AgentEvent::SessionStarted {
                backend: "fake".into(),
                model: None,
                backend_session_id: None,
            },
            AgentEvent::Usage {
                input_tokens: 1,
                output_tokens: 2,
                cost_usd: None,
                context_tokens: None,
                context_window: None,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("the final text, already printed".into()),
                turn: Some(1),
            },
            AgentEvent::Raw {
                backend: "fake".into(),
                data: json!({}),
            },
            AgentEvent::Unknown,
        ];
        for event in &silent {
            assert_eq!(rendered(event), (String::new(), String::new()), "{event:?}");
        }
    }

    const BOTH: Terminals = Terminals {
        out: true,
        err: true,
        reasoning: false,
    };

    #[test]
    fn reasoning_prints_only_with_the_flag_dimmed_on_a_terminal() {
        let event = AgentEvent::Reasoning {
            id: "r".into(),
            text: "first\nsecond\n".into(),
            partial: false,
            summary: false,
        };
        assert_eq!(rendered(&event).0, "");
        let file = Terminals {
            reasoning: true,
            ..Terminals::default()
        };
        assert_eq!(rendered_to(&event, file).0, "∴ first\n  second\n");
        let tty = Terminals {
            reasoning: true,
            ..BOTH
        };
        assert_eq!(
            rendered_to(&event, tty).0,
            "\x1b[2m∴ first\n  second\x1b[0m\n"
        );
    }

    /// On a terminal, text from the backend cannot carry out escape
    /// sequences (a clipboard write, a title change): control characters
    /// are written as escapes, except the line breaks and tabs of the
    /// assistant's text.
    #[test]
    fn control_characters_are_escaped_on_a_terminal() {
        let osc = "\x1b]52;c;cm0gLXJmIH4=\x07";
        let shown = "\\u{1b}]52;c;cm0gLXJmIH4=\\u{7}";
        let event = text(&format!("one\n\ttwo{osc}\r\u{9b}2J\u{202e}"), false);
        assert_eq!(
            rendered_to(&event, BOTH),
            (
                format!("one\n\ttwo{shown}\\r\\u{{9b}}2J\\u{{202e}}\n"),
                String::new()
            )
        );
        let user = AgentEvent::UserMessage {
            text: format!("a\nb{osc}"),
            turn: None,
        };
        assert_eq!(rendered_to(&user, BOTH).0, format!("> a\nb{shown}\n"));
        let approval = AgentEvent::ApprovalRequested {
            id: format!("a\n1{osc}"),
            tool: format!("sh\tell{osc}"),
            kind: ToolKind::Other,
            input: json!({ "command": format!("x\u{9b}{osc}") }),
        };
        assert_eq!(
            rendered_to(&approval, BOTH).0,
            format!(
                "[approval a\\n1{shown}] sh\\tell{shown} {{\"command\":\"x\\u{{9b}}\\u001b]52;c;cm0gLXJmIH4=\\u0007\"}}\n"
            )
        );
        let resolved = AgentEvent::ApprovalResolved {
            id: format!("a1{osc}"),
            approved: true,
        };
        assert_eq!(
            rendered_to(&resolved, BOTH).0,
            format!("[approved a1{shown}]\n")
        );
        let tool = AgentEvent::ToolCall {
            id: "1".into(),
            name: format!("Read{osc}"),
            kind: ToolKind::Other,
            input: json!({}),
        };
        assert_eq!(rendered_to(&tool, BOTH).0, format!("[tool] Read{shown}\n"));
        let failed = AgentEvent::TurnCompleted {
            is_error: true,
            result: Some(format!("bad\nturn{osc}")),
            turn: Some(1),
        };
        assert_eq!(
            rendered_to(&failed, BOTH).1,
            format!("[error] bad\nturn{shown}\n")
        );
        let error = AgentEvent::BackendError {
            message: format!("boom{osc}"),
        };
        assert_eq!(
            rendered_to(&error, BOTH).1,
            format!("[error] boom{shown}\n")
        );
    }

    /// Piped into a file or a script, the text is passed on as it is; each
    /// stream is judged on its own.
    #[test]
    fn text_is_passed_on_as_is_when_not_a_terminal() {
        let osc = "\x1b]0;title\x07";
        let event = text(&format!("hi{osc}"), false);
        assert_eq!(rendered(&event).0, format!("hi{osc}\n"));
        let error = AgentEvent::BackendError {
            message: format!("boom{osc}"),
        };
        let err_only = Terminals {
            out: false,
            err: true,
            reasoning: false,
        };
        assert_eq!(
            rendered_to(&error, err_only).1,
            "[error] boom\\u{1b}]0;title\\u{7}\n"
        );
        let out_only = Terminals {
            out: true,
            err: false,
            reasoning: false,
        };
        assert_eq!(
            rendered_to(&error, out_only).1,
            format!("[error] boom{osc}\n")
        );
    }

    #[test]
    fn context_and_relay_print_their_first_line() {
        let context = AgentEvent::Context {
            text: "line one\nline two".into(),
            from: "notes".into(),
        };
        assert_eq!(
            rendered(&context),
            ("⊕ context from notes: line one\n".into(), String::new())
        );
        let relay = AgentEvent::Relay {
            from: "abcdefghijkl".into(),
            to: "s2".into(),
            hop: 2,
            text: "hello\nthere\u{1b}".into(),
        };
        assert_eq!(
            rendered(&relay),
            ("⇄ abcdefgh → s2 (hop 2): hello\n".into(), String::new())
        );
    }

    #[test]
    fn a_tunnel_message_prints_its_peer_and_first_line() {
        let envelope: h7_protocol::tunnel::Envelope = serde_json::from_value(json!({
            "id": "msg_1", "from": "session:abcdefghijkl", "to": "plugin:ci", "kind": "tell",
            "correlation": "msg_1", "hop": 1, "body": "green\nmore", "sent_at_ms": 0
        }))
        .unwrap();
        let event = |dir| AgentEvent::Tunnel {
            dir,
            via: h7_protocol::tunnel::Via::Turn,
            envelope: Box::new(envelope.clone()),
        };
        assert_eq!(
            rendered(&event(h7_protocol::tunnel::Direction::In)).0,
            "\u{21e0} abcdefgh: green\n"
        );
        assert_eq!(
            rendered(&event(h7_protocol::tunnel::Direction::Out)).0,
            "\u{21e2} plugin:ci: green\n"
        );
    }

    #[test]
    fn a_custom_event_prints_its_first_view_line() {
        use h7_protocol::ui::{Block, Span};
        let custom = |view| AgentEvent::Custom {
            plugin: "build".into(),
            name: "result".into(),
            data: json!({}),
            view,
        };
        let view = Block {
            lines: vec![Span::plain("build passed"), Span::plain("2 warnings")],
            diff: None,
        };
        assert_eq!(
            rendered(&custom(Some(view))),
            ("[build/result] build passed\n".into(), String::new())
        );
        assert_eq!(
            rendered(&custom(None)),
            ("[build/result]\n".into(), String::new())
        );
    }

    #[test]
    fn notices_print_by_level() {
        let notice = |level| AgentEvent::Notice {
            level,
            text: "plugin\nsays".into(),
        };
        assert_eq!(
            rendered(&notice(NoticeLevel::Info)),
            ("[notice] plugin\nsays\n".into(), String::new())
        );
        assert_eq!(
            rendered(&notice(NoticeLevel::Warn)),
            (String::new(), "[warning] plugin\nsays\n".into())
        );
        assert_eq!(
            rendered(&notice(NoticeLevel::Error)),
            (String::new(), "[error] plugin\nsays\n".into())
        );
        let osc = "\x1b]0;title\x07";
        let shown = "\\u{1b}]0;title\\u{7}";
        let on_terminal = AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("hi{osc}"),
        };
        assert_eq!(
            rendered_to(&on_terminal, BOTH).0,
            format!("[notice] hi{shown}\n")
        );
    }
}
