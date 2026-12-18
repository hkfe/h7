//! The protocol between `h7-server` and its clients: JSON lines over a
//! local pipe. See `docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md`.
//!
//! This crate is the source of truth for the message shapes; the TUI's
//! `protocol.ts` is generated from it.

mod event;
pub mod framing;
mod message;
mod shapes;
pub mod transport;
#[cfg(test)]
mod ts;
mod ui;

pub use event::{Event, Level, Question, QuestionOption};
pub use message::{
    AgentResult, ApproveScope, Attachment, ChatsListResult, ClientMessage, CommandRunResult,
    CommandsListResult, Decision, ErrorCode, MAX_IMAGE_BYTES, MAX_IMAGES, Scope, ServerMessage,
    SessionResult, SessionsListResult, UiItem, UiKeyResult, UiLoadResult,
};
pub use shapes::{Agent, AgentState, Background, Chat, Command, SessionInfo, Source, Todo};
pub use ui::{
    Action, Align, Anim, AnimKind, BarCell, Cell, CellKind, Column, Hint, KeyBinding, PickOption,
    Placement, Row, ScreenView, Slot, Span, Style, Transition, TransitionKind, UiPiece,
};

/// The protocol version both sides send in the handshake. 3: transcripts
/// come in parts (`more`, `transcript`), `session.close`, `cut` asks. 4:
/// `sessions_changed` to every client, `seq` in session replies,
/// `session.close` with `if_unused`. 5: one `session.open` (by thread,
/// chat or folder) moves the window; `session.attach` and `if_unused`
/// gone; `epoch` in `hello_ok`; threads keep their id across restarts.
/// 6: `SessionInfo.asks`, `Agent.todo`, the `list` UI piece, `ui.key`
/// with `row`, and `open_agent` with `session_id` and `back`.
pub const PROTOCOL: u32 = 6;
