//! `h7.on`, `h7.command`, `h7.tool`, `h7.status`: what a plugin registers while it loads.
//!
//! None of these calls into Luau, so the registry borrow is never held across a plugin call.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use h7_protocol::event::NOT_HOOKABLE;
use h7_protocol::plugin::{
    ArgKind, ArgSpec, BUILTIN_COMMANDS, KeyBinding, SessionAccess, ToolInfo, is_command_name,
    is_setting_key, is_tool_name, normalize_key,
};
use h7_server::bus::TOPIC_NAMES;
use mlua::{Lua, Table, Value};

use super::{ApiContext, host_fn};
use crate::convert::{TOO_LARGE, from_lua};
use crate::error::{ErrorCode, HostError};
use crate::limits::{
    COMMAND_DESCRIPTION_CHARS, MAX_ARGS, MAX_COMMANDS, MAX_HOOKS, MAX_KEYS, MAX_TOOL_BUDGET,
    MAX_TOOLS, TOOL_DESCRIPTION_BYTES, TOOL_SCHEMA_BYTES,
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
        host_fn(
            lua,
            move |lua, (first, second, third): (Value, Value, Value)| {
                reply(lua, command(&registry, first, second, third))
            },
        )?,
    )?;
    let (registry, plugin) = (Rc::clone(&cx.registry), cx.name.clone());
    raw.set(
        "key",
        host_fn(
            lua,
            move |lua, (key_name, command_name, args): (Value, Value, Value)| {
                reply(lua, key(&registry, &plugin, key_name, command_name, args))
            },
        )?,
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
    if kind.contains(':') {
        let Some((owner, _)) = crate::api::peers::is_plugin_event_name(&kind) else {
            return Err(HostError::invalid_argument(format!(
                "h7.on: {kind:?} is not a plugin event name (plugin:event, event in a-z 0-9 _ . -)"
            )));
        };
        // A plugin hears its own events freely; another plugin's need `plugins = ["owner"]`.
        if owner != grants.plugin() {
            grants.peer(owner)?;
        }
        let Value::Function(handler) = handler else {
            return Err(HostError::invalid_argument(
                "h7.on: the handler must be a function",
            ));
        };
        if reg.hooks.len() + reg.topics.len() + reg.plugin_events.len() >= MAX_HOOKS {
            return Err(HostError::new(
                ErrorCode::Limit,
                format!("h7.on: at most {MAX_HOOKS} hooks"),
            ));
        }
        reg.plugin_events.push(TopicHook {
            name: kind,
            handler,
        });
        return Ok(());
    }
    if NOT_HOOKABLE.contains(&kind.as_str()) {
        return Err(HostError::invalid_argument(format!(
            "h7.on: {kind} events do not pass through plugins"
        )));
    }
    if TOPIC_NAMES.contains(&kind.as_str()) {
        if kind == "session_created" {
            // It tells about every session, as `h7.sessions.list` does.
            grants.sessions(SessionAccess::Read)?;
        } else if !grants.any_memory() {
            // Memory topics carry the keys of every scope: some memory grant is needed to hear them.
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
        if reg.hooks.len() + reg.topics.len() + reg.plugin_events.len() >= MAX_HOOKS {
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
    if reg.hooks.len() + reg.topics.len() + reg.plugin_events.len() >= MAX_HOOKS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.on: at most {MAX_HOOKS} hooks"),
        ));
    }
    reg.hooks.push(Hook { mask, handler });
    Ok(())
}

