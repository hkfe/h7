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
        /// `open_agent`: the thread the agent belongs to, when it is not
        /// the one the window shows. The window moves there first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        /// `open_agent`: a key the window sends the scripts (`ui.key`)
        /// when Esc closes the agent's transcript, e.g. `ctrl+b` to come
        /// back to the list it was opened from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        back: Option<String>,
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
    /// Rows with columns that the client lays out, measures, and moves a
    /// selection through: a terminal draws a table, a web or mobile client
    /// may draw cards. A newer one with the same key replaces it, and the
    /// client keeps its selection by row id. Keys go to it as to a screen
    /// (`ui.key` with `view`); `enter` and others carry the selected row's
    /// id (`ui.key.row`). Moving the selection is the client's own.
    List {
        key: String,
        title: String,
        /// Full window (the default), or a box over the chat.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement: Option<Placement>,
        columns: Vec<Column>,
        rows: Vec<Row>,
        /// The row to select when the list first shows, or when the
        /// selected row is gone; else the client keeps its own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<String>,
        /// A popup's top edge, at the right, e.g. `1/5`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        right: Option<String>,
        /// The keys line: `↑↓ move`, `enter open`, `esc back`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(test, ts(as = "Option<Vec<Hint>>", optional))]
        keys: Vec<Hint>,
        /// What shows with no rows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        empty: Option<String>,
        /// A popup's columns, border included.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transition: Option<Transition>,
    },
    /// A settings form: typed fields the client edits itself, then sends
    /// back with `ui.form.reply` (the item's `ui_id`, and `rev`). A newer
    /// one with the same key replaces it: after a save it comes again with
    /// `note`, or with an `error` on each field that was wrong. Only for a
    /// client with the `ui.form` capability.
    Form {
        key: String,
        title: String,
        fields: Vec<FormField>,
        /// One line above the fields: `saved`, `changed elsewhere;
        /// reloaded`, ...
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// The revision of what the form shows; a save based on an older
        /// one is refused, and the form comes again.
        rev: String,
    },
    /// Closes the screen, popup or list with this key.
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

/// Where a list goes.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// The whole window, like a screen.
    Screen,
    /// A box over the chat, like a popup.
    Popup,
}

/// A column of a list. Widths are the client's: `min` cells at least,
/// `max` at most, and `flex` columns share what is left. A narrow window
/// drops the column with the highest `drop` first (0: never).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    /// The key of the cells it shows.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    /// `ago`: the cells are times the client counts up from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<CellKind>,
    #[serde(default)]
    pub min: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub flex: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    #[cfg_attr(test, ts(as = "Option<u32>"))]
    pub drop: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Right,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellKind {
    Text,
    /// How long ago a Unix-ms time was: `41s`, `9m`, `2h`, `1d`; nothing
    /// for 0. The client counts it up while the list shows.
    Ago,
}

/// A row of a list.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// What the selection keeps to, and `ui.key.row` says.
    pub id: String,
    /// 0 for a top row; 1 for a row under the one before it, and so on.
    /// The client draws the tree's connectors.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[cfg_attr(test, ts(as = "Option<u32>"))]
    pub depth: u32,
    /// Before the glyph, e.g. `▶` for this window's own thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Span>,
    /// What the row is or does: a spinner, `◆`, `✓`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glyph: Option<Span>,
    /// By column key.
    #[cfg_attr(test, ts(type = "Record<string, Cell>"))]
    pub cells: BTreeMap<String, Cell>,
    /// Drawn dim, e.g. a dormant thread.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub dim: bool,
    /// A heading, such as `other agents` or a plan's todo: the selection
    /// skips it. It has a glyph column only when it has a glyph.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub heading: bool,
}

/// A list cell: styled text, a time the client shows as `ago`, or a bar.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Cell {
    Ago { ago_ms: u64 },
    Bar(Box<BarCell>),
    Spans(Vec<Span>),
}

/// A bar across its cell: it starts `start` of the way in and fills `len`
/// of the width, both fractions 0..=1. The client clamps the end to the
/// cell. `style.fg` colours it (`accent` if none); the rest of the style
/// is not used.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BarCell {
    #[serde(default)]
    pub start: f64,
    pub len: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
}

