//! Steering: a user line written into a running turn (`ctrl+enter` and
//! "send now", D10). [`Caps::steer`] stays off until a recorded fixture
//! proves the CLI takes such a line in the same turn: the drift
//! recorder's `steer_mid_turn` scenario (`devtools/drift`) records it as
//! `tests/fixtures/steer.jsonl`, and [`STEER_SINCE`] names the version it
//! was recorded with. Its `steer_then_stop` scenario, recorded as
//! `tests/fixtures/steer_stop.jsonl`, proves a steered turn the user then
//! denies and stops (No, Esc or Ctrl+C on the card) ends once, and that the
//! steered line is kept for the next turn ([`stops`]).
//! The probe then turns it on for that version and later ones only.
//!
//! [`Caps::steer`]: h7_backend::Caps::steer

use std::path::Path;

use h7_backend::Event;

use crate::Parser;

/// The first Claude Code version reviewed `steer.jsonl` and
/// `steer_stop.jsonl` fixtures prove
/// takes a user line in the middle of a turn. `None`: not proven yet, so
/// no `claude` is steered. It opens every later version too, so once it
/// is set, `devtools/drift` reads it and reports a `steer_mid_turn`
/// recording that does not prove steering as breaking drift.
///
/// Still `None` after recording 2.1.353: it takes the steered line into
/// the turn (`steer.jsonl`), but once the request is denied and the turn
/// stopped it answers the line again as a turn of its own
/// (`steer_stop.jsonl`, three turns' ends).
pub const STEER_SINCE: Option<&str> = None;

/// The word the scenario's steered line asks for. It is not in the first
/// message: the reply has it only if the model read the steered line.
/// `devtools/drift/drift.py` uses the same word.
pub const STEER_MARKER: &str = "pineapple";

/// Whether the `claude` at `program` takes a user line mid-turn: only
/// with [`STEER_SINCE`] set, and only if `--version` says that version or
/// a later one. Without it nothing runs.
pub(crate) fn probe(program: &Path) -> bool {
    let Some(since) = STEER_SINCE else {
        return false;
    };
    at_least(
        &crate::process::cli_text(program, "--version").unwrap_or_default(),
        since,
    )
}

/// Whether a `--version` answer (`2.1.353 (Claude Code)`) is `since` or
/// later. False if it is not a version.
pub(crate) fn at_least(answer: &str, since: &str) -> bool {
    match (version(answer), version(since)) {
        (Some(have), Some(need)) => have >= need,
        _ => false,
    }
}

fn version(text: &str) -> Option<Vec<u64>> {
    let word = text.split_whitespace().next()?;
    let parts: Option<Vec<u64>> = word.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| p.len() == 3)
}

/// Whether a recording of the `steer_mid_turn` scenario proves steering:
/// replayed, it has exactly one turn's end, not failed, and the reply
/// has [`STEER_MARKER`]. A CLI that answered the steered line as a turn
/// of its own ends two turns.
pub fn proven(recording: &str) -> bool {
    let mut parser = Parser::new();
    let mut ends = 0;
    let mut failed = false;
    let mut reply = String::new();
    for line in recording.lines() {
        for event in parser.line(line) {
            match event {
                Event::TurnEnded { is_error, .. } => {
                    ends += 1;
                    failed |= is_error;
                }
                Event::Text { text } | Event::TextDelta { text } => reply.push_str(&text),
                _ => {}
            }
        }
        drop(parser.take_replies());
    }
    ends == 1 && !failed && reply.to_lowercase().contains(STEER_MARKER)
}

/// Whether a recording of the `steer_then_stop` scenario (a steered
/// line, the request denied and the turn stopped, then a follow-up that
/// asks for the line's word) has exactly two turns' ends, the second not
/// failed and its reply with [`STEER_MARKER`]. The steered line starts no
/// turn of its own after the stop, which H7, waiting for one, would take
/// as the next message's; and it is not lost: H7 shows it as sent and
/// does not send it again.
pub fn stops(recording: &str) -> bool {
    let mut parser = Parser::new();
    let mut ends = 0;
    let mut failed = false;
    let (mut reply, mut last) = (String::new(), String::new());
    for line in recording.lines() {
        for event in parser.line(line) {
            match event {
                Event::TurnEnded { is_error, .. } => {
                    ends += 1;
                    failed = is_error;
                    last = std::mem::take(&mut reply);
                }
                Event::Text { text } | Event::TextDelta { text } => reply.push_str(&text),
                _ => {}
            }
        }
        drop(parser.take_replies());
    }
    ends == 2 && !failed && last.to_lowercase().contains(STEER_MARKER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Hand-written lines in the CLI's shape, to test the check itself:
    // they prove nothing about the real CLI.
    fn reply(text: &str) -> String {
        json!({"type": "assistant", "message": {"id": "m1", "model": "haiku",
               "content": [{"type": "text", "text": text}]}})
        .to_string()
    }

    fn result(is_error: bool) -> String {
        json!({"type": "result", "subtype": "success", "is_error": is_error,
               "result": "", "total_cost_usd": 0.0, "usage": {}})
        .to_string()
    }

    #[test]
    fn one_turn_that_answers_the_steered_line_proves_it() {
        let lines = [reply("Done. Pineapple."), result(false)].join("\n");
        assert!(proven(&lines));
    }

    #[test]
    fn a_turn_of_its_own_for_the_steered_line_proves_nothing() {
        let lines = [
            reply("Done."),
            result(false),
            reply("pineapple"),
            result(false),
        ]
        .join("\n");
        assert!(!proven(&lines));
    }

    #[test]
    fn a_reply_without_the_word_or_a_failed_turn_proves_nothing() {
        assert!(!proven(&[reply("Done."), result(false)].join("\n")));
        assert!(!proven(&[reply("pineapple"), result(true)].join("\n")));
        assert!(!proven(""));
    }

    #[test]
    fn a_stopped_steered_turn_ends_once_and_keeps_the_line() {
        let kept = [
            reply("Stopped."),
            result(true),
            reply("Pineapple"),
            result(false),
        ];
        assert!(stops(&kept.join("\n")));
        // The steered line answered as a turn of its own after the stop.
        let again = [
            reply("Stopped."),
            result(true),
            reply("pineapple"),
            result(false),
            reply("pineapple"),
            result(false),
        ];
        assert!(!stops(&again.join("\n")));
        // The line was lost: the follow-up does not know the word.
        let lost = [
            reply("Stopped."),
            result(true),
            reply("No word."),
            result(false),
        ];
        assert!(!stops(&lost.join("\n")));
        assert!(!stops(&[reply("pineapple"), result(true)].join("\n")));
        assert!(!stops(""));
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(at_least("2.1.353 (Claude Code)", "2.1.353"));
        assert!(at_least("2.1.400 (Claude Code)", "2.1.353"));
        assert!(at_least("2.10.0", "2.9.99"));
        assert!(!at_least("2.1.99 (Claude Code)", "2.1.353"));
        assert!(!at_least("", "2.1.353"));
        assert!(!at_least("Usage: claude [options]", "2.1.353"));
        assert!(!at_least("2.1.353", "not a version"));
    }

    #[test]
    fn nothing_runs_and_nothing_steers_until_a_version_is_proven() {
        if STEER_SINCE.is_none() {
            assert!(!probe(Path::new("no-such-claude-anywhere")));
        }
    }
}
