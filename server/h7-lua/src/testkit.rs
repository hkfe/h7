//! The plugin test kit, installed only with `Setup::testkit`.
//!
//! Each spec collects its cases in the plugin's environment. Each body
//! runs via `h7.spawn`, with the usual budgets, yields and wakeups. A Lua
//! callback cannot borrow Scripts again to run a command. Instead it
//! leaves a request and waits on a normal future. Only the case itself
//! can ask, so one slot suffices. Once the task parks, the Rust driver
//! takes the request, runs it with no borrow held, and resolves the future.
//!
//! TODO: `session{cwd}` recording double, `http.stub`, intercept, narrow,
//! `store()`, `grant`/`deny` and `bus()`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{FromLua, Function, Lua, Table, Thread, Value};
use serde::Serialize;
use serde_json::Value as Json;

use crate::task::{self, FutureState, LuaFuture};
use crate::{Level, PluginId, Registry, Scripts, UiPiece, api, clean, json, to_lua};

/// One `it`, with the names of its enclosing groups.
#[derive(Debug, Serialize)]
pub struct TestResult {
    pub name: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Default)]
pub(super) struct Kit {
    cases: Vec<(String, Function)>,
    running: Option<u64>,
    pending: Option<(Request, Rc<RefCell<FutureState>>)>,
    fault: Option<String>,
}

enum Request {
    Command(String, String),
    Event(Json),
    Advance(Duration),
    Ui,
}

/// Install before the sandbox makes the globals read-only. Keep stdout
/// for the test report, even if a plugin prints while loading.
pub(super) fn install(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
) -> mlua::Result<Rc<RefCell<Kit>>> {
    let kit = Rc::new(RefCell::new(Kit::default()));
    let cases = Rc::clone(&kit);
    let collect = lua.create_function(move |_, case: (String, Function)| {
        let mut kit = cases.borrow_mut();
        if kit.running.is_some() {
            return Err(mlua::Error::runtime("cannot register a test inside it"));
        }
        kit.cases.push(case);
        Ok(())
    })?;
    let driver = Rc::clone(&kit);
    let registry = Rc::clone(registry);
    let request = lua.create_function(
        move |lua, (thread, op, arg, args): (Thread, String, Value, Option<String>)| {
            // Check before enqueueing: a coroutine inside the case cannot
            // await this reply, even if the case catches its error.
            let current = registry
                .borrow()
                .current_task
                .as_ref()
                .filter(|(_, running, _)| running.to_pointer() == thread.to_pointer())
                .map(|t| t.0);
            let mut kit = driver.borrow_mut();
            if current.is_none() || current != kit.running || kit.pending.is_some() {
                return Err(mlua::Error::runtime("call h7test from the it body"));
            }
            let req = match op.as_str() {
                "command" => {
                    Request::Command(String::from_lua(arg, lua)?, args.unwrap_or_default())
                }
                "event" => {
                    Request::Event(json::encode(lua, &arg).map_err(crate::error::bad_argument)?)
                }
                "advance" => Request::Advance(Duration::from_millis(u64::from_lua(arg, lua)?)),
                "ui" => Request::Ui,
                _ => return Err(mlua::Error::runtime("unknown h7test request")),
            };
            let state = FutureState::new();
            kit.pending = Some((req, Rc::clone(&state)));
            Ok(LuaFuture {
                state,
                registry: Rc::clone(&registry),
            })
        },
    )?;
    let globals = lua.globals();
    globals.set("print", lua.create_function(|_, ()| Ok(()))?)?;
    let table: Table = lua.load(KIT).set_name("=h7test").call((collect, request))?;
    globals.set("h7test", table)?;
    Ok(kit)
}

impl Scripts {
    /// A callback's error can be quiet or a notice. Even a quiet one fails
    /// the case, while an ordinary error-level notification is just output.
    pub(super) fn test_fault(&self, script: &str, error: &str) {
        if let Some(kit) = &self.testkit {
            kit.borrow_mut()
                .fault
                .get_or_insert_with(|| format!("{script}: {error}"));
        }
    }

