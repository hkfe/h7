//! Tools (apis/tools, design spec 5.6 and 10): the tools a plugin serves
//! to the agent over MCP.
//!
//! - **Declared first.** A plugin's tools come from its manifest
//!   ([`ToolsService::declare`]), so `tools/list` shows them before the
//!   plugin loads. `Tools:Register` serves one of them. The declared
//!   schema is what the agent sees; a `Register` `Input` must match it,
//!   since a client that listed earlier is never told of a change.
//! - **Lazy.** The first call of a tool loads its plugin with the trigger
//!   `tool:<name>` ([`Runtime::load`]).
//! - **Budget.** A handler runs as a task of the plugin's VM, so it may
//!   `Await`. It answers within its tool's `timeout_ms`
//!   ([`DEFAULT_TIMEOUT_MS`], at most [`MAX_TIMEOUT_MS`]), or the call
//!   fails. The per-slice budget is the VM runtime's (M3.1). The budget
//!   starts when the call arrives, so loading the plugin and waiting in
//!   the VM's queue count: the handler's wall is what is left of it
//!   ([`Call::deadline`]). The connection waits until the deadline plus
//!   [`ANSWER_SLACK_MS`], so a VM that stops pumping cannot hang it, and
//!   a handler is never still running after the agent was told it timed
//!   out.
//! - **Output.** At most [`MAX_OUTPUT`] bytes of text, cut with a note. A
//!   handler that fails is an `isError` result with the plugin's problem
//!   text, never a trace. A result that is not one of `Text`, `Json` or
//!   `Error` gives the agent [`TOOL_OUTPUT`]'s sentence and the plugin's
//!   log a line naming the tool ([`ToolsService::with_log`]).
//! - **Errors.** `Register` raises [`TOOL_SCHEMA`] when its `Input`
//!   differs from the manifest's, as `Tools.d.luau` says.
//! - **`Called`** fires, after the code that fired it, for every call of
//!   the plugin's tools once the gate answered (the gate is M7.5).
//!
//! The handlers live in the VM (its app data); the declarations live in
//! the host, which the hub shares across threads.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use h7_api::glue::check_json_size;
use mlua::{Function, Lua, LuaSerdeExt, Table, UserData, UserDataFields, UserDataMethods, Value};
use serde_json::Value as Json;

use crate::mcp::registry::{DeclareError, Registry, ToolDecl};
use crate::mcp::shim::{CallError, CallOutput, Tool, ToolHost};

use super::api::{Grant, ToolsHost, bad_argument, thrown};
use super::tasks::{self, Started, TASK_FAILED};

/// A handler's budget unless `[tools.<name>] timeout_ms` says otherwise.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// The longest `timeout_ms`.
pub const MAX_TIMEOUT_MS: u64 = 600_000;
/// How long past `timeout_ms` the connection waits for the VM's answer.
pub const ANSWER_SLACK_MS: u64 = 1_000;
/// Bytes of text a call returns, the cut note included.
pub const MAX_OUTPUT: usize = 256 * 1024;
/// Characters of a handler's error the agent sees.
pub const ERROR_CHARS: usize = 300;
/// What `Register` raises when its `Input` differs from the manifest's.
pub const TOOL_SCHEMA: &str = "h7/tool_schema";
/// The start of what the agent gets for a result that is not one of
/// `Text`, `Json` or `Error`.
pub const TOOL_OUTPUT: &str = "h7/tool_output";

/// Where the host writes a line in a plugin's log: `(plugin, message)`, at
/// warning level. The hub points it at the Log host.
pub type ToolLog = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// One tool as the manifest declares it.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub decl: ToolDecl,
    /// The install prompt offers to allow it without asking (M7.5).
    pub read_only: bool,
    /// `[tools.<name>] timeout_ms`; `None` is [`DEFAULT_TIMEOUT_MS`].
    pub timeout_ms: Option<u64>,
}

