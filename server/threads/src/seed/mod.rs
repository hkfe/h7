//! The seed (routes spec 7): the history H7 sends with the first message
//! on a route. Pure, no I/O: given the thread's log entries, the target's
//! window and limits, and a summary if there is one, it says whether the
//! history fits ([`plan`]) and builds the seed text, the images to attach
//! and the `seed_sent` numbers ([`render`]).
//!
//! - [`budget`]: the budget in tokens, the estimates and the item caps.
//! - [`render`]: turns from entries, what each entry becomes (7.4), the
//!   fill order (7.3).
//! - [`frame`]: the `<h7-history>` frame and its two intros (7.5).

pub mod budget;
pub mod frame;
pub mod render;

use std::path::Path;

use h7_backend_contract::{ToolKind, ToolView};
use h7_services_api::pb;
use prost::Message;

use crate::kinds::backend::stored;
use crate::kinds::thread as tk;

pub use render::{Input, delta_fits, estimate, plan, render};

/// A thread route: backend, model, account.
pub type Route = pb::thread::Route;

/// Log kinds the seed reads that [`crate::kinds`] does not name.
pub mod kinds {
    pub const THINKING: &str = "thread.thinking";
    pub const FILE_DIFF: &str = "thread.file_diff";
    pub const CONTEXT_SUMMARY: &str = "thread.context_summary";
}

/// One log entry as the seed reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub seq: u64,
    pub body: Body,
}

/// What an entry holds, for the seed. Kinds the seed leaves out (notices,
/// approvals, hooks, usage, queue, route and seed entries) are
/// [`Body::Other`].
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    /// The person's message, with its context chips' blocks before the
    /// text, as the log keeps it.
    User {
        text: String,
    },
    /// Images the next message carries.
    Images(Vec<Image>),
    /// A turn began. `summary`: a summary turn (8.2), left out.
    TurnStarted {
        route: Option<Route>,
        summary: bool,
    },
    /// The agent's text.
    Text {
        text: String,
        origin: Option<Route>,
    },
    /// The agent's thinking: never sent (7.4).
    Thinking,
    ToolCall {
        id: String,
        /// The tool's name as the backend called it.
        name: String,
        input_json: String,
        view: ToolView,
        origin: Option<Route>,
    },
    ToolResult {
        id: String,
        output: String,
        ok: bool,
    },
    /// A file a tool changed. The log keeps only blob hashes; the caller
    /// looks the blobs up and fills the texts. A side with a hash but no
    /// text is unknown, and the seed then sends no diff.
    FileDiff {
        path: String,
        /// Blob hashes of the file before and after; unset where there
        /// was no file.
        before: Option<Vec<u8>>,
        after: Option<Vec<u8>>,
        /// The text at `before` and `after`, when looked up.
        before_text: Option<String>,
        after_text: Option<String>,
    },
    /// A `context_summary`: used through [`summaries`], never as a turn.
    Summary(Summary),
    Other,
}

/// An image the person sent. `bytes` is 0 when the caller did not look
/// the blob up; it then counts nothing toward the 20 MB cap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub hash: Vec<u8>,
    pub media_type: String,
    pub bytes: u64,
}

/// A `context_summary` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Its own seq.
    pub seq: u64,
    pub text: String,
    /// It stands for every entry up to here.
    pub covers_to_seq: u64,
    /// Who wrote it; unset for a cut.
    pub by: Option<Route>,
}

/// The route a seed goes to, and its limits.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub route: Route,
    /// The model's `context_window`; unset counts as 200,000.
    pub window: Option<u64>,
    /// The setting `seed_fill`.
    pub fill: f64,
    /// `[seed] reserve_tokens`.
    pub reserve: u64,
    /// `[seed] max_bytes`; unset is no cap.
    pub max_bytes: Option<u64>,
    /// Whether the model takes images (`Model.images`).
    pub images: bool,
}

impl Target {
    /// The seed's budget in tokens.
    pub fn budget(&self) -> u64 {
        budget::budget(self.window, self.fill, self.reserve, self.max_bytes)
    }
}