    /// Move pending timers and task deadlines nearer, then run what is due.
    #[doc(hidden)]
    pub fn advance(&mut self, by: Duration) {
        let now = Instant::now();
        let earlier = |at: Instant| now + at.saturating_duration_since(now).saturating_sub(by);
        {
            let mut r = self.registry.borrow_mut();
            for timer in r.timers.values_mut() {
                timer.due = earlier(timer.due);
            }
            for task in r.tasks.values_mut() {
                task.wall = earlier(task.wall);
            }
        }
        self.run_timers();
        self.settle();
    }

    /// Collect and run a spec in a fresh test runtime with one plugin.
    /// A load error fails the file. A failed case leaves later cases to run.
    pub fn run_spec(&mut self, name: &str, code: &str) -> Result<Vec<TestResult>, String> {
        if !self.setup.testkit {
            return Err("testkit is not enabled".into());
        }
        let (owner, env) = {
            let r = self.registry.borrow();
            if !r.failed.is_empty() || r.plugins.len() != 1 {
                let reason = r.output.iter().find_map(|ui| match &ui.piece {
                    UiPiece::Notice {
                        text,
                        level: Level::Error | Level::Warn,
                    } => Some(text.clone()),
                    _ => None,
                });
                return Err(reason.unwrap_or_else(|| "expected one loaded plugin".into()));
            }
            let plugin = r.plugins.values().next().ok_or("no plugin loaded")?;
            (Rc::clone(&plugin.id), plugin.env.clone())
        };
        let kit = self.testkit.clone().ok_or("cannot install h7test")?;
        if let Some(reason) = kit.borrow_mut().fault.take() {
            return Err(reason);
        }
        let armed = self.gate.arm(self.setup.budgets.load);
        self.registry.borrow_mut().acting = Some(Rc::clone(&owner));
        let result = self
            .lua
            .load(code)
            .set_name(format!("@{name}"))
            .set_environment(env)
            .exec();
        self.registry.borrow_mut().acting = None;
        if let Some(trip) = armed.and_then(|a| a.end()) {
            return Err(format!(
                "spec took longer than {} ms to load",
                trip.budget.as_millis()
            ));
        }
        result.map_err(|e| clean(&e))?;
        let cases = std::mem::take(&mut kit.borrow_mut().cases);
        let mut history = Vec::new();
        let mut results = Vec::new();
        for (name, body) in cases {
            let result = self.run_case(&kit, &owner, body, &mut history);
            let mut state = kit.borrow_mut();
            let message = state.fault.take().or(result.err());
            state.running = None;
            state.pending = None;
            results.push(TestResult {
                name,
                ok: message.is_none(),
                message,
            });
        }
        Ok(results)
    }

    fn run_case(
        &mut self,
        kit: &RefCell<Kit>,
        owner: &Rc<PluginId>,
        body: Function,
        history: &mut Vec<Json>,
    ) -> Result<(), String> {
        let future = api::spawn(&self.lua, &self.registry, owner, body).map_err(|e| clean(&e))?;
        let id = future.state.borrow().task;
        kit.borrow_mut().running = id;
        loop {
            self.settle();
            if let Some((ok, error)) = &future.state.borrow().result {
                return match (ok, error) {
                    (Value::Boolean(true), _) => Ok(()),
                    (_, Value::String(s)) => Err(s.to_string_lossy()),
                    (_, Value::Table(t)) => Err(t.raw_get("message").unwrap_or_default()),
                    _ => Err("test failed".into()),
                };
            }
            let next = kit.borrow_mut().pending.take();
            let Some((request, reply)) = next else {
                if let Some(id) = id {
                    self.registry.borrow_mut().tasks.remove(&id);
                }
                return Err("test is waiting on a future with no result".into());
            };
            let answer = self.answer(request, id, history);
            let (value, error) = match answer {
                Ok(value) => (value, Value::Nil),
                Err(e) => task::failure(
                    &self.lua,
                    &crate::error::H7Error::new(crate::error::Code::Internal, clean(&e)),
                )
                .map_err(|e| clean(&e))?,
            };
            task::resolve(&mut self.registry.borrow_mut(), &reply, value, error);
        }
    }

