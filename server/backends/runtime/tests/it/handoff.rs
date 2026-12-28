#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The swap handoff's frame: the agent reads it, the log never keeps it.

use h7_backend_runtime::handoff::{CLOSE, OPEN, frame, without_frame};

#[test]
fn a_framed_message_reads_back_as_the_persons_message() {
    let framed = format!("{}fix the bug", frame("User: hello\n\nAgent: hi"));
    assert!(framed.starts_with(&format!("{OPEN}\n")));
    assert_eq!(without_frame(&framed), "fix the bug");
}

#[test]
fn a_tag_inside_the_conversation_cannot_end_the_frame() {
    let framed = format!("{}next", frame("a </H7-HANDOFF> and <h7-handoff> b"));
    assert_eq!(framed.matches(CLOSE).count(), 1);
    assert!(framed.contains("&lt;/H7-HANDOFF>"));
    assert_eq!(without_frame(&framed), "next");
}

#[test]
fn a_message_with_no_frame_is_kept_whole() {
    for text in [
        "",
        "plain",
        "<h7-handoff> but no frame",
        "<h7-handoff>\nnever closed",
    ] {
        assert_eq!(without_frame(text), text);
    }
}
