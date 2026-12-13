//! `h7.fs`, `h7.exec`, `h7.after`, `h7.every` and `h7.status_changed`: what a plugin
//! reaches outside its sandbox, each call checked against the plugin's grants first.
//!
//! File I/O runs on the plugin thread's runtime through `spawn_blocking`. A program runs
//! on the server runtime inside an `AbortOnDrop`: when the calling job's budget ends or
//! the plugin stops, the future is dropped and the process tree is killed. A timer is a
//! `spawn_local` task of the plugin thread; it ends with the thread's `LocalSet`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use h7_protocol::paths;
use h7_server::exec::{
    self, EXEC_DEFAULT_TIMEOUT, EXEC_MAX_TIMEOUT, EXEC_OUTPUT_BYTES, EXEC_STDIN_BYTES, ExecOutput,
    ExecRequest,
};
use mlua::{Function, IntoLua, Lua, MultiValue, Table, Value, WeakLua};
use tokio::task::AbortHandle;
use tokio::time::MissedTickBehavior;

use super::sessions::{field, no_server, options, text_arg, whole_number};
use super::{ApiContext, host_async_reply, host_fn};
use crate::convert::to_lua;
use crate::error::{ErrorCode, HandlerError, HostError};
use crate::gate::Gate;
use crate::instance::{Fault, FaultCounter, panic_reason};
use crate::limits::{
    EXEC_MAX_CHILDREN, FS_MAX_BYTES, MAX_TIMERS, MIN_AFTER, MIN_EVERY, TIMER_BUDGET,
};
use crate::link::AbortOnDrop;
use crate::permissions::Access;
use crate::prelude::{self, reply};

/// The longest a timer may wait (keeps the arithmetic on instants far from overflow).
const MAX_TIMER: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What `h7.fs`, `h7.exec` and the timers of one plugin keep between calls.
#[derive(Default)]
pub struct SystemState {
    timers: RefCell<Timers>,
    exec_running: Cell<usize>,
    /// `h7.status_changed()`.
    pub(crate) status_dirty: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Where a failing timer callback is counted; `None` in unit tests of the API alone.
    pub(crate) faults: Option<Arc<FaultCounter>>,
}

