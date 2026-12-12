//! `h7.on`, `h7.command`, `h7.tool`, `h7.status`: what a plugin registers while it loads.
//!
//! None of these calls into Luau, so the registry borrow is never held across a plugin call.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use h7_protocol::event::NOT_HOOKABLE;
use h7_protocol::plugin::{BUILTIN_COMMANDS, ToolInfo, is_command_name, is_tool_name};
use h7_server::bus::TOPIC_NAMES;
use mlua::{Lua, Table, Value};

use super::{ApiContext, host_fn};
use crate::convert::{TOO_LARGE, from_lua};
use crate::error::{ErrorCode, HostError};
use crate::limits::{
    COMMAND_DESCRIPTION_CHARS, MAX_COMMANDS, MAX_HOOKS, MAX_TOOL_BUDGET, MAX_TOOLS,
    TOOL_DESCRIPTION_BYTES, TOOL_SCHEMA_BYTES,
};
use crate::permissions::Grants;
use crate::prelude::reply;
use crate::registry::{ALL_HOOKS, CommandEntry, Hook, Registry, ToolEntry, TopicHook, mask_of};

fn closed(what: &str) -> HostError {
    HostError::invalid_argument(format!("{what} can only be called while the plugin loads"))
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let (registry, grants) = (Rc::clone(&cx.registry), Rc::clone(&cx.grants));
    raw.set(
        "on",
        host_fn(lua, move |lua, (kind, handler): (Value, Value)| {
            reply(lua, on(&registry, &grants, kind, handler))
        })?,
    )?;
    let registry = Rc::clone(&cx.registry);
    raw.set(
        "command",
        host_fn(lua, move |lua, (spec, handler): (Value, Value)| {
            reply(lua, command(&registry, spec, handler))
        })?,
    )?;
    let registry = Rc::clone(&cx.registry);
    raw.set(
        "tool",
        host_fn(lua, move |lua, (spec, handler): (Value, Value)| {
            let result = tool(lua, &registry, spec, handler);
            reply(lua, result)
        })?,
    )?;
    let registry = Rc::clone(&cx.registry);
    raw.set(
        "status",
        host_fn(lua, move |lua, handler: Value| {
            reply(lua, status(&registry, handler))
        })?,
    )?;
    Ok(())
}

fn utf8(value: mlua::LuaString, what: &str) -> Result<String, HostError> {
    value
        .to_str()
        .map(|s| s.to_string())
        .map_err(|_| HostError::invalid_argument(format!("{what} is not UTF-8")))
}

fn on(
    registry: &RefCell<Registry>,
    grants: &Grants,
    kind: Value,
    handler: Value,
) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.on"));
    }
    let Value::String(kind) = kind else {
        return Err(HostError::invalid_argument(
            "h7.on: the event type must be a string",
        ));
    };
    let kind = utf8(kind, "h7.on: the event type")?;
    if NOT_HOOKABLE.contains(&kind.as_str()) {
        return Err(HostError::invalid_argument(format!(
            "h7.on: {kind} events do not pass through plugins"
        )));
    }
    if TOPIC_NAMES.contains(&kind.as_str()) {
        // Topics carry the keys of every scope: some memory grant is needed to hear them.
        if !grants.any_memory() {
            return Err(HostError::new(
                ErrorCode::PermissionDenied,
                format!(
                    "h7.on: '{kind}' needs a memory grant in plugin.toml (permissions: memory = [...])"
                ),
            ));
        }
        let Value::Function(handler) = handler else {
            return Err(HostError::invalid_argument(
                "h7.on: the handler must be a function",
            ));
        };
        if reg.hooks.len() + reg.topics.len() >= MAX_HOOKS {
            return Err(HostError::new(
                ErrorCode::Limit,
                format!("h7.on: at most {MAX_HOOKS} hooks"),
            ));
        }
        reg.topics.push(TopicHook {
            name: kind,
            handler,
        });
        return Ok(());
    }
    let mask = if kind == "*" {
        ALL_HOOKS
    } else {
        mask_of(&kind)
    };
    if mask == 0 {
        return Err(HostError::invalid_argument(format!(
            "h7.on: unknown event type '{kind}'"
        )));
    }
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.on: the handler must be a function",
        ));
    };
    if reg.hooks.len() >= MAX_HOOKS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.on: at most {MAX_HOOKS} hooks"),
        ));
    }
    reg.hooks.push(Hook { mask, handler });
    Ok(())
}

