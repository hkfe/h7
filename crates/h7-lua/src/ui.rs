//! Lua values as the parts of UI pieces. Strings are accepted where a
//! table with only a label or text would do.

use h7_protocol::{PickOption, Span, Style};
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