/// What a full seed needs (routes spec 7.3, 8.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// The whole history fits uncut.
    Fits,
    /// It fits once long items are cut, with no turn left out, so no
    /// summary is needed.
    Capped,
    /// It fits with the summary at this seq first.
    WithSummary(u64),
    /// It needs a new summary of every entry up to this seq.
    NeedsSummary { up_to: u64 },
}

/// A seed: the framed text to put before the person's message, the
/// images to attach, and the `seed_sent` entry to log.
#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub text: String,
    pub images: Vec<Image>,
    pub sent: pb::thread::SeedSentEvent,
}

/// The summaries among `entries`, oldest first.
pub fn summaries(entries: &[Entry]) -> Vec<Summary> {
    entries
        .iter()
        .filter_map(|e| match &e.body {
            Body::Summary(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

impl Entry {
    /// The stored entry `kind` with `payload` at `seq`, as the seed reads
    /// it. Tool paths are shown relative to `cwd` when the stored call
    /// has no view. A file diff comes with its hashes only: no I/O here.
    pub fn from_log(seq: u64, kind: &str, payload: &[u8], cwd: &Path) -> Entry {
        Entry {
            seq,
            body: decode(seq, kind, payload, cwd).unwrap_or(Body::Other),
        }
    }
}

fn decode(seq: u64, kind: &str, payload: &[u8], cwd: &Path) -> Option<Body> {
    use pb::thread as t;
    Some(match kind {
        stored::USER_MESSAGE => Body::User {
            text: t::UserMessageEvent::decode(payload).ok()?.text,
        },
        tk::IMAGES => {
            let e = t::ImagesEvent::decode(payload).ok()?;
            let images = e
                .hashes
                .into_iter()
                .enumerate()
                .map(|(i, hash)| Image {
                    hash,
                    media_type: e.media_types.get(i).cloned().unwrap_or_default(),
                    bytes: 0,
                })
                .collect();
            Body::Images(images)
        }
        stored::TURN_STARTED => {
            let e = t::TurnStartedEvent::decode(payload).ok()?;
            Body::TurnStarted {
                route: e.route,
                summary: e.purpose == Some(t::TurnPurpose::Summary as i32),
            }
        }
        stored::TEXT => {
            let e = t::TextEvent::decode(payload).ok()?;
            Body::Text {
                text: e.text,
                origin: e.origin,
            }
        }
        kinds::THINKING => Body::Thinking,
        stored::TOOL_CALL => {
            let e = t::ToolCallEvent::decode(payload).ok()?;
            let view = match e.view {
                Some(v) => ToolView {
                    kind: tool_kind(v.kind),
                    verb: v.verb,
                    target: v.target,
                    summary: v.summary,
                },
                None => {
                    let input =
                        serde_json::from_str(&e.input_json).unwrap_or(serde_json::Value::Null);
                    ToolView::of(&e.name, &input, cwd)
                }
            };
            Body::ToolCall {
                id: e.id,
                name: e.name,
                input_json: e.input_json,
                view,
                origin: e.origin,
            }
        }
        stored::TOOL_RESULT => {
            let e = t::ToolResultEvent::decode(payload).ok()?;
            Body::ToolResult {
                id: e.id,
                output: e.output,
                ok: !e.is_error,
            }
        }
        kinds::FILE_DIFF => {
            let e = t::FileDiffEvent::decode(payload).ok()?;
            Body::FileDiff {
                path: e.path,
                before: e.before,
                after: e.after,
                before_text: None,
                after_text: None,
            }
        }
        kinds::CONTEXT_SUMMARY => {
            let e = t::ContextSummaryEvent::decode(payload).ok()?;
            Body::Summary(Summary {
                seq,
                text: e.text,
                covers_to_seq: e.covers_to_seq,
                by: e.made_by,
            })
        }
        _ => return None,
    })
}

fn tool_kind(kind: i32) -> ToolKind {
    use pb::thread::ToolKind as K;
    match K::try_from(kind) {
        Ok(K::Run) => ToolKind::Run,
        Ok(K::Look) => ToolKind::Look,
        Ok(K::Edit) => ToolKind::Edit,
        Ok(K::Create) => ToolKind::Create,
        Ok(K::Web) => ToolKind::Web,
        Ok(K::Agent) => ToolKind::Agent,
        Ok(K::Plan) => ToolKind::Plan,
        Ok(K::Mcp) => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}