impl SystemState {
    pub(crate) fn new(
        faults: Arc<FaultCounter>,
        status_dirty: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        SystemState {
            status_dirty,
            faults: Some(faults),
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct Timers {
    next_id: u64,
    live: HashMap<u64, Slot>,
    /// The prelude's `invoke`, which runs every plugin function.
    shim: Option<Function>,
}

enum Slot {
    /// Made while `init.luau` runs: starts when the load has finished.
    Pending(TimerSpec),
    Running(AbortHandle),
}

struct TimerSpec {
    period: Duration,
    repeat: bool,
    handler: Function,
}

pub(super) fn set_shim(cx: &ApiContext, shim: Function) {
    cx.system.timers.borrow_mut().shim = Some(shim);
}

/// Starts the timers `init.luau` made. Call it on the plugin thread, in its `LocalSet`,
/// once the registry has closed.
pub(crate) fn start_pending(cx: &Rc<ApiContext>, lua: &Lua) {
    let pending: Vec<u64> = cx
        .system
        .timers
        .borrow()
        .live
        .iter()
        .filter(|(_, slot)| matches!(slot, Slot::Pending(_)))
        .map(|(id, _)| *id)
        .collect();
    for id in pending {
        let slot = cx.system.timers.borrow_mut().live.remove(&id);
        if let Some(Slot::Pending(spec)) = slot {
            let handle = spawn_timer(cx, lua, id, spec);
            cx.system
                .timers
                .borrow_mut()
                .live
                .insert(id, Slot::Running(handle));
        }
    }
}

fn spawn_timer(cx: &Rc<ApiContext>, lua: &Lua, id: u64, spec: TimerSpec) -> AbortHandle {
    let (cx, weak) = (Rc::clone(cx), lua.weak());
    tokio::task::spawn_local(timer_task(cx, weak, id, spec)).abort_handle()
}

async fn timer_task(cx: Rc<ApiContext>, weak: WeakLua, id: u64, spec: TimerSpec) {
    let TimerSpec {
        period,
        repeat,
        handler,
    } = spec;
    if repeat {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        // A tick is skipped while the previous call still runs: the loop awaits the call.
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if !fire(&cx, &weak, &handler).await {
                return;
            }
        }
    } else {
        tokio::time::sleep(period).await;
        fire(&cx, &weak, &handler).await;
        cx.system.timers.borrow_mut().live.remove(&id);
    }
}

/// The prelude's `invoke`, once `api::install` has stored it: for plugin functions
/// called from host-spawned local tasks (timers, `h7.task`).
pub(crate) fn shim(cx: &ApiContext) -> Option<Function> {
    cx.system.timers.borrow().shim.clone()
}

/// Calls one timer callback; `false` when the state is gone or unusable.
async fn fire(cx: &Rc<ApiContext>, weak: &WeakLua, handler: &Function) -> bool {
    fire_with(cx, weak, handler, TIMER_BUDGET, |_| Ok(MultiValue::new())).await
}

/// Calls a plugin function from a local task the host spawned (timers, processes, watches), with
/// the arguments `args` makes. A raise, an overrun or arguments that cannot be made count a fault;
/// a panic stops the plugin. `false` when the state is gone or unusable (stop calling).
pub(crate) async fn fire_with(
    cx: &Rc<ApiContext>,
    weak: &WeakLua,
    handler: &Function,
    budget: Duration,
    args: impl FnOnce(&Lua) -> mlua::Result<MultiValue>,
) -> bool {
    let Some(lua) = weak.try_upgrade() else {
        return false;
    };
    let Some(gate) = Gate::of(&lua) else {
        return false;
    };
    let Some(shim) = cx.system.timers.borrow().shim.clone() else {
        return false;
    };
    let count = |fault: Fault| match &cx.system.faults {
        Some(faults) => faults.fault(&cx.name, &fault),
        None => tracing::warn!(plugin = %cx.name, %fault, "callback fault"),
    };
    let args = match args(&lua) {
        Ok(args) => args,
        // A full heap stays full until it is collected, as `prelude::invoke` does after one.
        Err(mlua::Error::MemoryError(_)) => {
            for _ in 0..2 {
                if let Err(error) = lua.gc_collect() {
                    tracing::warn!(plugin = %cx.name, %error, "cannot collect the heap");
                }
            }
            count(Fault::Memory);
            return true;
        }
        Err(error) => {
            count(Fault::Invalid(error.to_string()));
            return true;
        }
    };
    let deadline = Instant::now() + budget;
    let call = prelude::invoke(&lua, &gate, &shim, handler, args, deadline);
    let result = match AssertUnwindSafe(call).catch_unwind().await {
        Ok(result) => result,
        Err(payload) => {
            let reason = panic_reason(&*payload);
            tracing::error!(plugin = %cx.name, %reason, "a callback panicked; stopping the plugin");
            if let Some(faults) = &cx.system.faults {
                faults.stop(format!("panicked: {reason}"));
            }
            // Leaked, not dropped: a payload whose drop panics must not end the thread here.
            std::mem::forget(payload);
            return false;
        }
    };
    match result {
        Ok(_) => true,
        Err(HandlerError::Poisoned) => {
            if let Some(faults) = &cx.system.faults {
                faults.stop("a host function failed");
            }
            false
        }
        Err(error) => {
            count(Fault::from(error));
            true
        }
    }
}

fn timer_start(
    cx: &Rc<ApiContext>,
    lua: &Lua,
    ms: &Value,
    handler: Value,
    repeat: bool,
) -> Result<u64, HostError> {
    let (call, min) = if repeat {
        ("h7.every", MIN_EVERY)
    } else {
        ("h7.after", MIN_AFTER)
    };
    let period = whole_number(ms)
        .map(Duration::from_millis)
        .filter(|d| *d >= min && *d <= MAX_TIMER)
        .ok_or_else(|| {
            HostError::invalid_argument(format!(
                "{call}(ms, fn): ms is a whole number of milliseconds, at least {} and at most {}",
                min.as_millis(),
                MAX_TIMER.as_millis()
            ))
        })?;
    let Value::Function(handler) = handler else {
        return Err(HostError::invalid_argument(format!(
            "{call}(ms, fn): fn must be a function"
        )));
    };
    let spec = TimerSpec {
        period,
        repeat,
        handler,
    };
    let id = {
        let mut timers = cx.system.timers.borrow_mut();
        if timers.live.len() >= MAX_TIMERS {
            return Err(HostError::new(
                ErrorCode::Limit,
                format!("at most {MAX_TIMERS} timers at once"),
            ));
        }
        timers.next_id += 1;
        timers.next_id
    };
    if cx.registry.borrow().open {
        // `init.luau` is still running: the timer starts once it has finished.
        cx.system
            .timers
            .borrow_mut()
            .live
            .insert(id, Slot::Pending(spec));
    } else {
        let handle = spawn_timer(cx, lua, id, spec);
        cx.system
            .timers
            .borrow_mut()
            .live
            .insert(id, Slot::Running(handle));
    }
    Ok(id)
}

fn timer_cancel(cx: &ApiContext, id: &Value) {
    let Some(id) = whole_number(id) else {
        return;
    };
    let slot = cx.system.timers.borrow_mut().live.remove(&id);
    if let Some(Slot::Running(handle)) = slot {
        handle.abort();
    }
}

// ---- files ----------------------------------------------------------------

/// The bytes of a file, as a Luau string.
struct Bytes(Vec<u8>);

impl IntoLua for Bytes {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        lua.create_string(&self.0).map(Value::String)
    }
}

/// A directory listing, already as the JSON the plugin gets.
struct Listing(serde_json::Value);

impl IntoLua for Listing {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        to_lua(lua, &self.0)
    }
}