impl Declared {
    fn budget_ms(&self) -> u64 {
        (self.timeout_ms)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1, MAX_TIMEOUT_MS)
    }
}

/// Where a call goes.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub plugin: String,
    pub tool: String,
    pub timeout_ms: u64,
    pub read_only: bool,
}

/// Who calls: a handler's `ToolContext`.
#[derive(Debug, Clone, PartialEq)]
pub struct CallContext {
    /// The thread the MCP connection is bound to (by its token, M7.3).
    pub thread: String,
    /// The subagent calling, if known.
    pub agent_id: Option<String>,
    pub call_id: String,
}

/// One call, for the plugin's VM.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub plugin: String,
    pub tool: String,
    /// A JSON object.
    pub input: Json,
    /// The tool's budget, for the timeout message.
    pub timeout_ms: u64,
    /// When the budget ends: the call's arrival plus `timeout_ms`. The
    /// handler's wall is what is left at its start; past it, it never
    /// starts.
    pub deadline: Instant,
    pub cx: CallContext,
}

/// The VM runtime (M3.1), as the hub's side of a call needs it.
pub trait Runtime: Send + Sync {
    /// Loads `plugin` unless it is loaded; `trigger` is `tool:<name>`. An
    /// error is for the plugin's log; the agent sees a fixed sentence.
    fn load(&self, plugin: &str, trigger: &str) -> Result<(), String>;
    /// Queues `call` for its plugin's VM ([`ToolsService::start_call`],
    /// then pumps); the answer comes on the receiver. The caller stops
    /// waiting at `call.deadline` plus [`ANSWER_SLACK_MS`]. A call it
    /// stopped waiting for must not keep running: `start_call` bounds the
    /// handler by the deadline, and the runtime must not start it some
    /// other way.
    fn call(&self, call: Call) -> Receiver<CallOutput>;
}

#[derive(Default)]
struct Shared {
    registry: Registry,
    declared: BTreeMap<String, Vec<Declared>>,
}

/// The Tools host.
#[derive(Default)]
pub struct ToolsService {
    shared: Mutex<Shared>,
    next_call: AtomicU64,
    log: Option<ToolLog>,
}

