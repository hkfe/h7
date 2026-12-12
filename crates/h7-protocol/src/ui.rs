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
    #[serde(other)]
    Unknown,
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
        items: Vec<ListItem>,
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
    #[serde(other)]
    Unknown,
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

/// How a custom event looks in a transcript: lines, each wrapped by the client in its style.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Block {
    pub lines: Vec<Span>,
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
    pub const MAX_OVERLAYS_PER_CLIENT: usize = 4;
    pub const MAX_TOAST_CHARS: usize = 200;
    pub const DEFAULT_TOAST_MS: u64 = 4000;
    pub const MIN_TOAST_MS: u64 = 500;
    pub const MAX_TOAST_MS: u64 = 30_000;
    pub const MAX_BLOCK_LINES: usize = 200;
    pub const MAX_CUSTOM_DATA_BYTES: usize = 64 * 1024;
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
        (Region::Sidebar | Region::Bottom, Some(_)) => {
            return Err("only an overlay names a client".into());
        }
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
        Widget::Picker { items, .. } => check_items(items, "picker")?,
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

pub fn validate_block(block: &Block) -> Result<(), String> {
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
                lines: vec![Span::plain("ok")]
            }),
            Ok(())
        );
        assert!(
            validate_block(&Block {
                lines: vec![Span::plain("x"); limits::MAX_BLOCK_LINES + 1]
            })
            .is_err()
        );
    }

    #[test]
    fn style_tokens_parse_strictly() {
        assert_eq!(StyleToken::parse("ok"), Some(StyleToken::Ok));
        assert_eq!(StyleToken::parse("sparkle"), None);
        assert_eq!(StyleToken::ALL.len(), 8);
    }
}
