//! Lua values as the parts of UI pieces. Strings are accepted where a
//! table with only a label or text would do.

use std::collections::BTreeMap;

use h7_protocol::{BarCell, Cell, Column, Hint, PickOption, Row, Span, Style, UiPiece};
use mlua::{Lua, LuaSerdeExt, Result, Table, Value};

/// `{fg = "green", bold = true}`, or nil.
pub fn style(lua: &Lua, value: Value) -> Result<Option<Style>> {
    match value {
        Value::Nil => Ok(None),
        value => lua.from_value(value).map(Some),
    }
}

/// `{"a", {label = "b", description = "..."}}`.
pub fn pick_options(lua: &Lua, options: Table) -> Result<Vec<PickOption>> {
    options
        .sequence_values::<Value>()
        .map(|option| match option? {
            Value::String(label) => Ok(PickOption {
                label: label.to_str()?.to_string(),
                description: None,
                current: None,
            }),
            value => lua.from_value(value),
        })
        .collect()
}

/// Lines: each a string, or a list of spans (a string or
/// `{text = "...", style = {...}}`).
pub fn lines(lua: &Lua, lines: Table) -> Result<Vec<Vec<Span>>> {
    lines
        .sequence_values::<Value>()
        .map(|line| spans(lua, line?))
        .collect()
}

/// A list of spans: a string, or `{"a", {text = "b", fg = "accent"}}`.
pub fn spans(lua: &Lua, value: Value) -> Result<Vec<Span>> {
    match value {
        Value::Table(spans) => spans
            .sequence_values::<Value>()
            .map(|span| self::span(lua, span?))
            .collect(),
        Value::Nil => Ok(Vec::new()),
        value => Ok(vec![span(lua, value)?]),
    }
}

/// A string, `{text = "...", style = {...}}`, or the style's fields
/// beside the text: `{text = "...", fg = "#ff8f40", spin = true}`.
fn span(lua: &Lua, value: Value) -> Result<Span> {
    match value {
        Value::String(text) => Ok(Span {
            text: text.to_str()?.to_string(),
            style: None,
        }),
        Value::Table(table) if table.contains_key("style")? => lua.from_value(Value::Table(table)),
        Value::Table(table) => {
            let text: String = table.get::<Option<String>>("text")?.unwrap_or_default();
            let fields = lua.create_table()?;
            for pair in table.pairs::<Value, Value>() {
                let (k, v) = pair?;
                let is_text = matches!(&k, Value::String(k) if k.as_bytes() == b"text".as_slice());
                if !is_text {
                    fields.set(k, v)?;
                }
            }
            let style: Style = lua.from_value(Value::Table(fields))?;
            Ok(Span {
                text,
                style: (style != Style::default()).then_some(style),
            })
        }
        value => Ok(Span {
            text: value.to_string()?,
            style: None,
        }),
    }
}

/// `ctx.list`'s spec: `{title, placement, columns, rows, selected, right,
/// keys, empty, width, transition}`. A row is `{id, depth, mark, glyph,
/// cells, dim, heading}`; a cell is spans (or a string), `{ago_ms = t}`, or
/// a bar `{start = 0.2, len = 0.5, style = {fg = "ok"}}`;
/// `keys` is `{{"enter", "open"}, ...}`.
pub fn list(lua: &Lua, key: String, spec: Table) -> Result<UiPiece> {
    let columns: Vec<Column> = match spec.get::<Value>("columns")? {
        Value::Nil => Vec::new(),
        columns => lua.from_value(columns)?,
    };
    let mut rows = Vec::new();
    if let Some(list) = spec.get::<Option<Table>>("rows")? {
        for row in list.sequence_values::<Table>() {
            rows.push(self::row(lua, row?)?);
        }
    }
    let mut keys = Vec::new();
    if let Some(list) = spec.get::<Option<Table>>("keys")? {
        for pair in list.sequence_values::<Table>() {
            let pair = pair?;
            keys.push(Hint {
                key: pair.get(1)?,
                label: pair.get(2)?,
            });
        }
    }
    let placement = match spec.get::<Value>("placement")? {
        Value::Nil => None,
        value => Some(lua.from_value(value)?),
    };
    let transition = match spec.get::<Value>("transition")? {
        Value::Nil => None,
        value => Some(lua.from_value(value)?),
    };
    Ok(UiPiece::List {
        key,
        title: spec.get::<Option<String>>("title")?.unwrap_or_default(),
        placement,
        columns,
        rows,
        selected: spec.get("selected")?,
        right: spec.get("right")?,
        keys,
        empty: spec.get("empty")?,
        width: spec.get("width")?,
        transition,
    })
}

/// A bar cell, kept inside its cell: both fractions in 0..=1 (not a
/// number: 0), and the end at most 1.
fn bar(lua: &Lua, t: &Table) -> Result<BarCell> {
    let fraction = |v: f64| if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
    let start = fraction(t.get::<Option<f64>>("start")?.unwrap_or(0.0));
    let len = fraction(t.get::<f64>("len")?).min(1.0 - start);
    Ok(BarCell {
        start,
        len,
        style: style(lua, t.get("style")?)?,
    })
}

fn row(lua: &Lua, row: Table) -> Result<Row> {
    let one = |value: Value| -> Result<Option<Span>> {
        match value {
            Value::Nil => Ok(None),
            value => span(lua, value).map(Some),
        }
    };
    let mut cells = BTreeMap::new();
    if let Some(table) = row.get::<Option<Table>>("cells")? {
        for pair in table.pairs::<String, Value>() {
            let (key, value) = pair?;
            let cell = match &value {
                Value::Table(t) if t.contains_key("ago_ms")? => Cell::Ago {
                    ago_ms: t.get::<f64>("ago_ms")?.max(0.0) as u64,
                },
                // Not a span (`text`) or a list of them.
                Value::Table(t)
                    if t.contains_key("len")? && !t.contains_key("text")? && t.raw_len() == 0 =>
                {
                    Cell::Bar(Box::new(bar(lua, t)?))
                }
                _ => Cell::Spans(spans(lua, value)?),
            };
            cells.insert(key, cell);
        }
    }
    Ok(Row {
        id: row.get("id")?,
        depth: row.get::<Option<u32>>("depth")?.unwrap_or(0),
        mark: one(row.get("mark")?)?,
        glyph: one(row.get("glyph")?)?,
        cells,
        dim: row.get::<Option<bool>>("dim")?.unwrap_or(false),
        heading: row.get::<Option<bool>>("heading")?.unwrap_or(false),
    })
}
