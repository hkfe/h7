//! `h7.mention`, `h7.input.on_submit` and rich completion items: what a plugin adds to the input
//! box (Task 14). Registration only; the calls run through `input_host` on the plugin's thread.

use std::cell::RefCell;
use std::rc::Rc;

use h7_protocol::input::{CompletionItem, is_mention_name};
use mlua::{Lua, Table, Value};

use super::{ApiContext, host_fn};
use crate::error::{ErrorCode, HostError};
use crate::limits::{
    COMMAND_DESCRIPTION_CHARS, ITEM_DETAIL_CHARS, ITEM_LABEL_CHARS, MAX_COMPLETIONS,
    MAX_MENTION_PROVIDERS,
};
use crate::prelude::reply;
use crate::registry::{MentionEntry, Registry};

/// What the input hooks keep for one plugin state: nothing beyond the registry.
#[derive(Default)]
pub struct InputState {}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["rich_completion", "mention", "on_submit"];

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let registry = Rc::clone(&cx.registry);
    raw.set(
        "mention",
        host_fn(lua, move |lua, (name, spec): (Value, Value)| {
            reply(lua, mention(&registry, name, spec))
        })?,
    )?;
    let registry = Rc::clone(&cx.registry);
    raw.set(
        "input_on_submit",
        host_fn(lua, move |lua, handler: Value| {
            reply(lua, on_submit(&registry, handler))
        })?,
    )?;
    Ok(())
}

fn closed(what: &str) -> HostError {
    HostError::invalid_argument(format!("{what} can only be called while the plugin loads"))
}

fn utf8(value: mlua::LuaString, what: &str) -> Result<String, HostError> {
    value
        .to_str()
        .map(|s| s.to_string())
        .map_err(|_| HostError::invalid_argument(format!("{what} is not UTF-8")))
}

/// The first line of `text`, at most `chars` characters.
pub(crate) fn cut(text: &str, chars: usize) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(chars)
        .collect()
}

fn mention(registry: &RefCell<Registry>, name: Value, spec: Value) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.mention"));
    }
    let Value::String(name) = name else {
        return Err(HostError::invalid_argument(
            "h7.mention(name, spec): name must be a string",
        ));
    };
    let name = utf8(name, "h7.mention: the name")?;
    if !is_mention_name(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.mention: {name:?} is not a provider name (a-z, 0-9, _ and -, starting with a letter, at most 32)"
        )));
    }
    let Value::Table(spec) = spec else {
        return Err(HostError::invalid_argument(
            "h7.mention(name, spec): spec must be a table",
        ));
    };
    let description = match spec.raw_get::<Value>("description") {
        Ok(Value::Nil) => String::new(),
        Ok(Value::String(text)) => cut(
            &utf8(text, "h7.mention: spec.description")?,
            COMMAND_DESCRIPTION_CHARS,
        ),
        _ => {
            return Err(HostError::invalid_argument(
                "h7.mention: spec.description must be a string",
            ));
        }
    };
    let Ok(Value::Function(complete)) = spec.raw_get::<Value>("complete") else {
        return Err(HostError::invalid_argument(
            "h7.mention: spec.complete must be a function",
        ));
    };
    let expand = match spec.raw_get::<Value>("expand") {
        Ok(Value::Nil) => None,
        Ok(Value::Function(expand)) => Some(expand),
        _ => {
            return Err(HostError::invalid_argument(
                "h7.mention: spec.expand must be a function",
            ));
        }
    };
    if reg.mentions.iter().any(|m| m.name == name) {
        return Err(HostError::invalid_argument(format!(
            "h7.mention: {name} is already registered"
        )));
    }
    if reg.mentions.len() >= MAX_MENTION_PROVIDERS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.mention: at most {MAX_MENTION_PROVIDERS} providers"),
        ));
    }
    reg.mentions.push(MentionEntry {
        name,
        description,
        complete,
        expand,
    });
    Ok(())
}

fn on_submit(registry: &RefCell<Registry>, handler: Value) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.input.on_submit"));
    }
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.input.on_submit(fn): fn must be a function",
        ));
    };
    if reg.on_submit.is_some() {
        return Err(HostError::invalid_argument(
            "h7.input.on_submit can be called once",
        ));
    }
    reg.on_submit = Some(handler);
    Ok(())
}

fn text_field(table: &Table, key: &str) -> Result<String, String> {
    match table.raw_get::<Value>(key).map_err(|e| e.to_string())? {
        Value::Nil => Ok(String::new()),
        Value::String(text) => text
            .to_str()
            .map(|s| s.to_string())
            .map_err(|_| format!("{key} is not UTF-8")),
        _ => Err(format!("{key} must be a string")),
    }
}

