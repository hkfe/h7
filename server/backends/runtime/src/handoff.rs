//! The frame around the conversation a thread hands to a new backend
//! after a swap (0.5's `<h7-handoff>`): the thread puts it before the
//! person's first message to that backend, and the session records the
//! message without it, so the thread's log and every client show only
//! what the person wrote.

/// The frame's first line.
pub const OPEN: &str = "<h7-handoff>";
/// The frame's last line; an empty line and the person's message follow.
pub const CLOSE: &str = "</h7-handoff>";

/// `body` framed: `OPEN`, the body with either tag inside it escaped,
/// `CLOSE`, and an empty line, so the person's message follows directly.
pub fn frame(body: &str) -> String {
    format!("{OPEN}\n{}\n{CLOSE}\n\n", escape(body))
}

/// Either tag inside `text` with its `<` written `&lt;`, in any letter
/// case, so the first `CLOSE` is the frame's own.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let tag = [OPEN, CLOSE].iter().any(|t| {
            tail.get(..t.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(t))
        });
        out.push_str(if tag { "&lt;" } else { "<" });
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// `text` without a leading frame; `text` itself when it has none.
pub fn without_frame(text: &str) -> &str {
    let Some(body) = text.strip_prefix(OPEN).and_then(|t| t.strip_prefix('\n')) else {
        return text;
    };
    let end = format!("\n{CLOSE}\n\n");
    match body.find(&end) {
        Some(at) => &body[at + end.len()..],
        None => text,
    }
}