    fn answer(
        &mut self,
        request: Request,
        driver: Option<u64>,
        history: &mut Vec<Json>,
    ) -> mlua::Result<Value> {
        self.capture(history)?;
        let start = history.len();
        match request {
            Request::Command(name, args) => {
                if !self.run_command(&name, &args, None) {
                    return Err(mlua::Error::runtime(format!("unknown command /{name}")));
                }
            }
            Request::Event(event) => self.dispatch(&event, None),
            Request::Advance(by) => {
                // The driver advancing the clock is outside plugin time.
                let task = driver.and_then(|id| self.registry.borrow_mut().tasks.remove(&id));
                self.advance(by);
                if let (Some(id), Some(task)) = (driver, task) {
                    self.registry.borrow_mut().tasks.insert(id, task);
                }
                return Ok(Value::Nil);
            }
            Request::Ui => return to_lua(&self.lua, history),
        }
        self.capture(history)?;
        let texts: Vec<_> = history[start..]
            .iter()
            .filter_map(|piece| piece.get("text"))
            .collect();
        to_lua(&self.lua, &texts)
    }

    /// Keep a snapshot for ui(), including pieces without any plain text.
    fn capture(&mut self, history: &mut Vec<Json>) -> mlua::Result<()> {
        for ui in self.take_output() {
            let mut piece = serde_json::to_value(ui.piece).map_err(mlua::Error::external)?;
            if let Json::Object(fields) = &mut piece {
                fields.retain(|key, _| key == "kind" || key == "text");
            }
            history.push(piece);
        }
        Ok(())
    }
}

// Catch assertions in the task, so they never count as plugin faults.
const KIT: &str = r#"
local collect, request = ...
local kit = { clock = {} }
local prefix = ""

function kit.describe(name, fn)
  local outer = prefix
  prefix ..= name .. " > "
  fn()
  prefix = outer
end

function kit.it(name, fn)
  assert(type(fn) == "function", "it needs a function")
  collect(prefix .. name, function()
    local ok, err = pcall(fn)
    if not ok then return false, tostring(err) end
    return true
  end)
end

local function ask(...)
  assert(coroutine.isyieldable(), "h7test needs a yieldable it body")
  local result, err = request(coroutine.running(), ...):await()
  if err then error(err.message, 3) end
  return result
end

function kit.command(name, args) return ask("command", name, args) end
function kit.event(event)
  assert(type(event) == "table", "event needs a table")
  return ask("event", event)
end
function kit.clock:advance(ms) ask("advance", ms) end
function kit.ui() return ask("ui") end

local function equal(a, b, seen)
  if rawequal(a, b) then return true end
  if type(a) ~= "table" or type(b) ~= "table" then return false end
  seen[a] = seen[a] or {}
  if seen[a][b] then return true end
  seen[a][b] = true
  for k, v in next, a do
    if not equal(v, rawget(b, k), seen) then return false end
  end
  for k in next, b do
    if rawget(a, k) == nil then return false end
  end
  return true
end

local function show(x, seen)
  if type(x) == "string" then return string.format("%q", x) end
  if type(x) ~= "table" then return tostring(x) end
  if seen[x] then return "..." end
  seen[x] = true
  local parts = {}
  for k, v in next, x do
    table.insert(parts, tostring(k) .. "=" .. show(v, seen))
  end
  return "{" .. table.concat(parts, ", ") .. "}"
end

function kit.expect(got)
  local matchers = {}
  local function fail(expected)
    error("expected " .. expected .. ", got " .. show(got, {}), 3)
  end
  function matchers.to_equal(want, other)
    if rawequal(want, matchers) then want = other end
    if not equal(got, want, {}) then fail(show(want, {})) end
  end
  function matchers.to_match(pattern, other)
    if rawequal(pattern, matchers) then pattern = other end
    if type(got) ~= "string" or not string.find(got, pattern) then
      fail("a match for " .. show(pattern, {}))
    end
  end
  function matchers.to_be_nil()
    if got ~= nil then fail("nil") end
  end
  function matchers.to_be_truthy()
    if not got then fail("a truthy value") end
  end
  return matchers
end

return kit
"#;
