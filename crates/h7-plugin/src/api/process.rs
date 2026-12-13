//! `h7.process.spawn`: a program kept running for the plugin, its output streamed to callbacks
//! on the plugin thread, its stdin open for writing (Task 8).
//!
//! The program runs on the server runtime (`h7_server::child`). On the plugin thread one local
//! task per process (the driver) pulls output items and calls `stdout` / `stderr` one at a time
//! per stream. It pulls the next item only once the call has returned, so a slow callback slows
//! the reader, which stops reading the pipe, which blocks the program. Once both streams have
//! ended and the program has exited, `exit` runs and `wait` returns. A process is a whole tree;
//! it is killed by `kill()`, when the plugin stops (the driver and this state are dropped with the
//! plugin thread, and the last `ChildHandle` with them) and when the server shuts down (plugins
//! stop first).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use h7_server::child::{
    self, ChildExit, ChildHandle, ChildOutput, ChildRequest, OutputItem, StreamMode,
};
use mlua::{Function, IntoLua, IntoLuaMulti, Lua, Table, Value, WeakLua};
use tokio::sync::{mpsc, watch};

use super::sessions::{field, no_server, options, text_arg};
use super::system::{fire_with, internal, plugin_cwd};
use super::{ApiContext, host_async_reply, host_fn};
use crate::error::{ErrorCode, HostError};
use crate::limits::{
    MAX_PROCESSES, PROCESS_CALLBACK_BUDGET, PROCESS_CHUNK_BYTES, PROCESS_LINE_BYTES, PROCESS_QUEUE,
    PROCESS_WRITE_BYTES,
};
use crate::link::{AbortOnDrop, SessionLink};
use crate::prelude::reply;

/// Finished processes kept for `wait` and `running`; older ones are forgotten.
const FINISHED_KEPT: usize = 64;

/// What `h7.process` keeps for one plugin state.
#[derive(Default)]
pub struct ProcessState {
    next_id: Cell<u64>,
    /// Spawns between their check and their entry (so concurrent spawns respect the cap).
    starting: Cell<usize>,
    live: RefCell<BTreeMap<u64, Live>>,
}

struct Live {
    child: Arc<ChildHandle>,
    /// `Some` once both streams were delivered, the program exited and `exit` ran.
    done: watch::Receiver<Option<ChildExit>>,
    driver: tokio::task::AbortHandle,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.driver.abort();
        self.child.kill();
    }
}

impl ProcessState {
    fn running(&self) -> usize {
        self.starting.get()
            + self
                .live
                .borrow()
                .values()
                .filter(|l| l.done.borrow().is_none())
                .count()
    }

    fn forget_old(&self) {
        let mut live = self.live.borrow_mut();
        let finished: Vec<u64> = live
            .iter()
            .filter(|(_, l)| l.done.borrow().is_some())
            .map(|(id, _)| *id)
            .collect();
        for id in finished
            .iter()
            .take(finished.len().saturating_sub(FINISHED_KEPT))
        {
            live.remove(id);
        }
    }

    fn child(&self, id: &Value) -> Result<Arc<ChildHandle>, HostError> {
        let id = super::sessions::whole_number(id)
            .ok_or_else(|| HostError::invalid_argument("h7.process: not a process handle"))?;
        self.live
            .borrow()
            .get(&id)
            .map(|l| Arc::clone(&l.child))
            .ok_or_else(|| HostError::new(ErrorCode::NotFound, format!("no process {id}")))
    }
}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["process"];

struct Callbacks {
    stdout: Option<Function>,
    stderr: Option<Function>,
    exit: Option<Function>,
}

/// One `{ code, killed }`.
struct ExitResult(ChildExit);

impl IntoLua for ExitResult {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        let table = lua.create_table()?;
        table.set("code", self.0.code)?;
        table.set("killed", self.0.killed)?;
        Ok(Value::Table(table))
    }
}

/// `PATH` and the dynamic loaders' variables (every `LD_*` on Linux and the BSDs, every `DYLD_*`
/// on macOS) would change what the granted program loads or
/// runs; nobody approved that. Compared without case (Windows names have none).
fn env_refused(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper == "PATH" || upper.starts_with("LD_") || upper.starts_with("DYLD_")
}

fn callback(spec: &Option<Table>, name: &str) -> Result<Option<Function>, HostError> {
    match field(spec, name) {
        Value::Nil => Ok(None),
        Value::Function(f) => Ok(Some(f)),
        _ => Err(HostError::invalid_argument(format!(
            "h7.process.spawn: spec.{name} must be a function"
        ))),
    }
}