/// A field of a form.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormField {
    /// What the reply calls it.
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// Fields with the same group show together, under its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Shown only when the user asks for advanced fields.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub advanced: bool,
    pub kind: FieldKind,
    /// The value now: a boolean, number, string or list of strings, or
    /// `null` for an optional field that is unset. A secret field's is
    /// `{"set": bool}`, never the value.
    #[cfg_attr(test, ts(type = "unknown"))]
    pub value: serde_json::Value,
    /// What `reset` puts back (`null`: unset).
    #[cfg_attr(test, ts(type = "unknown"))]
    pub default: serde_json::Value,
    /// Why the value last sent was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub secret: bool,
    /// It may be left empty (unset).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>"))]
    pub optional: bool,
}

/// How a form field is edited. The limits are hints: the server checks
/// the value again.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FieldKind {
    /// On or off.
    Toggle,
    Number {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        /// Whole numbers only.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>"))]
        integer: bool,
    },
    Text {
        /// A regular expression the whole value matches.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<u32>,
    },
    /// One of `options`; with `free`, any text too (a model name, say).
    Choice {
        options: Vec<Choice>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>"))]
        free: bool,
    },
    /// Any of `options`, as a list.
    Multi { options: Vec<Choice> },
    /// A list of strings.
    TextList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_items: Option<u32>,
    },
    /// A file or (`dir`) folder path.
    Path {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(test, ts(as = "Option<bool>"))]
        dir: bool,
    },
}

