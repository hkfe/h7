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
        .map(|line| match line? {
            Value::Table(spans) => spans
                .sequence_values::<Value>()
                .map(|span| self::span(lua, span?))
                .collect(),
            value => Ok(vec![span(lua, value)?]),
        })
        .collect()
}

fn span(lua: &Lua, value: Value) -> Result<Span> {
    match value {
        Value::String(text) => Ok(Span {
            text: text.to_str()?.to_string(),
            style: None,
        }),
        value => lua.from_value(value),
    }
}