impl ToolsService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes the host's lines about a plugin's tools (a result that is
    /// no `ToolOutput`) to `log`.
    #[must_use]
    pub fn with_log(mut self, log: ToolLog) -> Self {
        self.log = Some(log);
        self
    }

    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets `plugin`'s tools from its manifest; an empty set removes them.
    /// A set that breaks a rule is refused whole.
    pub fn declare(&self, plugin: &str, tools: Vec<Declared>) -> Result<(), DeclareError> {
        let mut shared = self.shared();
        let decls = tools.iter().map(|t| t.decl.clone()).collect();
        shared.registry.declare(plugin, decls)?;
        if tools.is_empty() {
            shared.declared.remove(plugin);
        } else {
            shared.declared.insert(plugin.to_owned(), tools);
        }
        Ok(())
    }

    /// Forgets `plugin`'s tools (it was removed or disabled).
    pub fn remove(&self, plugin: &str) {
        let mut shared = self.shared();
        shared.registry.remove(plugin);
        shared.declared.remove(plugin);
    }

    /// The tools of the plugins `enabled` says yes to, sorted by name.
    pub fn list(&self, enabled: &dyn Fn(&str) -> bool) -> Vec<Tool> {
        let shared = self.shared();
        let mut tools = shared.registry.list();
        tools.retain(|tool| {
            (shared.registry.find(&tool.name)).is_some_and(|found| enabled(found.plugin))
        });
        tools
    }

    /// The tool the agent calls `name` (without `mcp__h7__`).
    pub fn route(&self, name: &str) -> Option<Route> {
        let shared = self.shared();
        let found = shared.registry.find(name)?;
        let declared = shared.declared.get(found.plugin)?;
        let tool = declared.iter().find(|t| t.decl.name == found.tool.name)?;
        Some(Route {
            plugin: found.plugin.to_owned(),
            tool: tool.decl.name.clone(),
            timeout_ms: tool.budget_ms(),
            read_only: tool.read_only,
        })
    }

    /// A new call id, unique for this server's life.
    pub fn call_id(&self) -> String {
        let n = self.next_call.fetch_add(1, Ordering::Relaxed) + 1;
        format!("tool-{n}")
    }

    /// Starts `call` in this VM. Its handler runs at the next pump, with
    /// what is left of the call's budget as its wall; a call past its
    /// deadline answers that it timed out and runs nothing.
    pub fn start_call(&self, lua: &Lua, call: &Call) -> mlua::Result<PendingCall> {
        let left = call.deadline.saturating_duration_since(Instant::now());
        let left_ms = u64::try_from(left.as_micros().div_ceil(1_000)).unwrap_or(u64::MAX);
        if left_ms == 0 {
            return Ok(PendingCall::done(timed_out(
                &call.plugin,
                &call.tool,
                call.timeout_ms,
            )));
        }
        let handler = book(lua)
            .borrow()
            .handlers
            .get(&call.tool)
            .map(|h| h.function.clone());
        let Some(handler) = handler else {
            return Ok(PendingCall::done(CallOutput::Error(format!(
                "{}: the tool {} is not available; the plugin declares it but did not register it",
                call.plugin, call.tool
            ))));
        };
        // A JSON null is nil, as h7-lua's `to_lua` gives it, not mlua's
        // NULL userdata.
        let options = mlua::serde::SerializeOptions::new()
            .serialize_none_to_null(false)
            .serialize_unit_to_null(false);
        let input = lua.to_value_with(&call.input, options)?;
        let cx = context(lua, &call.cx)?;
        let started = tasks::start(lua, handler, vec![input, cx], left_ms);
        Ok(PendingCall {
            state: Pending::Running {
                started,
                plugin: call.plugin.clone(),
                tool: call.tool.clone(),
                timeout_ms: call.timeout_ms,
                log: self.log.clone(),
            },
        })
    }

    /// Fires `Called` in this VM: the gate answered a call of `tool`.
    pub fn fire_called(
        &self,
        lua: &Lua,
        cx: &CallContext,
        tool: &str,
        allowed: bool,
    ) -> mlua::Result<()> {
        let book = book(lua);
        let handlers: Vec<Function> = {
            let mut b = book.borrow_mut();
            let fns = b.called.values().map(|c| c.function.clone()).collect();
            b.called.retain(|_, c| !c.once);
            fns
        };
        if handlers.is_empty() {
            return Ok(());
        }
        let cx = context(lua, cx)?;
        let outcome = if allowed { "allowed" } else { "denied" };
        for function in handlers {
            let args = vec![
                cx.clone(),
                Value::String(lua.create_string(tool)?),
                Value::String(lua.create_string(outcome)?),
            ];
            tasks::defer(lua, function, args);
        }
        Ok(())
    }
}

/// A call running in a VM.
pub struct PendingCall {
    state: Pending,
}

enum Pending {
    Done(CallOutput),
    Running {
        started: Started,
        plugin: String,
        tool: String,
        timeout_ms: u64,
        log: Option<ToolLog>,
    },
}

impl PendingCall {
    fn done(output: CallOutput) -> Self {
        Self {
            state: Pending::Done(output),
        }
    }

    /// The answer, once the handler ended. Call it after each pump.
    pub fn poll(&self, lua: &Lua) -> Option<CallOutput> {
        let (started, plugin, tool, timeout_ms, log) = match &self.state {
            Pending::Done(output) => return Some(output.clone()),
            Pending::Running {
                started,
                plugin,
                tool,
                timeout_ms,
                log,
            } => (started, plugin, tool, *timeout_ms, log),
        };
        let (value, error) = started.result()?;
        Some(match error {
            Value::Nil => output(lua, value, plugin, tool, log.as_ref()),
            // Only the handler's own budget: a task it spawned and awaited
            // has its own wall, and its error is the handler's to report.
            _ if started.timed_out() => timed_out(plugin, tool, timeout_ms),
            error => CallOutput::Error(failure(&error, plugin, tool)),
        })
    }
}

