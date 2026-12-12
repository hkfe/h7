//! `h7.memory.*`: the key-value memory of the core, in three scopes.
//!
//! The store takes only std locks and short file writes (at most `PROJECT_BYTES`), so the
//! raw functions call it on the plugin thread. `update` is Luau in the prelude over
//! `memory_get_versioned` and `memory_cas`: no lock is held while plugin code runs.

use std::rc::Rc;
use std::sync::Arc;

use h7_protocol::plugin::MemoryScope;
use h7_server::memory::{MemoryError, MemoryStore, Scope};
use h7_server::plugins::CoreError;
use mlua::{Lua, Table, Value};

use super::sessions::no_server;
use super::{ApiContext, core_host_error, host_fn};
use crate::convert::{TOO_LARGE, from_lua, to_lua};
use crate::error::{ErrorCode, HostError};
use crate::limits::UPDATE_RETRIES;
use crate::prelude::reply;

fn text_arg(value: &Value, what: &str) -> Result<String, HostError> {
    match value {
        Value::String(s) => s
            .to_str()
            .map(|s| s.to_string())
            .map_err(|_| HostError::invalid_argument(format!("{what} is not UTF-8"))),
        _ => Err(HostError::invalid_argument(format!(
            "{what} must be a string"
        ))),
    }
}

/// `opts.session`, if given; raw access, so no metamethod of the plugin runs.
fn session_of(opts: &Value) -> Result<Option<String>, HostError> {
    match opts {
        Value::Nil => Ok(None),
        Value::Table(table) => match table.raw_get::<Value>("session") {
            Ok(Value::Nil) | Err(_) => Ok(None),
            Ok(value) => text_arg(&value, "h7.memory: opts.session").map(Some),
        },
        _ => Err(HostError::invalid_argument(
            "h7.memory: the options must be a table",
        )),
    }
}

fn memory_error(error: MemoryError) -> HostError {
    core_host_error(CoreError::Memory(error))
}

/// The grant check, then the scope itself.
fn resolve(
    cx: &ApiContext,
    scope: &Value,
    opts: &Value,
) -> Result<(Arc<MemoryStore>, Scope), HostError> {
    let name = text_arg(scope, "h7.memory: the scope")?;
    let kind = match name.as_str() {
        "global" => MemoryScope::Global,
        "project" => MemoryScope::Project,
        "session" => MemoryScope::Session,
        other => {
            return Err(HostError::invalid_argument(format!(
                "h7.memory: the scope is \"global\", \"project\" or \"session\", not '{other}'"
            )));
        }
    };
    cx.grants.memory(kind)?;
    let link = cx.link.as_ref().ok_or_else(no_server)?;
    let store = link.actions.memory().ok_or_else(no_server)?;
    let scope = match kind {
        MemoryScope::Global => Scope::Global,
        MemoryScope::Project | MemoryScope::Session => {
            let session = session_of(opts)?.ok_or_else(|| {
                HostError::invalid_argument(format!(
                    "{name} memory needs a session: pass {{ session = id }} or use ctx.memory"
                ))
            })?;
            let root = link
                .actions
                .project_root(&session)
                .map_err(core_host_error)?;
            if kind == MemoryScope::Project {
                Scope::Project(root)
            } else {
                Scope::Session(session)
            }
        }
    };
    Ok((store, scope))
}