/// A working directory for a program the plugin runs: its data directory (made on demand) when
/// `value` is nil, else an existing directory.
pub(crate) fn plugin_cwd(cx: &ApiContext, value: &Value, call: &str) -> Result<PathBuf, HostError> {
    match value {
        Value::Nil => {
            let data = paths::plugin_data_dir(&cx.name);
            std::fs::create_dir_all(&data).map_err(|e| io_error(&data, e))?;
            Ok(data)
        }
        value => {
            let cwd = PathBuf::from(text_arg(value, &format!("{call}: opts.cwd"))?);
            if !cwd.exists() {
                return Err(HostError::new(
                    ErrorCode::NotFound,
                    format!("opts.cwd {} does not exist", cwd.display()),
                ));
            }
            if !cwd.is_dir() {
                return Err(HostError::invalid_argument(format!(
                    "opts.cwd {} is not a directory",
                    cwd.display()
                )));
            }
            Ok(cwd)
        }
    }
}

pub(crate) fn io_error(path: &Path, error: std::io::Error) -> HostError {
    let code = match error.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::NotFound,
        _ => ErrorCode::Internal,
    };
    HostError::new(code, format!("{}: {error}", path.display()))
}

pub(crate) fn internal(error: impl std::fmt::Display) -> HostError {
    HostError::new(ErrorCode::Internal, error.to_string())
}

/// The project roots of the open sessions, for the `{project}` grants.
pub(crate) fn project_roots(cx: &ApiContext) -> Vec<PathBuf> {
    let Some(link) = &cx.link else {
        return Vec::new();
    };
    link.actions
        .list()
        .iter()
        .filter_map(|session| link.actions.project_root(&session.id).ok())
        .collect()
}