/// The three call forms: `(name, fn)`, `(spec, fn)` and `(name, opts, fn)`.
fn command(
    registry: &RefCell<Registry>,
    first: Value,
    second: Value,
    third: Value,
) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.command"));
    }
    let bad_spec = || {
        HostError::invalid_argument(
            "h7.command(spec, fn): spec is a name or { name = …, description = …, args = … }",
        )
    };
    // Raw access: a spec's metatable is never called.
    let (name, opts, handler) = match (first, second, third) {
        (Value::String(name), Value::Table(opts), handler) => (name, Some(opts), handler),
        (Value::String(name), handler, _) => (name, None, handler),
        (Value::Table(spec), handler, _) => {
            let Ok(Value::String(name)) = spec.raw_get::<Value>("name") else {
                return Err(bad_spec());
            };
            (name, Some(spec), handler)
        }
        _ => return Err(bad_spec()),
    };
    let description = match &opts {
        None => None,
        Some(opts) => match opts.raw_get::<Value>("description") {
            Ok(Value::Nil) => None,
            Ok(Value::String(description)) => Some(description),
            _ => {
                return Err(HostError::invalid_argument(
                    "h7.command: the description must be a string",
                ));
            }
        },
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
    let (args, completers) = match opts.as_ref().map(|o| o.raw_get::<Value>("args")) {
        None | Some(Ok(Value::Nil)) => (Vec::new(), Vec::new()),
        Some(Ok(Value::Table(list))) => read_args(&list)?,
        Some(_) => {
            return Err(HostError::invalid_argument(
                "h7.command: args must be a list of argument tables",
            ));
        }
    };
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
        args,
        completers,
        handler,
    });
    Ok(())
}

/// An `enum` argument has at most this many values, each at most `ARG_VALUE_CHARS` long.
const MAX_ARG_VALUES: usize = 32;
const ARG_VALUE_CHARS: usize = 64;

type Completers = Vec<(String, mlua::Function)>;

fn arg_error(message: impl std::fmt::Display) -> HostError {
    HostError::invalid_argument(format!("h7.command: args: {message}"))
}

fn read_args(list: &Table) -> Result<(Vec<ArgSpec>, Completers), HostError> {
    let mut args: Vec<ArgSpec> = Vec::new();
    let mut completers = Completers::new();
    for (index, item) in list.clone().sequence_values::<Value>().enumerate() {
        if index >= MAX_ARGS {
            return Err(HostError::new(
                ErrorCode::Limit,
                format!("h7.command: at most {MAX_ARGS} arguments"),
            ));
        }
        let Ok(Value::Table(item)) = item else {
            return Err(arg_error("each argument is a table"));
        };
        let spec = read_arg(&item, &args)?;
        if let Ok(Value::Function(complete)) = item.raw_get::<Value>("complete") {
            completers.push((spec.name.clone(), complete));
        }
        args.push(spec);
    }
    Ok((args, completers))
}

fn read_arg(item: &Table, before: &[ArgSpec]) -> Result<ArgSpec, HostError> {
    let name = match item.raw_get::<Value>("name") {
        Ok(Value::String(name)) => utf8(name, "h7.command: an argument name")?,
        _ => return Err(arg_error("an argument needs a name")),
    };
    if !is_setting_key(&name) {
        return Err(arg_error(format!(
            "'{name}' is not an argument name (a-z, 0-9 and _, starting with a letter, at most 32)"
        )));
    }
    if before.iter().any(|a| a.name == name) {
        return Err(arg_error(format!("'{name}' is declared twice")));
    }
    let kind = match item.raw_get::<Value>("type") {
        Ok(Value::Nil) => ArgKind::String,
        Ok(Value::String(kind)) => match kind.to_str().as_deref() {
            Ok("string") => ArgKind::String,
            Ok("enum") => ArgKind::Enum,
            Ok("session") => ArgKind::Session,
            Ok("path") => ArgKind::Path,
            Ok("rest") => ArgKind::Rest,
            _ => {
                return Err(arg_error(format!(
                    "{name}: type is one of string, enum, session, path, rest"
                )));
            }
        },
        _ => return Err(arg_error(format!("{name}: type must be a string"))),
    };
    let description = match item.raw_get::<Value>("description") {
        Ok(Value::Nil) => String::new(),
        Ok(Value::String(text)) => utf8(text, "h7.command: an argument description")?,
        _ => return Err(arg_error(format!("{name}: description must be a string"))),
    };
    if description.chars().count() > COMMAND_DESCRIPTION_CHARS {
        return Err(arg_error(format!(
            "{name}: the description is longer than {COMMAND_DESCRIPTION_CHARS} characters"
        )));
    }
    let optional = match item.raw_get::<Value>("optional") {
        Ok(Value::Nil) => false,
        Ok(Value::Boolean(optional)) => optional,
        _ => return Err(arg_error(format!("{name}: optional must be a boolean"))),
    };
    let values = match (kind, item.raw_get::<Value>("values")) {
        (ArgKind::Enum, Ok(Value::Table(list))) => enum_values(&name, &list)?,
        (ArgKind::Enum, _) => return Err(arg_error(format!("{name}: an enum needs values"))),
        (_, Ok(Value::Nil)) => Vec::new(),
        (_, _) => return Err(arg_error(format!("{name}: only an enum has values"))),
    };
    match item.raw_get::<Value>("complete") {
        Ok(Value::Nil) => {}
        Ok(Value::Function(_)) if matches!(kind, ArgKind::String | ArgKind::Rest) => {}
        Ok(Value::Function(_)) => {
            return Err(arg_error(format!(
                "{name}: only a string or rest argument has complete (the core completes the others)"
            )));
        }
        _ => return Err(arg_error(format!("{name}: complete must be a function"))),
    }
    if let Some(last) = before.last() {
        if last.kind == ArgKind::Rest {
            return Err(arg_error(format!(
                "{name}: '{}' is a rest argument and must come last",
                last.name
            )));
        }
        if last.optional && !optional {
            return Err(arg_error(format!(
                "{name}: a required argument cannot follow an optional one"
            )));
        }
    }
    Ok(ArgSpec {
        name,
        kind,
        description,
        values,
        optional,
    })
}

