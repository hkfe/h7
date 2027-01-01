//! Trial (routes spec 7.8, task R13): a full seed written as a session
//! file of the target's own CLI, then resumed, instead of text before the
//! person's message. Behind the config-only setting `claude_session_file`:
//! the server gives the thread a [`SessionFiles`] only when it is on.
//!
//! Here the history becomes neutral [`Item`]s; the backend's writer
//! (`h7_backend_claude::seedfile`) makes the file. Calls of the target
//! backend's own tools stay calls with their results; other backends'
//! calls become text, as the text seed renders them (7.4). Thinking,
//! images, file diffs and summaries are left out.

use std::path::Path;

use h7_backend_runtime::handoff::without_frame;
use h7_services_api::pb;

use super::render::{self, call_text, result_text};
use super::{Body, Entry, Route, Target};
use crate::error::Source;

/// One thing said in the history, oldest first.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// The person's message, with its context chips as the log keeps it.
    User(String),
    /// The agent's text, or another backend's tool call or result as text.
    Text(String),
    /// A call of one of the target backend's own tools. `input_json` is a
    /// JSON object.
    ToolUse {
        id: String,
        name: String,
        input_json: String,
    },
    /// The result of a [`Item::ToolUse`].
    ToolResult {
        id: String,
        output: String,
        is_error: bool,
    },
}

impl Item {
    /// What it says: its text, its input or its output.
    pub fn text_mut(&mut self) -> &mut String {
        match self {
            Item::User(text) | Item::Text(text) => text,
            Item::ToolUse { input_json, .. } => input_json,
            Item::ToolResult { output, .. } => output,
        }
    }
}

/// Why a session file was not written or removed. The thread sends a
/// text seed instead.
#[derive(Debug, thiserror::Error)]
pub enum SessionFileError {
    /// The writer does not take this route.
    #[error("the route takes the text seed: {why}")]
    NotTaken { why: &'static str },
    /// Writing or removing the file failed.
    #[error("the session file failed: {source}")]
    Failed {
        #[source]
        source: Source,
    },
}

impl SessionFileError {
    /// A failure of the writer, kept as the source.
    pub fn failed(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::Failed {
            source: Box::new(e),
        }
    }
}

/// Writes session files for the backends it takes (the server's, over
/// `h7_backend_claude::seedfile`).
pub trait SessionFiles: Send + Sync + 'static {
    /// Whether it writes session files for `backend`.
    fn takes(&self, backend: &str) -> bool;

    /// Writes `items` as a new session of `route` for the folder `cwd`,
    /// and gives its id. Never touches a file that exists. Blocking.
    fn write(&self, route: &Route, cwd: &Path, items: &[Item]) -> Result<String, SessionFileError>;

    /// Removes the session `id` that [`SessionFiles::write`] wrote for
    /// `cwd`, when the CLI did not use it. Blocking.
    fn discard(&self, cwd: &Path, id: &str);
}

/// The history in `entries` as items for a session file of `backend`.
/// A call is the backend's own when its entry, or else its turn, names
/// that backend.
pub fn items(entries: &[Entry], backend: &str) -> Vec<Item> {
    let mut out = Vec::new();
    let mut turn: Option<Route> = None;
    let mut summary = false;
    let mut own = Vec::new();
    let is_own = |origin: &Option<Route>, turn: &Option<Route>| {
        (origin.as_ref().or(turn.as_ref())).is_some_and(|r| r.backend == backend)
    };
    for e in entries {
        match &e.body {
            Body::TurnStarted {
                route,
                summary: is_summary,
            } => {
                turn = route.clone();
                summary = *is_summary;
            }
            // The person's message comes before its turn starts, so it
            // also ends a summary turn. An old frame is left out.
            Body::User { text } => {
                summary = false;
                out.push(Item::User(without_frame(text).to_owned()));
            }
            // A summary turn's result is the summary, left out here.
            _ if summary => {}
            Body::Text { text, .. } if !text.trim().is_empty() => {
                out.push(Item::Text(text.clone()));
            }
            Body::ToolCall {
                id,
                name,
                input_json,
                view,
                origin,
            } => {
                let object = serde_json::from_str::<serde_json::Value>(input_json)
                    .is_ok_and(|v| v.is_object());
                if object && is_own(origin, &turn) {
                    own.push(id.clone());
                    out.push(Item::ToolUse {
                        id: id.clone(),
                        name: name.clone(),
                        input_json: input_json.clone(),
                    });
                } else {
                    out.push(Item::Text(call_text(name, input_json, view)));
                }
            }
            Body::ToolResult { id, output, ok } => {
                if own.contains(id) {
                    out.push(Item::ToolResult {
                        id: id.clone(),
                        output: output.clone(),
                        is_error: !ok,
                    });
                } else {
                    out.push(Item::Text(result_text(*ok, output)));
                }
            }
            _ => {}
        }
    }
    out
}

/// The `seed_sent` of a session file holding all of `entries` for
/// `target`: kind `session_file`, the turns it holds, its size in tokens
/// as a text seed would count it.
pub fn sent(entries: &[Entry], target: &Target, items: &[Item]) -> pb::thread::SeedSentEvent {
    let turns = items.iter().filter(|i| matches!(i, Item::User(_))).count();
    pb::thread::SeedSentEvent {
        kind: pb::thread::SeedKind::SessionFile as i32,
        route: Some(target.route.clone()),
        from_seq: entries.first().map_or(0, |e| e.seq),
        to_seq: entries.last().map_or(0, |e| e.seq),
        tokens: entries.iter().map(render::estimate).sum(),
        turns_sent: u32::try_from(turns).unwrap_or(u32::MAX),
        ..Default::default()
    }
}