fn command(registry: &RefCell<Registry>, spec: Value, handler: Value) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.command"));
    }
    let bad_spec = || {
        HostError::invalid_argument(
            "h7.command(spec, fn): spec is a name or { name = …, description = … }",
        )
    };
    // Raw access: a spec's metatable is never called.
    let (name, description) = match spec {
        Value::String(name) => (name, None),
        Value::Table(spec) => {
            let Ok(Value::String(name)) = spec.raw_get::<Value>("name") else {
                return Err(bad_spec());
            };
            let description = match spec.raw_get::<Value>("description") {
                Ok(Value::Nil) => None,
                Ok(Value::String(description)) => Some(description),
                _ => {
                    return Err(HostError::invalid_argument(
                        "h7.command: the description must be a string",
                    ));
                }
            };
            (name, description)
        }
        _ => return Err(bad_spec()),
    };
    let name = utf8(name, "h7.command: the name")?;
    if BUILTIN_COMMANDS.contains(&name.as_str()) {
        return Err(HostError::invalid_argument(format!(
            "h7.command: /{name} is a built-in command and cannot be replaced"
        )));
    }
    if !is_command_name(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.command: '{name}' is not a command name (a-z, 0-9, _ and -, starting with a letter, at most 32)"
        )));
    }
    let description = match description {
        Some(description) => utf8(description, "h7.command: the description")?,
        None => String::new(),
    };
    if description.chars().count() > COMMAND_DESCRIPTION_CHARS {
        return Err(HostError::invalid_argument(format!(
            "h7.command: the description is longer than {COMMAND_DESCRIPTION_CHARS} characters"
        )));
    }
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.command: the handler must be a function",
        ));
    };
    if reg.commands.iter().any(|c| c.name == name) {
        return Err(HostError::invalid_argument(format!(
            "h7.command: /{name} is already registered by this plugin"
        )));
    }
    if reg.commands.len() >= MAX_COMMANDS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.command: at most {MAX_COMMANDS} commands"),
        ));
    }
    reg.commands.push(CommandEntry {
        name,
        description,
        handler,
    });
    Ok(())
}

fn tool(
    lua: &Lua,
    registry: &RefCell<Registry>,
    spec: Value,
    handler: Value,
) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.tool"));
    }
    let Value::Table(spec) = spec else {
        return Err(HostError::invalid_argument(
            "h7.tool(spec, fn): spec is { name = …, description = …, input_schema = … }",
        ));
    };
    let Ok(Value::String(name)) = spec.raw_get::<Value>("name") else {
        return Err(HostError::invalid_argument(
            "h7.tool: the name must be a string",
        ));
    };
    let name = utf8(name, "h7.tool: the name")?;
    if !is_tool_name(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.tool: '{name}' is not a tool name (a-z, A-Z, 0-9, _ and -, at most 64)"
        )));
    }
    let Ok(Value::String(description)) = spec.raw_get::<Value>("description") else {
        return Err(HostError::invalid_argument(
            "h7.tool: the description must be a string",
        ));
    };
    let description = utf8(description, "h7.tool: the description")?;
    if description.len() > TOOL_DESCRIPTION_BYTES {
        return Err(HostError::invalid_argument(format!(
            "h7.tool: the description is longer than {TOOL_DESCRIPTION_BYTES} bytes"
        )));
    }
    let schema = spec.raw_get::<Value>("input_schema").unwrap_or(Value::Nil);
    if !matches!(schema, Value::Table(_)) {
        return Err(HostError::invalid_argument(
            "h7.tool: input_schema must be a JSON schema object",
        ));
    }
    let input_schema = from_lua::<serde_json::Value>(lua, schema).map_err(|error| {
        let code = if error.starts_with(TOO_LARGE) {
            ErrorCode::Limit
        } else {
            ErrorCode::InvalidArgument
        };
        HostError::new(code, format!("h7.tool: input_schema: {error}"))
    })?;
    if !input_schema.is_object() {
        return Err(HostError::invalid_argument(
            "h7.tool: input_schema must be a JSON schema object",
        ));
    }
    let size = serde_json::to_vec(&input_schema).map_or(usize::MAX, |bytes| bytes.len());
    if size > TOOL_SCHEMA_BYTES {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.tool: input_schema is larger than {TOOL_SCHEMA_BYTES} bytes"),
        ));
    }
    let timeout = match spec.raw_get::<Value>("timeout_ms") {
        Ok(Value::Nil) => None,
        Ok(Value::Integer(ms)) if ms >= 1 && (ms as u128) <= MAX_TOOL_BUDGET.as_millis() => {
            Some(Duration::from_millis(ms as u64))
        }
        _ => {
            return Err(HostError::invalid_argument(format!(
                "h7.tool: timeout_ms must be an integer from 1 to {}",
                MAX_TOOL_BUDGET.as_millis()
            )));
        }
    };
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.tool: the handler must be a function",
        ));
    };
    if reg.tools.iter().any(|t| t.info.name == name) {
        return Err(HostError::invalid_argument(format!(
            "h7.tool: '{name}' is already registered by this plugin"
        )));
    }
    if reg.tools.len() >= MAX_TOOLS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.tool: at most {MAX_TOOLS} tools"),
        ));
    }
    reg.tools.push(ToolEntry {
        info: ToolInfo {
            name,
            description,
            input_schema,
        },
        timeout,
        handler,
    });
    Ok(())
}