fn json_arg(lua: &Lua, value: Value) -> Result<serde_json::Value, HostError> {
    if matches!(value, Value::Nil) {
        return Err(HostError::invalid_argument(
            "h7.memory.set(scope, key, value): the value cannot be nil (use delete)",
        ));
    }
    from_lua::<serde_json::Value>(lua, value).map_err(|error| {
        let code = if error.starts_with(TOO_LARGE) {
            ErrorCode::Limit
        } else {
            ErrorCode::InvalidArgument
        };
        HostError::new(code, format!("h7.memory: the value: {error}"))
    })
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    raw.set("memory_update_retries", UPDATE_RETRIES)?;

    let c = Rc::clone(cx);
    raw.set(
        "memory_get",
        host_fn(
            lua,
            move |lua, (scope, key, opts): (Value, Value, Value)| {
                let result = (|| {
                    let (store, scope) = resolve(&c, &scope, &opts)?;
                    let key = text_arg(&key, "h7.memory.get(scope, key): the key")?;
                    let entry = store.get(&scope, &key).map_err(memory_error)?;
                    match entry {
                        Some(entry) => to_lua(lua, &entry.value)
                            .map_err(|e| HostError::new(ErrorCode::Internal, e.to_string())),
                        None => Ok(Value::Nil),
                    }
                })();
                reply(lua, result)
            },
        )?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "memory_get_versioned",
        host_fn(
            lua,
            move |lua, (scope, key, opts): (Value, Value, Value)| {
                let result = (|| {
                    let (store, scope) = resolve(&c, &scope, &opts)?;
                    let key = text_arg(&key, "h7.memory.update(scope, key, fn): the key")?;
                    let entry = store.get(&scope, &key).map_err(memory_error)?;
                    match entry {
                        Some(entry) => {
                            let value = to_lua(lua, &entry.value)
                                .map_err(|e| HostError::new(ErrorCode::Internal, e.to_string()))?;
                            Ok((value, entry.version))
                        }
                        None => Ok((Value::Nil, 0)),
                    }
                })();
                reply(lua, result)
            },
        )?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "memory_set",
        host_fn(
            lua,
            move |lua, (scope, key, value, opts): (Value, Value, Value, Value)| {
                let result = (|| {
                    let (store, scope) = resolve(&c, &scope, &opts)?;
                    let key = text_arg(&key, "h7.memory.set(scope, key, value): the key")?;
                    let value = json_arg(lua, value)?;
                    store
                        .set(&scope, &key, value, Some(&c.name))
                        .map_err(memory_error)?;
                    Ok(())
                })();
                reply(lua, result)
            },
        )?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "memory_delete",
        host_fn(
            lua,
            move |lua, (scope, key, opts): (Value, Value, Value)| {
                let result = (|| {
                    let (store, scope) = resolve(&c, &scope, &opts)?;
                    let key = text_arg(&key, "h7.memory.delete(scope, key): the key")?;
                    store
                        .delete(&scope, &key, Some(&c.name))
                        .map_err(memory_error)
                })();
                reply(lua, result)
            },
        )?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "memory_list",
        host_fn(
            lua,
            move |lua, (scope, prefix, opts): (Value, Value, Value)| {
                let result = (|| {
                    let (store, scope) = resolve(&c, &scope, &opts)?;
                    let prefix = match prefix {
                        Value::Nil => String::new(),
                        other => text_arg(&other, "h7.memory.list(scope, prefix): the prefix")?,
                    };
                    let keys = store.list(&scope, &prefix).map_err(memory_error)?;
                    to_lua(lua, &keys)
                        .map_err(|e| HostError::new(ErrorCode::Internal, e.to_string()))
                })();
                reply(lua, result)
            },
        )?,
    )?;

    // `(true, new)` when written, `(false)` on a conflict; any other error raises.
    let c = Rc::clone(cx);
    raw.set(
        "memory_cas",
        host_fn(
            lua,
            move |lua, (scope, key, expected, new, opts): (Value, Value, Value, Value, Value)| {
                let result = (|| {
                    let (store, scope) = resolve(&c, &scope, &opts)?;
                    let key = text_arg(&key, "h7.memory.update(scope, key, fn): the key")?;
                    let expected = match expected {
                        Value::Integer(n) if n >= 0 => n as u64,
                        _ => {
                            return Err(HostError::invalid_argument(
                                "memory_cas: the expected version is a whole number",
                            ));
                        }
                    };
                    let value = match new {
                        Value::Nil => None,
                        other => Some(json_arg(lua, other)?),
                    };
                    match store.compare_and_set(
                        &scope,
                        &key,
                        expected,
                        value.clone(),
                        Some(&c.name),
                    ) {
                        Ok(_) => {
                            let written = match &value {
                                Some(v) => to_lua(lua, v).map_err(|e| {
                                    HostError::new(ErrorCode::Internal, e.to_string())
                                })?,
                                None => Value::Nil,
                            };
                            Ok((true, written))
                        }
                        Err(MemoryError::Conflict) => Ok((false, Value::Nil)),
                        Err(other) => Err(memory_error(other)),
                    }
                })();
                reply(lua, result)
            },
        )?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;
    use std::time::Duration;

    use h7_protocol::plugin::PermissionSet;
    use h7_server::bus::ServerTopic;

    use super::*;
    use crate::api::ctx::{command_ctx, tool_ctx};
    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, TestState, on_plugin_thread, runtime};

    fn grants(scopes: &[MemoryScope]) -> Grants {
        Grants::new(
            "test-plugin",
            Path::new("."),
            PermissionSet {
                memory: scopes.to_vec(),
                ..PermissionSet::default()
            },
        )
    }

    const ALL: [MemoryScope; 3] = [
        MemoryScope::Global,
        MemoryScope::Project,
        MemoryScope::Session,
    ];

    struct Fixture {
        rt: tokio::runtime::Runtime,
        actions: Arc<RecordingActions>,
        link: SessionLink,
        _dir: tempfile::TempDir,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let rt = runtime();
        let actions = Arc::new(RecordingActions::with_memory(dir.path()));
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: actions.clone(),
        };
        Fixture {
            rt,
            actions,
            link,
            _dir: dir,
        }
    }

    /// Runs `source` (which returns one string) with the given grants.
    fn run(fx: &Fixture, scopes: &[MemoryScope], source: &str) -> String {
        let (source, link, scopes) = (source.to_owned(), fx.link.clone(), scopes.to_vec());
        let (tx, rx) = std::sync::mpsc::channel();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&scopes), Some(link));
            let values = st.run(&source, Duration::from_secs(30)).await.unwrap();
            let _ = tx.send(values[0].to_string().unwrap().to_string());
        });
        rx.recv().unwrap()
    }

    #[test]
    fn get_set_delete_list_in_each_scope() {
        let fx = fixture();
        let out = run(
            &fx,
            &ALL,
            r#"
            local out = {}
            for _, scope in { "global", "project", "session" } do
                local o = { session = "s1" }
                h7.memory.set(scope, "p/b", { a = 1, b = { "x", "y" } }, o)
                h7.memory.set(scope, "p/a", "text", o)
                h7.memory.set(scope, "q", 2.5, o)
                h7.memory.set(scope, "flag", true, o)
                h7.memory.set(scope, "nothing", h7.null, o)
                local t = h7.memory.get(scope, "p/b", o)
                assert(t.a == 1 and t.b[2] == "y")
                assert(h7.memory.get(scope, "p/a", o) == "text")
                assert(h7.memory.get(scope, "q", o) == 2.5)
                assert(h7.memory.get(scope, "flag", o) == true)
                assert(h7.memory.get(scope, "nothing", o) == h7.null)
                assert(h7.memory.get(scope, "absent", o) == nil)
                table.insert(out, table.concat(h7.memory.list(scope, "p/", o), "+"))
                table.insert(out, tostring(h7.memory.delete(scope, "q", o)))
                table.insert(out, tostring(h7.memory.delete(scope, "q", o)))
            end
            return table.concat(out, ",")"#,
        );
        assert_eq!(
            out,
            "p/a+p/b,true,false,p/a+p/b,true,false,p/a+p/b,true,false"
        );
    }

    #[test]
    fn a_scope_needs_its_grant() {
        let fx = fixture();
        let out = run(
            &fx,
            &[MemoryScope::Global],
            r#"
            local ok, e = pcall(h7.memory.get, "project", "k", { session = "s1" })
            local ok2, e2 = pcall(h7.memory.set, "session", "k", 1, { session = "s1" })
            h7.memory.set("global", "k", 1)
            return e.code .. "," .. e2.code .. "," .. tostring(h7.memory.get("global", "k"))"#,
        );
        assert_eq!(out, "permission_denied,permission_denied,1");
        let out = run(
            &fx,
            &[],
            r#"local ok, e = pcall(h7.memory.get, "global", "k") return e.code"#,
        );
        assert_eq!(out, "permission_denied");
        let out = run(
            &fx,
            &ALL,
            r#"local ok, e = pcall(h7.memory.get, "everywhere", "k") return e.code"#,
        );
        assert_eq!(out, "invalid_argument");
    }

    #[test]
    fn project_and_session_need_a_session() {
        let fx = fixture();
        let out = run(
            &fx,
            &ALL,
            r#"
            local ok, e = pcall(h7.memory.get, "project", "k")
            assert(e.code == "invalid_argument")
            assert(e.message == "project memory needs a session: pass { session = id } or use ctx.memory", e.message)
            h7.memory.set("project", "k", "v", { session = "s1" })
            return tostring(h7.memory.get("project", "k", { session = "s2" }))"#,
        );
        assert_eq!(out, "v"); // every session of the fixture has the root /proj

        // ctx.memory in a command for "s1" reads the same value.
        let (link, tx_rx) = (fx.link.clone(), std::sync::mpsc::channel());
        let tx = tx_rx.0;
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&ALL), Some(link.clone()));
            let f = st.function(
                r#"local ctx = ...
                return tostring(ctx.memory.get("project", "k"))"#,
            );
            let ctx = command_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                "s1",
                Some(link.clone()),
            )
            .unwrap();
            let v = st.call(&f, (ctx,), Duration::from_secs(5)).await.unwrap();
            let _ = tx.send(v[0].to_string().unwrap().to_string());

            // A tool without a session: project and session raise, global works.
            let g = st.function(
                r#"local ctx = ...
                local out = {}
                for _, scope in { "project", "session" } do
                    local ok, e = pcall(ctx.memory.get, scope, "k")
                    table.insert(out, e.code)
                end
                ctx.memory.set("global", "tool", 1)
                table.insert(out, tostring(ctx.memory.get("global", "tool")))
                return table.concat(out, ",")"#,
            );
            let ctx = tool_ctx(
                &st.lua,
                &st.wrap,
                &st.memory_for,
                "test-plugin",
                None,
                Some(link),
            )
            .unwrap();
            let v = st.call(&g, (ctx,), Duration::from_secs(5)).await.unwrap();
            let _ = tx.send(v[0].to_string().unwrap().to_string());
        });
        assert_eq!(tx_rx.1.recv().unwrap(), "v");
        assert_eq!(
            tx_rx.1.recv().unwrap(),
            "invalid_argument,invalid_argument,1"
        );
        drop(fx.rt);
    }

    #[test]
    fn update_is_atomic_against_other_writers() {
        let fx = fixture();
        let store = fx.actions.store.clone().unwrap();
        let other = fx.rt.spawn_blocking(move || {
            let scope = Scope::Global;
            for _ in 0..200 {
                // Not a tight loop: `update` gives up after `UPDATE_RETRIES` conflicts in a row.
                std::thread::sleep(Duration::from_micros(300));
                loop {
                    let (value, version) = match store.get(&scope, "n").unwrap() {
                        Some(e) => (e.value.as_u64().unwrap(), e.version),
                        None => (0, 0),
                    };
                    match store.compare_and_set(
                        &scope,
                        "n",
                        version,
                        Some(serde_json::json!(value + 1)),
                        None,
                    ) {
                        Ok(_) => break,
                        Err(MemoryError::Conflict) => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            }
        });
        let out = run(
            &fx,
            &ALL,
            r#"
            local last
            for _ = 1, 200 do
                last = h7.memory.update("global", "n", function(n) return (n or 0) + 1 end)
            end
            return tostring(last)"#,
        );
        fx.rt.block_on(other).unwrap();
        assert!(out.parse::<u64>().unwrap() <= 400, "{out}");
        let value = fx
            .actions
            .store
            .as_ref()
            .unwrap()
            .get(&Scope::Global, "n")
            .unwrap()
            .unwrap()
            .value;
        assert_eq!(value, serde_json::json!(400));
    }

    #[test]
    fn update_gives_up_after_retries() {
        let fx = fixture();
        // The function itself changes the key, so every compare-and-set conflicts.
        let out = run(
            &fx,
            &ALL,
            r#"
            local calls = 0
            local ok, e = pcall(h7.memory.update, "global", "k", function(old)
                calls += 1
                h7.memory.set("global", "k", calls)
                return 0
            end)
            return e.code .. "," .. calls"#,
        );
        assert_eq!(out, "limit,8");
    }

    #[test]
    fn limits_surface() {
        let fx = fixture();
        let out = run(
            &fx,
            &ALL,
            r#"
            local ok, e = pcall(h7.memory.set, "global", "big", string.rep("x", 70 * 1024))
            local ok2, e2 = pcall(h7.memory.set, "global", "new\nline", 1)
            local ok3, e3 = pcall(h7.memory.set, "global", "k", nil)
            return e.code .. "," .. e2.code .. "," .. e3.code"#,
        );
        assert_eq!(out, "limit,invalid_argument,invalid_argument");
    }

    #[test]
    fn writes_are_signed() {
        let fx = fixture();
        let mut topics = fx.actions.topics.subscribe();
        run(
            &fx,
            &ALL,
            r#"h7.memory.set("global", "k", 1) h7.memory.delete("global", "k") return "ok""#,
        );
        let ServerTopic::MemoryChanged(change) = topics.try_recv().unwrap();
        assert_eq!(change.by.as_deref(), Some("test-plugin"));
        assert_eq!(change.key, "k");
        assert!(!change.deleted);
        let ServerTopic::MemoryChanged(change) = topics.try_recv().unwrap();
        assert!(change.deleted);
    }
}