/// The answer of a call that ran out of budget.
fn timed_out(plugin: &str, tool: &str, timeout_ms: u64) -> CallOutput {
    CallOutput::Error(format!(
        "{plugin}: the tool {tool} did not answer within {} s",
        timeout_ms.div_ceil(1_000)
    ))
}

/// What the agent sees of a handler's error: a coded error's code and the
/// first line of its message, or a plain sentence. Never a trace or a file
/// and line.
fn failure(error: &Value, plugin: &str, tool: &str) -> String {
    let field = |key: &str| match error {
        Value::Table(t) => t.raw_get::<Option<String>>(key).ok().flatten(),
        _ => None,
    };
    match field("code").as_deref() {
        None | Some(TASK_FAILED) => {
            format!("{plugin}: the tool {tool} failed; the plugin's log has the detail")
        }
        Some(code) => {
            let message = field("message").unwrap_or_default();
            let line = message.lines().next().unwrap_or_default();
            let line = match line {
                "" => code.to_owned(),
                _ if line.starts_with(code) => line.to_owned(),
                _ => format!("{code}: {line}"),
            };
            line.chars().take(ERROR_CHARS).collect()
        }
    }
}

/// A handler's `ToolOutput` as the call's answer. A result that is none
/// gives the agent the contract's sentence and `log` a line naming the
/// tool.
fn output(lua: &Lua, value: Value, plugin: &str, tool: &str, log: Option<&ToolLog>) -> CallOutput {
    let bad = || {
        if let Some(log) = log {
            log(
                plugin,
                &format!(
                    "the tool {tool} returned no ToolOutput; return {{Text = ...}}, {{Json = ...}} or {{Error = ...}}"
                ),
            );
        }
        CallOutput::Error(format!("{TOOL_OUTPUT}: return one of Text, Json or Error"))
    };
    let Value::Table(table) = value else {
        return bad();
    };
    let mut pairs = table.pairs::<Value, Value>();
    let (Some(Ok((Value::String(key), value))), None) = (pairs.next(), pairs.next()) else {
        return bad();
    };
    match (&*key.to_string_lossy(), value) {
        ("Text", Value::String(text)) => CallOutput::Text(cut(text.to_string_lossy())),
        ("Error", Value::String(text)) => CallOutput::Error(cut(text.to_string_lossy())),
        ("Json", value) => {
            match check_json_size(&value).and_then(|()| lua.from_value::<Json>(value)) {
                Ok(json) => CallOutput::Text(cut(json.to_string())),
                Err(_) => CallOutput::Error(format!(
                    "{plugin}: the tool {tool} returned Json that is not JSON"
                )),
            }
        }
        _ => bad(),
    }
}

/// Whether two JSON values say the same, as a Luau table and a TOML
/// manifest give them: `1` and `1.0` match, and so do `{}` and `[]` (an
/// empty Luau table is either).
fn same_json(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Number(x), Json::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        (Json::Array(x), Json::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json(x, y))
        }
        (Json::Object(x), Json::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| same_json(v, w)))
        }
        (Json::Array(x), Json::Object(y)) | (Json::Object(y), Json::Array(x)) => {
            x.is_empty() && y.is_empty()
        }
        _ => a == b,
    }
}

/// `text`, cut to [`MAX_OUTPUT`] bytes with a note saying so.
fn cut(text: String) -> String {
    if text.len() <= MAX_OUTPUT {
        return text;
    }
    let note = format!(
        "\n[cut by H7: the output was {} bytes; a tool returns at most {} KiB]",
        text.len(),
        MAX_OUTPUT / 1024
    );
    let mut end = MAX_OUTPUT - note.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text;
    out.truncate(end);
    out.push_str(&note);
    out
}

