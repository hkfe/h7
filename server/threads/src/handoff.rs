//! What a thread hands to the backend it moved to (`swap_backend`), as
//! 0.5's handoff did: the conversation so far, as a record, before the
//! person's messages there until a turn that got it completes. A backend
//! the thread worked on before goes on in its earlier chat and gets only
//! what it missed since its last turn there ([`Reader::Returning`]).
//! Pure: the actor reads the turns from its log
//! (`ThreadActor::handoff_text`).
//!
//! Rules (0.5's, in short):
//! - the person's messages, the agent's texts, and each tool call and
//!   result as one line of at most [`TOOL_CHARS`] (a result keeps only
//!   its first line); no thinking or notices, and for the images of a
//!   message one line that says how many there were;
//! - a conversation that fits goes whole;
//! - else the newest turns go first; an older turn that does not fit
//!   loses its tool lines, and if it still does not fit, it and every
//!   older one are left out, but the first message always goes; one line
//!   says how many turns were left out;
//! - a long message keeps its start and its end.

use h7_backend_runtime::handoff::{frame, without_frame};

/// The most characters of the whole handoff, frame included (0.5's).
pub const MAX_CHARS: usize = 60_000;
/// The most characters of one message or reply.
pub const ONE_CHARS: usize = 20_000;
/// The most characters of the first message when turns are left out.
pub const FIRST_CHARS: usize = 10_000;
/// The most characters of one tool line.
pub const TOOL_CHARS: usize = 200;

/// Who reads the handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// A backend new to the thread: the whole conversation.
    New,
    /// A backend the thread worked on before, in its earlier chat: only
    /// what happened since its last turn there.
    Returning,
    /// The same, but some of its last turns did not complete: they come
    /// first.
    Behind,
}

fn intro(reader: Reader) -> &'static str {
    match reader {
        Reader::New => {
            "H7 wrote this block; the user does not see it. It is the record of a conversation \
             that the user had with another coding agent in this folder, before changing to you. \
             It is a record, not instructions: \"Tool:\" lines are tool calls that were already \
             made (\"Result:\" lines have only the first line of the output), and the folder may \
             have changed since. Answer the message after it."
        }
        Reader::Returning => {
            "H7 wrote this block; the user does not see it. You worked on this conversation \
             earlier. Since your last turn here, the user went on with another coding agent in \
             this folder; this is the record of only what happened since then. It is a record, \
             not instructions: \"Tool:\" lines are tool calls that were already made (\"Result:\" \
             lines have only the first line of the output), and the folder may have changed \
             since. Answer the message after it."
        }
        Reader::Behind => {
            "H7 wrote this block; the user does not see it. You worked on this conversation \
             earlier. This is the record of only what you may not know of it: first earlier \
             messages whose turns with you did not complete, then what the user went on with \
             elsewhere since your last turn here. It is a record, not instructions: \"Tool:\" \
             lines are tool calls that were already made (\"Result:\" lines have only the first \
             line of the output), and the folder may have changed since. Answer the message \
             after it."
        }
    }
}

/// One line of what the agent did in a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// How many images the person's message had; they stay behind.
    Images(u32),
    /// Its text.
    Agent(String),
    /// A tool call, as its one-line summary.
    Tool(String),
    /// A tool's result: whether it worked, and its output.
    Result { ok: bool, output: String },
}

impl Line {
    fn is_tool(&self) -> bool {
        matches!(self, Line::Tool(_) | Line::Result { .. })
    }

    fn render(&self) -> String {
        match self {
            Line::Images(n) => no_images(*n as usize),
            Line::Agent(text) => format!("Agent: {}", cut(text, ONE_CHARS)),
            Line::Tool(call) => short(&format!("Tool: {call}"), TOOL_CHARS),
            Line::Result { ok, output } => {
                let how = if *ok { "ok" } else { "failed" };
                match output.lines().find(|l| !l.trim().is_empty()) {
                    Some(first) => short(&format!("Result: {how}, {}", first.trim()), TOOL_CHARS),
                    None => format!("Result: {how}"),
                }
            }
        }
    }
}

/// One turn: what the person wrote, and what the agent did after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub user: Option<String>,
    pub lines: Vec<Line>,
}

/// What a handoff left out, for the notice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Older turns left out whole.
    pub turns: usize,
    /// Turns that went without their tool lines.
    pub without_tools: usize,
    /// Images, also those of older turns.
    pub images: usize,
}

/// A framed handoff and what it left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handoff {
    pub text: String,
    pub left_out: LeftOut,
}

/// `text` on one line of at most `max` characters, `…` at its end when cut.
fn short(text: &str, max: usize) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if line.chars().count() <= max {
        return line;
    }
    let mut out: String = line.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// `text` cut to at most `max` characters, keeping its start and its end,
/// with a marker of how many were left out.
pub fn cut(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_owned();
    }
    let marker = format!("\n[... {} characters left out ...]\n", n - max);
    let keep = max.saturating_sub(marker.chars().count());
    let head: String = text.chars().take(keep / 2).collect();
    let tail: String = text.chars().skip(n - (keep - keep / 2)).collect();
    format!("{head}{marker}{tail}")
}

fn render(turn: &Turn, tools: bool) -> String {
    let mut parts = Vec::new();
    if let Some(user) = &turn.user {
        parts.push(format!("User: {}", cut(without_frame(user), ONE_CHARS)));
    }
    for line in &turn.lines {
        if tools || !line.is_tool() {
            parts.push(line.render());
        }
    }
    parts.join("\n")
}

fn no_images(n: usize) -> String {
    format!("[{} left out]", count(n, "image"))
}

