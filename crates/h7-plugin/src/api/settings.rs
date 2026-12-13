//! `h7.setting` and `h7.settings.get`: the settings a plugin declares and the user changes.
//!
//! A plugin declares its settings while it loads. The user's values live in `config.toml`
//! (the core owns that file); `h7.settings.get` reads the current one every time, so a
//! change takes effect without a reload. The declaration gives the type: a stored value of
//! another type reads as the default.

use std::rc::Rc;
use std::sync::Arc;

use h7_protocol::plugin::{SettingInfo, SettingKind, is_setting_key};
use h7_server::config;
use mlua::{Lua, Table, Value};

use super::{ApiContext, LogLevel, host_async_reply, host_fn};
use crate::convert::JsonValue;
use crate::error::{ErrorCode, HostError};
use crate::limits::{COMMAND_DESCRIPTION_CHARS, MAX_SETTINGS};
use crate::prelude::reply;

/// An enum setting has at most this many values, each at most `ENUM_VALUE_CHARS` long.
const MAX_ENUM_VALUES: usize = 32;
const ENUM_VALUE_CHARS: usize = 64;

fn invalid(message: impl Into<String>) -> HostError {
    HostError::invalid_argument(message.into())
}

fn string_field(spec: &Table, field: &str) -> Result<Option<String>, HostError> {
    match spec.raw_get::<Value>(field) {
        Ok(Value::Nil) => Ok(None),
        Ok(Value::String(s)) => s
            .to_str()
            .map(|s| Some(s.to_string()))
            .map_err(|_| invalid(format!("h7.setting: {field} is not UTF-8"))),
        _ => Err(invalid(format!("h7.setting: {field} must be a string"))),
    }
}

fn default_of(kind: SettingKind, value: &Value) -> Result<serde_json::Value, HostError> {
    let wrong = |what: &str| invalid(format!("h7.setting: the default must be {what}"));
    match (kind, value) {
        (SettingKind::Boolean, Value::Boolean(b)) => Ok(serde_json::Value::Bool(*b)),
        (SettingKind::Boolean, _) => Err(wrong("a boolean")),
        (SettingKind::Number, Value::Integer(n)) => Ok(serde_json::Value::from(*n)),
        (SettingKind::Number, Value::Number(n)) => serde_json::Number::from_f64(*n)
            .map(serde_json::Value::Number)
            .ok_or_else(|| wrong("a finite number")),
        (SettingKind::Number, _) => Err(wrong("a number")),
        (SettingKind::Enum | SettingKind::String, Value::String(s)) => s
            .to_str()
            .map(|s| serde_json::Value::String(s.to_string()))
            .map_err(|_| invalid("h7.setting: the default is not UTF-8")),
        (SettingKind::Enum | SettingKind::String, _) => Err(wrong("a string")),
    }
}

fn values_of(spec: &Table) -> Result<Vec<String>, HostError> {
    let Value::Table(list) = spec.raw_get::<Value>("values").unwrap_or(Value::Nil) else {
        return Err(invalid("h7.setting: an enum needs values = { ... }"));
    };
    let mut values = Vec::new();
    for item in list.sequence_values::<Value>() {
        let Ok(Value::String(item)) = item else {
            return Err(invalid("h7.setting: values must be strings"));
        };
        let item = item
            .to_str()
            .map_err(|_| invalid("h7.setting: values must be UTF-8"))?
            .to_string();
        if item.is_empty() || item.chars().count() > ENUM_VALUE_CHARS {
            return Err(invalid(format!(
                "h7.setting: a value is 1 to {ENUM_VALUE_CHARS} characters"
            )));
        }
        if values.contains(&item) {
            return Err(invalid(format!("h7.setting: duplicate value '{item}'")));
        }
        values.push(item);
    }
    if values.is_empty() || values.len() > MAX_ENUM_VALUES {
        return Err(invalid(format!(
            "h7.setting: an enum has 1 to {MAX_ENUM_VALUES} values"
        )));
    }
    Ok(values)
}

