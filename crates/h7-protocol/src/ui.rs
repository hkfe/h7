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
        /// Where it goes: the status line under the input (the default) or
        /// the top line's right end. A script has one of each.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<Slot>,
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
    /// A built-in UI action; `open_agent` takes an agent id as `arg`,
    /// `open_session` a session id.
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
        /// How the client blends from what the screen showed to these
        /// lines, so states the server sends a few times a second look
        /// continuous.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transition: Option<Transition>,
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
        /// How the client blends from what the popup showed (nothing,
        /// when it opens) to these lines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transition: Option<Transition>,
    },
    /// Closes the screen or popup with this key.
    Close { key: String },
    /// A pick-list was answered (in any window) or withdrawn: the client
    /// closes the pick whose `ui_id` this is, shown or waiting, and
    /// ignores an id it does not know.
    Answered { ui_id: String },
    /// A word for a transcript item, e.g. the topic of a thinking block
    /// (`target` is its id). Empty text removes it.
    Label {
        target: String,
        text: String,
        /// Its look, e.g. an `anim` that fades it in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<Style>,
    },
    /// Words for the working line while Claude thinks, in place of
    /// `Thinking`: one at random each turn, then another every `every_ms`
    /// (never, without it). `style` is their look, e.g. an `anim` that
    /// fades each word in. Empty `words`: the client's own `Thinking`. The
    /// last one a folder's scripts set wins.
    Words {
        words: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<Style>,
    },
    /// How things move: timing tokens, easings and named animations the
    /// client uses for its own animations (the spinner, the home screen's
    /// light, the composer's glow) and for `preset`s. `reduced` turns every
    /// animation into a still frame. The last one a folder's scripts set
    /// wins; the client has the same defaults built in.
    Motion {
        /// Durations by name, in milliseconds: `fast`, `normal`, `slow`, ...
        tokens: BTreeMap<String, u64>,
        /// Easing curves by name, as cubic Bezier control points
        /// `[x1, y1, x2, y2]` (CSS `cubic-bezier`).
        easings: BTreeMap<String, [f64; 4]>,
        /// Named animations: `spinner`, `ember_sweep`, `pulse`, ...
        presets: BTreeMap<String, Anim>,
        #[serde(default)]
        reduced: bool,
        /// The frame rate to aim for; the client may go lower if the
        /// terminal cannot keep up.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<u32>,
    },
}

/// Where a status segment goes.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    /// The status line, under the input.
    Bottom,
    /// The top line's right end.
    Top,
}

/// A span's animation, run by the client on its own frame clock: the
/// server says what moves, never frame by frame. Fields left out come
/// from `preset` (a name in the `motion` piece), then the kind's defaults.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Anim {
    /// `spin`: the text is a frame of `frames`, one every `ms`;
    /// `pulse`: the colour swings to `to` and back every `ms`;
    /// `sweep`: a light of `to`, `width` cells wide, crosses the text in
    /// `ms`; `fade`: the colour goes from `from` (default `bg`) to the
    /// span's own, or from its own to `to`, in `ms`, once; `tween`: like
    /// `fade` between `from` and `to`, and a number in the text counts
    /// from `from_value`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<AnimKind>,
    /// A preset of the `motion` piece this starts from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// One cycle (one frame for `spin`), in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// An easing of the `motion` piece: `linear`, `standard`, `enter`,
    /// `exit`, `sine`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<String>,
    /// Runs again and again (`spin`, `pulse` and `sweep` loop unless
    /// this is false; `fade` and `tween` run once).
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub looping: Option<bool>,
    /// Milliseconds to wait before it starts, and between loops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<u64>,
    /// Colours: a palette name or `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// How far towards `to` a pulse or a sweep goes, 0 to 1 (default 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    /// A sweep's light, in cells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// A spinner's frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<Vec<String>>,
    /// A tween's number counts from this to the one in the text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_value: Option<f64>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimKind {
    Spin,
    Pulse,
    Sweep,
    Fade,
    Tween,
}

/// How a screen or popup blends from what it showed to its new lines.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    /// `fade`: a changed cell fades out, then its new text fades in;
    /// `dissolve`: each changed cell (each braille dot) switches at its
    /// own moment, while colours blend.
    pub kind: TransitionKind,
    pub ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ease: Option<String>,
    /// Only when it first shows, not when it changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_only: Option<bool>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    Fade,
    Dissolve,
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
    /// What is set now: marked, and chosen when the list opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<bool>,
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
    /// The span's text is replaced by a spinner frame the client animates
    /// (the `spinner` preset; `anim` says more).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spin: Option<bool>,
    /// The span moves: see [`Anim`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anim: Option<Anim>,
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
    /// Switch to another session the server holds (`arg` is its
    /// `session_id`), e.g. a background one from the agents dashboard.
    OpenSession,
    /// Put `arg` in the input for the user to edit and send.
    Compose,
    /// Show `arg` for a moment as a toast, outside the transcript.
    Toast,
}