/// Checks the spec and takes a slot; the request to run and the callbacks.
fn plan(cx: &ApiContext, spec: &Value) -> Result<(ChildRequest, Callbacks), HostError> {
    if cx.registry.borrow().open {
        return Err(HostError::invalid_argument(
            "h7.process.spawn: not while the plugin loads; start processes from a command, a timer, a task or a hook",
        ));
    }
    let Value::Table(_) = spec else {
        return Err(HostError::invalid_argument(
            "h7.process.spawn(spec): spec is a table { cmd, args, cwd, env, mode, stdout, stderr, exit }",
        ));
    };
    let spec = options(spec, "h7.process.spawn")?;
    let cmd = text_arg(&field(&spec, "cmd"), "h7.process.spawn: spec.cmd")?;
    let program = cx.grants.exec(&cmd)?;
    let args = match field(&spec, "args") {
        Value::Nil => Vec::new(),
        Value::Table(list) => {
            // A hole would silently drop what follows it.
            if list.pairs::<Value, Value>().count() != list.raw_len() {
                return Err(HostError::invalid_argument(
                    "h7.process.spawn: spec.args is an array of strings, without holes",
                ));
            }
            let mut args = Vec::new();
            for value in list.sequence_values::<Value>() {
                args.push(text_arg(
                    &value.map_err(internal)?,
                    "h7.process.spawn: every argument",
                )?);
            }
            args
        }
        _ => {
            return Err(HostError::invalid_argument(
                "h7.process.spawn: spec.args is an array of strings",
            ));
        }
    };
    let cwd = plugin_cwd(cx, &field(&spec, "cwd"), "h7.process.spawn")?;
    let mut env = Vec::new();
    match field(&spec, "env") {
        Value::Nil => {}
        Value::Table(table) => {
            for pair in table.pairs::<Value, Value>() {
                let (name, value) = pair.map_err(internal)?;
                let name = text_arg(&name, "h7.process.spawn: an env name")?;
                let value = text_arg(&value, &format!("h7.process.spawn: env.{name}"))?;
                if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                    return Err(HostError::invalid_argument(format!(
                        "h7.process.spawn: env.{name} is not a valid variable"
                    )));
                }
                if env_refused(&name) {
                    return Err(HostError::invalid_argument(format!(
                        "h7.process.spawn: env.{name} cannot be set (PATH, LD_* and DYLD_* change what the granted program runs)"
                    )));
                }
                env.push((name, value));
            }
        }
        _ => {
            return Err(HostError::invalid_argument(
                "h7.process.spawn: spec.env is a table of strings",
            ));
        }
    }
    let mode = match field(&spec, "mode") {
        Value::Nil => StreamMode::Lines,
        value => match text_arg(&value, "h7.process.spawn: spec.mode")?.as_str() {
            "lines" => StreamMode::Lines,
            "raw" => StreamMode::Raw,
            other => {
                return Err(HostError::invalid_argument(format!(
                    "h7.process.spawn: spec.mode is \"lines\" or \"raw\", not {other:?}"
                )));
            }
        },
    };
    let calls = Callbacks {
        stdout: callback(&spec, "stdout")?,
        stderr: callback(&spec, "stderr")?,
        exit: callback(&spec, "exit")?,
    };
    let state = &cx.ext.process;
    if state.running() >= MAX_PROCESSES {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("at most {MAX_PROCESSES} processes at once"),
        ));
    }
    state.starting.set(state.starting.get() + 1);
    Ok((
        ChildRequest {
            program,
            args,
            cwd,
            env,
            mode,
            line_bytes: PROCESS_LINE_BYTES,
            chunk_bytes: PROCESS_CHUNK_BYTES,
            queue: PROCESS_QUEUE,
        },
        calls,
    ))
}

/// Gives the slot `plan` took back, whichever way the spawn ends.
struct Starting(Rc<ApiContext>);

impl Drop for Starting {
    fn drop(&mut self) {
        let starting = &self.0.ext.process.starting;
        starting.set(starting.get().saturating_sub(1));
    }
}

async fn pump(
    cx: &Rc<ApiContext>,
    weak: &WeakLua,
    mut rx: mpsc::Receiver<OutputItem>,
    handler: Option<&Function>,
    stream: &'static str,
) {
    while let Some(item) = rx.recv().await {
        let Some(handler) = handler else {
            continue; // nobody listens: read and dropped, so the program never blocks on it
        };
        let alive = fire_with(cx, weak, handler, PROCESS_CALLBACK_BUDGET, move |lua| {
            let info = lua.create_table()?;
            info.set("stream", stream)?;
            info.set("partial", item.partial)?;
            (lua.create_string(&item.data)?, info).into_lua_multi(lua)
        })
        .await;
        if !alive {
            return; // the state is gone: dropping `rx` stops the reader
        }
    }
}

