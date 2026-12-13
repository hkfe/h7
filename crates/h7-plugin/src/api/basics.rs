//! `h7.log`, `h7.json`, `h7.now`, `h7.sleep`, `h7.plugin`.

use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mlua::{Lua, MultiValue, Table, Value, Variadic};

use super::{ApiContext, LogLevel, host_async_fn, host_fn};
use crate::convert::{TOO_LARGE, from_lua, to_lua};
use crate::error::{ErrorCode, HostError};
use crate::limits::{LOG_LINE_BYTES, MAX_JSON_BYTES};
use crate::prelude::reply;

/// `h7.platform`: `{ os, arch, family }` from `std::env::consts`, frozen.
fn platform(lua: &Lua) -> mlua::Result<Table> {
    let os = match std::env::consts::OS {
        os @ ("windows" | "macos" | "linux") => os,
        _ => "other",
    };
    let arch = match std::env::consts::ARCH {
        arch @ ("x86_64" | "aarch64") => arch,
        _ => "other",
    };
    let family = if cfg!(windows) { "windows" } else { "unix" };
    let table = lua.create_table()?;
    table.set("os", os)?;
    table.set("arch", arch)?;
    table.set("family", family)?;
    table.set_readonly(true);
    Ok(table)
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let plugin = lua.create_table()?;
    plugin.set("name", cx.name.as_str())?;
    plugin.set("version", cx.version.as_str())?;
    plugin.set("dir", cx.dir.to_string_lossy())?;
    raw.set("plugin", plugin)?;
    raw.set("version", env!("CARGO_PKG_VERSION"))?;
    raw.set("platform", platform(lua)?)?;
    raw.set("home", h7_protocol::paths::home_dir().to_string_lossy())?;

    let context = Rc::clone(cx);
    raw.set(
        "log",
        host_fn(lua, move |_, (level, values): (String, Variadic<Value>)| {
            let level = match level.as_str() {
                "debug" => LogLevel::Debug,
                "info" => LogLevel::Info,
                "warn" => LogLevel::Warn,
                "error" => LogLevel::Error,
                other => return Err(mlua::Error::runtime(format!("unknown log level '{other}'"))),
            };
            (context.log)(level, log_line(&values)?);
            Ok(())
        })?,
    )?;

    raw.set(
        "json_encode",
        host_fn(lua, |lua, value: Value| {
            let text = from_lua::<serde_json::Value>(lua, value)
                .map_err(|error| {
                    let code = if error.starts_with(TOO_LARGE) {
                        ErrorCode::Limit
                    } else {
                        ErrorCode::InvalidArgument
                    };
                    HostError::new(code, format!("json.encode: {error}"))
                })
                .and_then(|json| {
                    let mut text = Vec::new();
                    encode_text(&json, &mut text)?;
                    // serde_json writes UTF-8.
                    String::from_utf8(text).map_err(|error| {
                        HostError::invalid_argument(format!("json.encode: {error}"))
                    })
                });
            reply(lua, text)
        })?,
    )?;

    raw.set(
        "json_decode",
        host_fn(lua, |lua, text: Value| {
            let Value::String(text) = text else {
                let error = format!("json.decode: expected a string, got {}", text.type_name());
                return reply::<Value>(lua, Err(HostError::invalid_argument(error)));
            };
            // The text is in the plugin's heap; what it decodes to is built
            // in Rust first, outside the plugin's memory limit (up to about
            // 32 times the text: see `MAX_JSON_BYTES`).
            if text.as_bytes().len() > MAX_JSON_BYTES {
                let error = format!(
                    "json.decode: the text is too large (more than {MAX_JSON_BYTES} bytes)"
                );
                return reply::<Value>(lua, Err(HostError::new(ErrorCode::Limit, error)));
            }
            let json = match serde_json::from_slice::<serde_json::Value>(&text.as_bytes()) {
                Ok(json) => json,
                Err(error) => {
                    let error = HostError::invalid_argument(format!("json.decode: {error}"));
                    return reply::<Value>(lua, Err(error));
                }
            };
            // What can fail here is the plugin's memory limit: an `mlua`
            // error, not an answer.
            reply(lua, Ok(to_lua(lua, &json)?))
        })?,
    )?;

    raw.set(
        "now",
        host_fn(lua, |_, ()| {
            // A clock before 1970 reads as 0.
            let since_epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            Ok(since_epoch.as_millis() as f64)
        })?,
    )?;

    raw.set(
        "sleep",
        host_async_fn(lua, |lua, ms: Value| async move {
            let ms = match ms {
                Value::Integer(ms) => Some(ms as f64),
                Value::Number(ms) => Some(ms),
                _ => None,
            };
            let duration = ms
                .filter(|ms| *ms >= 0.0)
                .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok());
            let Some(duration) = duration else {
                let error = "sleep: expected a number of milliseconds, 0 or more";
                return reply::<()>(&lua, Err(HostError::invalid_argument(error)));
            };
            // mlua hands an async function a strong `Lua`: let go of it
            // before waiting, so a sleeping handler does not keep its state
            // alive.
            drop(lua);
            tokio::time::sleep(duration).await;
            Ok(MultiValue::from_iter([Value::Boolean(true)]))
        })?,
    )?;
    Ok(())
}

