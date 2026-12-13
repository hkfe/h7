//! `h7.fs.watch`: changes under a granted path, debounced by the server's watcher
//! (`h7_server::watch`) and handed in batches to a plugin function on the plugin thread (Task 9).
//!
//! One local task per watch (the pump) receives batches and calls the callback, one batch at a
//! time; while it runs, the server merges new changes into the next batch. Batches that arrive
//! while `init.luau` still runs wait until the load has finished. A watch ends with `close()`,
//! with the plugin (this state and the pump are dropped, the `WatchHandle` with them) and with
//! the server.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use h7_server::watch::{
    DEFAULT_IGNORES, WatchBatch, WatchHandle, WatchKind, WatchRequest, Watcher,
};
use mlua::{Function, IntoLuaMulti, Lua, Table, Value, WeakLua};
use tokio::sync::mpsc;

use super::sessions::{field, no_server, options, text_arg, whole_number};
use super::system::{checked, fire_with, internal, project_roots};
use super::{ApiContext, host_async_reply, host_fn};
use crate::error::{ErrorCode, HostError};
use crate::limits::{
    MAX_WATCHES, WATCH_CALLBACK_BUDGET, WATCH_DEFAULT_DEBOUNCE, WATCH_MAX_BATCH,
    WATCH_MAX_DEBOUNCE, WATCH_MAX_IGNORES, WATCH_MIN_DEBOUNCE,
};
use crate::link::AbortOnDrop;
use crate::permissions::Access;
use crate::prelude::reply;

/// A glob longer than this is refused.
const IGNORE_PATTERN_BYTES: usize = 256;

/// What `h7.fs.watch` keeps for one plugin state.
#[derive(Default)]
pub struct WatchState {
    next_id: Cell<u64>,
    /// Watches being set up (so concurrent calls respect the cap).
    starting: Cell<usize>,
    live: RefCell<BTreeMap<u64, LiveWatch>>,
}

struct LiveWatch {
    _handle: WatchHandle,
    pump: tokio::task::AbortHandle,
}

impl Drop for LiveWatch {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["fs_watch"];

/// A path as the plugin can use it again: without Windows' `\\?\` verbatim prefix
/// (`\\?\C:\x` is `C:\x`, `\\?\UNC\server\share\x` is `\\server\share\x`).
pub(crate) fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_owned(),
        _ => text,
    }
}

struct Planned {
    request: WatchRequest,
    handler: Function,
    root: PathBuf,
}