/// An option of a choice field.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// A key and what it does, for a keys line.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hint {
    pub key: String,
    pub label: String,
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
    /// The action the key runs, `<plugin>.<name>` (`agents.threads`), as
    /// `config.toml [keys]` names it; none for an idle key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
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
    /// Open a stored chat by Claude's id (`arg`), as picking it in
    /// `/resume` does: a search hit, say. A client that does not know an
    /// action ignores it.
    OpenChat,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip(piece: UiPiece, wire: serde_json::Value) {
        assert_eq!(serde_json::to_value(&piece).unwrap(), wire);
        assert_eq!(serde_json::from_value::<UiPiece>(wire).unwrap(), piece);
    }

    #[test]
    fn a_form_piece_round_trips_with_each_field_kind() {
        let field = |id: &str, kind: FieldKind, value: serde_json::Value| FormField {
            id: id.into(),
            label: id.into(),
            help: None,
            group: None,
            advanced: false,
            kind,
            value,
            default: serde_json::Value::Null,
            error: None,
            secret: false,
            optional: false,
        };
        let piece = UiPiece::Form {
            key: "settings:discord".into(),
            title: "discord settings".into(),
            fields: vec![
                field("on", FieldKind::Toggle, json!(true)),
                field(
                    "every",
                    FieldKind::Number {
                        min: Some(0.0),
                        max: None,
                        integer: true,
                    },
                    json!(4),
                ),
                field(
                    "id",
                    FieldKind::Text {
                        pattern: Some("^[0-9]*$".into()),
                        max_len: None,
                    },
                    json!("12"),
                ),
                field(
                    "model",
                    FieldKind::Choice {
                        options: vec![Choice {
                            value: "haiku".into(),
                            label: "Haiku".into(),
                        }],
                        free: true,
                    },
                    json!("haiku"),
                ),
                field(
                    "words",
                    FieldKind::TextList { max_items: None },
                    json!(["a"]),
                ),
                field(
                    "images",
                    FieldKind::Multi {
                        options: vec![Choice {
                            value: "opus".into(),
                            label: "Opus".into(),
                        }],
                    },
                    json!(["opus"]),
                ),
                FormField {
                    secret: true,
                    optional: true,
                    ..field(
                        "token",
                        FieldKind::Text {
                            pattern: None,
                            max_len: None,
                        },
                        json!({"set": false}),
                    )
                },
                field(
                    "dir",
                    FieldKind::Path { dir: true },
                    serde_json::Value::Null,
                ),
            ],
            note: Some("saved".into()),
            rev: "abc".into(),
        };
        round_trip(
            piece,
            json!({
                "kind": "form", "key": "settings:discord", "title": "discord settings",
                "note": "saved", "rev": "abc",
                "fields": [
                    {"id": "on", "label": "on", "kind": {"type": "toggle"}, "value": true, "default": null},
                    {"id": "every", "label": "every", "kind": {"type": "number", "min": 0.0, "integer": true}, "value": 4, "default": null},
                    {"id": "id", "label": "id", "kind": {"type": "text", "pattern": "^[0-9]*$"}, "value": "12", "default": null},
                    {"id": "model", "label": "model", "kind": {"type": "choice", "options": [{"value": "haiku", "label": "Haiku"}], "free": true}, "value": "haiku", "default": null},
                    {"id": "words", "label": "words", "kind": {"type": "text_list"}, "value": ["a"], "default": null},
                    {"id": "images", "label": "images", "kind": {"type": "multi", "options": [{"value": "opus", "label": "Opus"}]}, "value": ["opus"], "default": null},
                    {"id": "token", "label": "token", "kind": {"type": "text"}, "value": {"set": false}, "default": null, "secret": true, "optional": true},
                    {"id": "dir", "label": "dir", "kind": {"type": "path", "dir": true}, "value": null, "default": null},
                ],
            }),
        );
    }

    #[test]
    fn a_list_piece_round_trips_with_ago_and_span_cells() {
        let span = |text: &str| Span {
            text: text.into(),
            style: None,
        };
        let row = Row {
            id: "t:s1-2".into(),
            depth: 1,
            mark: Some(span("▶")),
            glyph: None,
            cells: BTreeMap::from([
                (
                    "name".into(),
                    Cell::Spans(vec![span("fix the resize crash")]),
                ),
                (
                    "time".into(),
                    Cell::Ago {
                        ago_ms: 1_700_000_000_000,
                    },
                ),
            ]),
            dim: true,
            heading: false,
        };
        round_trip(
            UiPiece::List {
                key: "threads".into(),
                title: "threads".into(),
                placement: Some(Placement::Popup),
                columns: vec![
                    Column {
                        key: "name".into(),
                        align: None,
                        kind: None,
                        min: 12,
                        max: Some(30),
                        flex: true,
                        drop: 0,
                    },
                    Column {
                        key: "time".into(),
                        align: Some(Align::Right),
                        kind: Some(CellKind::Ago),
                        min: 3,
                        max: None,
                        flex: false,
                        drop: 2,
                    },
                ],
                rows: vec![row],
                selected: Some("t:s1-2".into()),
                right: None,
                keys: vec![Hint {
                    key: "enter".into(),
                    label: "open".into(),
                }],
                empty: Some("no threads yet".into()),
                width: None,
                transition: None,
            },
            json!({"kind":"list","key":"threads","title":"threads","placement":"popup",
                   "columns":[{"key":"name","min":12,"max":30,"flex":true},
                              {"key":"time","align":"right","kind":"ago","min":3,"drop":2}],
                   "rows":[{"id":"t:s1-2","depth":1,"mark":{"text":"▶"},
                            "cells":{"name":[{"text":"fix the resize crash"}],
                                     "time":{"ago_ms":1_700_000_000_000u64}},
                            "dim":true}],
                   "selected":"t:s1-2","keys":[{"key":"enter","label":"open"}],
                   "empty":"no threads yet"}),
        );
    }

    #[test]
    fn a_bar_cell_round_trips_next_to_the_others() {
        let cells = BTreeMap::from([
            (
                "bar".to_string(),
                Cell::Bar(Box::new(BarCell {
                    start: 0.25,
                    len: 0.5,
                    style: Some(Style {
                        fg: Some("ok".into()),
                        ..Style::default()
                    }),
                })),
            ),
            ("at".to_string(), Cell::Ago { ago_ms: 5 }),
            ("name".to_string(), Cell::Spans(vec![])),
        ]);
        let wire = json!({"bar":{"start":0.25,"len":0.5,"style":{"fg":"ok"}},
                          "at":{"ago_ms":5},"name":[]});
        assert_eq!(serde_json::to_value(&cells).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<BTreeMap<String, Cell>>(wire).unwrap(),
            cells
        );
        // `start` may be left out.
        assert_eq!(
            serde_json::from_value::<Cell>(json!({"len":1})).unwrap(),
            Cell::Bar(Box::new(BarCell {
                start: 0.0,
                len: 1.0,
                style: None
            }))
        );
    }

    #[test]
    fn open_chat_round_trips() {
        round_trip(
            UiPiece::Action {
                name: Action::OpenChat,
                arg: Some("0a1b".into()),
                session_id: None,
                back: None,
            },
            json!({"kind":"action","name":"open_chat","arg":"0a1b"}),
        );
    }

    #[test]
    fn an_action_with_session_and_back_round_trips() {
        round_trip(
            UiPiece::Action {
                name: Action::OpenAgent,
                arg: Some("toolu_1".into()),
                session_id: Some("s1-3".into()),
                back: Some("ctrl+b".into()),
            },
            json!({"kind":"action","name":"open_agent","arg":"toolu_1","session_id":"s1-3","back":"ctrl+b"}),
        );
    }
}
