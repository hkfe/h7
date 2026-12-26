//! Steering: a user line written into a running turn. The CLI keeps such
//! a line in a queue of its own and takes it at the turn's next step; if
//! no step follows, or the turn is stopped, it answers it as a turn of its
//! own. Nothing in a `result` says which. A line written with a `uuid` is
//! followed by `command_lifecycle` lines that do: `queued`, then `started`
//! when Claude reads it or `cancelled` if it never will.
//!
//! So only a CLI that tells ([`TELLS`]) is steered. Recorded with 2.1.358
//! by the drift recorder's `steer_*` scenarios (`devtools/drift`): see
//! `tests/steer.rs`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

/// The capability in the `init` line of a CLI that tells what becomes of
/// each user line.
pub const TELLS: &str = "msg_lifecycle_v1";
/// The one of a CLI whose `interrupt` can also drop the lines it holds.
pub const DROPS: &str = "interrupt_cancel_queued_v1";

/// One process's steering: the reader learns, the writer asks.
#[derive(Debug, Default)]
pub(crate) struct Steering {
    tells: AtomicBool,
    drops: AtomicBool,
    /// The steered lines Claude has not read yet, by uuid.
    waiting: Mutex<HashSet<String>>,
}

impl Steering {
    /// What the CLI's `init` line says it can do.
    pub(crate) fn learn(&self, capabilities: &Value) {
        let has = |name| {
            capabilities
                .as_array()
                .is_some_and(|c| c.iter().any(|c| c == name))
        };
        self.tells.store(has(TELLS), Ordering::Relaxed);
        self.drops.store(has(DROPS), Ordering::Relaxed);
    }

    pub(crate) fn on(&self) -> bool {
        self.tells.load(Ordering::Relaxed)
    }

    pub(crate) fn wrote(&self, uuid: &str) {
        self.waiting().insert(uuid.into());
    }

    /// Whether `uuid` was a steered line still waiting: it no longer is.
    pub(crate) fn settled(&self, uuid: &str) -> bool {
        self.waiting().remove(uuid)
    }

    /// Whether an interrupt has lines to drop, and the CLI can: stopped,
    /// Claude must not go on with them by itself.
    pub(crate) fn drops_now(&self) -> bool {
        self.drops.load(Ordering::Relaxed) && !self.waiting().is_empty()
    }

    fn waiting(&self) -> MutexGuard<'_, HashSet<String>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::Parser;
    use h7_backend::Event;
    use serde_json::json;

    /// What a recording tells a session that steered the scenario's second
    /// user line: `taken` or `dropped`, and each turn's `end`.
    fn told(name: &str) -> Vec<&'static str> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let recording = std::fs::read_to_string(path.join(name)).unwrap();
        let queued: Vec<String> = (recording.lines())
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|v| v["type"] == "command_lifecycle" && v["state"] == "queued")
            .map(|v| v["command_uuid"].as_str().unwrap().into())
            .collect();
        let mut parser = Parser::new();
        parser.steering().wrote(&queued[1]);
        let told = (recording.lines())
            .flat_map(|line| parser.line(line))
            .filter_map(|event| match event {
                Event::Steered { id, taken } => {
                    assert_eq!(id, queued[1]);
                    Some(if taken { "taken" } else { "dropped" })
                }
                Event::TurnEnded { .. } => Some("end"),
                _ => None,
            })
            .collect();
        assert!(parser.steering().on(), "{name}: no {TELLS}");
        told
    }

    // The CLI's own recordings. Taken in the running turn, whether it
    // waits on a request or a command runs; else, after the reply or a
    // stop, in a turn of its own right after that turn's end. Before a
    // turn's end nothing but the missing `taken` says that one follows.
    #[test]
    fn each_recorded_line_is_told_where_it_is_taken() {
        assert_eq!(told("steer.jsonl"), ["taken", "end"]);
        assert_eq!(told("steer_running.jsonl"), ["taken", "end"]);
        assert_eq!(told("steer_late.jsonl"), ["end", "taken", "end"]);
        // The last end is the follow-up's.
        assert_eq!(told("steer_stop.jsonl"), ["end", "taken", "end", "end"]);
        // The follow-up went into the steered line's turn.
        assert_eq!(told("steer_halt.jsonl"), ["end", "taken", "end"]);
    }

    #[test]
    fn a_cli_that_does_not_tell_is_not_steered() {
        let steering = Steering::default();
        assert!(!steering.on());
        steering.learn(&Value::Null);
        steering.learn(&json!([DROPS]));
        assert!(!steering.on());
        steering.learn(&json!([TELLS]));
        assert!(steering.on());
    }

    // An interrupt drops the lines Claude has not read, if there are any
    // and the CLI can.
    #[test]
    fn an_interrupt_drops_only_lines_that_wait() {
        let steering = Steering::default();
        steering.learn(&json!([TELLS]));
        steering.wrote("a");
        assert!(!steering.drops_now());
        steering.learn(&json!([TELLS, DROPS]));
        assert!(steering.drops_now());
        assert!(steering.settled("a"));
        assert!(!steering.settled("a"));
        assert!(!steering.drops_now());
    }

    #[test]
    fn a_dropped_line_is_told_and_others_are_not() {
        let mut parser = Parser::new();
        parser.steering().wrote("a");
        let mut line = |id: &str, state: &str| {
            let line = json!({"type": "command_lifecycle", "command_uuid": id, "state": state});
            parser.line(&line.to_string())
        };
        assert_eq!(line("a", "queued"), []);
        assert_eq!(line("b", "cancelled"), []);
        let dropped = Event::Steered {
            id: "a".into(),
            taken: false,
        };
        assert_eq!(line("a", "cancelled"), [dropped]);
        assert_eq!(line("a", "cancelled"), []);
    }
}
