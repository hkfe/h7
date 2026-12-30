#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The swap handoff's text (`handoff::build`): what fits, what is cut,
//! the tool lines, and the notice that goes with it.

use h7_threads::handoff::{
    FIRST_CHARS, LeftOut, Line, MAX_CHARS, Reader, TOOL_CHARS, Turn, build, cut, fresh_notice,
    notice,
};

fn turn(user: &str, reply: &str) -> Turn {
    Turn {
        user: Some(user.into()),
        lines: vec![Line::Agent(reply.into())],
    }
}

fn text(turns: &[Turn]) -> String {
    build(turns, Reader::New).unwrap().text
}

#[test]
fn no_conversation_hands_nothing() {
    assert_eq!(build(&[], Reader::New), None);
    assert_eq!(build(&[Turn::default()], Reader::Returning), None);
}

#[test]
fn a_conversation_that_fits_goes_whole_in_order() {
    let text = text(&[turn("one", "first answer"), turn("two", "second answer")]);
    let at = |s: &str| text.find(s).unwrap();
    assert!(at("User: one") < at("Agent: first answer"));
    assert!(at("Agent: first answer") < at("User: two"));
    assert!(!text.contains("left out"));
    assert!(text.contains("before changing to you"));
}

#[test]
fn a_returning_reader_is_told_it_gets_only_what_it_missed() {
    let h = build(&[turn("one", "ok")], Reader::Returning).unwrap();
    assert!(h.text.contains("You worked on this conversation earlier"));
}

#[test]
fn tool_calls_and_results_are_one_line_each() {
    let t = Turn {
        user: Some("test it".into()),
        lines: vec![
            Line::Tool("Run cargo test".into()),
            Line::Result {
                ok: false,
                output: "\n  error: one\nmore".into(),
            },
            Line::Result {
                ok: true,
                output: "x".repeat(500),
            },
            Line::Agent("it fails".into()),
        ],
    };
    let text = text(&[t]);
    assert!(text.contains("Tool: Run cargo test\nResult: failed, error: one\nResult: ok, x"));
    let long = text.lines().find(|l| l.starts_with("Result: ok")).unwrap();
    assert_eq!(long.chars().count(), TOOL_CHARS);
    assert!(long.ends_with('…'));
}

#[test]
fn an_older_turn_loses_its_tool_lines_before_it_is_left_out() {
    let tools = |n: usize| {
        (0..n)
            .flat_map(|i| [Line::Tool(format!("Run step {i} {}", "y".repeat(150)))])
            .collect::<Vec<_>>()
    };
    let mut old = turn("old", "old answer");
    old.lines.extend(tools(200));
    let mut new = turn("new", &"z".repeat(19_000));
    new.lines.extend(tools(100));
    let h = build(&[turn("first", "ok"), old, new], Reader::New).unwrap();
    assert!(h.text.chars().count() <= MAX_CHARS);
    assert!(h.text.contains("User: old") && h.text.contains("Agent: old answer"));
    assert_eq!(
        h.left_out,
        LeftOut {
            turns: 0,
            without_tools: 1,
            images: 0
        }
    );
}

#[test]
fn a_long_conversation_keeps_the_first_message_and_the_newest_turns() {
    let long = "x".repeat(15_000);
    let mut turns = vec![turn(&format!("first {long}"), "ok")];
    for i in 0..20 {
        turns.push(turn(&format!("message {i} {long}"), &format!("reply {i}")));
    }
    let h = build(&turns, Reader::New).unwrap();
    let text = h.text;
    assert!(
        text.chars().count() <= MAX_CHARS,
        "{}",
        text.chars().count()
    );
    assert!(text.contains("User: first"));
    assert!(text.contains("message 19"), "the newest turn is kept");
    assert!(!text.contains("message 0 "), "the oldest turns go");
    assert!(text.contains("turns left out"));
    assert!(h.left_out.turns > 0);
}

#[test]
fn a_cut_keeps_the_start_and_the_end() {
    let text = format!("start{}end", "m".repeat(FIRST_CHARS));
    let short = cut(&text, 100);
    assert!(short.chars().count() <= 100);
    assert!(short.starts_with("start") && short.ends_with("end"));
    assert!(short.contains("characters left out"));
    assert_eq!(cut("short", 100), "short");
}

#[test]
fn the_notice_says_where_the_thread_goes_on_and_what_is_sent() {
    assert_eq!(
        notice("Codex", "Codex's provider", false, Some(LeftOut::default())),
        "This thread is on Codex now. Your next message also sends the conversation so far to \
         Codex's provider."
    );
    assert_eq!(
        notice("Codex", "Codex's provider", false, None),
        "This thread is on Codex now."
    );
    assert_eq!(
        notice("Claude Code", "that account", true, None),
        "This thread is on Claude Code now. It goes on in its earlier chat and missed nothing \
         since."
    );
    assert_eq!(
        notice(
            "Codex (Work)",
            "that account",
            true,
            Some(LeftOut {
                turns: 2,
                without_tools: 1,
                images: 3
            })
        ),
        "This thread is on Codex (Work) now. It goes on in its earlier chat, and your next message \
         also sends what it missed since then to that account. It is too long to send whole. Left \
         out: 3 images, 2 older turns, the tool calls of 1 turn."
    );
}

#[test]
fn a_new_chat_says_that_it_is_new_and_what_is_sent() {
    let start = "This thread starts a new chat on Codex (Work).";
    assert_eq!(fresh_notice("Codex (Work)", None), start);
    let cut = LeftOut {
        turns: 1,
        without_tools: 0,
        images: 0,
    };
    assert_eq!(
        fresh_notice("Codex (Work)", Some(cut)),
        format!(
            "{start} Your next message also sends the conversation so far. It is too long to \
             send whole. Left out: 1 older turn."
        )
    );
}
