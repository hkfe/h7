#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::*;

/// A toy backend: `end` ends the turn, `sub:<text>` is a subagent's text,
/// anything else is main text.
struct Toy;

impl LineHandler for Toy {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        if line == "end" {
            return vec![BackendEvent::main(EventBody::TurnEnded {
                status: TurnStatus::Completed,
                usage: Usage::default(),
                context_tokens: 0,
                context_window: 0,
                cost_usd: None,
                duration_ms: 0,
            })];
        }
        match line.strip_prefix("sub:") {
            Some(text) => vec![BackendEvent::sub(
                AgentId::new("a"),
                EventBody::Text { text: text.into() },
            )],
            None => vec![BackendEvent::main(EventBody::Text { text: line.into() })],
        }
    }
}

fn kinds(events: &[BackendEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| {
            let who = e.agent.as_ref().map_or("main", AgentId::as_str);
            match &e.body {
                EventBody::Text { text } => format!("{who}:text:{text}"),
                EventBody::TurnStarted => format!("{who}:start"),
                EventBody::TurnEnded { .. } => format!("{who}:end"),
                EventBody::Notice { code, .. } => {
                    format!("{who}:notice:{}", code.clone().unwrap_or_default())
                }
                other => format!("{who}:{other:?}"),
            }
        })
        .collect()
}

const INPUT: &[u8] = b"hi\nthere\nend\nsub:x\nagain\nend\n";

#[test]
fn a_turn_start_is_added_before_the_first_main_event_of_each_turn() {
    let mut stream = Lines::new(Toy);
    let events = replay(&mut stream, INPUT, 1000);
    assert_eq!(
        kinds(&events),
        [
            "main:start",
            "main:text:hi",
            "main:text:there",
            "main:end",
            "a:text:x",
            "main:start",
            "main:text:again",
            "main:end",
        ]
    );
}

#[test]
fn chunking_never_changes_the_events() {
    let whole = replay(&mut Lines::new(Toy), INPUT, 1000);
    for chunk in [1, 2, 3, 7] {
        assert_eq!(
            replay(&mut Lines::new(Toy), INPUT, chunk),
            whole,
            "chunk {chunk}"
        );
    }
}

#[test]
fn an_oversized_line_is_a_coded_warning_and_a_partial_last_line_is_read() {
    let mut stream = Lines::with_max(Toy, 4);
    let mut events = stream.feed(b"toolong\nok\nta");
    events.extend(stream.feed(b"il"));
    events.extend(stream.finish());
    assert_eq!(
        kinds(&events),
        [
            "main:notice:h7/backend_bad_line",
            "main:start",
            "main:text:ok",
            "main:text:tail"
        ]
    );
}

#[test]
fn a_turn_start_the_handler_sends_itself_is_not_doubled() {
    let mut gate = TurnGate::default();
    let out = gate.pass(vec![
        BackendEvent::main(EventBody::TurnStarted),
        BackendEvent::main(EventBody::Text { text: "a".into() }),
        BackendEvent::main(EventBody::TurnStarted),
    ]);
    assert_eq!(kinds(&out), ["main:start", "main:text:a"]);
    assert!(gate.is_open());
}

#[test]
fn only_turn_content_opens_a_turn() {
    assert!(opens_turn(&EventBody::ToolCall {
        id: "t".into(),
        name: "Bash".into(),
        input: serde_json::json!({})
    }));
    assert!(!opens_turn(&EventBody::notice("news".into())));
    assert!(!opens_turn(&EventBody::ModelChanged { model: "m".into() }));
}

#[test]
fn a_turn_ending_notice_sits_inside_its_turn() {
    // A turn that fails before any content: the failure belongs to it.
    let mut gate = TurnGate::default();
    let out = gate.pass(vec![
        BackendEvent::main(EventBody::error(codes::TURN_FAILED, "boom".into())),
        BackendEvent::main(EventBody::TurnEnded {
            status: TurnStatus::Failed,
            usage: Usage::default(),
            context_tokens: 0,
            context_window: 0,
            cost_usd: None,
            duration_ms: 0,
        }),
        BackendEvent::main(EventBody::warn(codes::BAD_LINE, "between turns".into())),
    ]);
    assert_eq!(
        kinds(&out),
        [
            "main:start",
            "main:notice:h7/backend_turn_failed",
            "main:end",
            "main:notice:h7/backend_bad_line"
        ]
    );
    assert!(!gate.is_open());
    assert!(opens_turn(&EventBody::warn(
        codes::TURN_STOPPED,
        "refusal".into()
    )));
    assert!(!opens_turn(&EventBody::error(
        codes::BACKEND_ERROR,
        "busy".into()
    )));
    // A handler with no JSON-RPC hands over no responses.
    assert!(Lines::new(Toy).take_responses().is_empty());
}

/// A handler that records its end and has a reply waiting.
struct Ending;

impl LineHandler for Ending {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        vec![BackendEvent::main(EventBody::Text { text: line.into() })]
    }

    fn end(&mut self) -> Vec<BackendEvent> {
        vec![BackendEvent::main(EventBody::notice("ended".into()))]
    }

    fn take_replies(&mut self) -> Vec<String> {
        vec!["reply".into()]
    }
}

#[test]
fn finish_ends_the_handler_and_replies_are_handed_over() {
    let mut stream = Lines::new(Ending);
    let mut events = stream.feed(b"a\nb");
    events.extend(stream.finish());
    assert_eq!(
        kinds(&events),
        ["main:start", "main:text:a", "main:text:b", "main:notice:"]
    );
    assert_eq!(stream.take_replies(), ["reply"]);
}