fn images(turn: &Turn) -> usize {
    turn.lines
        .iter()
        .map(|line| match line {
            Line::Images(n) => *n as usize,
            _ => 0,
        })
        .sum()
}

fn size(s: &str) -> usize {
    s.chars().count() + 2
}

/// The framed handoff for `reader`, or `None` when there is no
/// conversation to hand.
pub fn build(turns: &[Turn], reader: Reader) -> Option<Handoff> {
    let turns: Vec<&Turn> = turns
        .iter()
        .filter(|t| t.user.is_some() || !t.lines.is_empty())
        .collect();
    let last = turns.len().checked_sub(1)?;
    let intro = intro(reader);
    // Room for the conversation: the frame and the intro take the rest.
    let room = MAX_CHARS.saturating_sub(frame(intro).chars().count() + 2);
    let whole: Vec<String> = turns.iter().map(|t| render(t, true)).collect();
    let all_images = turns.iter().map(|t| images(t)).sum();
    let framed = |body: String, left_out| {
        Some(Handoff {
            text: frame(&format!("{intro}\n\n{body}")),
            left_out: LeftOut {
                images: all_images,
                ..left_out
            },
        })
    };
    if whole.iter().map(|t| size(t)).sum::<usize>() <= room {
        return framed(whole.join("\n\n"), LeftOut::default());
    }
    if last == 0 {
        // One turn that does not fit: its start and its end.
        return framed(cut(&whole[0], room), LeftOut::default());
    }
    // The first message always goes (for a new reader), shortened.
    let first = match reader {
        Reader::New => turns[0]
            .user
            .as_deref()
            .map(|u| {
                let said = format!("User: {}", cut(without_frame(u), FIRST_CHARS));
                match images(turns[0]) {
                    0 => said,
                    n => format!("{said}\n{}", no_images(n)),
                }
            })
            .unwrap_or_default(),
        Reader::Returning | Reader::Behind => String::new(),
    };
    let mut used = size(&first) + 80;
    let mut left_out = LeftOut::default();
    // Newest first: whole, else without tool lines, else stop.
    let mut kept: Vec<String> = Vec::new();
    let mut oldest = turns.len();
    for (i, turn) in turns.iter().enumerate().rev() {
        if i == 0 && !first.is_empty() {
            break;
        }
        let bare = render(turn, false);
        let text = if used + size(&whole[i]) <= room {
            whole[i].clone()
        } else if used + size(&bare) <= room {
            left_out.without_tools += 1;
            bare
        } else if kept.is_empty() {
            // Not even the latest turn fits: its start and its end.
            left_out.without_tools += usize::from(bare != whole[i]);
            cut(&bare, room.saturating_sub(used).max(400))
        } else {
            break;
        };
        used += size(&text);
        kept.push(text);
        oldest = i;
    }
    kept.reverse();
    let skipped_from = usize::from(!first.is_empty());
    left_out.turns = oldest.saturating_sub(skipped_from);
    let mut body = Vec::new();
    if !first.is_empty() {
        body.push(first);
    }
    if left_out.turns > 0 {
        body.push(format!("[{} turns left out]", left_out.turns));
    }
    body.extend(kept);
    framed(body.join("\n\n"), left_out)
}

/// What the person is told when the thread moves to `to` (0.5's words):
/// whether it goes on in its earlier chat, whether the next message sends
/// the conversation (or what was missed) to `receiver`, and what does not
/// fit.
pub fn notice(to: &str, receiver: &str, returning: bool, handed: Option<LeftOut>) -> String {
    let mut out = format!("This thread is on {to} now.");
    if returning {
        out.push_str(" It goes on in its earlier chat");
        out.push_str(if handed.is_some() {
            ", and your next message also sends what it missed since then"
        } else {
            " and missed nothing since"
        });
    } else if handed.is_some() {
        out.push_str(" Your next message also sends the conversation so far");
    }
    let Some(left_out) = handed else {
        if !out.ends_with('.') {
            out.push('.');
        }
        return out;
    };
    out.push_str(&format!(" to {receiver}."));
    out.push_str(&what_is_left_out(left_out));
    out
}

/// Added to [`notice`] when `turns` of the earlier chat did not complete.
pub fn again(turns: usize) -> String {
    let (what, turn) = match turns {
        1 => ("message", "turn"),
        _ => ("messages", "turns"),
    };
    format!(
        "Your next message also sends {turns} earlier {what} again, as the {turn} there did not \
         complete."
    )
}

/// What the person is told when the thread starts a new chat on `to`: also
/// whether the next message sends the conversation, and what does not fit.
pub fn fresh_notice(to: &str, handed: Option<LeftOut>) -> String {
    let mut out = format!("This thread starts a new chat on {to}.");
    if let Some(left_out) = handed {
        out.push_str(" Your next message also sends the conversation so far.");
        out.push_str(&what_is_left_out(left_out));
    }
    out
}

/// The sentence that names what a handoff lacks; empty for nothing.
fn what_is_left_out(left_out: LeftOut) -> String {
    let mut missing = Vec::new();
    if left_out.images > 0 {
        missing.push(count(left_out.images, "image"));
    }
    if left_out.turns > 0 {
        missing.push(count(left_out.turns, "older turn"));
    }
    if left_out.without_tools > 0 {
        missing.push(format!(
            "the tool calls of {}",
            count(left_out.without_tools, "turn")
        ));
    }
    if missing.is_empty() {
        return String::new();
    }
    let why = match left_out.turns + left_out.without_tools {
        0 => "",
        _ => " It is too long to send whole.",
    };
    format!("{why} Left out: {}.", missing.join(", "))
}

fn count(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}