fn status(registry: &RefCell<Registry>, handler: Value) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.status"));
    }
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.status: the handler must be a function",
        ));
    };
    if reg.status.is_some() {
        return Err(HostError::invalid_argument(
            "h7.status: already registered by this plugin",
        ));
    }
    reg.status = Some(handler);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_util::{SECOND, TestState, on_plugin_thread};

    #[test]
    fn hooks_are_registered_with_their_type() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            st.run(
                r#"h7.on("assistant_text", function() end) h7.on("*", function() end)"#,
                SECOND,
            )
            .await
            .unwrap();
            let reg = st.registry.borrow();
            assert_eq!(reg.hooks.len(), 2);
            assert_eq!(reg.hooks[0].mask, mask_of("assistant_text"));
            assert_eq!(reg.hooks[1].mask, ALL_HOOKS);
            for name in NOT_HOOKABLE {
                assert_eq!(ALL_HOOKS & mask_of(name), 0, "{name}");
            }
        });
    }

    async fn code_of(st: &TestState, body: &str) -> String {
        let source = format!(
            "local f = function() end local ok, e = pcall(function() {body} end) return e.code, e.message"
        );
        let values = st.run(&source, SECOND).await.unwrap();
        values[0].to_string().unwrap()
    }

    async fn message_of(st: &TestState, body: &str) -> String {
        let source = format!(
            "local f = function() end local ok, e = pcall(function() {body} end) return e.message"
        );
        let values = st.run(&source, SECOND).await.unwrap();
        values[0].to_string().unwrap()
    }

    #[test]
    fn bad_registrations_raise_codes() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let invalid = [
                r#"h7.on("nope", f)"#,
                r#"h7.on("notice", f)"#,
                r#"h7.on("relay", f)"#,
                r#"h7.on("context", f)"#,
                r#"h7.on("raw", 42)"#,
                r#"h7.command("Bad Name", f)"#,
                r#"h7.command("help", f)"#,
                r#"h7.command({ name = "help" }, f)"#,
                r#"h7.command("model", f)"#,
                r#"h7.command({ name = "mode" }, f)"#,
                r#"h7.command({ name = "a", description = string.rep("x", 121) }, f)"#,
                r#"h7.tool({ name = "a.b", description = "", input_schema = {} }, f)"#,
                r#"h7.tool({ name = "t", description = "d", input_schema = "x" }, f)"#,
            ];
            for body in invalid {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
            }
            assert!(
                message_of(&st, r#"h7.on("notice", f)"#)
                    .await
                    .contains("notice events do not pass through plugins")
            );
            for name in ["relay", "context"] {
                assert_eq!(
                    message_of(&st, &format!(r#"h7.on("{name}", f)"#)).await,
                    format!("h7.on: {name} events do not pass through plugins")
                );
            }
            for body in [
                r#"h7.command("model", f)"#,
                r#"h7.command({ name = "mode" }, f)"#,
            ] {
                let name = if body.contains("model") {
                    "model"
                } else {
                    "mode"
                };
                assert_eq!(
                    message_of(&st, body).await,
                    format!("h7.command: /{name} is a built-in command and cannot be replaced")
                );
            }
            assert_eq!(
                message_of(&st, r#"h7.command("help", f)"#).await,
                "h7.command: /help is a built-in command and cannot be replaced"
            );
            assert_eq!(
                message_of(&st, r#"h7.command({ name = "help" }, f)"#).await,
                "h7.command: /help is a built-in command and cannot be replaced"
            );

            st.run(r#"h7.command("a", function() end)"#, SECOND)
                .await
                .unwrap();
            assert_eq!(
                code_of(&st, r#"h7.command("a", f)"#).await,
                "invalid_argument"
            );
            st.run(r#"h7.status(function() end)"#, SECOND)
                .await
                .unwrap();
            assert_eq!(code_of(&st, "h7.status(f)").await, "invalid_argument");

            let on_loop = r#"for i = 1, 65 do h7.on("raw", f) end"#;
            assert_eq!(code_of(&st, on_loop).await, "limit");
            let command_loop = r#"for i = 1, 40 do h7.command("c" .. i, f) end"#;
            assert_eq!(code_of(&st, command_loop).await, "limit");
            let tool_loop = r#"for i = 1, 40 do h7.tool({ name = "t" .. i, description = "d", input_schema = {} }, f) end"#;
            assert_eq!(code_of(&st, tool_loop).await, "limit");
        });
    }

    #[test]
    fn registering_after_load_is_refused() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.close_registry();
            for body in [
                r#"h7.on("raw", f)"#,
                r#"h7.command("a", f)"#,
                r#"h7.tool({ name = "t", description = "d", input_schema = {} }, f)"#,
                r#"h7.status(f)"#,
            ] {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
                let message = message_of(&st, body).await;
                assert!(
                    message.ends_with("can only be called while the plugin loads"),
                    "{message}"
                );
            }
            assert_eq!(
                message_of(&st, r#"h7.on("raw", f)"#).await,
                "h7.on can only be called while the plugin loads"
            );
        });
    }

    #[test]
    fn a_command_spec_may_be_a_name_or_a_table() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            st.run(
                r#"h7.command("notes", function() end)
                   h7.command({ name = "x", description = "d" }, function() end)"#,
                SECOND,
            )
            .await
            .unwrap();
            let reg = st.registry.borrow();
            assert_eq!(reg.commands[0].name, "notes");
            assert_eq!(reg.commands[0].description, "");
            assert_eq!(reg.commands[1].name, "x");
            assert_eq!(reg.commands[1].description, "d");
        });
    }

    #[test]
    fn a_tool_spec_is_kept_as_json() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            st.run(
                r#"h7.tool({ name = "note_add", description = "Save", input_schema = { type = "object",
                    properties = { text = { type = "string" } }, required = { "text" } } }, function() end)"#,
                SECOND,
            )
            .await
            .unwrap();
            let reg = st.registry.borrow();
            assert_eq!(
                reg.tools[0].info,
                ToolInfo {
                    name: "note_add".into(),
                    description: "Save".into(),
                    input_schema: json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}),
                }
            );
        });
    }

    #[test]
    fn a_tool_may_ask_for_a_longer_budget() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            st.run(
                r#"h7.tool({ name = "a", description = "d", input_schema = {} }, function() end)
                   h7.tool({ name = "b", description = "d", input_schema = {}, timeout_ms = 600000 }, function() end)"#,
                SECOND,
            )
            .await
            .unwrap();
            {
                let reg = st.registry.borrow();
                assert_eq!(reg.tools[0].timeout, None);
                assert_eq!(reg.tools[1].timeout, Some(Duration::from_secs(600)));
            }
            for bad in ["0", "600001", "1.5", r#""5""#, "-1"] {
                let body = format!(
                    r#"h7.tool({{ name = "c", description = "d", input_schema = {{}}, timeout_ms = {bad} }}, f)"#
                );
                assert_eq!(code_of(&st, &body).await, "invalid_argument", "{bad}");
            }
        });
    }

    #[test]
    fn memory_changed_needs_a_memory_grant() {
        use h7_protocol::plugin::{MemoryScope, PermissionSet};
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            assert_eq!(
                code_of(&st, r#"h7.on("memory_changed", f)"#).await,
                "permission_denied"
            );
            assert!(st.registry.borrow().topics.is_empty());

            let granted = TestState::with_parts(
                Grants::new(
                    "test-plugin",
                    std::path::Path::new("."),
                    PermissionSet {
                        memory: vec![MemoryScope::Global],
                        ..PermissionSet::default()
                    },
                ),
                None,
            );
            granted.open_registry();
            granted
                .run(r#"h7.on("memory_changed", function() end)"#, SECOND)
                .await
                .unwrap();
            assert_eq!(granted.registry.borrow().topics.len(), 1);
            assert_eq!(granted.registry.borrow().topics[0].name, "memory_changed");
            assert_eq!(
                code_of(&granted, r#"h7.on("memory_changed", 42)"#).await,
                "invalid_argument"
            );
        });
    }
}