/// `json` as text, into `out`; an error as soon as the text would pass
/// `MAX_JSON_BYTES`, before more of it is written. Escapes can make the text
/// up to six times longer than the value measured.
fn encode_text(json: &serde_json::Value, out: &mut Vec<u8>) -> Result<(), HostError> {
    /// Refuses a write that would take `out` past the limit.
    struct Capped<'a> {
        out: &'a mut Vec<u8>,
        over: bool,
    }
    impl std::io::Write for Capped<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.out.len() + bytes.len() > MAX_JSON_BYTES {
                self.over = true;
                return Err(std::io::Error::other("the text is too large"));
            }
            self.out.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut capped = Capped { out, over: false };
    match serde_json::to_writer(&mut capped, json) {
        Ok(()) => Ok(()),
        Err(_) if capped.over => {
            let error =
                format!("json.encode: the text is too large (more than {MAX_JSON_BYTES} bytes)");
            Err(HostError::new(ErrorCode::Limit, error))
        }
        // Serializing a `serde_json::Value` cannot fail otherwise; if it
        // ever does, the plugin gets an error like any other.
        Err(error) => Err(HostError::invalid_argument(format!("json.encode: {error}"))),
    }
}

/// The values as `print` would show them, joined by tabs, cut to
/// `LOG_LINE_BYTES` on a character boundary.
fn log_line(values: &[Value]) -> mlua::Result<String> {
    let mut line = String::new();
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            line.push('\t');
        }
        match value {
            // `Value::to_string` refuses a string that is not UTF-8. Only
            // what can still fit is copied (plus a few bytes, so a character
            // cut by the slice does not turn into a replacement character
            // inside the line).
            Value::String(text) => {
                let bytes = text.as_bytes();
                let room = LOG_LINE_BYTES.saturating_sub(line.len()) + 4;
                line.push_str(&String::from_utf8_lossy(&bytes[..bytes.len().min(room)]));
            }
            // This may run a `__tostring` of the plugin: we are inside its
            // call, under the gate.
            other => line.push_str(&other.to_string()?),
        }
        if line.len() >= LOG_LINE_BYTES {
            break;
        }
    }
    if line.len() > LOG_LINE_BYTES {
        let mut end = LOG_LINE_BYTES;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use crate::api::LogLevel;
    use crate::limits::LOG_LINE_BYTES;
    use crate::test_util::{TestState, first_i64, on_plugin_thread};
    use std::time::Duration;

    const BUDGET: Duration = Duration::from_secs(10);

    #[test]
    fn version_platform_and_home_are_facts() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st
                .run(
                    r#"local p = h7.platform
                       return h7.version, p.os, p.arch, p.family, h7.home,
                           pcall(function() p.os = "x" end)"#,
                    BUDGET,
                )
                .await
                .unwrap();
            let values: Vec<String> = out
                .iter()
                .map(|v| match v {
                    mlua::Value::String(s) => s.to_str().unwrap().to_string(),
                    other => format!("{other:?}"),
                })
                .collect();
            assert_eq!(values[0], env!("CARGO_PKG_VERSION"));
            assert!(["windows", "macos", "linux", "other"].contains(&values[1].as_str()));
            assert!(["x86_64", "aarch64", "other"].contains(&values[2].as_str()));
            assert_eq!(values[3], if cfg!(windows) { "windows" } else { "unix" });
            assert_eq!(values[4], h7_protocol::paths::home_dir().to_string_lossy());
            assert_eq!(values[5], "Boolean(false)", "h7.platform is frozen");
        });
    }

    #[test]
    fn print_and_the_log_functions_reach_the_sink() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            state
                .run(
                    r#"print("a", 1)
                       h7.log.debug("d", nil, true)
                       h7.log.warn("w", 1.5)
                       h7.log.error("e", h7.null, {} ~= nil)
                       h7.log.info()"#,
                    BUDGET,
                )
                .await
                .unwrap();
            assert_eq!(
                *state.logged.borrow(),
                [
                    (LogLevel::Info, "a\t1".to_owned()),
                    (LogLevel::Debug, "d\tnil\ttrue".to_owned()),
                    (LogLevel::Warn, "w\t1.5".to_owned()),
                    (LogLevel::Error, "e\tnull\ttrue".to_owned()),
                    (LogLevel::Info, String::new()),
                ]
            );
        });
    }

    #[test]
    fn a_log_line_is_cut_on_a_character_boundary() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            // 3-byte characters: 8 KiB is not a multiple of 3.
            state
                .run(r#"h7.log.info(string.rep("€", 5000), "tail")"#, BUDGET)
                .await
                .unwrap();
            let logged = state.logged.borrow();
            let line = &logged[0].1;
            assert_eq!(line.len(), LOG_LINE_BYTES - LOG_LINE_BYTES % 3);
            assert!(line.chars().all(|c| c == '€'));
        });
    }

    #[test]
    fn json_round_trips_through_text() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let values = state
                .run(
                    r#"local text = h7.json.encode({ a = { 1, 2 }, n = h7.null, e = h7.json.array() })
                       local back = h7.json.decode(text)
                       assert(back.a[2] == 2 and back.n == h7.null and #back.e == 0)
                       assert(h7.json.encode(back.e) == "[]")
                       local ok, e = pcall(h7.json.encode, { f = print })
                       assert(not ok and e.code == "invalid_argument", "encode of a function")
                       ok, e = pcall(h7.json.decode, 5)
                       assert(not ok and e.code == "invalid_argument", "decode of a number")
                       return 1"#,
                    BUDGET,
                )
                .await
                .unwrap();
            assert_eq!(first_i64(&values), Some(1));
        });
    }

    #[test]
    fn json_decode_refuses_a_text_over_the_limit() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let size = crate::limits::MAX_JSON_BYTES;
            let values = state
                .run(
                    &format!(
                        r#"local text = '"' .. string.rep("x", {size} - 1) .. '"'
                           local ok, e = pcall(h7.json.decode, text)
                           assert(not ok, "a text over the limit decodes")
                           assert(e.code == "limit", e.code)
                           assert(string.find(e.message, "too large"), e.message)
                           -- At the limit it is fine.
                           return #h7.json.decode('"' .. string.rep("x", {size} - 2) .. '"')"#
                    ),
                    BUDGET,
                )
                .await
                .unwrap();
            assert_eq!(first_i64(&values), Some(size as i64 - 2));
        });
    }

    /// A string of control characters is six times longer as JSON text: the
    /// text is refused as it passes the limit, not built whole first.
    #[test]
    fn json_encode_stops_writing_at_the_limit() {
        use crate::limits::MAX_JSON_BYTES;
        let json = serde_json::Value::String("\u{1}".repeat(MAX_JSON_BYTES / 2));
        let mut text = Vec::new();
        let error = super::encode_text(&json, &mut text).unwrap_err();
        assert_eq!(error.code, crate::error::ErrorCode::Limit);
        assert!(error.message.contains("too large"), "{}", error.message);
        assert!(text.len() <= MAX_JSON_BYTES, "{} bytes written", text.len());
        // At the limit it is fine.
        let json = serde_json::Value::String("x".repeat(MAX_JSON_BYTES - 2));
        let mut text = Vec::new();
        super::encode_text(&json, &mut text).unwrap();
        assert_eq!(text.len(), MAX_JSON_BYTES);
    }

    #[test]
    fn now_and_the_plugin_table() {
        on_plugin_thread(|| async {
            let state = TestState::new();
            let before = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as f64;
            let values = state
                .run(
                    "return h7.now(), h7.plugin.name, h7.plugin.version, h7.plugin.dir, h7.api",
                    BUDGET,
                )
                .await
                .unwrap();
            let now = match values[0] {
                mlua::Value::Integer(now) => now as f64,
                mlua::Value::Number(now) => now,
                ref other => panic!("h7.now() returned {other:?}"),
            };
            assert!(
                now >= before - 1.0 && now < before + 60_000.0,
                "{now} vs {before}"
            );
            let text: Vec<String> = values
                .iter()
                .skip(1)
                .map(|v| v.to_string().unwrap())
                .collect();
            assert_eq!(
                text,
                [
                    "test-plugin".to_owned(),
                    "1.2.3".to_owned(),
                    state.dir().to_string_lossy().into_owned(),
                    "2".to_owned(),
                ]
            );
        });
    }
}