/// A `ToolContext`, read-only. `Session` holds only `Id` (Tools 2.0's
/// `ToolContext` says so: `Sessions:Get(cx.Session.Id)` gives the
/// handle), and `AgentId` is nil until the MCP call says which subagent
/// calls.
fn context(lua: &Lua, cx: &CallContext) -> mlua::Result<Value> {
    let session = lua.create_table()?;
    session.set("Id", cx.thread.as_str())?;
    session.set_readonly(true);
    let t = lua.create_table()?;
    t.set("Session", session)?;
    t.set("AgentId", cx.agent_id.as_deref())?;
    t.set("CallId", cx.call_id.as_str())?;
    t.set_readonly(true);
    Ok(Value::Table(t))
}

struct Handler {
    /// Which `Register` it came from, so an old handle cannot remove a
    /// newer handler.
    id: u64,
    function: Function,
}

struct Connection {
    function: Function,
    once: bool,
}

/// One VM's handlers and `Called` connections.
#[derive(Default)]
struct Book {
    next: u64,
    handlers: BTreeMap<String, Handler>,
    called: BTreeMap<u64, Connection>,
}

impl Book {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

fn book(lua: &Lua) -> Rc<RefCell<Book>> {
    if let Some(book) = lua.app_data_ref::<Rc<RefCell<Book>>>() {
        return Rc::clone(&book);
    }
    let book = Rc::new(RefCell::new(Book::default()));
    lua.set_app_data(Rc::clone(&book));
    book
}

/// What `Register` returns: `Remove` stops serving the tool. The agent
/// still sees it (it is declared); a call answers that it is not
/// available.
struct ToolHandle {
    tool: String,
    id: u64,
}

impl UserData for ToolHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Remove", |lua, this, ()| {
            let book = book(lua);
            let mut b = book.borrow_mut();
            if b.handlers.get(&this.tool).is_some_and(|h| h.id == this.id) {
                b.handlers.remove(&this.tool);
            }
            Ok(())
        });
    }
}

/// `Tools.Called`. `Wait` comes with the signals runtime (M3.2).
struct CalledSignal;

impl CalledSignal {
    fn connect(lua: &Lua, function: Function, once: bool) -> mlua::Result<ConnectionHandle> {
        let book = book(lua);
        let mut b = book.borrow_mut();
        let id = b.id();
        b.called.insert(id, Connection { function, once });
        Ok(ConnectionHandle(id))
    }
}

impl UserData for CalledSignal {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Connect", |lua, _, function: Function| {
            CalledSignal::connect(lua, function, false)
        });
        methods.add_method("Once", |lua, _, function: Function| {
            CalledSignal::connect(lua, function, true)
        });
    }
}

struct ConnectionHandle(u64);

impl UserData for ConnectionHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("Connected", |lua, this| {
            Ok(book(lua).borrow().called.contains_key(&this.0))
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Disconnect", |lua, this, ()| {
            book(lua).borrow_mut().called.remove(&this.0);
            Ok(())
        });
    }
}