pub(crate) fn checked(
    cx: &ApiContext,
    path: &Value,
    call: &str,
    access: Access,
) -> Result<PathBuf, HostError> {
    let path = text_arg(path, &format!("{call}(path): the path"))?;
    cx.grants.fs(&path, access, &project_roots(cx))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, HostError> + Send + 'static,
) -> Result<T, HostError> {
    tokio::task::spawn_blocking(work).await.map_err(internal)?
}

fn read_file(path: &Path) -> Result<Bytes, HostError> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| io_error(path, e))?;
    let meta = file.metadata().map_err(|e| io_error(path, e))?;
    if !meta.is_file() {
        return Err(HostError::invalid_argument(format!(
            "{}: not a regular file",
            path.display()
        )));
    }
    let too_large = || {
        HostError::new(
            ErrorCode::Limit,
            format!(
                "{}: more than {FS_MAX_BYTES} bytes (h7.fs.read refuses larger files)",
                path.display()
            ),
        )
    };
    if meta.len() > FS_MAX_BYTES as u64 {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(FS_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(path, e))?;
    if bytes.len() > FS_MAX_BYTES {
        return Err(too_large());
    }
    Ok(Bytes(bytes))
}

/// A temporary file beside `path`, renamed over it once written.
fn write_file(path: &Path, bytes: &[u8]) -> Result<(), HostError> {
    static UNIQUE: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let (Some(parent), Some(name)) = (path.parent(), name) else {
        return Err(HostError::invalid_argument(format!(
            "bad path {}",
            path.display()
        )));
    };
    let temp = parent.join(format!(
        ".{name}.h7-{}-{}.tmp",
        std::process::id(),
        UNIQUE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = std::fs::write(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(io_error(path, error));
    }
    Ok(())
}

fn list_dir(path: &Path) -> Result<Listing, HostError> {
    let mut entries: Vec<(String, &'static str)> = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|e| io_error(path, e))? {
        let entry = entry.map_err(|e| io_error(path, e))?;
        let file_type = entry.file_type().map_err(|e| io_error(path, e))?;
        // A link counts as what it points at.
        let file_type = if file_type.is_symlink() {
            std::fs::metadata(entry.path())
                .map(|m| m.file_type())
                .unwrap_or(file_type)
        } else {
            file_type
        };
        let kind = if file_type.is_dir() {
            "dir"
        } else if file_type.is_file() {
            "file"
        } else {
            "other"
        };
        entries.push((entry.file_name().to_string_lossy().into_owned(), kind));
    }
    entries.sort();
    let list: Vec<serde_json::Value> = entries
        .into_iter()
        .map(|(name, kind)| serde_json::json!({ "name": name, "kind": kind }))
        .collect();
    Ok(Listing(serde_json::Value::Array(list)))
}

// ---- programs -------------------------------------------------------------

/// One of the `EXEC_MAX_CHILDREN` slots; given back when dropped.
struct ExecSlot(Rc<ApiContext>);

impl Drop for ExecSlot {
    fn drop(&mut self) {
        let running = &self.0.system.exec_running;
        running.set(running.get().saturating_sub(1));
    }
}

struct ExecResult(ExecOutput);

impl IntoLua for ExecResult {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        let out = self.0;
        let table = lua.create_table()?;
        // `None` (killed, or ended by a signal) is nil.
        table.set("code", out.code)?;
        table.set("stdout", lua.create_string(&out.stdout)?)?;
        table.set("stderr", lua.create_string(&out.stderr)?)?;
        table.set("truncated", out.truncated)?;
        table.set("timed_out", out.timed_out)?;
        Ok(Value::Table(table))
    }
}

struct ExecPlan {
    request: ExecRequest,
    slot: ExecSlot,
}

fn exec_plan(
    cx: &Rc<ApiContext>,
    program: &Value,
    args: &Value,
    opts: &Value,
) -> Result<ExecPlan, HostError> {
    let program = text_arg(program, "h7.exec(program, args, opts): the program")?;
    let resolved = cx.grants.exec(&program)?;
    let args = match args {
        Value::Nil => Vec::new(),
        Value::Table(table) => {
            let mut list = Vec::new();
            for value in table.sequence_values::<Value>() {
                let value = value.map_err(internal)?;
                list.push(text_arg(&value, "h7.exec: every argument")?);
            }
            list
        }
        _ => {
            return Err(HostError::invalid_argument(
                "h7.exec(program, args, opts): args is an array of strings",
            ));
        }
    };
    let opts = options(opts, "h7.exec")?;
    let cwd = plugin_cwd(cx, &field(&opts, "cwd"), "h7.exec")?;
    let timeout = match field(&opts, "timeout") {
        Value::Nil => EXEC_DEFAULT_TIMEOUT,
        value => whole_number(&value)
            .map(Duration::from_millis)
            .filter(|t| !t.is_zero() && *t <= EXEC_MAX_TIMEOUT)
            .ok_or_else(|| {
                HostError::invalid_argument(format!(
                    "h7.exec: opts.timeout is a number of milliseconds, 1 to {}",
                    EXEC_MAX_TIMEOUT.as_millis()
                ))
            })?,
    };
    let stdin = match field(&opts, "stdin") {
        Value::Nil => None,
        value => {
            let text = text_arg(&value, "h7.exec: opts.stdin")?;
            if text.len() > EXEC_STDIN_BYTES {
                return Err(HostError::new(
                    ErrorCode::Limit,
                    format!("h7.exec: opts.stdin is at most {EXEC_STDIN_BYTES} bytes"),
                ));
            }
            Some(text)
        }
    };
    let running = &cx.system.exec_running;
    if running.get() >= EXEC_MAX_CHILDREN {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("at most {EXEC_MAX_CHILDREN} programs at once"),
        ));
    }
    running.set(running.get() + 1);
    Ok(ExecPlan {
        request: ExecRequest {
            program: resolved,
            args,
            cwd,
            stdin,
            timeout,
            output_limit: EXEC_OUTPUT_BYTES,
        },
        slot: ExecSlot(Rc::clone(cx)),
    })
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "fs_read",
        host_async_reply(lua, move |_lua, path: Value| {
            let path = checked(&c, &path, "h7.fs.read", Access::Read);
            async move {
                let path = path?;
                blocking(move || read_file(&path)).await
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "fs_write",
        host_async_reply(lua, move |_lua, (path, text): (Value, Value)| {
            let plan = (|| {
                let path = checked(&c, &path, "h7.fs.write", Access::Write)?;
                let Value::String(text) = &text else {
                    return Err(HostError::invalid_argument(
                        "h7.fs.write(path, text): the text must be a string",
                    ));
                };
                let bytes = text.as_bytes().to_vec();
                if bytes.len() > FS_MAX_BYTES {
                    return Err(HostError::new(
                        ErrorCode::Limit,
                        format!("h7.fs.write: at most {FS_MAX_BYTES} bytes"),
                    ));
                }
                Ok((path, bytes))
            })();
            async move {
                let (path, bytes) = plan?;
                blocking(move || write_file(&path, &bytes)).await
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "fs_list",
        host_async_reply(lua, move |_lua, path: Value| {
            let path = checked(&c, &path, "h7.fs.list", Access::Read);
            async move {
                let path = path?;
                blocking(move || list_dir(&path)).await
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "fs_exists",
        host_async_reply(lua, move |_lua, path: Value| {
            let path = checked(&c, &path, "h7.fs.exists", Access::Read);
            async move {
                let path = match path {
                    Ok(path) => path,
                    // A missing parent: the file is not there either.
                    Err(error) if error.code == ErrorCode::NotFound => return Ok(false),
                    Err(error) => return Err(error),
                };
                blocking(move || Ok(path.exists())).await
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "exec",
        host_async_reply(
            lua,
            move |_lua, (program, args, opts): (Value, Value, Value)| {
                let plan = exec_plan(&c, &program, &args, &opts);
                let link = c.link.clone();
                async move {
                    let ExecPlan { request, slot } = plan?;
                    let link = link.ok_or_else(no_server)?;
                    let program = request.program.clone();
                    let task = AbortOnDrop(link.runtime.spawn(exec::run(request)));
                    let result = task.await;
                    drop(slot);
                    match result {
                        Ok(Ok(output)) => Ok(ExecResult(output)),
                        Ok(Err(error)) => Err(io_error(&program, error)),
                        Err(error) => Err(internal(error)),
                    }
                }
            },
        )?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "timer_after",
        host_fn(lua, move |lua, (ms, handler): (Value, Value)| {
            reply(lua, timer_start(&c, lua, &ms, handler, false))
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "timer_every",
        host_fn(lua, move |lua, (ms, handler): (Value, Value)| {
            reply(lua, timer_start(&c, lua, &ms, handler, true))
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "timer_cancel",
        host_fn(lua, move |_, id: Value| {
            timer_cancel(&c, &id);
            Ok(())
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "status_changed",
        host_fn(lua, move |lua, (): ()| {
            if let Some(dirty) = &c.system.status_dirty {
                dirty();
            }
            reply(lua, Ok::<(), HostError>(()))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::plugin::PermissionSet;
    use h7_protocol::test_support::TempHome;

    use super::*;
    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, TestState, echo_lines, on_plugin_thread, runtime};

    fn grants(fs_read: &[&str], fs_write: &[&str], exec: &[&str]) -> Grants {
        let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        Grants::new(
            "test-plugin",
            Path::new("."),
            PermissionSet {
                fs_read: own(fs_read),
                fs_write: own(fs_write),
                exec: own(exec),
                ..PermissionSet::default()
            },
        )
    }

    /// Runs `source` (which returns one string) with a link to the test runtime.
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
                .run(&source, Duration::from_secs(30))
                .await
                .unwrap_or_else(|e| panic!("{e:?}"));
            let _ = tx.send(values[0].to_string().unwrap().to_string());
        });
        rx.recv().unwrap()
    }

    #[test]
    fn fs_round_trip_inside_data() {
        let _home = TempHome::new();
        let data = paths::plugin_data_dir("test-plugin");
        let out = run(
            grants(&[], &["{data}"], &[]),
            format!(
                r#"local d = [[{}]]
                local out = {{}}
                table.insert(out, tostring(h7.fs.exists(d .. "/x.txt")))
                h7.fs.write(d .. "/x.txt", "one")
                h7.fs.write(d .. "/x.txt", "two")
                table.insert(out, h7.fs.read(d .. "/x.txt"))
                table.insert(out, tostring(h7.fs.exists(d .. "/x.txt")))
                for _, e in h7.fs.list(d) do table.insert(out, e.name .. ":" .. e.kind) end
                local ok, e = pcall(h7.fs.write, d .. "/x.txt", string.rep("x", 8 * 1024 * 1024 + 1))
                table.insert(out, e.code)
                ok, e = pcall(h7.fs.write, d .. "/nodir/f.txt", "x")
                table.insert(out, e.code)
                ok, e = pcall(h7.fs.read, d .. "/missing.txt")
                table.insert(out, e.code)
                return table.concat(out, ",")"#,
                data.display()
            ),
        );
        // No temporary file is left beside x.txt.
        assert_eq!(out, "false,two,true,x.txt:file,limit,not_found,not_found");
    }

    #[test]
    fn fs_outside_grants_is_denied() {
        let _home = TempHome::new();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("secret.txt");
        std::fs::write(&file, "keep").unwrap();
        let out = run(
            grants(&["{data}"], &["{data}"], &[]),
            format!(
                r#"local f = [[{}]]
                local out = {{}}
                for _, call in {{ h7.fs.read, h7.fs.exists, h7.fs.list }} do
                    local ok, e = pcall(call, f)
                    table.insert(out, e.code)
                end
                local ok, e = pcall(h7.fs.write, f, "changed")
                table.insert(out, e.code)
                return table.concat(out, ",")"#,
                file.display()
            ),
        );
        assert_eq!(
            out,
            "permission_denied,permission_denied,permission_denied,permission_denied"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    }

    #[test]
    fn exec_runs_a_granted_program() {
        let _home = TempHome::new();
        let out = run(
            grants(&[], &[], &["git"]),
            r#"local r = h7.exec("git", { "--version" })
               return r.code .. "|" .. string.sub(r.stdout, 1, 11) .. "|" .. tostring(r.timed_out) .. tostring(r.truncated)"#
                .to_owned(),
        );
        assert_eq!(out, "0|git version|falsefalse");
    }

    #[test]
    fn exec_refuses_ungranted_and_bad_options() {
        let _home = TempHome::new();
        let missing = std::env::temp_dir().join("h7-no-such-dir-for-exec");
        let out = run(
            grants(&[], &[], &["git"]),
            format!(
                r#"local out = {{}}
                local function code(...) local ok, e = pcall(h7.exec, ...) return ok and "ok" or e.code end
                table.insert(out, code("curl", {{}}))
                table.insert(out, code("git", "x"))
                table.insert(out, code("git", {{ 1 }}))
                table.insert(out, code("git", {{ "--version" }}, {{ timeout = 0 }}))
                table.insert(out, code("git", {{ "--version" }}, {{ timeout = 600001 }}))
                table.insert(out, code("git", {{ "--version" }}, {{ stdin = 5 }}))
                table.insert(out, code("git", {{ "--version" }}, {{ cwd = [[{}]] }}))
                return table.concat(out, ",")"#,
                missing.display()
            ),
        );
        assert_eq!(
            out,
            "permission_denied,invalid_argument,invalid_argument,invalid_argument,invalid_argument,invalid_argument,not_found"
        );
    }

    #[test]
    fn exec_is_killed_with_the_budget() {
        let _home = TempHome::new();
        let program = echo_lines().display().to_string();
        let beats = tempfile::tempdir().unwrap();
        let beat = beats.path().join("beat");
        let rt = runtime();
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: Arc::new(RecordingActions::default()),
        };
        let source = format!(
            r#"return h7.exec([[{}]], {{ [[{}]] }}, {{ stdin = "spawn-child\n", timeout = 10000 }}).stdout"#,
            program,
            beat.display()
        );
        let probe = beat.clone();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&[], &[], &[&program]), Some(link));
            let result = st.run(&source, Duration::from_millis(400)).await;
            assert!(
                matches!(result, Err(crate::error::HandlerError::Budget)),
                "{result:?}"
            );
            let size = || std::fs::metadata(&probe).map(|m| m.len()).unwrap_or(0);
            // The child ran (it beats every 50 ms) and is dead within 3 s of the budget.
            assert!(size() > 0, "the program never started");
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let before = size();
                tokio::time::sleep(Duration::from_millis(300)).await;
                if size() == before {
                    break;
                }
                assert!(Instant::now() < deadline, "the program is still running");
            }
        });
    }

    #[test]
    fn exec_children_are_limited() {
        let _home = TempHome::new();
        let program = echo_lines().display().to_string();
        let rt = runtime();
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions: Arc::new(RecordingActions::default()),
        };
        let source = format!(
            r#"local ok, e = pcall(h7.exec, [[{program}]], {{ "--sleep", "1" }})
               return ok and "ok" or e.code"#
        );
        let (tx, rx) = std::sync::mpsc::channel();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&[], &[], &[&program]), Some(link));
            let calls = (0..9).map(|_| st.run(&source, Duration::from_secs(30)));
            let results = futures_util::future::join_all(calls).await;
            let words: Vec<String> = results
                .into_iter()
                .map(|r| r.unwrap()[0].to_string().unwrap().to_string())
                .collect();
            let _ = tx.send(words);
        });
        let words = rx.recv().unwrap();
        assert_eq!(
            words.iter().filter(|w| *w == "limit").count(),
            1,
            "{words:?}"
        );
        assert_eq!(words.iter().filter(|w| *w == "ok").count(), 8, "{words:?}");
    }
}
