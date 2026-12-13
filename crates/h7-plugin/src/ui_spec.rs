//! Panel specs, widgets and formatter results as a plugin writes them, read
//! strictly into the protocol's types.

use h7_protocol::ui::{
    Align, Block, Column, Line, ListItem, LiveValue, Paint, PickText, Region, Segment, Span,
    StyleToken, TableRow, Widget, is_ui_name, limits as ui_limits, validate_block,
};
use mlua::{Function, Lua, Table, Value as LuaValue};
use serde_json::{Map, Value};

use crate::convert::from_lua;
use crate::error::HostError;
use crate::registry::UiHandlers;

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "nil",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "a table",
    }
}

/// A Luau array; an empty table converts to `{}`, which is an empty array here.
fn array<'a>(value: Option<&'a Value>, what: &str) -> Result<&'a [Value], String> {
    match value {
        Some(Value::Array(items)) => Ok(items),
        Some(Value::Object(map)) if map.is_empty() => Ok(&[]),
        Some(other) => Err(format!("{what} must be an array, not {}", kind(other))),
        None => Err(format!("{what} is missing")),
    }
}

fn string(map: &Map<String, Value>, key: &str, what: &str) -> Result<Option<String>, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(format!(
            "{what}.{key} must be a string, not {}",
            kind(other)
        )),
    }
}

fn span(value: &Value) -> Result<Span, String> {
    match value {
        Value::String(text) => Ok(Span::plain(text.clone())),
        Value::Object(map) => {
            let text = string(map, "text", "a span")?.ok_or("a span needs text")?;
            let style = match string(map, "style", "a span")? {
                None => StyleToken::Text,
                Some(name) => StyleToken::parse(&name).ok_or_else(|| {
                    format!(
                        "unknown style '{name}': use text, dim, accent, title, code, ok, warn or error"
                    )
                })?,
            };
            Ok(Span { text, style })
        }
        other => Err(format!(
            "a span is a string or {{ text, style }}, not {}",
            kind(other)
        )),
    }
}

pub(crate) fn line(value: &Value) -> Result<Line, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::String(_) => Ok(vec![span(value)?]),
        Value::Object(map) if map.contains_key("text") => Ok(vec![span(value)?]),
        Value::Object(map) if map.is_empty() => Ok(Vec::new()),
        Value::Array(parts) => parts.iter().map(span).collect(),
        other => Err(format!(
            "a line is a string, a span or an array of spans, not {}",
            kind(other)
        )),
    }
}

fn item(value: &Value, what: &str) -> Result<ListItem, String> {
    let Value::Object(map) = value else {
        return Err(format!("{what}: an item is a table"));
    };
    let id = string(map, "id", what)?.ok_or_else(|| format!("{what}: an item needs an id"))?;
    Ok(ListItem {
        id,
        text: line(map.get("text").unwrap_or(&Value::Null))?,
        hint: line(map.get("hint").unwrap_or(&Value::Null))?,
    })
}