async fn drive(
    cx: Rc<ApiContext>,
    weak: WeakLua,
    link: SessionLink,
    child: Arc<ChildHandle>,
    output: ChildOutput,
    calls: Callbacks,
    done: watch::Sender<Option<ChildExit>>,
) {
    let ChildOutput { stdout, stderr } = output;
    futures_util::future::join(
        pump(&cx, &weak, stdout, calls.stdout.as_ref(), "stdout"),
        pump(&cx, &weak, stderr, calls.stderr.as_ref(), "stderr"),
    )
    .await;
    let waiter = Arc::clone(&child);
    let exit = match AbortOnDrop(link.runtime.spawn(async move { waiter.wait().await })).await {
        Ok(exit) => exit,
        Err(_) => ChildExit {
            code: None,
            killed: true,
        },
    };
    if let Some(handler) = &calls.exit {
        fire_with(&cx, &weak, handler, PROCESS_CALLBACK_BUDGET, move |lua| {
            ExitResult(exit).into_lua_multi(lua)
        })
        .await;
    }
    let _ = done.send(Some(exit));
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "process_spawn",
        host_async_reply(lua, move |lua, spec: Value| {
            let planned = plan(&c, &spec).map(|plan| (plan, Starting(Rc::clone(&c))));
            let (cx, weak, link) = (Rc::clone(&c), lua.weak(), c.link.clone());
            async move {
                let ((request, calls), starting) = planned?;
                let link = link.ok_or_else(no_server)?;
                let program = request.program.clone();
                let spawned = AbortOnDrop(link.runtime.spawn(async move { child::spawn(request) }))
                    .await
                    .map_err(internal)?;
                let (child, output) = spawned.map_err(|e| super::system::io_error(&program, e))?;
                let child = Arc::new(child);
                let pid = child.pid();
                let (done_tx, done) = watch::channel(None);
                let state = &cx.ext.process;
                let id = state.next_id.get() + 1;
                state.next_id.set(id);
                let driver = tokio::task::spawn_local(drive(
                    Rc::clone(&cx),
                    weak,
                    link,
                    Arc::clone(&child),
                    output,
                    calls,
                    done_tx,
                ))
                .abort_handle();
                state.live.borrow_mut().insert(
                    id,
                    Live {
                        child,
                        done,
                        driver,
                    },
                );
                drop(starting);
                state.forget_old();
                Ok((id, pid))
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "process_write",
        host_async_reply(lua, move |_lua, (id, data): (Value, Value)| {
            let plan = (|| {
                let child = c.ext.process.child(&id)?;
                let Value::String(data) = &data else {
                    return Err(HostError::invalid_argument(
                        "handle:write(data): data must be a string",
                    ));
                };
                let bytes = data.as_bytes().to_vec();
                if bytes.len() > PROCESS_WRITE_BYTES {
                    return Err(HostError::new(
                        ErrorCode::Limit,
                        format!("handle:write: at most {PROCESS_WRITE_BYTES} bytes at a time"),
                    ));
                }
                Ok((child, bytes))
            })();
            let link = c.link.clone();
            async move {
                let (child, bytes) = plan?;
                let link = link.ok_or_else(no_server)?;
                let written =
                    AbortOnDrop(link.runtime.spawn(async move { child.write(&bytes).await }))
                        .await
                        .map_err(internal)?;
                written.map_err(|error| match error.kind() {
                    std::io::ErrorKind::BrokenPipe => {
                        HostError::new(ErrorCode::Exited, "the process's stdin is closed")
                    }
                    _ => internal(error),
                })
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "process_close_stdin",
        host_async_reply(lua, move |_lua, id: Value| {
            let child = c.ext.process.child(&id);
            let link = c.link.clone();
            async move {
                let child = child?;
                let link = link.ok_or_else(no_server)?;
                AbortOnDrop(link.runtime.spawn(async move { child.close_stdin().await }))
                    .await
                    .map_err(internal)
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "process_kill",
        host_fn(lua, move |lua, id: Value| {
            // Killing what is already gone is harmless.
            if let Ok(child) = c.ext.process.child(&id) {
                child.kill();
            }
            reply(lua, Ok::<(), HostError>(()))
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "process_running",
        host_fn(lua, move |lua, id: Value| {
            let running = c
                .ext
                .process
                .child(&id)
                .map(|_| {
                    let id = super::sessions::whole_number(&id).unwrap_or_default();
                    c.ext
                        .process
                        .live
                        .borrow()
                        .get(&id)
                        .is_some_and(|l| l.done.borrow().is_none())
                })
                .unwrap_or(false);
            reply(lua, Ok::<bool, HostError>(running))
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "process_wait",
        host_async_reply(lua, move |_lua, id: Value| {
            let done = c.ext.process.child(&id).and_then(|_| {
                let id = super::sessions::whole_number(&id).unwrap_or_default();
                c.ext
                    .process
                    .live
                    .borrow()
                    .get(&id)
                    .map(|l| l.done.clone())
                    .ok_or_else(|| HostError::new(ErrorCode::NotFound, format!("no process {id}")))
            });
            async move {
                let mut done = done?;
                let exit = match done.wait_for(Option::is_some).await {
                    Ok(value) => value.unwrap_or(ChildExit {
                        code: None,
                        killed: true,
                    }),
                    Err(_) => ChildExit {
                        code: None,
                        killed: true,
                    },
                };
                Ok(ExitResult(exit))
            }
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use h7_protocol::plugin::PermissionSet;
    use h7_protocol::test_support::TempHome;

    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, TestState, echo_lines, on_plugin_thread, runtime};

    fn grants(exec: &[&str]) -> Grants {
        Grants::new(
            "test-plugin",
            Path::new("."),
            PermissionSet {
                exec: exec.iter().map(|s| (*s).to_owned()).collect(),
                ..PermissionSet::default()
            },
        )
    }

    fn program() -> String {
        echo_lines().display().to_string()
    }

    /// Runs `source` (which returns one string) with the server runtime linked; `load` opens the
    /// registry first, as while `init.luau` runs.
    fn run_with(source: String, load: bool) -> String {
        let rt = runtime();
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: Arc::new(RecordingActions::default()),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let exec = program();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&[&exec]), Some(link));
            if load {
                st.open_registry();
            }
            let values = st
                .run(&source, Duration::from_secs(30))
                .await
                .unwrap_or_else(|e| panic!("{e:?}"));
            let _ = tx.send(values[0].to_string().unwrap().to_string());
        });
        rx.recv().unwrap()
    }

    fn run(source: String) -> String {
        run_with(source, false)
    }

    #[test]
    fn lines_stdin_and_the_exit() {
        let _home = TempHome::new();
        let out = run(format!(
            r#"local lines, errs, exited = {{}}, {{}}, nil
            local p = h7.process.spawn({{
                cmd = [[{}]],
                stdout = function(line, info) table.insert(lines, line .. (info.partial and "+" or "")) end,
                stderr = function(line, info) table.insert(errs, info.stream .. ":" .. line) end,
                exit = function(r) exited = r end,
            }})
            assert(type(p.pid) == "number" and p:running())
            p:write("hello\nstderr oops\nquit\n")
            local r = p:wait()
            return table.concat(lines, "|") .. "/" .. table.concat(errs, "|") .. "/"
                .. tostring(r.code) .. tostring(r.killed) .. "/" .. tostring(exited.code) .. "/" .. tostring(p:running())"#,
            program()
        ));
        assert_eq!(
            out,
            r#"{"ready":true}|hello|stderr oops|quit/stderr:oops/3false/3/false"#
        );
    }

    #[test]
    fn raw_mode_close_stdin_and_kill() {
        let _home = TempHome::new();
        let out = run(format!(
            r#"local chunks = {{}}
            local p = h7.process.spawn({{ cmd = [[{0}]], mode = "raw", stdout = function(data) table.insert(chunks, data) end }})
            p:write("burst 3\n")
            local r = p:wait()
            local text = table.concat(chunks)
            local q = h7.process.spawn({{ cmd = [[{0}]] }})
            q:write("one\n")
            q:close_stdin()
            local r2 = q:wait()
            local ok, e = pcall(q.write, q, "two\n")
            local k = h7.process.spawn({{ cmd = [[{0}]] }})
            k:kill()
            local r3 = k:wait()
            return tostring(string.find(text, "line 2", 1, true) ~= nil) .. "," .. r.code .. "," .. r2.code
                .. "," .. e.code .. "," .. tostring(r3.code) .. "," .. tostring(r3.killed)"#,
            program()
        ));
        assert_eq!(out, "true,0,0,exited,nil,true");
    }

    #[test]
    fn refusals() {
        let _home = TempHome::new();
        let out = run(format!(
            r#"local out = {{}}
            local function code(spec) local ok, e = pcall(h7.process.spawn, spec) return ok and "ok" or e.code end
            table.insert(out, code({{ cmd = "curl" }}))
            table.insert(out, code("not a table"))
            table.insert(out, code({{ cmd = [[{0}]], env = {{ PATH = "/tmp" }} }}))
            table.insert(out, code({{ cmd = [[{0}]], env = {{ ld_preload = "x.so" }} }}))
            table.insert(out, code({{ cmd = [[{0}]], env = {{ DYLD_INSERT_LIBRARIES = "x" }} }}))
            table.insert(out, code({{ cmd = [[{0}]], env = {{ LD_AUDIT = "x.so" }} }}))
            table.insert(out, code({{ cmd = [[{0}]], env = {{ A = 1 }} }}))
            table.insert(out, code({{ cmd = [[{0}]], mode = "words" }}))
            table.insert(out, code({{ cmd = [[{0}]], stdout = "print" }}))
            table.insert(out, code({{ cmd = [[{0}]], args = {{ 1 }} }}))
            table.insert(out, code({{ cmd = [[{0}]], args = {{ "a", nil, "c" }} }}))
            local p = h7.process.spawn({{ cmd = [[{0}]] }})
            local ok, e = pcall(p.write, p, string.rep("x", 1024 * 1024 + 1))
            table.insert(out, e.code)
            p:kill()
            return table.concat(out, ",")"#,
            program()
        ));
        assert_eq!(
            out,
            "permission_denied,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,limit"
        );
    }

    #[test]
    fn at_most_four_at_once() {
        let _home = TempHome::new();
        let out = run(format!(
            r#"local ps = {{}}
            for i = 1, 4 do ps[i] = h7.process.spawn({{ cmd = [[{0}]] }}) end
            local ok, e = pcall(h7.process.spawn, {{ cmd = [[{0}]] }})
            ps[1]:kill()
            ps[1]:wait()
            local again = h7.process.spawn({{ cmd = [[{0}]] }}) -- a slot is free again
            for i = 2, 4 do ps[i]:kill() end
            again:kill()
            return e.code"#,
            program()
        ));
        assert_eq!(out, "limit");
    }

    #[test]
    fn not_while_the_plugin_loads() {
        let _home = TempHome::new();
        let out = run_with(
            format!(
                r#"local ok, e = pcall(h7.process.spawn, {{ cmd = [[{}]] }}) return e.code"#,
                program()
            ),
            true,
        );
        assert_eq!(out, "invalid_argument");
    }

    #[test]
    fn a_slow_callback_holds_the_program_back() {
        let _home = TempHome::new();
        let out = run(format!(
            r#"local n = 0
            local p = h7.process.spawn({{ cmd = [[{}]], stdout = function()
                n += 1
                if n == 1 then h7.sleep(1000) end
            end }})
            p:write("burst 20000\n")
            h7.sleep(400)
            local held = p:running() -- 20000 lines do not fit in the queue and the pipe
            p:wait()
            return tostring(held) .. "," .. n"#,
            program()
        ));
        // The ready line, the echo, 20000 lines: none lost.
        assert_eq!(out, "true,20002");
    }

    #[test]
    fn a_stopped_plugin_takes_its_processes_with_it() {
        let _home = TempHome::new();
        let beats = tempfile::tempdir().unwrap();
        let beat = beats.path().join("beat");
        let rt = runtime();
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: Arc::new(RecordingActions::default()),
        };
        let source = format!(
            r#"h7.process.spawn({{ cmd = [[{}]], args = {{ [[{}]] }} }}) h7.sleep(300) return "started""#,
            program(),
            beat.display()
        );
        let exec = program();
        // The thread, its LocalSet and the state end here, as when a plugin stops.
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&[&exec]), Some(link));
            st.run(&source, Duration::from_secs(10)).await.unwrap();
        });
        let size = || std::fs::metadata(&beat).map(|m| m.len()).unwrap_or(0);
        assert!(size() > 0, "the program never started");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let before = size();
            std::thread::sleep(Duration::from_millis(300));
            if size() == before {
                break;
            }
            assert!(Instant::now() < deadline, "the program outlived its plugin");
        }
    }

    #[test]
    fn the_feature_is_announced() {
        assert_eq!(super::FEATURES, ["process"]);
    }
}