/// Candidates as a plugin returns them: strings, or `{ value, label?, detail? }` tables. A value is
/// one line; labels and details are cut to their limits; at most `MAX_COMPLETIONS` are read.
pub fn items_from_lua(value: Value) -> Result<Vec<CompletionItem>, String> {
    const SHAPE: &str = "it must return an array of strings or { value, label, detail } tables";
    let Value::Table(list) = value else {
        return Err(SHAPE.to_owned());
    };
    let mut items = Vec::new();
    for entry in list.sequence_values::<Value>() {
        let item = match entry.map_err(|e| e.to_string())? {
            Value::String(text) => CompletionItem::plain(
                text.to_str()
                    .map(|s| s.to_string())
                    .map_err(|_| "a candidate is not UTF-8".to_owned())?,
            ),
            Value::Table(table) => CompletionItem {
                value: text_field(&table, "value")?,
                label: cut(&text_field(&table, "label")?, ITEM_LABEL_CHARS),
                detail: cut(&text_field(&table, "detail")?, ITEM_DETAIL_CHARS),
            },
            _ => return Err(SHAPE.to_owned()),
        };
        if item.value.is_empty() || item.value.contains(['\n', '\r']) {
            return Err("every candidate needs a value of one non-empty line".to_owned());
        }
        items.push(item);
        if items.len() >= MAX_COMPLETIONS {
            break;
        }
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::items_from_lua;
    use crate::test_util::{TestState, on_plugin_thread};
    use std::time::Duration;

    fn text(values: mlua::MultiValue) -> String {
        values.into_iter().next().unwrap().to_string().unwrap()
    }

    #[test]
    fn mentions_and_submit_hooks_register_only_while_loading() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let out = st
                .run(
                    r#"
                    h7.mention("files", { description = "Files", complete = function() return {} end })
                    local a = select(2, pcall(h7.mention, "files", { complete = function() end })).message
                    local b = select(2, pcall(h7.mention, "Bad", { complete = function() end })).message
                    local c = select(2, pcall(h7.mention, "x", { })).message
                    h7.input.on_submit(function() end)
                    local d = select(2, pcall(h7.input.on_submit, function() end)).message
                    return table.concat({ a, b, c, d }, "|")
                    "#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(
                text(out),
                "h7.mention: files is already registered|\
                 h7.mention: \"Bad\" is not a provider name (a-z, 0-9, _ and -, starting with a letter, at most 32)|\
                 h7.mention: spec.complete must be a function|\
                 h7.input.on_submit can be called once"
            );
            assert_eq!(st.registry.borrow().mentions.len(), 1);
            assert!(st.registry.borrow().on_submit.is_some());
            st.close_registry();
            let out = st
                .run(
                    r#"return select(2, pcall(h7.mention, "late", { complete = function() end })).message"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(
                text(out),
                "h7.mention can only be called while the plugin loads"
            );
        });
    }

    #[test]
    fn at_most_four_providers() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let out = st
                .run(
                    r#"
                    for i = 1, 4 do h7.mention("p" .. i, { complete = function() end }) end
                    return select(2, pcall(h7.mention, "p5", { complete = function() end })).code
                    "#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(text(out), "limit");
        });
    }

    #[test]
    fn the_features_are_on() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st
                .run(
                    r#"return tostring(h7.has("mention") and h7.has("on_submit") and h7.has("rich_completion"))"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(text(out), "true");
        });
    }

    #[test]
    fn items_come_from_strings_and_tables() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let value = st
                .run(
                    r#"return { "plain", { value = "rich", label = "Rich one", detail = string.rep("d", 300) } }"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap()
                .into_iter()
                .next()
                .unwrap();
            let items = items_from_lua(value).unwrap();
            assert_eq!(items[0], h7_protocol::input::CompletionItem::plain("plain"));
            assert_eq!(items[1].label, "Rich one");
            assert_eq!(
                items[1].detail.chars().count(),
                crate::limits::ITEM_DETAIL_CHARS
            );
            for bad in [
                r#"return 3"#,
                r#"return { 4 }"#,
                r#"return { { label = "no value" } }"#,
                r#"return { "a\nb" }"#,
            ] {
                let value = st
                    .run(bad, Duration::from_secs(1))
                    .await
                    .unwrap()
                    .into_iter()
                    .next()
                    .unwrap();
                assert!(items_from_lua(value).is_err(), "{bad}");
            }
        });
    }
}