pub(crate) fn widget(value: &Value) -> Result<Widget, String> {
    let Value::Object(map) = value else {
        return Err("a widget is a table with a type".into());
    };
    let kind = string(map, "type", "widget")?.ok_or("a widget needs a type")?;
    Ok(match kind.as_str() {
        "text" => Widget::Text {
            lines: array(map.get("lines"), "text.lines")?
                .iter()
                .map(line)
                .collect::<Result<_, _>>()?,
        },
        "list" => Widget::List {
            items: array(map.get("items"), "list.items")?
                .iter()
                .map(|i| item(i, "list"))
                .collect::<Result<_, _>>()?,
            empty: string(map, "empty", "list")?.unwrap_or_default(),
        },
        "picker" => Widget::Picker {
            placeholder: string(map, "placeholder", "picker")?.unwrap_or_default(),
            items: array(map.get("items"), "picker.items")?
                .iter()
                .map(|i| item(i, "picker"))
                .collect::<Result<_, _>>()?,
            text: match map.get("text") {
                None | Some(Value::Null) => None,
                Some(Value::Object(text)) => Some(Box::new(PickText {
                    placeholder: string(text, "placeholder", "picker.text")?.unwrap_or_default(),
                    initial: string(text, "initial", "picker.text")?.unwrap_or_default(),
                    label: string(text, "label", "picker.text")?.unwrap_or_default(),
                })),
                Some(other) => {
                    return Err(format!(
                        "picker.text must be a table {{ placeholder?, initial?, label? }}, not {}",
                        self::kind(other)
                    ));
                }
            },
        },
        "table" => Widget::Table {
            columns: array(map.get("columns"), "table.columns")?
                .iter()
                .map(|c| {
                    let Value::Object(c) = c else {
                        return Err("table: a column is a table".to_owned());
                    };
                    let width = match c.get("width") {
                        None | Some(Value::Null) => None,
                        Some(w) => Some(
                            w.as_u64()
                                .and_then(|w| u16::try_from(w).ok())
                                .ok_or("table: a width is a whole number")?,
                        ),
                    };
                    Ok(Column {
                        title: string(c, "title", "table column")?.unwrap_or_default(),
                        width,
                    })
                })
                .collect::<Result<_, _>>()?,
            rows: array(map.get("rows"), "table.rows")?
                .iter()
                .map(|r| {
                    let Value::Object(r) = r else {
                        return Err("table: a row is a table".to_owned());
                    };
                    let id = string(r, "id", "table row")?.ok_or("table: a row needs an id")?;
                    Ok(TableRow {
                        id,
                        cells: array(r.get("cells"), "table row cells")?
                            .iter()
                            .map(span)
                            .collect::<Result<_, _>>()?,
                    })
                })
                .collect::<Result<_, _>>()?,
        },
        "bar" => Widget::Bar {
            segments: segments(map.get("segments").unwrap_or(&Value::Null))?,
        },
        "diff" => Widget::Diff {
            text: string(map, "text", "diff")?.ok_or("diff.text is missing: a unified diff")?,
        },
        "progress" => Widget::Progress {
            value: match map.get("value") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_f64().ok_or("progress.value is a number")?),
            },
            label: string(map, "label", "progress")?.unwrap_or_default(),
        },
        other => {
            return Err(format!(
                "unknown widget '{other}': use text, list, picker, table, progress, bar or diff"
            ));
        }
    })
}

fn flag(map: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(other) => Err(format!(
            "a segment's {key} must be a boolean, not {}",
            kind(other)
        )),
    }
}

/// One bar segment: a string, or `{ text?, value?, tone?, fg?, bg?, bold?, italic?,
/// underline?, align?, priority? }`.
pub(crate) fn segment(value: &Value) -> Result<Segment, String> {
    let map = match value {
        Value::String(text) => return Ok(Segment::text(text.clone())),
        Value::Object(map) => map,
        other => {
            return Err(format!(
                "a segment is a string or a table, not {}",
                kind(other)
            ));
        }
    };
    let text = string(map, "text", "a segment")?.unwrap_or_default();
    let live = match string(map, "value", "a segment")? {
        None => None,
        Some(name) => Some(LiveValue::parse(&name).ok_or_else(|| {
            let names: Vec<&str> = LiveValue::ALL.iter().map(|v| v.name()).collect();
            format!("unknown value '{name}': use {}", names.join(", "))
        })?),
    };
    if text.is_empty() && live.is_none() {
        return Err("a segment needs text or a value".into());
    }
    let tone = match string(map, "tone", "a segment")?.or(string(map, "style", "a segment")?) {
        None => StyleToken::Text,
        Some(name) => StyleToken::parse(&name).ok_or_else(|| {
            format!("unknown tone '{name}': use text, dim, accent, title, code, ok, warn or error")
        })?,
    };
    let colour = |key: &str| -> Result<Option<String>, String> {
        let Some(c) = string(map, key, "a segment")? else {
            return Ok(None);
        };
        Paint::parse(&c)
            .map(|_| Some(c.clone()))
            .ok_or_else(|| format!("a segment's {key} '{c}' is not a tone name or #rrggbb"))
    };
    let align = match string(map, "align", "a segment")? {
        None => Align::Left,
        Some(name) => Align::parse(&name)
            .ok_or_else(|| format!("unknown align '{name}': use left, center or right"))?,
    };
    let command = string(map, "command", "a segment")?;
    if let Some(command) = &command {
        h7_protocol::ui::check_command(command)?;
    }
    let priority = match map.get("priority") {
        None | Some(Value::Null) => None,
        Some(p) => Some(
            p.as_i64()
                .and_then(|p| i32::try_from(p).ok())
                .ok_or("a segment's priority is a whole number")?,
        ),
    };
    Ok(Segment {
        text,
        value: live,
        tone,
        fg: colour("fg")?,
        bg: colour("bg")?,
        bold: flag(map, "bold")?,
        italic: flag(map, "italic")?,
        underline: flag(map, "underline")?,
        align,
        priority,
        command,
    })
}

