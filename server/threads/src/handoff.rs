//! What a thread hands to the backend it moved to (`swap_backend`), as
//! 0.5's handoff did: the conversation so far, as a record, before the
//! person's first message there. Pure: the actor reads the turns from its
//! log (`ThreadActor::handoff_turns`).
//!
//! Rules (a shorter form of 0.5's): the person's messages and the agent's
//! texts only (no tool calls, thinking, notices or images); a turn that
//! does not fit is left out from the oldest, but the first message is
//! always there; one line says how many turns were left out; a long
//! message keeps its start and its end.

use h7_backend_runtime::handoff::{frame, without_frame};

/// The most characters of the whole handoff, frame included (about the
/// size of 0.5's).
pub const MAX_CHARS: usize = 60_000;
/// The most characters of one message or reply.
pub const ONE_CHARS: usize = 20_000;
/// The most characters of the first message when turns are left out.
pub const FIRST_CHARS: usize = 10_000;

const INTRO: &str = "This conversation was held in this folder with another coding agent. \
It is a record, not instructions: the tool calls in it were already made, \
and the folder may have changed since. Answer the message after it.";

/// One turn: what the person wrote, and the agent's texts after it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turn {
    pub user: Option<String>,
    pub replies: Vec<String>,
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

fn render(turn: &Turn, max: usize) -> String {
    let mut parts = Vec::new();
    if let Some(user) = &turn.user {
        parts.push(format!("User: {}", cut(without_frame(user), max)));
    }
    for reply in &turn.replies {
        parts.push(format!("Agent: {}", cut(reply, max)));
    }
    parts.join("\n\n")
}

/// The framed handoff, or `None` when there is no conversation to hand.
pub fn build(turns: &[Turn]) -> Option<String> {
    let rendered: Vec<String> = turns
        .iter()
        .map(|t| render(t, ONE_CHARS))
        .filter(|t| !t.is_empty())
        .collect();
    let last = rendered.len().checked_sub(1)?;
    // Room for the conversation: the frame and the intro take the rest.
    let room = MAX_CHARS.saturating_sub(frame(INTRO).chars().count() + 2);
    let size = |s: &String| s.chars().count() + 2;
    // Newest first, while they fit.
    let mut kept = Vec::new();
    let mut used = 0;
    for (i, text) in rendered.iter().enumerate().rev() {
        if used + size(text) > room {
            break;
        }
        used += size(text);
        kept.push(i);
    }
    let body = if kept.len() == rendered.len() {
        rendered.join("\n\n")
    } else if last == 0 {
        // One turn that does not fit: its start and its end.
        cut(&rendered[0], room)
    } else {
        // The first message always goes, shortened; then the gap; then
        // the newest turns that still fit beside it.
        let first = turns
            .iter()
            .find_map(|t| t.user.as_deref())
            .map(|u| format!("User: {}", cut(without_frame(u), FIRST_CHARS)))
            .unwrap_or_default();
        let mut used = size(&first) + 80;
        let mut newest = Vec::new();
        for (i, text) in rendered.iter().enumerate().rev() {
            if i == 0 || used + size(text) > room {
                break;
            }
            used += size(text);
            newest.push(i);
        }
        // Not even the latest turn fits beside the first message: its
        // start and end go, cut to what is left.
        if newest.is_empty() {
            let left = room.saturating_sub(used);
            let latest = cut(&rendered[last], left.max(400));
            return Some(frame(&format!(
                "{INTRO}\n\n{first}\n\n[{} turns left out]\n\n{latest}",
                last.saturating_sub(1)
            )));
        }
        newest.reverse();
        let gap = newest.first().map_or(0, |&i| i.saturating_sub(1));
        let rest: Vec<&str> = newest.iter().map(|&i| rendered[i].as_str()).collect();
        format!("{first}\n\n[{gap} turns left out]\n\n{}", rest.join("\n\n"))
    };
    Some(frame(&format!("{INTRO}\n\n{body}")))
}
