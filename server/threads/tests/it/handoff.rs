#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The swap handoff's text (`handoff::build`): what fits, what is cut.

use h7_threads::handoff::{FIRST_CHARS, MAX_CHARS, Turn, build, cut};

fn turn(user: &str, reply: &str) -> Turn {
    Turn {
        user: Some(user.into()),
        replies: vec![reply.into()],
    }
}

#[test]
fn no_conversation_hands_nothing() {
    assert_eq!(build(&[]), None);
    assert_eq!(build(&[Turn::default()]), None);
}

#[test]
fn a_conversation_that_fits_goes_whole_in_order() {
    let text = build(&[turn("one", "first answer"), turn("two", "second answer")]).unwrap();
    let at = |s: &str| text.find(s).unwrap();
    assert!(at("User: one") < at("Agent: first answer"));
    assert!(at("Agent: first answer") < at("User: two"));
    assert!(!text.contains("left out"));
}

#[test]
fn a_long_conversation_keeps_the_first_message_and_the_newest_turns() {
    let long = "x".repeat(15_000);
    let mut turns = vec![turn(&format!("first {long}"), "ok")];
    for i in 0..20 {
        turns.push(turn(&format!("message {i} {long}"), &format!("reply {i}")));
    }
    let text = build(&turns).unwrap();
    assert!(
        text.chars().count() <= MAX_CHARS,
        "{}",
        text.chars().count()
    );
    assert!(text.contains("User: first"));
    assert!(text.contains("message 19"), "the newest turn is kept");
    assert!(!text.contains("message 0 "), "the oldest turns go");
    assert!(text.contains("turns left out"));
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