fn parse_spec(plugin: &str, key: &str, spec: &Value) -> Result<SettingInfo, HostError> {
    let Value::Table(spec) = spec else {
        return Err(invalid("h7.setting: the spec must be a table"));
    };
    let kind = match string_field(spec, "type")?.as_deref() {
        Some("boolean") => SettingKind::Boolean,
        Some("number") => SettingKind::Number,
        Some("string") => SettingKind::String,
        Some("enum") => SettingKind::Enum,
        _ => {
            return Err(invalid(
                "h7.setting: type is \"boolean\", \"number\", \"string\" or \"enum\"",
            ));
        }
    };
    let values = if kind == SettingKind::Enum {
        values_of(spec)?
    } else {
        Vec::new()
    };
    let default = default_of(
        kind,
        &spec.raw_get::<Value>("default").unwrap_or(Value::Nil),
    )?;
    if kind == SettingKind::Enum
        && !default
            .as_str()
            .is_some_and(|d| values.iter().any(|v| v == d))
    {
        return Err(invalid("h7.setting: the default must be one of the values"));
    }
    let description = string_field(spec, "description")?.unwrap_or_default();
    if description.chars().count() > COMMAND_DESCRIPTION_CHARS {
        return Err(invalid(format!(
            "h7.setting: the description is at most {COMMAND_DESCRIPTION_CHARS} characters"
        )));
    }
    Ok(SettingInfo {
        plugin: plugin.to_string(),
        key: key.to_string(),
        kind,
        default,
        description,
        values,
    })
}

fn declare(cx: &ApiContext, key: Value, spec: Value) -> Result<(), HostError> {
    let mut registry = cx.registry.borrow_mut();
    if !registry.open {
        return Err(invalid(
            "h7.setting can only be called while the plugin loads",
        ));
    }
    let Value::String(key) = key else {
        return Err(invalid("h7.setting: the key must be a string"));
    };
    let key = key
        .to_str()
        .map_err(|_| invalid("h7.setting: the key is not UTF-8"))?
        .to_string();
    if !is_setting_key(&key) {
        return Err(invalid(format!(
            "h7.setting: '{key}' is not a setting key (lower case letters, digits and _, starting with a letter, at most 32; not allow_modes)"
        )));
    }
    if registry.settings.iter().any(|s| s.key == key) {
        return Err(invalid(format!("h7.setting: '{key}' is already declared")));
    }
    if registry.settings.len() >= MAX_SETTINGS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.setting: at most {MAX_SETTINGS} settings"),
        ));
    }
    let info = parse_spec(&cx.name, &key, &spec)?;
    registry.settings.push(info);
    Ok(())
}

/// The declaration of setting `key`, checked on the plugin's thread.
fn declared(cx: &ApiContext, key: Value) -> Result<SettingInfo, HostError> {
    let Value::String(key) = key else {
        return Err(invalid("h7.settings.get: the key must be a string"));
    };
    let key = key
        .to_str()
        .map_err(|_| invalid("h7.settings.get: the key is not UTF-8"))?
        .to_string();
    cx.registry
        .borrow()
        .settings
        .iter()
        .find(|s| s.key == key)
        .cloned()
        .ok_or_else(|| {
            invalid(format!(
                "h7.settings.get: '{key}' is not a declared setting"
            ))
        })
}

