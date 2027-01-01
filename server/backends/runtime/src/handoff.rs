//! The frames around the history a thread sends with the first message on
//! a new route: the seed's `<h7-history>` (routes spec 7.5) and 0.5's
//! `<h7-handoff>`, still read so a thread with an old handoff in flight
//! logs cleanly. The thread puts the frame before the person's message,
//! and the session records the message without it, so the thread's log
//! and every client show only what the person wrote.

/// The handoff frame's first line.
pub const OPEN: &str = "<h7-handoff>";
/// The handoff frame's last line; an empty line and the person's message
/// follow.
pub const CLOSE: &str = "</h7-handoff>";
/// The start of the seed frame's first line: its attributes and `>`
/// follow.
pub const HISTORY_OPEN: &str = "<h7-history";
/// The seed frame's last line; an empty line and the person's message
/// follow.
pub const HISTORY_CLOSE: &str = "</h7-history>";

/// `body` framed: `OPEN`, the body with any frame tag inside it escaped,
/// `CLOSE`, and an empty line, so the person's message follows directly.
pub fn frame(body: &str) -> String {
    format!("{OPEN}\n{}\n{CLOSE}\n\n", escape(body))
}

/// `body` in the seed frame: `<h7-history turns=".." sent="..">`, the
/// body with any frame tag inside it escaped, `HISTORY_CLOSE`, and an
/// empty line. `turns` and `sent` are turn ranges such as `1-57`.
pub fn history_frame(turns: &str, sent: &str, body: &str) -> String {
    format!(
        "{HISTORY_OPEN} turns=\"{}\" sent=\"{}\">\n{}\n{HISTORY_CLOSE}\n\n",
        attr(turns),
        attr(sent),
        escape(body)
    )
}

fn attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Each frame tag inside `text` with its `<` written `&lt;`, in any letter
/// case, so the first closing tag is the frame's own.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let tag = [OPEN, CLOSE, HISTORY_OPEN, HISTORY_CLOSE].iter().any(|t| {
            tail.get(..t.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(t))
        });
        out.push_str(if tag { "&lt;" } else { "<" });
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// `text` without a leading frame of either kind; `text` itself when it
/// has none.
pub fn without_frame(text: &str) -> &str {
    if let Some(body) = text.strip_prefix(OPEN).and_then(|t| t.strip_prefix('\n')) {
        return after(text, body, CLOSE);
    }
    let Some(rest) = text.strip_prefix(HISTORY_OPEN) else {
        return text;
    };
    // The first line is the open tag: attributes, then `>`.
    let Some(line_end) = rest.find('\n') else {
        return text;
    };
    let line = &rest[..line_end];
    if !line.ends_with('>') || !(line == ">" || line.starts_with(' ')) {
        return text;
    }
    after(text, &rest[line_end + 1..], HISTORY_CLOSE)
}

/// What follows the frame's `close` line and its empty line in `body`, or
/// `text` when the frame never closes.
fn after<'a>(text: &'a str, body: &'a str, close: &str) -> &'a str {
    let end = format!("\n{close}\n\n");
    match body.find(&end) {
        Some(at) => &body[at + end.len()..],
        None => text,
    }
}