/// A bar's segments: an array (an empty one clears the bar).
pub(crate) fn segments(value: &Value) -> Result<Vec<Segment>, String> {
    let list = match value {
        Value::Null => &[][..],
        other => array(Some(other), "the segments")?,
    };
    if list.len() > ui_limits::MAX_SEGMENTS {
        return Err(format!("at most {} segments", ui_limits::MAX_SEGMENTS));
    }
    list.iter().map(segment).collect()
}

/// A formatter's result: a string (one line), an array of lines, each a string or { text, style },
/// or `{ lines?, diff }`: lines above a diff drawn with the diff colours.
pub(crate) fn block(value: &Value) -> Result<Block, String> {
    let (lines, diff) = match value {
        Value::String(_) => (vec![span(value)?], None),
        Value::Array(lines) => (lines.iter().map(span).collect::<Result<_, _>>()?, None),
        Value::Object(map) if map.contains_key("diff") => {
            let diff = string(map, "diff", "a formatter's result")?;
            let lines = match map.get("lines") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::String(_)) => vec![span(&map["lines"])?],
                lines => array(lines, "lines")?
                    .iter()
                    .map(span)
                    .collect::<Result<_, _>>()?,
            };
            (lines, diff)
        }
        other => {
            return Err(format!(
                "a formatter returns a string, an array of lines or {{ lines?, diff }}, not {}",
                kind(other)
            ));
        }
    };
    let block = Block { lines, diff };
    validate_block(&block)?;
    Ok(block)
}

pub(crate) struct PanelFields {
    pub local: String,
    pub region: Option<Region>,
    pub title: String,
    pub order: i32,
    pub width: Option<u16>,
    pub height: Option<u16>,
    pub session: Option<String>,
    pub widget: Widget,
}

fn field_error(field: &str, why: impl std::fmt::Display) -> HostError {
    HostError::invalid_argument(format!("panel.{field}: {why}"))
}

fn opt_string(table: &Table, key: &str) -> Result<Option<String>, HostError> {
    match table
        .raw_get::<LuaValue>(key)
        .map_err(|e| field_error(key, e))?
    {
        LuaValue::Nil => Ok(None),
        LuaValue::String(s) => s
            .to_str()
            .map(|s| Some(s.to_string()))
            .map_err(|_| field_error(key, "not UTF-8")),
        _ => Err(field_error(key, "must be a string")),
    }
}