fn enum_values(name: &str, list: &Table) -> Result<Vec<String>, HostError> {
    let mut values = Vec::new();
    for item in list.clone().sequence_values::<Value>() {
        let Ok(Value::String(item)) = item else {
            return Err(arg_error(format!("{name}: values must be strings")));
        };
        let item = utf8(item, "h7.command: an enum value")?;
        if item.is_empty() || item.chars().count() > ARG_VALUE_CHARS {
            return Err(arg_error(format!(
                "{name}: a value is 1 to {ARG_VALUE_CHARS} characters"
            )));
        }
        values.push(item);
    }
    if values.is_empty() || values.len() > MAX_ARG_VALUES {
        return Err(arg_error(format!(
            "{name}: an enum has 1 to {MAX_ARG_VALUES} values"
        )));
    }
    Ok(values)
}

fn key(
    registry: &RefCell<Registry>,
    plugin: &str,
    key: Value,
    command: Value,
    args: Value,
) -> Result<(), HostError> {
    let mut reg = registry.borrow_mut();
    if !reg.open {
        return Err(closed("h7.key"));
    }
    let (Value::String(key), Value::String(command)) = (key, command) else {
        return Err(HostError::invalid_argument(
            "h7.key(key, command, args?): key and command are strings",
        ));
    };
    let key = utf8(key, "h7.key: the key")?;
    let command = utf8(command, "h7.key: the command")?;
    let args = match args {
        Value::Nil => String::new(),
        Value::String(args) => utf8(args, "h7.key: the arguments")?,
        _ => {
            return Err(HostError::invalid_argument(
                "h7.key: the arguments are a string",
            ));
        }
    };
    let Some(normal) = normalize_key(&key) else {
        return Err(HostError::invalid_argument(format!(
            "h7.key: '{key}' is not a key (ctrl+, alt+ and shift+ before a letter or digit, or f1 to f12)"
        )));
    };
    // A key runs its command with the plugin's arguments: bound to `/permissions` it
    // would switch the user's session to any mode, which plugins may not pick.
    if BUILTIN_COMMANDS.contains(&command.as_str()) {
        return Err(HostError::invalid_argument(format!(
            "h7.key: /{command} is a built-in command; plugins cannot bind keys to it"
        )));
    }
    if !is_command_name(&command) {
        return Err(HostError::invalid_argument(format!(
            "h7.key: '{command}' is not a command name"
        )));
    }
    if reg.keys.iter().any(|k| k.key == normal) {
        return Err(HostError::invalid_argument(format!(
            "h7.key: {normal} is already bound by this plugin"
        )));
    }
    if reg.keys.len() >= MAX_KEYS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.key: at most {MAX_KEYS} keys"),
        ));
    }
    reg.keys.push(KeyBinding {
        key: normal,
        command,
        args,
        plugin: plugin.to_owned(),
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
    if h7_server::tunnel::tools::is_builtin(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.tool: '{name}': names starting with h7_ are H7's own tools"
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
    use h7_protocol::plugin::PermissionSet;
    use std::time::Duration;

    #[test]
    fn plugin_event_hooks_need_the_peer_grant_except_for_ones_own() {
        on_plugin_thread(|| async {
            let grants = Grants::new(
                "test-plugin",
                std::path::Path::new("/p"),
                PermissionSet {
                    plugins: vec!["build".into()],
                    ..Default::default()
                },
            );
            let st = TestState::with_parts(grants, None);
            st.open_registry();
            let out = st
                .run(
                    r#"h7.on("test-plugin:done", function() end)
                       h7.on("build:finished", function() end)
                       h7.on("build:finished", function() end)
                       local ok1, e1 = pcall(h7.on, "other:x", function() end)
                       local ok2, e2 = pcall(h7.on, "build:Bad", function() end)
                       local ok3, e3 = pcall(h7.on, "build:", function() end)
                       return e1.code, e1.message, e2.code, e3.code"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            let v: Vec<String> = out.into_iter().map(|v| v.to_string().unwrap()).collect();
            assert_eq!(v[0], "permission_denied");
            assert_eq!(
                v[1],
                "plugin test-plugin may not call or hear plugin other (plugin.toml grants: plugins = [\"build\"])"
            );
            assert_eq!(
                (v[2].as_str(), v[3].as_str()),
                ("invalid_argument", "invalid_argument")
            );
            st.close_registry();
            let reg = st.registry.borrow();
            assert_eq!(reg.plugin_events.len(), 3);
            assert!(reg.hooks.is_empty() && reg.topics.is_empty());
        });
    }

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
                r#"h7.command({ name = "permissions" }, f)"#,
                r#"h7.command({ name = "a", description = string.rep("x", 121) }, f)"#,
                r#"h7.tool({ name = "a.b", description = "", input_schema = {} }, f)"#,
                r#"h7.tool({ name = "t", description = "d", input_schema = "x" }, f)"#,
                r#"h7.tool({ name = "h7_x", description = "d", input_schema = {} }, f)"#,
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
                r#"h7.command({ name = "permissions" }, f)"#,
                r#"h7.command("permissions", f)"#,
            ] {
                let name = if body.contains("permissions") {
                    "permissions"
                } else {
                    "model"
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

    #[test]
    fn session_created_needs_a_sessions_grant() {
        use h7_protocol::plugin::{MemoryScope, PermissionSet, SessionAccess};
        on_plugin_thread(|| async {
            // A memory grant is not enough: the topic tells about sessions.
            let memory = TestState::with_parts(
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
            memory.open_registry();
            assert_eq!(
                code_of(&memory, r#"h7.on("session_created", function() end)"#).await,
                "permission_denied"
            );
            let granted = TestState::with_parts(
                Grants::new(
                    "test-plugin",
                    std::path::Path::new("."),
                    PermissionSet {
                        sessions: SessionAccess::Read,
                        ..PermissionSet::default()
                    },
                ),
                None,
            );
            granted.open_registry();
            granted
                .run(r#"h7.on("session_created", function() end)"#, SECOND)
                .await
                .unwrap();
            assert_eq!(granted.registry.borrow().topics[0].name, "session_created");
        });
    }

    #[test]
    fn declared_args_are_kept() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            st.run(
                r#"h7.command("review", { description = "d", args = {
                    { name = "file", type = "path", description = "the file" },
                    { name = "focus", type = "enum", values = { "bugs", "style" }, optional = true },
                    { name = "note", type = "rest", optional = true, complete = function() return {} end },
                } }, function() end)"#,
                SECOND,
            )
            .await
            .unwrap();
            let reg = st.registry.borrow();
            let entry = &reg.commands[0];
            assert_eq!(entry.description, "d");
            let spec = |name: &str, kind, description: &str, values: &[&str], optional| ArgSpec {
                name: name.into(),
                kind,
                description: description.into(),
                values: values.iter().map(|v| (*v).to_owned()).collect(),
                optional,
            };
            assert_eq!(
                entry.args,
                vec![
                    spec("file", ArgKind::Path, "the file", &[], false),
                    spec("focus", ArgKind::Enum, "", &["bugs", "style"], true),
                    spec("note", ArgKind::Rest, "", &[], true),
                ]
            );
            assert_eq!(entry.completers.len(), 1);
            assert_eq!(entry.completers[0].0, "note");
        });
    }

    #[test]
    fn bad_arg_specs() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let invalid = [
                r#"h7.command("a", { args = { { name = "x", type = "enum" } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", type = "enum", values = {} } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", type = "enum", values = { "" } } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", type = "rest" }, { name = "y" } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", optional = true }, { name = "y" } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", type = "enum", values = { "a" }, complete = f } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", type = "path", complete = f } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", type = "color" } } }, f)"#,
                r#"h7.command("a", { args = { { name = "Bad" } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x" }, { name = "x" } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", complete = 1 } } }, f)"#,
                r#"h7.command("a", { args = { { name = "x", values = { "a" } } } }, f)"#,
                r#"h7.command("a", { args = "x" }, f)"#,
                r#"h7.command("a", { args = { "x" } }, f)"#,
            ];
            for body in invalid {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
            }
            let nine = r#"h7.command("a", { args = { { name = "a1" }, { name = "a2" }, { name = "a3" },
                { name = "a4" }, { name = "a5" }, { name = "a6" }, { name = "a7" }, { name = "a8" },
                { name = "a9" } } }, f)"#;
            assert_eq!(code_of(&st, nine).await, "limit");
            assert!(st.registry.borrow().commands.is_empty());
        });
    }

    #[test]
    fn builtin_names_are_refused_in_every_form() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            for body in [
                r#"h7.command("model", { description = "x" }, f)"#,
                r#"h7.command({ name = "permissions", args = {} }, f)"#,
            ] {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
                assert!(
                    message_of(&st, body)
                        .await
                        .ends_with("is a built-in command and cannot be replaced"),
                    "{body}"
                );
            }
            st.run(
                r#"h7.command("remember", function() end) h7.command("recall", function() end)"#,
                SECOND,
            )
            .await
            .unwrap();
            assert_eq!(st.registry.borrow().commands.len(), 2);
        });
    }

    #[test]
    fn keys() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            st.run(
                r#"h7.key("Ctrl+R", "review", "a b") h7.key("alt+m", "models")"#,
                SECOND,
            )
            .await
            .unwrap();
            assert_eq!(
                st.registry.borrow().keys,
                vec![
                    KeyBinding {
                        key: "ctrl+r".into(),
                        command: "review".into(),
                        args: "a b".into(),
                        plugin: "test-plugin".into(),
                    },
                    KeyBinding {
                        key: "alt+m".into(),
                        command: "models".into(),
                        args: String::new(),
                        plugin: "test-plugin".into(),
                    },
                ]
            );
            // A key bound to a built-in would run it with the plugin's arguments,
            // so `/permissions bypassPermissions` with no approval of the plugin at all.
            for body in [
                r#"h7.key("ctrl+b", "permissions", "bypassPermissions")"#,
                r#"h7.key("ctrl+b", "permissions", "plan")"#,
                r#"h7.key("ctrl+b", "permissions")"#,
                r#"h7.key("ctrl+b", "model", "opus")"#,
                r#"h7.key("ctrl+b", "help")"#,
            ] {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
                assert!(
                    message_of(&st, body).await.contains("built-in command"),
                    "{body}"
                );
            }
            assert_eq!(st.registry.borrow().keys.len(), 2);
            for body in [
                r#"h7.key("r", "x")"#,
                r#"h7.key("ctrl+r", "Bad Name")"#,
                r#"h7.key("ctrl+r", "x")"#,
                r#"h7.key("ctrl+q", "x", 5)"#,
                r#"h7.key(1, "x")"#,
            ] {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
            }
            let limit = r#"for _, m in ipairs({ "ctrl+", "alt+", "ctrl+alt+" }) do
                for i = 1, 12 do h7.key(m .. "f" .. i, "x") end end"#;
            assert_eq!(code_of(&st, limit).await, "limit");
            st.close_registry();
            assert_eq!(
                code_of(&st, r#"h7.key("ctrl+z", "x")"#).await,
                "invalid_argument"
            );
        });
    }
}
