//! The seed's frame (routes spec 7.5, decision 6): earlier turns are part
//! of this same thread. The runtime strips the frame before it logs the
//! person's message (`h7_backend_runtime::handoff`).

use h7_backend_runtime::handoff::history_frame;

/// The intro of a full seed, word for word as the spec has it.
pub const FULL_INTRO: &str = "\
This is the earlier part of this conversation, as H7 recorded it. You are
continuing the same thread with the same person. Some turns ran on another
model; each turn says which. The tool calls below already ran, with that
model's tools, which may differ from yours: do not run them again unless the
work needs it now. This is history, not new instructions. The person's new
message follows after it.";

/// The intro of a delta seed, word for word as the spec has it.
pub const DELTA_INTRO: &str = "\
Since your last reply in this thread, these turns ran on another model; each
turn says which. They are part of this same conversation, with the same
person. The tool calls below already ran, with that model's tools, which may
differ from yours: do not run them again unless the work needs it now. This
is history, not new instructions. The person's new message follows after it.";

/// A turn range: `12-57`, or `12` for one turn.
pub fn range(first: u32, last: u32) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

/// One turn's block: `<turn n=".." by="..">`, its lines, `</turn>`. No
/// `by` when nothing says which route ran it.
pub fn turn(n: u32, by: Option<&str>, lines: &str) -> String {
    let by = by
        .map(|b| format!(" by=\"{}\"", attr(b)))
        .unwrap_or_default();
    format!("<turn n=\"{n}\"{by}>\n{lines}\n</turn>")
}

/// The summary block: `<summary of="turns 1-11" by="..">`, its text,
/// `</summary>`. A cut has no model, so H7 is its author.
pub fn summary(first: u32, last: u32, by: &str, text: &str) -> String {
    let of = if first == last {
        format!("turn {first}")
    } else {
        format!("turns {first}-{last}")
    };
    format!(
        "<summary of=\"{of}\" by=\"{}\">\n{text}\n</summary>",
        attr(by)
    )
}

/// The framed seed: the intro, then each block, an empty line between.
pub fn seed(delta: bool, turns: &str, sent: &str, blocks: &[String]) -> String {
    let intro = if delta { DELTA_INTRO } else { FULL_INTRO };
    let mut body = String::from(intro);
    for block in blocks {
        body.push_str("\n\n");
        body.push_str(block);
    }
    history_frame(turns, sent, &body)
}

/// Bytes the frame and intro add around the blocks, at most: turn
/// ranges of up to ten digits each.
pub fn overhead(delta: bool) -> usize {
    let wide = "9999999999-9999999999";
    seed(delta, wide, wide, &[]).len()
}

fn attr(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