impl ToolsHost for ToolsService {
    fn register(&self, lua: &Lua, grant: &Grant, spec: Table) -> mlua::Result<Value> {
        let name: String = (spec.get::<Option<String>>("Name").ok().flatten())
            .ok_or_else(|| bad_argument("Tools:Register: Name is a string"))?;
        let function: Function = (spec.get::<Option<Function>>("Handler").ok().flatten())
            .ok_or_else(|| bad_argument("Tools:Register: Handler is a function"))?;
        let schema: Option<Json> = match spec.get::<Value>("Input")? {
            Value::Nil => None,
            input => Some(
                (check_json_size(&input).and_then(|()| lua.from_value(input)))
                    .map_err(|_| bad_argument("Tools:Register: Input is a JSON Schema table"))?,
            ),
        };
        let plugin = grant.plugin();
        let book = book(lua);
        if book.borrow().handlers.contains_key(&name) {
            return Err(bad_argument(format!(
                "Tools:Register: {name:?} is registered already; Remove its handle first"
            )));
        }
        {
            let shared = self.shared();
            let declared = (shared.declared.get(plugin))
                .and_then(|tools| tools.iter().find(|t| t.decl.name == name));
            let Some(tool) = declared else {
                return Err(bad_argument(format!(
                    "Tools:Register: {name:?} is not declared; add [tools.{name}] to plugin.toml"
                )));
            };
            if schema.is_some_and(|s| !same_json(&s, &tool.decl.input_schema)) {
                return Err(thrown(
                    TOOL_SCHEMA,
                    format!(
                        "Tools:Register: Input differs from the schema [tools.{name}] declares in plugin.toml; the agent sees that one, so change it there or leave Input out"
                    ),
                ));
            }
        }
        let mut b = book.borrow_mut();
        let id = b.id();
        b.handlers.insert(name.clone(), Handler { id, function });
        drop(b);
        Ok(Value::UserData(
            lua.create_userdata(ToolHandle { tool: name, id })?,
        ))
    }

    fn called(&self, lua: &Lua, _: &Grant) -> mlua::Result<Value> {
        Ok(Value::UserData(lua.create_userdata(CalledSignal)?))
    }
}

/// The tools of one thread, as its MCP connection serves them: the hub's
/// [`ToolHost`] once the shim reaches it over the local socket.
pub struct ThreadTools<R> {
    service: Arc<ToolsService>,
    runtime: R,
    thread: String,
    /// Whether a plugin is enabled for the thread's folder (spec 9.3).
    enabled: Box<dyn Fn(&str) -> bool + Send + Sync>,
}

impl<R: Runtime> ThreadTools<R> {
    pub fn new(
        service: Arc<ToolsService>,
        runtime: R,
        thread: impl Into<String>,
        enabled: Box<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        Self {
            service,
            runtime,
            thread: thread.into(),
            enabled,
        }
    }
}

impl<R: Runtime> ToolHost for ThreadTools<R> {
    fn list(&self) -> Result<Vec<Tool>, String> {
        Ok(self.service.list(&*self.enabled))
    }

    fn call(&self, name: &str, arguments: Json) -> Result<CallOutput, CallError> {
        let arrived = Instant::now();
        let route = (self.service.route(name))
            .filter(|route| (self.enabled)(&route.plugin))
            .ok_or(CallError::UnknownTool)?;
        let trigger = format!("tool:{}", route.tool);
        // The load error (a chunk and line, say) is for the plugin's log
        // (M3.1 writes it there); the agent sees a fixed sentence.
        if self.runtime.load(&route.plugin, &trigger).is_err() {
            return Err(CallError::Failed(format!(
                "{}: the plugin could not load; the plugin's log has the detail",
                route.plugin
            )));
        }
        let deadline = arrived + Duration::from_millis(route.timeout_ms);
        let answer = self.runtime.call(Call {
            plugin: route.plugin.clone(),
            tool: route.tool.clone(),
            input: arguments,
            timeout_ms: route.timeout_ms,
            deadline,
            cx: CallContext {
                thread: self.thread.clone(),
                agent_id: None,
                call_id: self.service.call_id(),
            },
        });
        let wait = (deadline + Duration::from_millis(ANSWER_SLACK_MS))
            .saturating_duration_since(Instant::now());
        let (plugin, tool) = (&route.plugin, &route.tool);
        Ok(match answer.recv_timeout(wait) {
            Ok(output) => output,
            Err(RecvTimeoutError::Timeout) => timed_out(plugin, tool, route.timeout_ms),
            Err(RecvTimeoutError::Disconnected) => CallOutput::Error(format!(
                "{plugin}: the tool {tool} stopped without an answer"
            )),
        })
    }
}

#[cfg(test)]
mod tests;
