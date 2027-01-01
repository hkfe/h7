#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The seed's and the swap handoff's frames: the agent reads them, the
//! log never keeps them.

use h7_backend_runtime::handoff::{
    CLOSE, HISTORY_CLOSE, OPEN, frame, history_frame, without_frame,
};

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
        "<h7-history turns=\"1\" sent=\"1\">\nnever closed",
        "<h7-historyx>\nbody\n</h7-history>\n\nnext",
        "<h7-history turns=\"1\"",
    ] {
        assert_eq!(without_frame(text), text);
    }
}

#[test]
fn a_seed_reads_back_as_the_persons_message() {
    let framed = format!(
        "{}fix the bug",
        history_frame("1-57", "12-57", "<turn n=\"12\">\nUser: hi\n</turn>")
    );
    assert!(framed.starts_with("<h7-history turns=\"1-57\" sent=\"12-57\">\n"));
    assert_eq!(without_frame(&framed), "fix the bug");
}

#[test]
fn a_tag_inside_the_history_cannot_end_the_seed() {
    let framed = format!(
        "{}next",
        history_frame(
            "1",
            "1",
            "a </H7-HISTORY> and <h7-history> and </h7-handoff> b"
        )
    );
    assert_eq!(framed.matches(HISTORY_CLOSE).count(), 1);
    assert!(framed.contains("&lt;/H7-HISTORY>"));
    assert!(framed.contains("&lt;h7-history>"));
    assert!(framed.contains("&lt;/h7-handoff>"));
    assert_eq!(without_frame(&framed), "next");
}