fn plan(cx: &ApiContext, path: &Value, opts: &Value, handler: Value) -> Result<Planned, HostError> {
    let root = checked(cx, path, "h7.fs.watch", Access::Read)?;
    if !root.exists() {
        return Err(HostError::new(
            ErrorCode::NotFound,
            format!("{}: no such file or directory", display_path(&root)),
        ));
    }
    let opts = options(opts, "h7.fs.watch")?;
    let flag = |name: &str, default: bool| match field(&opts, name) {
        Value::Nil => Ok(default),
        Value::Boolean(b) => Ok(b),
        _ => Err(HostError::invalid_argument(format!(
            "h7.fs.watch: opts.{name} must be a boolean"
        ))),
    };
    let recursive = flag("recursive", true)?;
    let mut ignore: Vec<String> = if flag("ignore_defaults", true)? {
        DEFAULT_IGNORES.iter().map(|s| (*s).to_owned()).collect()
    } else {
        Vec::new()
    };
    match field(&opts, "ignore") {
        Value::Nil => {}
        Value::Table(list) => {
            // A hole would silently drop the patterns after it.
            if list.pairs::<Value, Value>().count() != list.raw_len() {
                return Err(HostError::invalid_argument(
                    "h7.fs.watch: opts.ignore is an array of glob strings, without holes",
                ));
            }
            for value in list.sequence_values::<Value>() {
                let pattern = text_arg(
                    &value.map_err(internal)?,
                    "h7.fs.watch: every ignore pattern",
                )?;
                if pattern.is_empty() || pattern.len() > IGNORE_PATTERN_BYTES {
                    return Err(HostError::invalid_argument(format!(
                        "h7.fs.watch: ignore patterns are 1 to {IGNORE_PATTERN_BYTES} bytes"
                    )));
                }
                ignore.push(pattern);
            }
            // Counted without the defaults, whether they are on or not.
            if list.raw_len() > WATCH_MAX_IGNORES {
                return Err(HostError::new(
                    ErrorCode::Limit,
                    format!("h7.fs.watch: at most {WATCH_MAX_IGNORES} ignore patterns"),
                ));
            }
        }
        _ => {
            return Err(HostError::invalid_argument(
                "h7.fs.watch: opts.ignore is an array of glob strings",
            ));
        }
    }
    let debounce = match field(&opts, "debounce_ms") {
        Value::Nil => WATCH_DEFAULT_DEBOUNCE,
        value => whole_number(&value)
            .map(Duration::from_millis)
            .filter(|d| *d >= WATCH_MIN_DEBOUNCE && *d <= WATCH_MAX_DEBOUNCE)
            .ok_or_else(|| {
                HostError::invalid_argument(format!(
                    "h7.fs.watch: opts.debounce_ms is a whole number from {} to {}",
                    WATCH_MIN_DEBOUNCE.as_millis(),
                    WATCH_MAX_DEBOUNCE.as_millis()
                ))
            })?,
    };
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(
            "h7.fs.watch(path, opts?, fn): fn must be a function",
        ));
    };
    let state = &cx.ext.watch;
    if state.live.borrow().len() + state.starting.get() >= MAX_WATCHES {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("at most {MAX_WATCHES} watches at once"),
        ));
    }
    state.starting.set(state.starting.get() + 1);
    Ok(Planned {
        request: WatchRequest {
            root: root.clone(),
            recursive,
            ignore,
            debounce,
            max_batch: WATCH_MAX_BATCH,
        },
        handler,
        root,
    })
}

/// Gives the slot `plan` took back, whichever way the start ends.
struct Starting(Rc<ApiContext>);

impl Drop for Starting {
    fn drop(&mut self) {
        let starting = &self.0.ext.watch.starting;
        starting.set(starting.get().saturating_sub(1));
    }
}

/// Drops what a symlink inside the tree leads out of the granted roots to.
fn granted(cx: &ApiContext, batch: WatchBatch) -> WatchBatch {
    let projects = project_roots(cx);
    let events = batch
        .events
        .into_iter()
        // A name that is not UTF-8 cannot reach Luau as it is, and a lossy copy would name
        // another file: such events are dropped.
        .filter(|event| match &event.kind {
            WatchKind::Renamed { from } => from.to_str().is_some(),
            _ => true,
        })
        .filter(|event| event.path.to_str().is_some())
        .filter(|event| match event.kind {
            // Gone: there is nothing to read through it any more.
            WatchKind::Removed => true,
            _ => cx
                .grants
                .fs(&display_path(&event.path), Access::Read, &projects)
                .is_ok(),
        })
        .collect();
    WatchBatch {
        events,
        overflow: batch.overflow,
    }
}

fn batch_args(lua: &Lua, batch: WatchBatch) -> mlua::Result<mlua::MultiValue> {
    let events = lua.create_table()?;
    for (i, event) in batch.events.iter().enumerate() {
        let entry = lua.create_table()?;
        let kind = match &event.kind {
            WatchKind::Created => "created",
            WatchKind::Modified => "modified",
            WatchKind::Removed => "removed",
            WatchKind::Renamed { from } => {
                entry.set("from", display_path(from))?;
                "renamed"
            }
        };
        entry.set("kind", kind)?;
        entry.set("path", display_path(&event.path))?;
        events.raw_set(i + 1, entry)?;
    }
    let info = lua.create_table()?;
    info.set("overflow", batch.overflow)?;
    (events, info).into_lua_multi(lua)
}

