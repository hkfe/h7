//! The host side of the plugin API: builds the `raw` table of host functions
//! the prelude turns into the public `h7` table.
//!
//! Every host function is made by [`host_fn`] or [`host_async_fn`], never by
//! `Lua::create_function` directly: they are what keeps a panic of the host
//! out of the plugin's reach.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use futures_util::FutureExt;
use mlua::{FromLuaMulti, Function, IntoLuaMulti, Lua, MultiValue, Table, Thread};

use h7_server::memory::MemoryError;
use h7_server::plugins::CoreError;
use h7_server::session::SessionError;

use crate::error::{ErrorCode, HostError};
use crate::gate::{Gate, PANIC_MESSAGE};
use crate::link::SessionLink;
use crate::permissions::Grants;
use crate::prelude::{self, Prelude, reply};
use crate::registry::Registry;

pub mod basics;
pub(crate) mod ctx;
pub mod features;
pub(crate) mod glue;
pub mod http;
pub mod input;
pub mod job;
pub mod memory;
pub mod os;
pub mod peers;
pub mod process;
pub mod register;
pub mod sessions;
pub mod settings;
pub mod system;
pub mod task;
pub mod text;
pub(crate) mod theme;
pub mod tunnel;
pub(crate) mod ui;
pub mod watch;

