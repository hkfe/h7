//! The protocol between `h7-server` and its clients: JSON lines over a
//! local pipe. See `docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md`.
//!
//! This crate is the source of truth for the message shapes; the TUI's
//! `protocol.ts` is generated from it.

pub mod caps;
mod client;
pub mod debug;
mod event;
pub mod framing;
mod message;
mod shapes;
pub mod transport;
#[cfg(test)]
mod ts;
mod ui;
pub mod view;

pub use client::{ClientDeclaration, ClientKind, Platform};
pub use event::{Event, GoalState, Level, Question, QuestionOption, ToolKind, ToolView};
pub use message::{
    AgentResult, ApproveScope, Attachment, BackendEntry, BackendsListResult, ChatsListResult, Chip,
    ClientMessage, CommandRunResult, CommandsListResult, Decision, ErrorCode, FormOp, Limits,
    MAX_IMAGE_BYTES, MAX_IMAGES, QueueGetResult, QueueOp, Scope, SendResult, SendState,
    ServerMessage, SessionResult, SessionsListResult, UiItem, UiKeyResult, UiLoadResult,
};
pub use shapes::{
    Agent, AgentState, BackendTag, Background, Chat, Command, Queued, SessionInfo, Source, Todo,
};
pub use ui::{
    Action, Align, Anim, AnimKind, BarCell, Cell, CellKind, Choice, Column, FieldKind, FormField,
    Hint, KeyBinding, PickOption, Placement, Row, ScreenView, Slot, Span, Style, Transition,
    TransitionKind, UiPiece,
};

/// The protocol version both sides send in the handshake. 3: transcripts
/// come in parts (`more`, `transcript`), `session.close`, `cut` asks. 4:
/// `sessions_changed` to every client, `seq` in session replies,
/// `session.close` with `if_unused`. 5: one `session.open` (by thread,
/// chat or folder) moves the window; `session.attach` and `if_unused`
/// gone; `epoch` in `hello_ok`; threads keep their id across restarts.
/// 6: `SessionInfo.asks`, `Agent.todo`, the `list` UI piece, `ui.key`
/// with `row`, and `open_agent` with `session_id` and `back`. 7: the
/// hello negotiates (`min_protocol`) and carries a `declaration` with the
/// client's capabilities (`caps`); `hello_ok` has `conn`, `caps` and
/// `limits`. 8: plugin views (`view.*`, the `view` capability). See
/// `protocol/CHANGES.md`.
///
/// The highest protocol this build speaks.
pub const PROTOCOL: u32 = 8;

/// The lowest protocol this build serves: a protocol-6 hello (every
/// v0.2.x window) is served as before, as the legacy profile.
pub const MIN_PROTOCOL: u32 = 6;

/// Two sides with no protocol in common: each one's (lowest, highest).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mismatch {
    pub server: (u32, u32),
    pub client: (u32, u32),
}

/// The protocol a connection speaks: the highest both sides do. A client
/// that sends no `min_protocol` speaks only `client_max`; one whose
/// minimum is above its maximum speaks none.
pub fn negotiate(client_max: u32, client_min: Option<u32>) -> Result<u32, Mismatch> {
    let client_min = client_min.unwrap_or(client_max);
    let spoken = client_max.min(PROTOCOL);
    if spoken >= MIN_PROTOCOL && spoken >= client_min {
        Ok(spoken)
    } else {
        Err(Mismatch {
            server: (MIN_PROTOCOL, PROTOCOL),
            client: (client_min, client_max),
        })
    }
}

#[cfg(test)]
mod negotiate_tests {
    use super::*;

    #[test]
    fn negotiate_picks_the_highest_both_speak() {
        assert_eq!(negotiate(8, Some(6)), Ok(8));
        assert_eq!(negotiate(8, None), Ok(8));
        assert_eq!(negotiate(7, Some(6)), Ok(7));
        assert_eq!(negotiate(7, None), Ok(7));
        assert_eq!(negotiate(6, None), Ok(6));
        // A newer client that still speaks 8.
        assert_eq!(negotiate(10, Some(6)), Ok(8));
        assert_eq!(negotiate(10, Some(8)), Ok(8));
    }

    #[test]
    fn negotiate_refuses_an_impossible_range() {
        assert!(negotiate(6, Some(7)).is_err());
        assert!(negotiate(7, Some(8)).is_err());
        assert!(negotiate(8, Some(9)).is_err());
    }

    #[test]
    fn negotiate_refuses_with_both_ranges() {
        let older = negotiate(5, None).unwrap_err();
        assert_eq!(older.server, (MIN_PROTOCOL, PROTOCOL));
        assert_eq!(older.client, (5, 5));
        // A newer client that needs more than this build speaks.
        assert_eq!(negotiate(10, Some(9)).unwrap_err().client, (9, 10));
        assert!(negotiate(99, None).is_err());
    }
}