/// The value of declared setting `info`: the stored one if it fits, else the default.
fn value_of(
    info: SettingInfo,
    stored: Option<serde_json::Value>,
    log: impl FnOnce(String),
) -> serde_json::Value {
    match stored {
        Some(value) if config::fits(&info, &value) => value,
        Some(value) => {
            log(format!(
                "the stored value of setting '{key}' ({value}) is not a valid {kind:?}; using the default",
                key = info.key,
                kind = info.kind
            ));
            info.default
        }
        None => info.default,
    }
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "setting",
        host_fn(lua, move |lua, (key, spec): (Value, Value)| {
            reply(lua, declare(&c, key, spec))
        })?,
    )?;
    let c = Rc::clone(cx);
    // config.toml is read (when it changed) on the blocking pool, never on the plugin's
    // thread: a slow disk must not hold a poll of plugin code.
    raw.set(
        "settings_get",
        host_async_reply(lua, move |_lua, key: Value| {
            let info = declared(&c, key);
            let actions = c.link.as_ref().map(|link| Arc::clone(&link.actions));
            let (name, cx) = (c.name.clone(), Rc::clone(&c));
            async move {
                let info = info?;
                let key = info.key.clone();
                let stored = match actions {
                    Some(actions) => {
                        tokio::task::spawn_blocking(move || actions.setting(&name, &key))
                            .await
                            .map_err(|e| HostError::new(ErrorCode::Internal, e.to_string()))?
                    }
                    None => None,
                };
                Ok(JsonValue(value_of(info, stored, |line| {
                    (cx.log)(LogLevel::Warn, line)
                })))
            }
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, SECOND, TestState, on_plugin_thread, runtime};

    async fn code_of(st: &TestState, body: &str) -> String {
        let source = format!("local ok, e = pcall(function() {body} end) return e.code, e.message");
        st.run(&source, SECOND).await.unwrap()[0]
            .to_string()
            .unwrap()
    }

    async fn message_of(st: &TestState, body: &str) -> String {
        let source = format!("local ok, e = pcall(function() {body} end) return e.message");
        st.run(&source, SECOND).await.unwrap()[0]
            .to_string()
            .unwrap()
    }

    const DECLARE: &str =
        r#"h7.setting("interval_ms", { type = "number", default = 200, description = "refresh" })"#;

    fn with_stub(handle: tokio::runtime::Handle, stub: Arc<RecordingActions>) -> TestState {
        let link = SessionLink {
            runtime: handle,
            actions: stub,
        };
        let dir = std::env::temp_dir();
        TestState::with_parts(Grants::none("test-plugin", &dir), Some(link))
    }

    #[test]
    fn declare_and_read() {
        let rt = runtime();
        let handle = rt.handle().clone();
        on_plugin_thread(move || async move {
            let st = TestState::new();
            st.open_registry();
            st.run(DECLARE, SECOND).await.unwrap();
            assert_eq!(
                st.registry.borrow().settings,
                [SettingInfo {
                    plugin: "test-plugin".into(),
                    key: "interval_ms".into(),
                    kind: SettingKind::Number,
                    default: json!(200),
                    description: "refresh".into(),
                    values: vec![],
                }]
            );
            st.close_registry();
            let values = st
                .run(r#"return h7.settings.get("interval_ms")"#, SECOND)
                .await
                .unwrap();
            assert_eq!(values[0].as_i64(), Some(200));

            let stub = Arc::new(RecordingActions::default());
            let st = with_stub(handle, Arc::clone(&stub));
            st.open_registry();
            st.run(DECLARE, SECOND).await.unwrap();
            st.close_registry();
            stub.settings
                .lock()
                .unwrap()
                .insert("interval_ms".into(), json!(500));
            let values = st
                .run(r#"return h7.settings.get("interval_ms")"#, SECOND)
                .await
                .unwrap();
            assert_eq!(values[0].as_i64(), Some(500));
        });
    }

    #[test]
    fn bad_declarations() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let invalid = [
                r#"h7.setting("Interval", { type = "number", default = 1 })"#,
                r#"h7.setting("a", { type = "color", default = 1 })"#,
                r#"h7.setting("a", { type = "number", default = "x" })"#,
                r#"h7.setting("a", { type = "boolean", default = 1 })"#,
                r#"h7.setting("a", { type = "string", default = 1 })"#,
                r#"h7.setting("a", { type = "enum", default = "x" })"#,
                r#"h7.setting("a", { type = "enum", values = { "y" }, default = "x" })"#,
                r#"h7.setting("a", "number")"#,
                // The user's grant of modes that never ask is no setting:
                // declared, `h7 config set` could write it.
                r#"h7.setting("allow_modes", { type = "string", default = "bypassPermissions" })"#,
            ];
            for body in invalid {
                assert_eq!(code_of(&st, body).await, "invalid_argument", "{body}");
            }
            st.run(DECLARE, SECOND).await.unwrap();
            assert_eq!(code_of(&st, DECLARE).await, "invalid_argument");
            let loop_body = r#"for i = 1, 40 do h7.setting("s" .. i, { type = "boolean", default = true }) end"#;
            assert_eq!(code_of(&st, loop_body).await, "limit");
            assert_eq!(st.registry.borrow().settings.len(), 32);

            st.close_registry();
            assert_eq!(
                message_of(&st, DECLARE).await,
                "h7.setting can only be called while the plugin loads"
            );
            assert_eq!(
                code_of(&st, r#"h7.setting("zz", { type = "number", default = 1 })"#).await,
                "invalid_argument"
            );
        });
    }

    #[test]
    fn undeclared_get() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            assert_eq!(
                code_of(&st, r#"h7.settings.get("nope")"#).await,
                "invalid_argument"
            );
        });
    }

    #[test]
    fn a_stored_value_of_the_wrong_type_reads_as_the_default() {
        let rt = runtime();
        let handle = rt.handle().clone();
        on_plugin_thread(move || async move {
            let stub = Arc::new(RecordingActions::default());
            let st = with_stub(handle, Arc::clone(&stub));
            st.open_registry();
            st.run(DECLARE, SECOND).await.unwrap();
            st.close_registry();
            stub.settings
                .lock()
                .unwrap()
                .insert("interval_ms".into(), json!("fast"));
            let values = st
                .run(r#"return h7.settings.get("interval_ms")"#, SECOND)
                .await
                .unwrap();
            assert_eq!(values[0].as_i64(), Some(200));
            let logged = st.logged.borrow();
            assert!(
                logged
                    .iter()
                    .any(|(level, line)| *level == LogLevel::Warn && line.contains("interval_ms")),
                "{logged:?}"
            );
        });
    }
}