/// What the M10 modules keep for one plugin state, one field each.
#[derive(Default)]
pub struct ApiExt {
    pub http: http::HttpState,
    pub process: process::ProcessState,
    pub watch: watch::WatchState,
    pub input: input::InputState,
    pub peers: peers::PeerState,
    pub os: os::OsState,
    pub tunnel: tunnel::TunnelState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

/// What the host functions of one plugin state work with. It is the state's
/// app data: `lua.app_data_ref::<Rc<ApiContext>>()`.
pub struct ApiContext {
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
    /// Where `h7.log.*` and `print` go. Lines are at most `LOG_LINE_BYTES` long.
    pub log: Box<dyn Fn(LogLevel, String)>,
    /// What the plugin registers; open only while `init.luau` runs.
    pub registry: Rc<RefCell<Registry>>,
    /// `None` in unit tests: `ctx.send` and `ctx.notice` raise `internal`.
    pub link: Option<SessionLink>,
    /// What the user approved; every call that reaches outside the sandbox is checked against it.
    pub grants: Rc<Grants>,
    /// When this plugin last created or sent to a session (`h7.sessions`), for the rate limit.
    pub sends: Rc<RefCell<VecDeque<Instant>>>,
    /// What `h7.fs`, `h7.exec`, the timers and `h7.status_changed` keep.
    pub system: system::SystemState,
    /// The plugin's tasks (`h7.task`).
    pub tasks: RefCell<task::Tasks>,
    /// The M10 modules' state (`h7.http`, `h7.process`, `h7.fs.watch`, input hooks, peers, `h7.os`).
    pub ext: ApiExt,
    /// How `h7.plugins.call` and `h7.emit` reach the other plugins; `None` without a manager.
    pub peers: Option<std::sync::Arc<dyn peers::Peers>>,
}

/// What a plugin sees of a failed core action. The message is the error's `Display`.
pub fn core_host_error(error: CoreError) -> HostError {
    let code = match &error {
        CoreError::Session(SessionError::NotFound(_)) => ErrorCode::NotFound,
        CoreError::Denied(_) => ErrorCode::PermissionDenied,
        CoreError::Session(SessionError::Exited(_)) => ErrorCode::Exited,
        CoreError::Session(SessionError::HopLimit { .. }) => ErrorCode::Limit,
        CoreError::Session(SessionError::Timeout) => ErrorCode::Timeout,
        CoreError::Session(
            SessionError::Unsupported(_)
            | SessionError::TooLarge(_)
            | SessionError::InvalidLabel(_),
        )
        | CoreError::Invalid(_) => ErrorCode::InvalidArgument,
        CoreError::Memory(MemoryError::ScopeFull(_) | MemoryError::ValueTooLarge(_)) => {
            ErrorCode::Limit
        }
        CoreError::Memory(MemoryError::KeyInvalid(_)) => ErrorCode::InvalidArgument,
        // `Memory(Conflict)` is retried by `update` and never reaches a plugin.
        _ => ErrorCode::Internal,
    };
    HostError::new(code, error.to_string())
}

/// Builds `raw`, loads the prelude, sets the global `print` to `h7.log.info`, stores `cx` as app data.
///
/// Call it from the `install_api` closure of `sandbox::build`, which wants
/// the `h7` table of the result.
pub fn install(lua: &Lua, cx: Rc<ApiContext>) -> mlua::Result<Prelude> {
    let raw = lua.create_table()?;
    basics::install(lua, &raw, &cx)?;
    register::install(lua, &raw, &cx)?;
    ui::install(lua, &raw, &cx)?;
    sessions::install(lua, &raw, &cx)?;
    memory::install(lua, &raw, &cx)?;
    settings::install(lua, &raw, &cx)?;
    system::install(lua, &raw, &cx)?;
    task::install(lua, &raw, &cx)?;
    features::install(lua, &raw, &cx)?;
    watch::install(lua, &raw, &cx)?;
    process::install(lua, &raw, &cx)?;
    http::install(lua, &raw, &cx)?;
    input::install(lua, &raw, &cx)?;
    peers::install(lua, &raw, &cx)?;
    os::install(lua, &raw, &cx)?;
    job::install(lua, &raw, &cx)?;
    tunnel::install(lua, &raw, &cx)?;
    text::install(lua, &raw, &cx)?;
    theme::install(lua, &raw, &cx)?;
    let prelude = prelude::load(lua, raw.clone())?;
    glue::install(lua, &prelude.h7, &raw, &prelude.wrap)?;
    system::set_shim(&cx, prelude.invoke.clone());
    crate::stdlib::install(lua, &prelude.h7, &raw)?;
    let log: Table = prelude.h7.get("log")?;
    lua.globals().set("print", log.get::<Function>("info")?)?;
    lua.set_app_data(cx);
    Ok(prelude)
}

/// Luau's own `coroutine.running`, kept as app data for [`running_thread`] by `sandbox::build`
/// before it takes the function away from plugins.
pub(crate) struct Running(pub(crate) Function);

/// The Luau thread running now, for the tables that key on it (the call depth of
/// `h7.plugins.call`, the hop of `h7.tunnel`).
///
/// Not `Lua::current_thread`: for a coroutine mlua made for `call_async` (every handler and task
/// runs on one) it returns the thread the call was started from, the main thread, so every
/// handler of a plugin would share one entry and concurrent chains would see each other's depth.
/// Called from a host function, `coroutine.running` runs on the calling thread and returns it;
/// on the main thread it returns nil, and the main thread is then the current one.
pub(crate) fn running_thread(lua: &Lua) -> Thread {
    let running = lua
        .app_data_ref::<Running>()
        .and_then(|running| running.0.call::<Option<Thread>>(()).ok().flatten());
    running.unwrap_or_else(|| lua.current_thread())
}

/// The gate of a state made by `sandbox::build`, which installs it before
/// any host function.
fn gate_of(lua: &Lua) -> mlua::Result<Arc<Gate>> {
    Gate::of(lua).ok_or_else(|| {
        mlua::Error::runtime("a host function needs the state's gate: install it first")
    })
}

/// The only way to make a synchronous host function.
///
/// The arguments are converted and `f` runs inside `catch_unwind`. A panic
/// is latched in the state's gate, which is then poisoned for good (it
/// raises at every interrupt; `prelude::invoke` resumes the panic in Rust)
/// and Luau sees an ordinary error. Luau's own protected calls (the fast
/// `pcall`, an error in an `xpcall` handler, `coroutine.resume`) would catch
/// or drop a panic that crossed into Luau; one that never does cannot be
/// lost.
///
/// On a poisoned state the function refuses to run (the same error): Luau
/// calls metamethods without an interrupt check, so plugin code can still
/// reach a host function between the panic and the next interrupt.
pub fn host_fn<F, A, R>(lua: &Lua, f: F) -> mlua::Result<Function>
where
    F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
    A: FromLuaMulti,
    R: IntoLuaMulti,
{
    let gate = gate_of(lua)?;
    lua.create_function(move |lua, args: MultiValue| {
        if gate.is_poisoned() {
            return Err(mlua::Error::runtime(PANIC_MESSAGE));
        }
        let call = || {
            let args = A::from_lua_multi(args, lua)?;
            f(lua, args)?.into_lua_multi(lua)
        };
        match std::panic::catch_unwind(AssertUnwindSafe(call)) {
            Ok(result) => result,
            Err(payload) => {
                gate.latch_panic(payload);
                Err(mlua::Error::runtime(PANIC_MESSAGE))
            }
        }
    })
}

/// The only way to make an asynchronous host function: [`host_fn`] for a
/// function returning a future. The conversion of the arguments, the call
/// of `f`, every poll of its future and the conversion of its result run
/// inside `catch_unwind`. It refuses to start on a poisoned state.
///
/// `f` gets a strong `Lua`: let go of it before waiting, so that a waiting
/// handler does not keep its state alive.
pub fn host_async_fn<F, A, FR, R>(lua: &Lua, f: F) -> mlua::Result<Function>
where
    F: Fn(Lua, A) -> FR + 'static,
    A: FromLuaMulti + 'static,
    FR: Future<Output = mlua::Result<R>> + 'static,
    R: IntoLuaMulti + 'static,
{
    let gate = gate_of(lua)?;
    let f = Rc::new(f);
    lua.create_async_function(move |lua, args: MultiValue| {
        let f = Rc::clone(&f);
        let gate = Arc::clone(&gate);
        async move {
            if gate.is_poisoned() {
                return Err(mlua::Error::runtime(PANIC_MESSAGE));
            }
            let call = async move {
                let weak = lua.weak();
                let args = A::from_lua_multi(args, &lua)?;
                let values = f(lua, args).await?;
                // The state is there: this future is part of it.
                let lua = weak
                    .try_upgrade()
                    .ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
                values.into_lua_multi(&lua)
            };
            match AssertUnwindSafe(call).catch_unwind().await {
                Ok(result) => result,
                Err(payload) => {
                    gate.latch_panic(payload);
                    Err(mlua::Error::runtime(PANIC_MESSAGE))
                }
            }
        }
    })
}

/// `host_async_fn` for functions that fail with a `HostError`: the result reaches Luau as
/// `(true, value)` or `(false, { code, message })`, for the prelude's `wrap`.
pub fn host_async_reply<F, A, FR, R>(lua: &Lua, f: F) -> mlua::Result<Function>
where
    F: Fn(&Lua, A) -> FR + 'static,
    A: FromLuaMulti + 'static,
    FR: Future<Output = Result<R, crate::error::HostError>> + 'static,
    R: IntoLuaMulti + 'static,
{
    host_async_fn(lua, move |lua, args: A| {
        let weak = lua.weak(); // never a strong Lua inside the future
        let future = f(&lua, args);
        drop(lua);
        async move {
            let result = future.await;
            let lua = weak
                .try_upgrade()
                .ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
            reply(&lua, result)
        }
    })
}