fn opt_int(table: &Table, key: &str) -> Result<Option<i64>, HostError> {
    match table
        .raw_get::<LuaValue>(key)
        .map_err(|e| field_error(key, e))?
    {
        LuaValue::Nil => Ok(None),
        LuaValue::Integer(n) => Ok(Some(n)),
        // Exact: checked by the fract test. Cast safe for |f| < 2^53.
        #[allow(clippy::cast_possible_truncation)]
        LuaValue::Number(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => Ok(Some(f as i64)),
        _ => Err(field_error(key, "must be a whole number")),
    }
}

fn handler(table: &Table, key: &str) -> Result<Option<Function>, HostError> {
    match table
        .raw_get::<LuaValue>(key)
        .map_err(|e| field_error(key, e))?
    {
        LuaValue::Nil => Ok(None),
        LuaValue::Function(f) => Ok(Some(f)),
        _ => Err(field_error(key, "must be a function")),
    }
}

/// Reads a panel table: scalars by raw access, `widget` through from_lua, handlers kept as functions.
pub(crate) fn panel_from_lua(
    lua: &Lua,
    table: &Table,
) -> Result<(PanelFields, UiHandlers), HostError> {
    let local = opt_string(table, "id")?.ok_or_else(|| field_error("id", "is missing"))?;
    if !is_ui_name(&local) {
        return Err(field_error(
            "id",
            format!(
                "'{local}' is not a panel id: lower-case letters, digits, '-' and '_', at most 32"
            ),
        ));
    }
    let region = match opt_string(table, "region")?.as_deref() {
        None => None,
        Some("sidebar") => Some(Region::Sidebar),
        Some("bottom") => Some(Region::Bottom),
        Some("overlay") => Some(Region::Overlay),
        Some(other) => return Err(field_error("region", format!("unknown region '{other}'"))),
    };
    let u16_of = |key: &str| -> Result<Option<u16>, HostError> {
        opt_int(table, key)?
            .map(|n| u16::try_from(n).map_err(|_| field_error(key, "out of range")))
            .transpose()
    };
    let order = opt_int(table, "order")?
        .map(|n| i32::try_from(n).map_err(|_| field_error("order", "out of range")))
        .transpose()?
        .unwrap_or(0);
    let raw_widget = table
        .raw_get::<LuaValue>("widget")
        .map_err(|e| field_error("widget", e))?;
    let json: Value = from_lua(lua, raw_widget).map_err(|e| field_error("widget", e))?;
    let fields = PanelFields {
        local,
        region,
        title: opt_string(table, "title")?.unwrap_or_default(),
        order,
        width: u16_of("width")?,
        height: u16_of("height")?,
        session: opt_string(table, "session")?,
        widget: widget(&json).map_err(|e| field_error("widget", e))?,
    };
    let handlers = UiHandlers {
        on_select: handler(table, "on_select")?,
        on_submit: handler(table, "on_submit")?,
        on_cancel: handler(table, "on_cancel")?,
    };
    Ok((fields, handlers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::ui::limits;
    use serde_json::json;

    #[test]
    fn lines_take_three_shapes() {
        assert_eq!(line(&json!("hi")).unwrap(), vec![Span::plain("hi")]);
        assert_eq!(
            line(&json!({ "text": "ok", "style": "ok" })).unwrap(),
            vec![Span::styled("ok", StyleToken::Ok)]
        );
        assert_eq!(
            line(&json!(["a ", { "text": "b", "style": "dim" }])).unwrap(),
            vec![Span::plain("a "), Span::styled("b", StyleToken::Dim)]
        );
        assert!(
            line(&json!({ "text": "x", "style": "sparkle" }))
                .unwrap_err()
                .contains("sparkle")
        );
        assert!(line(&json!(42)).is_err());
        assert!(line(&json!({ "style": "ok" })).is_err());
    }

    #[test]
    fn widgets_are_read_strictly() {
        let w = widget(&json!({ "type": "list", "items": [{ "id": "a", "text": "A", "hint": { "text": "idle", "style": "ok" } }] })).unwrap();
        assert_eq!(
            w,
            Widget::List {
                items: vec![ListItem {
                    id: "a".into(),
                    text: vec![Span::plain("A")],
                    hint: vec![Span::styled("idle", StyleToken::Ok)]
                }],
                empty: String::new(),
            }
        );
        // An empty Luau table arrives as {}: an empty list.
        assert_eq!(
            widget(&json!({ "type": "text", "lines": {} })).unwrap(),
            Widget::Text { lines: vec![] }
        );
        assert_eq!(
            widget(&json!({ "type": "progress", "value": 0.25, "label": "a" })).unwrap(),
            Widget::Progress {
                value: Some(0.25),
                label: "a".into()
            }
        );
        assert!(
            widget(&json!({ "type": "canvas" }))
                .unwrap_err()
                .contains("canvas")
        );
        assert!(
            widget(&json!({ "type": "list" }))
                .unwrap_err()
                .contains("items")
        );
        assert!(widget(&json!({ "type": "list", "items": [{ "text": "no id" }] })).is_err());
        assert_eq!(
            widget(&json!({ "type": "diff", "text": "+a" })).unwrap(),
            Widget::Diff { text: "+a".into() }
        );
        assert!(widget(&json!({ "type": "diff" })).is_err());
        let table = widget(&json!({ "type": "table", "columns": [{ "title": "id", "width": 8 }, { "title": "state" }],
                                    "rows": [{ "id": "r", "cells": ["a", { "text": "idle", "style": "ok" }] }] })).unwrap();
        assert!(
            matches!(table, Widget::Table { ref columns, ref rows } if columns[0].width == Some(8) && rows[0].cells.len() == 2)
        );
    }

    #[test]
    fn segments_are_read_strictly() {
        let got = segments(&json!([
            "plain",
            { "text": "h7.dev", "tone": "accent", "bold": true },
            { "value": "model", "align": "right", "fg": "#112233", "priority": 3 },
        ]))
        .unwrap();
        assert_eq!(got[0], Segment::text("plain"));
        assert_eq!(
            (got[1].tone, got[1].bold, got[1].align),
            (StyleToken::Accent, true, Align::Left)
        );
        assert_eq!(
            (
                got[2].value,
                got[2].align,
                got[2].fg.as_deref(),
                got[2].priority
            ),
            (
                Some(LiveValue::Model),
                Align::Right,
                Some("#112233"),
                Some(3)
            )
        );
        assert_eq!(segments(&json!({})).unwrap(), vec![]);
        let clickable = segments(&json!([{ "text": "main", "command": "/diff staged" }])).unwrap();
        assert_eq!(clickable[0].command.as_deref(), Some("/diff staged"));
        for (bad, why) in [
            (json!([{ "text": "x", "command": "diff" }]), "/name"),
            (json!([{ "text": "x", "command": 3 }]), "string"),
            (json!([{ "value": "weather" }]), "weather"),
            (json!([{ "text": "x", "align": "middle" }]), "middle"),
            (json!([{ "text": "x", "fg": "orange" }]), "orange"),
            (json!([{ "text": "x", "bold": "yes" }]), "bold"),
            (json!([{ "tone": "ok" }]), "text or a value"),
            (json!([42]), "a number"),
        ] {
            let error = segments(&bad).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        assert!(segments(&json!(vec!["x"; ui_limits::MAX_SEGMENTS + 1])).is_err());
    }

    #[test]
    fn blocks_come_from_strings_or_arrays() {
        assert_eq!(
            block(&json!("done")).unwrap(),
            Block {
                lines: vec![Span::plain("done")],
                diff: None,
            }
        );
        assert_eq!(
            block(&json!(["a", { "text": "b", "style": "error" }])).unwrap(),
            Block {
                lines: vec![Span::plain("a"), Span::styled("b", StyleToken::Error)],
                diff: None,
            }
        );
        assert_eq!(
            block(&json!({ "lines": ["a"], "diff": "@@ -1 +1 @@\n-a\n+b\n" })).unwrap(),
            Block {
                lines: vec![Span::plain("a")],
                diff: Some("@@ -1 +1 @@\n-a\n+b\n".into()),
            }
        );
        assert_eq!(
            block(&json!({ "diff": "+x" })).unwrap(),
            Block {
                lines: vec![],
                diff: Some("+x".into()),
            }
        );
        assert!(block(&json!({ "diff": 3 })).is_err());
        assert!(
            block(&json!({ "lines": ["a"] })).is_err(),
            "a table needs a diff"
        );
        assert!(
            block(&json!([["nested"]])).is_err(),
            "a block line is one span"
        );
        assert!(block(&json!(vec!["x"; limits::MAX_BLOCK_LINES + 1])).is_err());
    }
}