async fn pump(
    cx: Rc<ApiContext>,
    weak: WeakLua,
    mut rx: mpsc::Receiver<WatchBatch>,
    handler: Function,
) {
    while let Some(batch) = rx.recv().await {
        // A watch made by init.luau delivers once the load has finished.
        while cx.registry.borrow().open {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let batch = granted(&cx, batch);
        if batch.events.is_empty() && !batch.overflow {
            continue;
        }
        let alive = fire_with(&cx, &weak, &handler, WATCH_CALLBACK_BUDGET, move |lua| {
            batch_args(lua, batch)
        })
        .await;
        if !alive {
            return;
        }
    }
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "watch_start",
        host_async_reply(
            lua,
            move |lua, (path, opts, handler): (Value, Value, Value)| {
                let planned = plan(&c, &path, &opts, handler).map(|p| (p, Starting(Rc::clone(&c))));
                let (cx, weak, link) = (Rc::clone(&c), lua.weak(), c.link.clone());
                async move {
                    let (
                        Planned {
                            request,
                            handler,
                            root,
                        },
                        starting,
                    ) = planned?;
                    let link = link.ok_or_else(no_server)?;
                    let started =
                        AbortOnDrop(link.runtime.spawn(async move { Watcher::start(request) }))
                            .await
                            .map_err(internal)?;
                    let (handle, rx) = started.map_err(|error| {
                        HostError::new(
                            ErrorCode::Failed,
                            format!("h7.fs.watch {}: {error}", display_path(&root)),
                        )
                    })?;
                    let state = &cx.ext.watch;
                    let id = state.next_id.get() + 1;
                    state.next_id.set(id);
                    let pump = tokio::task::spawn_local(pump(Rc::clone(&cx), weak, rx, handler))
                        .abort_handle();
                    state.live.borrow_mut().insert(
                        id,
                        LiveWatch {
                            _handle: handle,
                            pump,
                        },
                    );
                    drop(starting);
                    Ok(id)
                }
            },
        )?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "watch_close",
        host_fn(lua, move |lua, id: Value| {
            if let Some(id) = whole_number(&id) {
                // Dropped outside the borrow: the handle's drop may take a moment.
                let gone = c.ext.watch.live.borrow_mut().remove(&id);
                drop(gone);
            }
            reply(lua, Ok::<(), HostError>(()))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use h7_protocol::plugin::PermissionSet;
    use h7_protocol::test_support::TempHome;

    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, TestState, on_plugin_thread, runtime};

    fn grants(root: &Path) -> Grants {
        let root = root.display().to_string();
        Grants::new(
            "test-plugin",
            Path::new("."),
            PermissionSet {
                fs_read: vec![root.clone()],
                fs_write: vec![root],
                ..PermissionSet::default()
            },
        )
    }

    fn run(grants: Grants, source: String) -> String {
        let rt = runtime();
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: Arc::new(RecordingActions::default()),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants, Some(link));
            let values = st
                .run(&source, Duration::from_secs(60))
                .await
                .unwrap_or_else(|e| panic!("{e:?}"));
            let _ = tx.send(values[0].to_string().unwrap().to_string());
        });
        rx.recv().unwrap()
    }

    /// Luau that waits (up to 15 s) until `got` holds an entry matching `pattern`.
    const POLL: &str = r#"
        local function wait_for(got, pattern)
            for _ = 1, 150 do
                for _, line in got do
                    if string.find(line, pattern) then return line end
                end
                h7.sleep(100)
            end
            return "none"
        end
    "#;

    #[test]
    fn changes_arrive_in_batches() {
        let _home = TempHome::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let out = run(
            grants(dir.path()),
            format!(
                r#"{POLL}
                local d = [[{}]]
                local got = {{}}
                local w = h7.fs.watch(d, {{ debounce_ms = 50 }}, function(events, info)
                    assert(type(info.overflow) == "boolean")
                    for _, e in events do table.insert(got, e.kind .. " " .. string.match(e.path, "[^/\\]+$")) end
                end)
                h7.sleep(500) -- FSEvents reports a moment after the watch starts
                h7.fs.write(d .. "/.git/HEAD", "x")
                h7.fs.write(d .. "/a.txt", "x")
                -- Anchored: h7.fs.write goes through a temporary file named after the target.
                local seen = wait_for(got, " a%.txt$")
                for _, line in got do assert(not string.find(line, "HEAD"), line) end
                w:close()
                w:close()
                return seen"#,
                dir.path().display()
            ),
        );
        // h7.fs.write renames a temporary file into place: paired as a rename where the OS
        // pairs them (Linux, Windows), a created (or, with sticky flags, modified) file on macOS.
        assert!(
            ["created a.txt", "renamed a.txt", "modified a.txt"].contains(&out.as_str()),
            "{out}"
        );
    }

    #[test]
    fn the_shorthand_and_close() {
        let _home = TempHome::new();
        let dir = tempfile::tempdir().unwrap();
        let out = run(
            grants(dir.path()),
            format!(
                r#"local d = [[{}]]
                local got = 0
                local w = h7.fs.watch(d, function() got += 1 end)
                w:close()
                h7.sleep(300)
                h7.fs.write(d .. "/b.txt", "x")
                h7.sleep(1000)
                return tostring(got)"#,
                dir.path().display()
            ),
        );
        assert_eq!(out, "0");
    }

    #[test]
    fn refusals_and_the_limit() {
        let _home = TempHome::new();
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let out = run(
            grants(dir.path()),
            format!(
                r#"local d, o = [[{}]], [[{}]]
                local out = {{}}
                local function code(...) local ok, e = pcall(h7.fs.watch, ...) return ok and "ok" or e.code end
                local f = function() end
                table.insert(out, code(o, f))
                table.insert(out, code(d .. "/missing", f))
                table.insert(out, code(d, {{ debounce_ms = 10 }}, f))
                table.insert(out, code(d, {{ debounce_ms = 6000 }}, f))
                table.insert(out, code(d, {{ ignore = "x" }}, f))
                table.insert(out, code(d, {{ ignore = {{ "" }} }}, f))
                table.insert(out, code(d, {{ ignore = {{ "a", nil, "b" }} }}, f))
                local many = {{}} for i = 1, 33 do many[i] = "p" .. i end
                table.insert(out, code(d, {{ ignore = many, ignore_defaults = false }}, f))
                table.insert(out, code(d, {{ recursive = "yes" }}, f))
                table.insert(out, code(d, {{}}, nil))
                local ws = {{}}
                for i = 1, 8 do ws[i] = h7.fs.watch(d, f) end
                table.insert(out, code(d, f))
                ws[1]:close()
                table.insert(out, code(d, f)) -- a slot is free again
                return table.concat(out, ",")"#,
                dir.path().display(),
                outside.path().display()
            ),
        );
        assert_eq!(
            out,
            "permission_denied,not_found,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,limit,invalid_argument,invalid_argument,limit,ok"
        );
    }

    #[test]
    fn the_feature_is_announced() {
        assert_eq!(super::FEATURES, ["fs_watch"]);
    }

    #[test]
    fn verbatim_prefixes_are_removed() {
        assert_eq!(
            super::display_path(Path::new(r"\\?\C:\work\a.txt")),
            r"C:\work\a.txt"
        );
        assert_eq!(
            super::display_path(Path::new(r"\\?\UNC\server\share\a.txt")),
            r"\\server\share\a.txt"
        );
        assert_eq!(super::display_path(Path::new("/work/a.txt")), "/work/a.txt");
    }
}
