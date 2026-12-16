//! Plugin UI pieces: the only UI a plugin can show.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiPiece {
    /// A status line segment; empty text (and no spans) removes it.
    Status {
        key: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<Style>,
        /// Styled text, shown instead of `text` (which then holds the
        /// same text, plain).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spans: Option<Vec<Span>>,
    },
    /// A one-off line.
    Notice { text: String, level: crate::Level },
    /// A pick-list; the client answers with `ui.reply`.
    Pick {
        title: String,
        options: Vec<PickOption>,
    },
    /// Styled lines above the composer; empty `lines` removes it.
    Panel {
        key: String,
        title: String,
        lines: Vec<Vec<Span>>,
    },
    /// A built-in UI action; `open_agent` takes an agent id as `arg`.
    Action {
        name: Action,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arg: Option<String>,
    },
    /// The colour palette, by name (`accent`, `t3`, `user_bg`, ...) to
    /// `#rrggbb`. The last one a folder's scripts set wins.
    Theme {
        name: String,
        #[cfg_attr(test, ts(type = "Record<string, string>"))]
        colors: BTreeMap<String, String>,
    },
    /// The keys scripts bound. The client sends them with `ui.key`;
    /// `idle` is sent once after `after_ms` without input.
    Keys { bindings: Vec<KeyBinding> },
    /// A full-window view. A newer one with the same key replaces it.
    /// Keys go to it (`ui.key` with `view`), and `tick` every `tick_ms`.
    Screen {
        key: String,
        lines: Vec<Vec<Span>>,
        /// Show a subagent's transcript below the lines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<ScreenView>,
        /// A line for the bottom of the window.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<Vec<Span>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tick_ms: Option<u64>,
    },
    /// A box over the chat, at the right. Keys go to it as to a screen.
    Popup {
        key: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        right: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footer: Option<String>,
        lines: Vec<Vec<Span>>,
        /// Columns, border included.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
    },
    /// Closes the screen or popup with this key.
    Close { key: String },
    /// A word for a transcript item, e.g. the topic of a thinking block
    /// (`target` is its id). Empty text removes it.
    Label { target: String, text: String },
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyBinding {
    /// `ctrl+b`, `f2`, `idle`, ...
    pub key: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_ms: Option<u64>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenView {
    pub agent_id: String,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Span {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
}

/// A colour is a palette name (`accent`, `t3`, `ok`, `err`, ...; also
/// `green`, `red`, `yellow`, `blue`, `magenta`, `cyan`, `dim`) or `#rrggbb`.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Style {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dim: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// The span's text is replaced by a spinner frame the client animates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spin: Option<bool>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Resume,
    Help,
    Quit,
    ClearScreen,
    /// Switch to a subagent's transcript (`arg` is its id).
    OpenAgent,
}
