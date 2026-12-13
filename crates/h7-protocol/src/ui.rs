//! Plugin UI: panels, widgets, patches and the blocks custom events show in a transcript.

use serde::{Deserialize, Serialize};

use crate::event::NoticeLevel;

/// A style a plugin names; clients map it onto their theme. Never a colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StyleToken {
    Dim,
    Accent,
    Title,
    Code,
    Ok,
    Warn,
    Error,
    #[default]
    #[serde(other)]
    Text,
}

impl StyleToken {
    pub const ALL: [StyleToken; 8] = [
        Self::Text,
        Self::Dim,
        Self::Accent,
        Self::Title,
        Self::Code,
        Self::Ok,
        Self::Warn,
        Self::Error,
    ];

    pub fn parse(name: &str) -> Option<StyleToken> {
        Some(match name {
            "text" => Self::Text,
            "dim" => Self::Dim,
            "accent" => Self::Accent,
            "title" => Self::Title,
            "code" => Self::Code,
            "ok" => Self::Ok,
            "warn" => Self::Warn,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

fn is_text(style: &StyleToken) -> bool {
    *style == StyleToken::Text
}

fn info() -> NoticeLevel {
    NoticeLevel::Info
}

fn default_toast_ms() -> u64 {
    limits::DEFAULT_TOAST_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub text: String,
    #[serde(default, skip_serializing_if = "is_text")]
    pub style: StyleToken,
}

impl Span {
    pub fn plain(text: impl Into<String>) -> Span {
        Span {
            text: text.into(),
            style: StyleToken::Text,
        }
    }

    pub fn styled(text: impl Into<String>, style: StyleToken) -> Span {
        Span {
            text: text.into(),
            style,
        }
    }
}

pub type Line = Vec<Span>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Region {
    Sidebar,
    Bottom,
    Overlay,
    /// The top bar: one row of segments (`Widget::Bar`), merged across plugins by priority.
    Header,
    /// The status line under the input: one row of segments, like the header.
    Statusline,
    /// A picker that takes over the input area (`Widget::Picker`); with a client, on that
    /// window only, without one on every window, closed everywhere by the first answer.
    Inline,
    #[serde(other)]
    Unknown,
}

impl Region {
    /// The regions whose panels are one row of segments.
    pub fn is_bar(self) -> bool {
        matches!(self, Region::Header | Region::Statusline)
    }

    /// The regions whose panels close on submit and cancel, whatever their handler does.
    pub fn closes_on_answer(self) -> bool {
        matches!(self, Region::Overlay | Region::Inline)
    }
}

/// Where a segment sits in its bar. Unknown names read as `left`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Center,
    Right,
    #[default]
    #[serde(other)]
    Left,
}

impl Align {
    pub fn parse(name: &str) -> Option<Align> {
        Some(match name {
            "left" => Self::Left,
            "center" | "centre" => Self::Center,
            "right" => Self::Right,
            _ => return None,
        })
    }
}

fn is_left(align: &Align) -> bool {
    *align == Align::Left
}

/// A live value the client keeps current in a segment, without a plugin round-trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveValue {
    /// The active session's id.
    SessionId,
    /// The active session's label, else its short id.
    SessionName,
    /// The active session's working directory.
    Cwd,
    /// The last component of that directory.
    CwdName,
    Model,
    /// The permission mode as people read it (`ask first`, `bypass`).
    Mode,
    Backend,
    /// `idle`, `running`, `starting`, `exited`.
    State,
    /// The git branch of the session's directory, when it is in a repository.
    GitBranch,
    /// Sessions this server holds.
    Sessions,
    /// Sessions working on a turn now.
    Running,
    /// Messages queued behind the active session's turn.
    Queued,
    /// What `h7.status` plugins report for the active session, joined.
    Status,
    /// The keys that do something now (`esc stop · tab complete`).
    Hints,
    /// H7's version.
    Version,
    /// A name from a newer server: shows nothing.
    #[serde(other)]
    Unknown,
}

impl LiveValue {
    pub const ALL: [LiveValue; 15] = [
        Self::SessionId,
        Self::SessionName,
        Self::Cwd,
        Self::CwdName,
        Self::Model,
        Self::Mode,
        Self::Backend,
        Self::State,
        Self::GitBranch,
        Self::Sessions,
        Self::Running,
        Self::Queued,
        Self::Status,
        Self::Hints,
        Self::Version,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::SessionId => "session_id",
            Self::SessionName => "session_name",
            Self::Cwd => "cwd",
            Self::CwdName => "cwd_name",
            Self::Model => "model",
            Self::Mode => "mode",
            Self::Backend => "backend",
            Self::State => "state",
            Self::GitBranch => "git_branch",
            Self::Sessions => "sessions",
            Self::Running => "running",
            Self::Queued => "queued",
            Self::Status => "status",
            Self::Hints => "hints",
            Self::Version => "version",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(name: &str) -> Option<LiveValue> {
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
}

/// A colour a segment asks for: a style token's name or `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Token(StyleToken),
    Rgb(u8, u8, u8),
}

impl Paint {
    pub fn parse(text: &str) -> Option<Paint> {
        if let Some(hex) = text.strip_prefix('#') {
            if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let at = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            return Some(Paint::Rgb(at(0)?, at(2)?, at(4)?));
        }
        StyleToken::parse(text).map(Paint::Token)
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One piece of a bar (header, status line). Fields a newer server adds are ignored by an
/// older client, so a segment can grow (icons, click actions, spinners) without a break.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Segment {
    /// Shown as is; with `value`, a template where `{}` stands for the value (without
    /// `{}`, the value follows the text).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// A live value the client fills in. The segment is hidden while the value is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<LiveValue>,
    #[serde(default, skip_serializing_if = "is_text")]
    pub tone: StyleToken,
    /// Overrides `tone`: a token name or `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    /// A token name or `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "is_left")]
    pub align: Align,
    /// Which segments stay when the row is too narrow: the highest. Defaults to its panel's
    /// `order` (the plugin's priority).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<i32>,
    /// A slash command line (`/diff staged`) a click on the segment runs, as if typed, in the
    /// window's active session. Run by windows with the `ui_actions` capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

impl Segment {
    pub fn text(text: impl Into<String>) -> Segment {
        Segment {
            text: text.into(),
            ..Segment::default()
        }
    }

    pub fn live(value: LiveValue) -> Segment {
        Segment {
            value: Some(value),
            ..Segment::default()
        }
    }

    /// What the segment shows, given its live value; `None` hides it.
    pub fn render(&self, value: Option<&str>) -> Option<String> {
        match self.value {
            None => Some(self.text.clone()),
            Some(_) => {
                let value = value.filter(|v| !v.is_empty())?;
                Some(if self.text.contains("{}") {
                    self.text.replacen("{}", value, 1)
                } else {
                    format!("{}{value}", self.text)
                })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListItem {
    pub id: String,
    pub text: Line,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hint: Line,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Column {
    pub title: String,
    #[serde(default)]
    pub width: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableRow {
    pub id: String,
    pub cells: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Widget {
    Text {
        lines: Vec<Line>,
    },
    List {
        items: Vec<ListItem>,
        #[serde(default)]
        empty: String,
    },
    Picker {
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        items: Vec<ListItem>,
        /// Free text: the list ends with a `label` row that turns the picker
        /// into an input line; without items it is a plain prompt. Shown only
        /// on windows with the `ui_text` capability.
        /// Boxed: most pickers have none, and every panel op would carry its size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<Box<PickText>>,
    },
    Table {
        columns: Vec<Column>,
        rows: Vec<TableRow>,
    },
    Progress {
        #[serde(default)]
        value: Option<f64>,
        #[serde(default)]
        label: String,
    },
    /// One row of segments: the header and the status line.
    Bar {
        segments: Vec<Segment>,
    },
    /// A diff drawn with the client's diff colours (tinted lines, line numbers, signs):
    /// unified (`git diff`) or a Codex patch. Shown on windows with the `ui_diff` capability.
    Diff {
        text: String,
    },
    #[serde(other)]
    Unknown,
}

/// A picker's free-text row (`Widget::Picker::text`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PickText {
    /// Shown dim in the empty input line.
    #[serde(default)]
    pub placeholder: String,
    /// What the input line starts with.
    #[serde(default)]
    pub initial: String,
    /// The row that starts typing (empty: `Other…`).
    #[serde(default)]
    pub label: String,
}

impl PickText {
    /// The row's label, `Other…` unless the plugin named it.
    pub fn row_label(&self) -> &str {
        if self.label.is_empty() {
            "Other…"
        } else {
            &self.label
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiEventKind {
    Select,
    Submit,
    Cancel,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelSpec {
    /// `<plugin>/<local>`, or `<plugin>/<local>@<client>` for an overlay.
    pub id: String,
    pub plugin: String,
    pub region: Region,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub order: i32,
    /// Sidebar: the columns asked for, border included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    /// Bottom: the most content rows to show (border not included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u16>,
    /// Shown only while this session is the client's active one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Overlays only: the one client that shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<u64>,
    /// The events the owning plugin handles.
    #[serde(default)]
    pub events: Vec<UiEventKind>,
    pub widget: Widget,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toast {
    pub plugin: String,
    pub text: String,
    #[serde(default = "info")]
    pub level: NoticeLevel,
    #[serde(default = "default_toast_ms")]
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UiOp {
    Upsert {
        panel: PanelSpec,
    },
    Remove {
        id: String,
    },
    Toast {
        toast: Toast,
    },
    SwitchSession {
        session_id: String,
    },
    /// Draw with the theme `name` for now (a preview: `config.toml` is not changed); `None`
    /// goes back to the configured theme. For windows with the `ui_theme` capability.
    Theme {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub rev: u64,
    pub panels: Vec<PanelSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiPatchParams {
    pub rev: u64,
    pub ops: Vec<UiOp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UiEvent {
    Select {
        item: String,
    },
    Submit {
        #[serde(default)]
        item: Option<String>,
        /// What was typed in a picker's free-text line (then `item` is None).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiEventParams {
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub event: UiEvent,
}

/// `ui.focus`: what a window reports of the user's attention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiFocusParams {
    /// The terminal has the focus (as the terminal reports it; a window whose terminal never
    /// says counts as unfocused).
    pub focused: bool,
    /// The session the window shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// How a custom event looks in a transcript: lines, each wrapped by the client in its style.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Block {
    pub lines: Vec<Span>,
    /// A diff shown under the lines with the diff colours (see `Widget::Diff`). A client
    /// without the `ui_diff` capability shows the lines only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

pub mod limits {
    pub const MAX_PANEL_BYTES: usize = 64 * 1024;
    pub const MAX_ITEMS: usize = 2000;
    pub const MAX_LINES: usize = 500;
    pub const MAX_SPANS: usize = 16;
    pub const MAX_SPAN_BYTES: usize = 4096;
    pub const MAX_COLUMNS: usize = 8;
    pub const MAX_ID_BYTES: usize = 128;
    pub const MAX_TITLE_CHARS: usize = 64;
    pub const MAX_PANELS_PER_PLUGIN: usize = 8;
    pub const MAX_SEGMENTS: usize = 32;
    pub const MAX_OVERLAYS_PER_CLIENT: usize = 4;
    pub const MAX_TOAST_CHARS: usize = 200;
    pub const DEFAULT_TOAST_MS: u64 = 4000;
    pub const MIN_TOAST_MS: u64 = 500;
    pub const MAX_TOAST_MS: u64 = 30_000;
    pub const MAX_BLOCK_LINES: usize = 200;
    pub const MAX_CUSTOM_DATA_BYTES: usize = 64 * 1024;
    /// A diff widget's or block's text (a panel is also held to `MAX_PANEL_BYTES`).
    pub const MAX_DIFF_BYTES: usize = 60 * 1024;
    /// A bar segment's command line.
    pub const MAX_COMMAND_BYTES: usize = 256;
}

/// `^[a-z][a-z0-9_-]{0,31}$`: local panel ids, custom event names, formatter names.
pub fn is_ui_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z'))
        && name.len() <= 32
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-'))
}

pub fn panel_id(plugin: &str, local: &str, client: Option<u64>) -> String {
    match client {
        Some(client) => format!("{plugin}/{local}@{client}"),
        None => format!("{plugin}/{local}"),
    }
}

/// (plugin, local) of a panel id, the `@client` suffix dropped.
pub fn split_panel_id(id: &str) -> Option<(&str, &str)> {
    let (plugin, rest) = id.split_once('/')?;
    let local = rest.split_once('@').map_or(rest, |(local, _)| local);
    Some((plugin, local))
}

fn check_line(line: &[Span], what: &str) -> Result<(), String> {
    if line.len() > limits::MAX_SPANS {
        return Err(format!("{what}: at most {} spans", limits::MAX_SPANS));
    }
    if line.iter().any(|s| s.text.len() > limits::MAX_SPAN_BYTES) {
        return Err(format!(
            "{what}: a span is over {} bytes",
            limits::MAX_SPAN_BYTES
        ));
    }
    Ok(())
}

fn check_ids<'a>(ids: impl Iterator<Item = &'a str>, what: &str) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if id.is_empty() || id.len() > limits::MAX_ID_BYTES {
            return Err(format!(
                "{what}: an id is empty or over {} bytes",
                limits::MAX_ID_BYTES
            ));
        }
        if !seen.insert(id) {
            return Err(format!("{what}: the id '{id}' is used twice"));
        }
    }
    Ok(())
}

fn check_items(items: &[ListItem], what: &str) -> Result<(), String> {
    if items.len() > limits::MAX_ITEMS {
        return Err(format!("{what}: at most {} items", limits::MAX_ITEMS));
    }
    check_ids(items.iter().map(|i| i.id.as_str()), what)?;
    items.iter().try_for_each(|i| {
        check_line(&i.text, what)?;
        check_line(&i.hint, what)
    })
}

/// Every rule a panel must meet, on the server before it is stored and in the client before it is shown.
pub fn validate_panel(panel: &PanelSpec) -> Result<(), String> {
    let (plugin, local) = split_panel_id(&panel.id).ok_or("a panel id is <plugin>/<id>")?;
    if plugin != panel.plugin {
        return Err(format!(
            "panel {} does not belong to plugin {}",
            panel.id, panel.plugin
        ));
    }
    if !is_ui_name(local) {
        return Err(format!(
            "'{local}' is not a panel id: lower-case letters, digits, '-' and '_', at most 32"
        ));
    }
    match (panel.region, panel.client) {
        (Region::Unknown, _) => return Err("unknown region".into()),
        (Region::Overlay, None) => return Err("an overlay names its client".into()),
        (Region::Sidebar | Region::Bottom | Region::Header | Region::Statusline, Some(_)) => {
            return Err("only an overlay or an inline picker names a client".into());
        }
        _ => {}
    }
    match (&panel.widget, panel.region) {
        (Widget::Bar { .. }, region) if !region.is_bar() => {
            return Err("a bar is only for the header and the status line".into());
        }
        (Widget::Bar { .. }, _) | (Widget::Unknown, _) => {}
        (_, region) if region.is_bar() => {
            return Err("the header and the status line show a bar".into());
        }
        (Widget::Picker { .. }, Region::Inline) => {}
        (_, Region::Inline) => return Err("an inline panel is a picker".into()),
        _ => {}
    }
    if panel.title.chars().count() > limits::MAX_TITLE_CHARS {
        return Err(format!(
            "a title is at most {} characters",
            limits::MAX_TITLE_CHARS
        ));
    }
    match &panel.widget {
        Widget::Unknown => return Err("unknown widget".into()),
        Widget::Text { lines } => {
            if lines.len() > limits::MAX_LINES {
                return Err(format!("text: at most {} lines", limits::MAX_LINES));
            }
            lines.iter().try_for_each(|l| check_line(l, "text"))?;
        }
        Widget::List { items, .. } => check_items(items, "list")?,
        Widget::Picker { items, text, .. } => {
            check_items(items, "picker")?;
            if let Some(text) = text {
                for (field, value) in [
                    ("placeholder", &text.placeholder),
                    ("initial", &text.initial),
                    ("label", &text.label),
                ] {
                    if value.len() > limits::MAX_SPAN_BYTES {
                        return Err(format!(
                            "picker: text.{field} is at most {} bytes",
                            limits::MAX_SPAN_BYTES
                        ));
                    }
                }
            }
        }
        Widget::Table { columns, rows } => {
            if columns.is_empty() || columns.len() > limits::MAX_COLUMNS {
                return Err(format!("table: 1 to {} columns", limits::MAX_COLUMNS));
            }
            if rows.len() > limits::MAX_ITEMS {
                return Err(format!("table: at most {} rows", limits::MAX_ITEMS));
            }
            check_ids(rows.iter().map(|r| r.id.as_str()), "table")?;
            for row in rows {
                if row.cells.len() > columns.len() {
                    return Err(format!(
                        "table: row '{}' has more cells than columns",
                        row.id
                    ));
                }
                check_line(&row.cells, "table")?;
            }
        }
        Widget::Progress { value, .. } => {
            if value.is_some_and(|v| !(0.0..=1.0).contains(&v)) {
                return Err("progress: value is from 0 to 1".into());
            }
        }
        Widget::Bar { segments } => check_segments(segments)?,
        Widget::Diff { text } => check_diff(text)?,
    }
    let bytes = serde_json::to_vec(panel).map_err(|e| e.to_string())?.len();
    if bytes > limits::MAX_PANEL_BYTES {
        return Err(format!(
            "a panel is at most {} KiB",
            limits::MAX_PANEL_BYTES / 1024
        ));
    }
    Ok(())
}

fn check_segments(segments: &[Segment]) -> Result<(), String> {
    if segments.len() > limits::MAX_SEGMENTS {
        return Err(format!("bar: at most {} segments", limits::MAX_SEGMENTS));
    }
    for segment in segments {
        if segment.text.len() > limits::MAX_SPAN_BYTES {
            return Err(format!(
                "bar: a segment is over {} bytes",
                limits::MAX_SPAN_BYTES
            ));
        }
        if let Some(command) = &segment.command {
            check_command(command)?;
        }
        for colour in [&segment.fg, &segment.bg].into_iter().flatten() {
            if Paint::parse(colour).is_none() {
                return Err(format!(
                    "bar: '{colour}' is not a colour: a style name or #rrggbb"
                ));
            }
        }
    }
    Ok(())
}

fn check_diff(text: &str) -> Result<(), String> {
    if text.len() > limits::MAX_DIFF_BYTES {
        return Err(format!(
            "a diff is at most {} KiB",
            limits::MAX_DIFF_BYTES / 1024
        ));
    }
    Ok(())
}

/// A segment's command: one line, `/name args`, at most `MAX_COMMAND_BYTES`.
pub fn check_command(command: &str) -> Result<(), String> {
    let name = command
        .strip_prefix('/')
        .and_then(|rest| rest.split(char::is_whitespace).next())
        .unwrap_or("");
    if name.is_empty() || command.contains(['\n', '\r']) {
        return Err(format!(
            "bar: a segment's command is one line starting with /name, not '{command}'"
        ));
    }
    if command.len() > limits::MAX_COMMAND_BYTES {
        return Err(format!(
            "bar: a segment's command is at most {} bytes",
            limits::MAX_COMMAND_BYTES
        ));
    }
    Ok(())
}

pub fn validate_block(block: &Block) -> Result<(), String> {
    if let Some(diff) = &block.diff {
        check_diff(diff)?;
    }
    if block.lines.len() > limits::MAX_BLOCK_LINES {
        return Err(format!(
            "a block is at most {} lines",
            limits::MAX_BLOCK_LINES
        ));
    }
    // Each block line is one span: only the byte limit applies to it (not MAX_SPANS).
    if block
        .lines
        .iter()
        .any(|s| s.text.len() > limits::MAX_SPAN_BYTES)
    {
        return Err(format!(
            "a block line is over {} bytes",
            limits::MAX_SPAN_BYTES
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list(items: usize) -> PanelSpec {
        PanelSpec {
            id: "sp/sessions".into(),
            plugin: "sp".into(),
            region: Region::Sidebar,
            title: "Sessions".into(),
            order: 0,
            width: Some(30),
            height: None,
            session: None,
            client: None,
            events: vec![UiEventKind::Submit],
            widget: Widget::List {
                items: (0..items)
                    .map(|i| ListItem {
                        id: format!("i{i}"),
                        text: vec![Span::plain(format!("item {i}"))],
                        hint: vec![],
                    })
                    .collect(),
                empty: String::new(),
            },
        }
    }

    #[test]
    fn a_panel_round_trips_and_spans_omit_the_default_style() {
        let panel = list(1);
        let wire = serde_json::to_value(&panel).unwrap();
        assert_eq!(wire["widget"]["type"], "list");
        assert_eq!(
            wire["widget"]["items"][0]["text"],
            json!([{ "text": "item 0" }])
        );
        assert_eq!(serde_json::from_value::<PanelSpec>(wire).unwrap(), panel);
    }

    #[test]
    fn unknown_names_from_a_newer_server_are_read_not_refused() {
        let panel: PanelSpec = serde_json::from_value(json!({
            "id": "p/x", "plugin": "p", "region": "left_gutter",
            "widget": { "type": "canvas", "fps": 30 }
        }))
        .unwrap();
        assert_eq!(panel.region, Region::Unknown);
        assert_eq!(panel.widget, Widget::Unknown);
        assert!(validate_panel(&panel).is_err());
        let op: UiOp = serde_json::from_value(json!({ "op": "focus", "target": "x" })).unwrap();
        assert_eq!(op, UiOp::Unknown);
        let span: Span =
            serde_json::from_value(json!({ "text": "a", "style": "sparkle" })).unwrap();
        assert_eq!(span.style, StyleToken::Text);
    }

    #[test]
    fn ids_name_their_plugin_and_overlays_their_client() {
        assert_eq!(panel_id("sp", "sessions", None), "sp/sessions");
        assert_eq!(panel_id("sp", "pick", Some(7)), "sp/pick@7");
        assert_eq!(split_panel_id("sp/pick@7"), Some(("sp", "pick")));
        assert_eq!(split_panel_id("sp/sessions"), Some(("sp", "sessions")));
        assert_eq!(split_panel_id("nope"), None);
        assert!(is_ui_name("sessions") && is_ui_name("a-b_1"));
        assert!(
            !is_ui_name("Sessions")
                && !is_ui_name("1a")
                && !is_ui_name("")
                && !is_ui_name(&"a".repeat(33))
        );
    }

    #[test]
    fn validation_enforces_every_limit() {
        assert_eq!(validate_panel(&list(3)), Ok(()));
        assert!(validate_panel(&list(limits::MAX_ITEMS + 1)).is_err());

        let mut wrong_owner = list(1);
        wrong_owner.plugin = "other".into();
        assert!(validate_panel(&wrong_owner).is_err());

        let mut overlay_without_client = list(1);
        overlay_without_client.region = Region::Overlay;
        assert!(validate_panel(&overlay_without_client).is_err());

        let mut sidebar_with_client = list(1);
        sidebar_with_client.client = Some(1);
        assert!(validate_panel(&sidebar_with_client).is_err());

        let mut duplicate_ids = list(2);
        if let Widget::List { items, .. } = &mut duplicate_ids.widget {
            items[1].id = "i0".into();
        }
        assert!(validate_panel(&duplicate_ids).is_err());

        let mut long_span = list(1);
        if let Widget::List { items, .. } = &mut long_span.widget {
            items[0].text = vec![Span::plain("x".repeat(limits::MAX_SPAN_BYTES + 1))];
        }
        assert!(validate_panel(&long_span).is_err());

        let mut bad_progress = list(0);
        bad_progress.widget = Widget::Progress {
            value: Some(1.5),
            label: String::new(),
        };
        assert!(validate_panel(&bad_progress).is_err());
        bad_progress.widget = Widget::Progress {
            value: Some(f64::NAN),
            label: String::new(),
        };
        assert!(validate_panel(&bad_progress).is_err());

        let mut wide_row = list(0);
        wide_row.widget = Widget::Table {
            columns: vec![Column {
                title: "a".into(),
                width: None,
            }],
            rows: vec![TableRow {
                id: "r".into(),
                cells: vec![Span::plain("1"), Span::plain("2")],
            }],
        };
        assert!(validate_panel(&wide_row).is_err());

        let mut too_big = list(0);
        too_big.widget = Widget::Text {
            lines: vec![vec![Span::plain("x".repeat(4000)); 16]; 2],
        };
        assert!(validate_panel(&too_big).is_err(), "over MAX_PANEL_BYTES");
    }

    #[test]
    fn blocks_are_limited() {
        assert_eq!(
            validate_block(&Block {
                lines: vec![Span::plain("ok")],
                diff: None,
            }),
            Ok(())
        );
        assert!(
            validate_block(&Block {
                lines: vec![Span::plain("x"); limits::MAX_BLOCK_LINES + 1],
                diff: None,
            })
            .is_err()
        );
    }

    fn bar(region: Region, segments: Vec<Segment>) -> PanelSpec {
        PanelSpec {
            id: "sp/header".into(),
            region,
            title: String::new(),
            width: None,
            widget: Widget::Bar { segments },
            ..list(0)
        }
    }

    #[test]
    fn bars_round_trip_with_defaults_left_out() {
        let panel = bar(
            Region::Header,
            vec![
                Segment {
                    text: "h7.dev".into(),
                    tone: StyleToken::Accent,
                    bold: true,
                    ..Segment::default()
                },
                Segment {
                    value: Some(LiveValue::Model),
                    align: Align::Right,
                    fg: Some("#ff8800".into()),
                    priority: Some(5),
                    ..Segment::default()
                },
            ],
        );
        let wire = serde_json::to_value(&panel).unwrap();
        assert_eq!(wire["region"], "header");
        assert_eq!(
            wire["widget"],
            json!({ "type": "bar", "segments": [
                { "text": "h7.dev", "tone": "accent", "bold": true },
                { "value": "model", "fg": "#ff8800", "align": "right", "priority": 5 },
            ] })
        );
        assert_eq!(serde_json::from_value::<PanelSpec>(wire).unwrap(), panel);
        assert_eq!(validate_panel(&panel), Ok(()));
        for region in [Region::Statusline, Region::Inline] {
            let wire = serde_json::to_value(region).unwrap();
            assert_eq!(serde_json::from_value::<Region>(wire).unwrap(), region);
        }
    }

    #[test]
    fn segments_from_a_newer_server_still_read() {
        let segment: Segment = serde_json::from_value(json!({
            "text": "x", "value": "weather", "align": "justify", "icon": "cloud", "on_click": "y"
        }))
        .unwrap();
        assert_eq!(segment.value, Some(LiveValue::Unknown));
        assert_eq!(segment.align, Align::Left);
        assert_eq!(segment.render(None), None, "an unknown value hides it");
    }

    #[test]
    fn a_segment_renders_its_value_into_its_text() {
        assert_eq!(Segment::text("hi").render(None).as_deref(), Some("hi"));
        let model = Segment::live(LiveValue::Model);
        assert_eq!(model.render(Some("opus")).as_deref(), Some("opus"));
        assert_eq!(model.render(Some("")), None);
        let template = Segment {
            text: "[{}]".into(),
            ..model.clone()
        };
        assert_eq!(template.render(Some("opus")).as_deref(), Some("[opus]"));
        let prefix = Segment {
            text: "model ".into(),
            ..model
        };
        assert_eq!(prefix.render(Some("opus")).as_deref(), Some("model opus"));
        for v in LiveValue::ALL {
            assert_eq!(LiveValue::parse(v.name()), Some(v));
            assert_eq!(serde_json::to_value(v).unwrap(), json!(v.name()));
        }
    }

    #[test]
    fn a_picker_text_and_a_typed_submit_are_additive() {
        let old = json!({"type": "picker", "placeholder": "p", "items": []});
        let picker: Widget = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&picker).unwrap(), old);
        let new = json!({"type": "picker", "items": [], "text": {"label": "Other colour…"}});
        let Widget::Picker {
            text: Some(text), ..
        } = serde_json::from_value(new).unwrap()
        else {
            panic!()
        };
        assert_eq!(text.row_label(), "Other colour…");
        assert_eq!(PickText::default().row_label(), "Other…");
        // Without items: a prompt.
        let prompt: Widget = serde_json::from_value(json!({"type": "picker", "text": {}})).unwrap();
        assert!(
            matches!(prompt, Widget::Picker { ref items, text: Some(_), .. } if items.is_empty())
        );
        let typed = UiEvent::Submit {
            item: None,
            text: Some("teal".into()),
        };
        let wire = serde_json::to_value(&typed).unwrap();
        assert_eq!(
            wire,
            json!({"kind": "submit", "item": null, "text": "teal"})
        );
        let plain: UiEvent =
            serde_json::from_value(json!({"kind": "submit", "item": "a"})).unwrap();
        assert_eq!(
            plain,
            UiEvent::Submit {
                item: Some("a".into()),
                text: None
            }
        );
    }

    #[test]
    fn bars_and_inline_pickers_are_checked() {
        assert!(validate_panel(&bar(Region::Statusline, vec![Segment::text("a")])).is_ok());
        assert!(validate_panel(&bar(Region::Sidebar, vec![])).is_err());
        let mut text_header = bar(Region::Header, vec![]);
        text_header.widget = Widget::Text { lines: vec![] };
        assert!(validate_panel(&text_header).is_err());
        let mut with_client = bar(Region::Header, vec![]);
        with_client.client = Some(1);
        assert!(validate_panel(&with_client).is_err());
        assert!(
            validate_panel(&bar(
                Region::Header,
                vec![Segment::text("a"); limits::MAX_SEGMENTS + 1]
            ))
            .is_err()
        );
        let bad_colour = Segment {
            fg: Some("#12345".into()),
            ..Segment::text("a")
        };
        assert!(validate_panel(&bar(Region::Header, vec![bad_colour])).is_err());
        let ok_colour = Segment {
            fg: Some("warn".into()),
            bg: Some("#0a0B0c".into()),
            ..Segment::text("a")
        };
        assert!(validate_panel(&bar(Region::Header, vec![ok_colour])).is_ok());
        assert_eq!(Paint::parse("#0a0B0c"), Some(Paint::Rgb(10, 11, 12)));

        let mut inline = list(2);
        inline.region = Region::Inline;
        assert!(validate_panel(&inline).is_err(), "a list is not a picker");
        inline.widget = Widget::Picker {
            placeholder: String::new(),
            items: vec![],
            text: None,
        };
        assert!(validate_panel(&inline).is_ok(), "on every window");
        inline.id = "sp/sessions@3".into();
        inline.client = Some(3);
        assert!(validate_panel(&inline).is_ok(), "on one window");
        assert!(Region::Inline.closes_on_answer() && Region::Overlay.closes_on_answer());
        assert!(!Region::Header.closes_on_answer());
    }

    #[test]
    fn a_diff_widget_and_a_block_diff_are_additive_and_limited() {
        let mut panel = list(0);
        panel.region = Region::Bottom;
        panel.widget = Widget::Diff {
            text: "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n".into(),
        };
        let wire = serde_json::to_value(&panel).unwrap();
        assert_eq!(wire["widget"]["type"], "diff");
        assert_eq!(serde_json::from_value::<PanelSpec>(wire).unwrap(), panel);
        assert_eq!(validate_panel(&panel), Ok(()));
        panel.widget = Widget::Diff {
            text: "x".repeat(limits::MAX_DIFF_BYTES + 1),
        };
        assert!(validate_panel(&panel).is_err());
        panel.region = Region::Header;
        panel.widget = Widget::Diff {
            text: String::new(),
        };
        assert!(validate_panel(&panel).is_err(), "bars only in the header");

        // A block from an older server has no diff; one with a diff still reads in an older client.
        let old: Block = serde_json::from_value(json!({ "lines": [{ "text": "a" }] })).unwrap();
        assert_eq!(old.diff, None);
        assert_eq!(
            serde_json::to_value(&old).unwrap(),
            json!({ "lines": [{ "text": "a" }] })
        );
        let big = Block {
            lines: vec![],
            diff: Some("x".repeat(limits::MAX_DIFF_BYTES + 1)),
        };
        assert!(validate_block(&big).is_err());
    }

    #[test]
    fn a_segment_command_is_additive_and_one_slash_line() {
        let segment = Segment {
            command: Some("/diff staged".into()),
            ..Segment::text("main")
        };
        let wire = serde_json::to_value(&segment).unwrap();
        assert_eq!(wire, json!({ "text": "main", "command": "/diff staged" }));
        assert_eq!(serde_json::from_value::<Segment>(wire).unwrap(), segment);
        assert_eq!(
            serde_json::to_value(Segment::text("a")).unwrap(),
            json!({ "text": "a" }),
            "left out when absent"
        );
        assert!(validate_panel(&bar(Region::Statusline, vec![segment])).is_ok());
        for bad in [
            "diff",
            "/",
            "/ x",
            "/a\nb",
            &format!("/{}", "a".repeat(300)),
        ] {
            let segment = Segment {
                command: Some(bad.to_owned()),
                ..Segment::text("x")
            };
            assert!(
                validate_panel(&bar(Region::Statusline, vec![segment])).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn focus_params_leave_out_a_missing_session() {
        let p = UiFocusParams {
            focused: true,
            session_id: None,
        };
        assert_eq!(
            serde_json::to_value(&p).unwrap(),
            json!({ "focused": true })
        );
        let back: UiFocusParams =
            serde_json::from_value(json!({ "focused": false, "session_id": "s1" })).unwrap();
        assert_eq!(back.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn a_theme_op_round_trips_and_an_older_client_skips_it() {
        let op = UiOp::Theme {
            name: Some("paper".into()),
        };
        let wire = serde_json::to_value(&op).unwrap();
        assert_eq!(wire, json!({ "op": "theme", "name": "paper" }));
        assert_eq!(serde_json::from_value::<UiOp>(wire).unwrap(), op);
        let back = UiOp::Theme { name: None };
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            json!({ "op": "theme" })
        );
    }

    #[test]
    fn style_tokens_parse_strictly() {
        assert_eq!(StyleToken::parse("ok"), Some(StyleToken::Ok));
        assert_eq!(StyleToken::parse("sparkle"), None);
        assert_eq!(StyleToken::ALL.len(), 8);
    }
}
