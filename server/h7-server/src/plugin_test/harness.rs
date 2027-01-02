//! `H7Test`: what a spec drives. Each `H7Test.new()` is one fake H7
//! ([`Node`]) for the plugin under test and the other plugins its
//! `Plugins` option names, each with its own grant. Its methods act on
//! the plugin under test as a client or as the person (commands, keys,
//! exports), as a service (stubs and events), or as time passing, and
//! read what the plugin left behind
//! (calls, refusals, state nodes, panels, its log and status). Settings
//! are saved as the person saves them, and Options read as clients list
//! them.
//!
//! Commands, keys and UI events come from the spec's window with its
//! caller, as the gateway stamps it (contract spec 5.3). The intents the
//! plugin sends, in its replies or on their own, are kept for `Intents`
//! and `Replies`; the spec answers asks, closes views and ends the
//! window's session as the person would.
//!
//! `Hook(point, input)` runs the plugin's handler for a hook point
//! through the host's registry, as a chain would, and returns its verdict
//! in the shape the handler returns it (plugin API v3 16.6).
//!
//! `Health()` runs the plugin's health() now, as `plugin.health` does,
//! and returns its items with the class the host gives each (plugin API
//! v3 16.3). Time stands still, so a health() that waits on a timer
//! does not answer here.
//!
//! `CallTool(name, input, thread?)` runs one of the plugin's tools through
//! the host's tool registry, as the tools service's runner does, and
//! returns what the model would read and whether it reads it as an error
//! (plugin API v3 14.1).
//!
//! `Search(source, query, thread?)` and `Fetch(source, id, thread?)` ask
//! one of the plugin's context sources through the host's registry, as
//! the context service does (plugin API v3 23.3): a lazy plugin wakes, a
//! fault gives no results, a slow handler fails `h7/context_timeout` on
//! the spec's clock, and a fetched item's text is cut at 64 KB.
//!
//! The schedule service is real (plugin API v3 23.5): `Schedule:Set`
//! keeps a job on the spec's clock, and `Advance(ms)` fires each job that
//! comes due on the way, as the server would: it wakes a lazy plugin and
//! runs the handler, whose 30 s deadline is a step of the same clock. A
//! recurring job's run is moved by its jitter, up to 10 % of its period
//! and at most 60 s, so a spec advances past it.
//!
//! `H7Test.new({ Dry = true })` runs the plugin under test dry (plugin
//! API v3 16.6): a call that is not a read is not sent, gets an empty
//! success, and `Effects()` lists it.
//!
//! Every method settles before it returns: the plugin and the fake
//! services have done all they can at the current time. A method that
//! the plugin or H7 refuses returns `(false, H7Error)` to the Luau
//! wrapper in `h7test.luau`, which raises the error at the spec's line.
//!
//! The gates are production's (contract spec 7.8): the spec gives the
//! workspaces (`Workspace`) and the consents (`Consent`; any other is
//! declined). Each step is strict: a call of the plugin's that H7 refused,
//! or that no stub answers, fails the spec at that step, unless the spec
//! runs the step in `ExpectRefusal` with the refusal's code.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use h7_errors::codes;
use h7_kernel::{Address, SendError};
use h7_plugins_host::derive::PluginDeriver;
use h7_plugins_host::hooks::Ran;
use h7_plugins_host::tools::{self as host_tools, Ran as ToolRan};
use h7_plugins_runtime::error::UNAVAILABLE;
use h7_plugins_runtime::hooks::Outcome;
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugin::{
    AskPageRequest, CommandReply, CommandRequest, CompleteRequest, HealthReply, HealthRequest,
    InvokeReply, InvokeRequest, KeyReply, KeyRequest, UiEventReply, UiEventRequest,
};
use h7_services_api::pb::prompt::ReplyRequest;
use h7_services_api::pb::thread::HookVerdictOut;
use h7_services_api::pb::threads::AppendedEvent;
use h7_services_api::registry;
use h7_services_api::rt::ServiceError;
use h7_statetree::Value as Sv;
use h7_statetree::derive::{Deriver, Op, Tx};
use h7_statetree::traits::TreeRead;
use heck::{ToSnakeCase, ToUpperCamelCase};
use mlua::{
    Lua, LuaSerdeExt, MultiValue, ObjectLike, Table, UserData, UserDataMethods, Value as Lv,
};
use prost::Message;

use super::codec;
use super::find_plugin;
use super::node::{
    Answer, Gates, Incoming, Node, Parts, Refused, SpecConsents, SpecWorkspaces, answer_of, lock,
    max_rounds, yields,
};

/// The named registry value holding the metatable of `H7Test.Error`.
pub(crate) const ERROR_MT: &str = "h7test.error";

/// The plugin a spec tests.
pub(crate) struct Plugin {
    pub dir: PathBuf,
    pub name: String,
}

/// One `H7Test.new()`.
pub(crate) struct Test {
    plugin: Rc<Plugin>,
    /// The other plugins it loads (`Plugins`), in the spec's order.
    others: Vec<Plugin>,
    /// Unix ms the clock starts at.
    start_ms: u64,
    stubs: RefCell<HashMap<(String, String), Lv>>,
    /// The plugin's saved settings: its settings file's table.
    settings: RefCell<toml::Table>,
    node: RefCell<Option<Node>>,
    /// Set while a method runs: a stub may read, not drive.
    busy: Cell<bool>,
    /// Request ids given so far, for replies that come later.
    requests: Cell<u64>,
    /// The spec's workspaces (`Workspace`).
    workspaces: Arc<SpecWorkspaces>,
    /// The spec's answers to consent questions (`Consent`).
    consents: SpecConsents,
    /// How many of the plugin's refusals the steps have judged.
    judged: Cell<usize>,
    /// While `ExpectRefusal` runs: the code it lets through.
    expecting: RefCell<Option<Expecting>>,
    /// What failed the spec and was not raised yet.
    faults: RefCell<Vec<String>>,
    /// The plugin under test runs dry (`Dry`).
    dry: bool,
    /// A call no stub answers gets an empty success, not a fault
    /// (`h7-server plugin dry-run`, whose reads nobody stubs).
    empty_reads: bool,
}

/// An `ExpectRefusal` under way.
struct Expecting {
    code: String,
    came: Vec<Refused>,
}

/// The `H7Test`s a spec made; the runner stops them after each case.
pub(crate) type Made = Rc<RefCell<Vec<Rc<Test>>>>;

/// What the Luau side holds.
pub(crate) struct TestRef(pub Rc<Test>);

/// 2026-01-01T00:00:00Z: where every test clock starts unless told.
pub const EPOCH_MS: u64 = 1_767_225_600_000;

/// An error and its causes, on one line.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        text.push_str(": ");
        text.push_str(&c.to_string());
        cause = c.source();
    }
    text
}

fn bad(why: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(why.to_string())
}

impl Test {
    pub(crate) fn new(plugin: Rc<Plugin>, opts: Option<Table>) -> mlua::Result<Test> {
        let mut start_ms = EPOCH_MS;
        let mut others = Vec::new();
        let mut dry = false;
        if let Some(opts) = opts {
            for pair in opts.pairs::<String, Lv>() {
                let (k, v) = pair?;
                match (k.as_str(), v) {
                    ("Now", Lv::Integer(n)) if n >= 0 => start_ms = n as u64,
                    ("Now", Lv::Number(x)) if x >= 0.0 && x.fract() == 0.0 => start_ms = x as u64,
                    ("Plugins", Lv::Table(names)) => others = load_others(&plugin, &names)?,
                    ("Dry", Lv::Boolean(b)) => dry = b,
                    (other, _) => {
                        return Err(bad(format!(
                            "H7Test.new: unknown or bad option {other} \
                             (it takes Now, Unix ms, Plugins, a list of plugin names, \
                             and Dry, true to run the plugin dry)"
                        )));
                    }
                }
            }
        }
        Ok(Test {
            plugin,
            others,
            start_ms,
            stubs: RefCell::default(),
            settings: RefCell::default(),
            node: RefCell::default(),
            busy: Cell::new(false),
            requests: Cell::new(0),
            workspaces: Arc::default(),
            consents: Arc::default(),
            judged: Cell::new(0),
            expecting: RefCell::default(),
            faults: RefCell::default(),
            dry,
            empty_reads: false,
        })
    }

    /// The faults not raised yet, oldest first; they are raised once.
    pub(crate) fn take_faults(&self) -> Vec<String> {
        std::mem::take(&mut *self.faults.borrow_mut())
    }

    /// Judges the loaded plugins' refusals since the last step: one of the
    /// plugin under test's that the running `ExpectRefusal` expects is kept
    /// for it, any other is a fault. Another plugin's is always a fault.
    fn judge(&self, parts: &Parts) {
        let refused = parts.refused();
        let from = self.judged.replace(refused.len()).min(refused.len());
        let mut expecting = self.expecting.borrow_mut();
        let ours = parts.plugin.to_string();
        for r in &refused[from..] {
            let who = if r.from == ours {
                "the plugin".to_string()
            } else {
                r.from.clone()
            };
            match expecting.as_mut() {
                Some(e) if e.code == r.code && r.from == ours => e.came.push(r.clone()),
                _ => self.faults.borrow_mut().push(format!(
                    "refused {code}: {who} needed {tool} at {to}. \
                     h:ExpectRefusal(\"{code}\", fn) runs a step that expects it",
                    code = r.code,
                    tool = r.tool,
                    to = r.to,
                )),
            }
        }
    }

    /// A fresh request id for a command or key run.
    fn next_request(&self) -> String {
        let n = self.requests.get() + 1;
        self.requests.set(n);
        format!("spec-request-{n}")
    }

    /// Stops this H7Test's fake H7 (the end of a case).
    pub(crate) fn stop(&self) {
        let node = self.node.borrow_mut().take();
        drop(node);
    }
}

/// The plugins `Plugins` names, found as [`find_plugin`] finds them. The
/// plugin under test always loads, so naming it adds nothing; two plugins
/// of one name are refused.
fn load_others(plugin: &Plugin, names: &Table) -> mlua::Result<Vec<Plugin>> {
    let mut others: Vec<Plugin> = Vec::new();
    for name in names.sequence_values::<Lv>() {
        let name = match name? {
            Lv::String(s) => s.to_str()?.to_string(),
            other => {
                return Err(bad(format!(
                    "H7Test.new: Plugins is a list of plugin names, got a {}",
                    other.type_name()
                )));
            }
        };
        let found = find_plugin(plugin, &name).map_err(|e| bad(format!("H7Test.new: {e}")))?;
        let at = |d: &PathBuf| std::path::absolute(d).unwrap_or_else(|_| d.clone());
        if at(&found.dir) == at(&plugin.dir) {
            continue;
        }
        if found.name == plugin.name || others.iter().any(|o| o.name == found.name) {
            return Err(bad(format!(
                "H7Test.new: Plugins loads two plugins named {}",
                found.name
            )));
        }
        others.push(found);
    }
    Ok(others)
}

/// The schema key a spec names a service by: `usage` or `Usage`.
fn service_key(name: &str) -> mlua::Result<String> {
    let key = name.to_snake_case();
    let known = registry::METHODS.iter().any(|m| m.service == key)
        || registry::EVENTS.iter().any(|e| e.service == key);
    if known {
        Ok(key)
    } else {
        Err(bad(format!("H7 has no service {name}")))
    }
}

/// A Luau value as a saved setting: a boolean, a number (a whole one is an
/// integer), a string or a list of those. `nil` removes it.
fn setting_value(v: Lv, what: &str) -> mlua::Result<Option<toml::Value>> {
    Ok(Some(match v {
        Lv::Nil => return Ok(None),
        Lv::Boolean(b) => toml::Value::Boolean(b),
        Lv::Integer(n) => toml::Value::Integer(n),
        Lv::Number(x) if x.fract() == 0.0 && x.abs() < 9.0e15 => toml::Value::Integer(x as i64),
        Lv::Number(x) => toml::Value::Float(x),
        Lv::String(s) => toml::Value::String(s.to_str()?.to_string()),
        Lv::Table(t) => {
            let mut items = Vec::new();
            for item in t.sequence_values::<Lv>() {
                match setting_value(item?, what)? {
                    Some(v) => items.push(v),
                    None => return Err(bad(format!("{what}: a list holds no nil"))),
                }
            }
            toml::Value::Array(items)
        }
        other => {
            return Err(bad(format!(
                "{what}: a setting is a boolean, number, string or list, got {}",
                other.type_name()
            )));
        }
    }))
}

/// A saved setting as an Option value string, as the catalog shows it.
fn option_text(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `(true, ...)` for the Luau wrapper.
fn done(lua: &Lua, values: impl mlua::IntoLuaMulti) -> mlua::Result<MultiValue> {
    let mut out = values.into_lua_multi(lua)?;
    out.push_front(Lv::Boolean(true));
    Ok(out)
}

/// `(false, { code, message, next })` for the Luau wrapper to raise.
fn failed(lua: &Lua, code: &str, message: &str, next: &str) -> mlua::Result<MultiValue> {
    let t = lua.create_table()?;
    t.raw_set("code", code)?;
    t.raw_set("message", message)?;
    t.raw_set("next", next)?;
    let mut out = MultiValue::new();
    out.push_back(Lv::Boolean(false));
    out.push_back(Lv::Table(t));
    Ok(out)
}

fn send_failed(lua: &Lua, e: &SendError) -> mlua::Result<MultiValue> {
    let code = match e {
        SendError::Refused { code, .. } => *code,
        _ => UNAVAILABLE.as_str(),
    };
    failed(lua, code, &e.to_string(), "")
}

/// `H7Test.Error(...)` values: a stub's way to fail a call.
fn as_error(lua: &Lua, v: &Lv) -> mlua::Result<Option<ServiceError>> {
    let Lv::Table(t) = v else { return Ok(None) };
    let mt: Table = lua.named_registry_value(ERROR_MT)?;
    if t.metatable().as_ref() != Some(&mt) {
        return Ok(None);
    }
    let code: String = t.raw_get("code")?;
    let message: Option<String> = t.raw_get("message")?;
    let next: Option<String> = t.raw_get("next")?;
    Ok(Some(ServiceError::new(
        &code,
        message.unwrap_or_else(|| code.clone()),
        next.unwrap_or_default(),
    )))
}

/// Runs the spec's stub for one call: the reply items, or the error.
fn run_stub(
    lua: &Lua,
    test: &Test,
    inc: &Incoming,
) -> mlua::Result<Result<Vec<Vec<u8>>, ServiceError>> {
    let Some(info) = registry::method(&inc.key, &inc.method) else {
        return Ok(Err(ServiceError::unknown_method(&inc.key, &inc.method)));
    };
    let stub = test
        .stubs
        .borrow()
        .get(&(inc.key.clone(), inc.method.clone()))
        .cloned();
    let Some(stub) = stub else {
        if test.empty_reads {
            let items = if inc.stream {
                Vec::new()
            } else {
                vec![Vec::new()]
            };
            return Ok(Ok(items));
        }
        let service =
            h7_plugins_host::catalog::by_key(&inc.key).map_or(inc.key.as_str(), |d| d.name);
        let method = inc.method.to_upper_camel_case();
        test.faults.borrow_mut().push(format!(
            "unstubbed: {service}:{method}. h:Stub(\"{service}\", \"{method}\", value) answers it"
        ));
        return Ok(Err(ServiceError::new(
            UNAVAILABLE.as_str(),
            format!("no stub for {}.{} in this test", inc.key, inc.method),
            format!(
                "h:Stub(\"{}\", \"{}\", value) answers it",
                inc.key, inc.method
            ),
        )));
    };
    let value = match stub {
        Lv::Function(f) => {
            let req = codec::message(info.request)?;
            let args = codec::decode_to_lua(lua, &req, &inc.args)?;
            f.call::<Lv>(args)?
        }
        other => other,
    };
    if let Some(e) = as_error(lua, &value)? {
        return Ok(Err(e));
    }
    let reply = codec::message(info.reply)?;
    let what = format!("the {}.{} stub", inc.key, inc.method);
    if !inc.stream {
        return Ok(Ok(vec![codec::encode_from_lua(&reply, value, &what)?]));
    }
    let Lv::Table(items) = value else {
        return Err(bad(format!(
            "{what}: {}.{} streams, so its stub gives a list of items",
            inc.key, inc.method
        )));
    };
    let mut out = Vec::new();
    for item in items.sequence_values::<Lv>() {
        out.push(codec::encode_from_lua(&reply, item?, &what)?);
    }
    Ok(Ok(out))
}

/// Answers every call waiting at the fake services.
fn serve(lua: &Lua, test: &Test, parts: &Parts) -> mlua::Result<()> {
    loop {
        let next = lock(&parts.fakes.inbox).pop_front();
        let Some(inc) = next else { return Ok(()) };
        let result = run_stub(lua, test, &inc)?;
        parts.answer(&inc, result);
    }
}

async fn yield_some() {
    for _ in 0..yields() {
        tokio::task::yield_now().await;
    }
}

/// Waits for the plugin's reply, answering service calls meanwhile (an
/// exported function may wait on one). `None`: the reply can never come.
async fn wait_reply(
    lua: &Lua,
    test: &Test,
    parts: &Parts,
    mut rx: tokio::sync::oneshot::Receiver<bytes::Bytes>,
) -> mlua::Result<Option<Answer>> {
    loop {
        serve(lua, test, parts)?;
        tokio::select! {
            r = &mut rx => return Ok(r.ok().map(|b| answer_of(&b))),
            () = parts.fakes.notify.notified() => {}
        }
    }
}

/// Runs until nothing more happens at the current time: no letter was
/// delivered and no call waits for a stub in a whole round. A round ends
/// with a call to each running plugin, so all it was sent before is done.
async fn settle(lua: &Lua, test: &Test, parts: &Parts) -> mlua::Result<()> {
    for _ in 0..max_rounds() {
        let before = parts.activity();
        serve(lua, test, parts)?;
        yield_some().await;
        for plugin in &parts.plugins {
            if parts.live(plugin)
                && let Ok(rx) = parts.send_from(&parts.driver, plugin, "exports", Vec::new())
            {
                wait_reply(lua, test, parts, rx).await?;
            }
        }
        yield_some().await;
        if parts.activity() == before && lock(&parts.fakes.inbox).is_empty() {
            return Ok(());
        }
    }
    Err(bad(format!(
        "the plugin was still busy after {} rounds: does it keep sending without waiting for time to pass?",
        max_rounds()
    )))
}

/// Fires the jobs due now, as the schedule service would (plugin API v3
/// 23.5). A lazy plugin a job wakes has started before this returns; each
/// run then goes on by itself, and the settle that follows answers its
/// calls.
async fn fire_jobs(parts: &Parts) -> mlua::Result<()> {
    parts
        .schedule
        .fire_due()
        .await
        .map_err(|e| bad(format!("the schedule could not fire its jobs: {e}")))?;
    for (fired, ended) in parts.jobs.take() {
        parts.host.wake_for_job(&fired.plugin, &fired.name).await;
        parts.jobs.started();
        let (host, clock) = (parts.host.clone(), parts.jobs.clock.clone());
        tokio::spawn(async move {
            let _ = h7_plugins_host::schedule::run(&host, fired, clock.as_ref()).await;
            let _ = ended.send(());
        });
    }
    Ok(())
}

/// Runs the plugin's handler for `point` with `input` through the host's
/// hook registry, answering service calls meanwhile (a handler may wait
/// on one).
async fn run_hook(
    lua: &Lua,
    test: &Test,
    parts: &Parts,
    point: &str,
    input: Vec<u8>,
) -> mlua::Result<Ran> {
    let hooks = parts.host.hooks();
    let run = hooks.run(&test.plugin.name, point, input);
    tokio::pin!(run);
    loop {
        serve(lua, test, parts)?;
        tokio::select! {
            r = &mut run => return Ok(r),
            () = parts.fakes.notify.notified() => {}
        }
    }
}

/// Runs the plugin's handler for `tool` with `input` (JSON) through the
/// host's tool registry, answering service calls meanwhile (a handler may
/// wait on one). While the handler waits on nothing but time, time
/// passes, up to the tool's timeout, as it would for the runner: a
/// handler that waits past it is stopped and the call times out.
async fn run_tool(
    lua: &Lua,
    test: &Test,
    parts: &Parts,
    tool: &str,
    input: String,
    thread: Option<String>,
) -> mlua::Result<ToolRan> {
    let clock = (test.node.borrow().as_ref())
        .map(|n| n.clock.clone())
        .ok_or_else(|| bad("the H7Test has stopped"))?;
    let tools = parts.host.tools();
    let ms = tools.timeout_ms(&test.plugin.name, tool).unwrap_or(0);
    let deadline = clock.now().saturating_add(ms);
    let run = tools.run(&test.plugin.name, tool, input, thread);
    tokio::pin!(run);
    loop {
        // The first poll sends the call and starts its timeout.
        let polled = std::future::poll_fn(|cx| Poll::Ready(run.as_mut().poll(cx))).await;
        if let Poll::Ready(r) = polled {
            return Ok(r);
        }
        settle(lua, test, parts).await?;
        let polled = std::future::poll_fn(|cx| Poll::Ready(run.as_mut().poll(cx))).await;
        if let Poll::Ready(r) = polled {
            return Ok(r);
        }
        // Nothing more happens now: move to the next timer, the
        // handler's or the call's timeout.
        let now = clock.now();
        if now >= deadline {
            return Err(bad(format!(
                "{}.{tool} neither answered nor timed out at its {ms} ms timeout",
                test.plugin.name
            )));
        }
        let next = clock.next_due(deadline).unwrap_or(deadline);
        clock.set(next);
        tokio::time::advance(Duration::from_millis(next - now)).await;
    }
}

/// Runs `call` (a search or fetch of the plugin's context source) to its
/// end, moving the spec's clock from timer to timer up to `ms`, the
/// call's deadline, so a slow handler times out as it would.
async fn run_context<T>(
    lua: &Lua,
    test: &Test,
    parts: &Parts,
    ms: u64,
    call: impl std::future::Future<Output = T>,
) -> mlua::Result<T> {
    let clock = (test.node.borrow().as_ref())
        .map(|n| n.clock.clone())
        .ok_or_else(|| bad("the H7Test has stopped"))?;
    // A lazy plugin wakes first and the deadline starts once it runs, so
    // the clock may go up to twice the deadline before the spec fails.
    let mut limit = None;
    tokio::pin!(call);
    loop {
        let polled = std::future::poll_fn(|cx| Poll::Ready(call.as_mut().poll(cx))).await;
        if let Poll::Ready(r) = polled {
            return Ok(r);
        }
        settle(lua, test, parts).await?;
        let polled = std::future::poll_fn(|cx| Poll::Ready(call.as_mut().poll(cx))).await;
        if let Poll::Ready(r) = polled {
            return Ok(r);
        }
        let now = clock.now();
        let limit = *limit.get_or_insert(now.saturating_add(2 * ms));
        if now >= limit {
            return Err(bad(format!(
                "{}'s context source neither answered nor timed out at its {ms} ms deadline",
                test.plugin.name
            )));
        }
        // Nothing more happens now: move to the next timer, the
        // handler's, or past the call's deadline.
        let next = clock.next_due(limit).unwrap_or(limit).max(now + 1);
        clock.set(next);
        tokio::time::advance(Duration::from_millis(next - now)).await;
    }
}

/// The thread a spec's context call comes from: `thread/<id>` or a full
/// thread address, `thread/spec` when it names none.
fn context_thread(parts: &Parts, thread: Option<&str>) -> mlua::Result<String> {
    Ok(thread_addr(&parts.node, thread.unwrap_or("thread/spec"))?.to_string())
}

/// What a context call failed with, for the Luau wrapper to raise.
fn context_failed(
    lua: &Lua,
    err: h7_services_api::errors::ContextError,
) -> mlua::Result<MultiValue> {
    let e = ServiceError::from(err);
    failed(lua, &e.code, &e.message, &e.next)
}

/// A hook verdict in the shape a handler returns it: `"pass"` or `"ask"`
/// alone, else a table such as `{ Deny = reason }`, with `Offer` when the
/// verdict shapes the approval card's offer.
fn verdict_value(lua: &Lua, v: &HookVerdictOut) -> mlua::Result<Lv> {
    let name = h7_services_api::luau::enum_str_thread_hook_verdict(v.verdict);
    let bare = v.reason.is_none() && v.text.is_none() && v.chip.is_none() && v.offer.is_none();
    if bare && matches!(name, "pass" | "ask") {
        return Ok(Lv::String(lua.create_string(name)?));
    }
    let t = lua.create_table()?;
    let key = name.to_upper_camel_case();
    match name {
        "pass" => t.raw_set(key, true)?,
        "ask" | "deny" | "block" => t.raw_set(key, v.reason.clone().unwrap_or_default())?,
        "rewrite" | "continue" => t.raw_set(key, v.text.clone().unwrap_or_default())?,
        "add_context" => {
            let chip = v.chip.clone().unwrap_or_default();
            t.raw_set(
                key,
                h7_services_api::luau::to_lua_thread_context_chip(lua, &chip)?,
            )?;
        }
        other => {
            return Err(bad(format!(
                "the handler answered {other}, which is no verdict"
            )));
        }
    }
    if let Some(offer) = &v.offer {
        if offer.suppress {
            t.raw_set("Offer", "none")?;
        } else {
            t.raw_set("Offer", lua.create_sequence_from(offer.scopes.clone())?)?;
        }
    }
    Ok(Lv::Table(t))
}

/// Calls the plugin service of the plugin under test, then settles.
async fn call_plugin(
    lua: &Lua,
    test: &Test,
    parts: &Parts,
    method: &str,
    args: Vec<u8>,
) -> mlua::Result<Result<Vec<u8>, MultiValue>> {
    let answer = ask_plugin(lua, test, parts, method, args).await?;
    settle(lua, test, parts).await?;
    Ok(answer)
}

/// Calls the plugin service of the plugin under test and waits for its
/// reply, without settling. The caller settles once it has used the reply.
async fn ask_plugin(
    lua: &Lua,
    test: &Test,
    parts: &Parts,
    method: &str,
    args: Vec<u8>,
) -> mlua::Result<Result<Vec<u8>, MultiValue>> {
    let rx = match parts.send_plugin(method, args) {
        Ok(rx) => rx,
        Err(e) => return Ok(Err(send_failed(lua, &e)?)),
    };
    let answer = wait_reply(lua, test, parts, rx).await?;
    match answer {
        Some(Answer::Ok(bytes)) => Ok(Ok(bytes)),
        Some(Answer::Failed(e)) => Ok(Err(failed(lua, &e.code, &e.message, &e.next)?)),
        None => Ok(Err(failed(
            lua,
            UNAVAILABLE.as_str(),
            "the plugin never answered",
            "",
        )?)),
    }
}

/// The plugin's state nodes, derived from its log as the server derives them.
#[derive(Default)]
struct Tree(BTreeMap<(Address, String), Sv>);

impl TreeRead for Tree {
    fn get(&self, addr: &Address, prop: &str) -> Option<&Sv> {
        self.0.get(&(addr.clone(), prop.to_string()))
    }

    fn exists(&self, addr: &Address) -> bool {
        self.0.keys().any(|(a, _)| a == addr)
    }
}

fn derive(parts: &Parts) -> Tree {
    let mut tree = Tree::default();
    let deriver = PluginDeriver;
    for e in parts.plugin_log() {
        if !deriver.kinds().contains(&e.kind.as_str()) {
            continue;
        }
        let ops = {
            let mut tx = Tx::new(&tree);
            if deriver.derive(&parts.plugin, &e, &mut tx).is_err() {
                continue;
            }
            tx.into_ops()
        };
        for op in ops {
            match op {
                Op::Set { addr, prop, value } => {
                    if value.is_null() {
                        tree.0.remove(&(addr, prop));
                    } else {
                        tree.0.insert((addr, prop), value);
                    }
                }
                Op::Add { addr, prop, n } => {
                    let cur = match tree.0.get(&(addr.clone(), prop.clone())) {
                        Some(Sv::U64(v)) => *v,
                        _ => 0,
                    };
                    let v = if n >= 0 {
                        cur.saturating_add(n.unsigned_abs())
                    } else {
                        cur.saturating_sub(n.unsigned_abs())
                    };
                    tree.0.insert((addr, prop), Sv::U64(v));
                }
                Op::Remove { addr } => tree.0.retain(|(a, _), _| !a.is_within(&addr)),
            }
        }
    }
    // Mounts and accents are ephemeral nodes, written past the log.
    tree.0.extend(parts.ui_nodes());
    tree
}

fn tree_value(lua: &Lua, v: &Sv) -> mlua::Result<Lv> {
    Ok(match v {
        Sv::Null => Lv::Nil,
        Sv::Bool(b) => Lv::Boolean(*b),
        Sv::I64(n) => Lv::Number(*n as f64),
        Sv::U64(n) | Sv::Time(n) => Lv::Number(*n as f64),
        Sv::F64(x) => Lv::Number(*x),
        Sv::Str(s) => Lv::String(lua.create_string(s)?),
        Sv::Bytes(b) => Lv::Buffer(lua.create_buffer(b.as_ref())?),
        Sv::Addr(a) => Lv::String(lua.create_string(a.to_string())?),
        Sv::List(items) => {
            let t = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                t.raw_set(i + 1, tree_value(lua, item)?)?;
            }
            Lv::Table(t)
        }
        Sv::Map(entries) => {
            let t = lua.create_table()?;
            for (k, item) in entries {
                t.raw_set(k.as_str(), tree_value(lua, item)?)?;
            }
            Lv::Table(t)
        }
    })
}

/// `ui/usage` below the plugin's node; "" is the plugin's node itself.
fn node_at(plugin: &Address, path: &str) -> mlua::Result<Address> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if !parts.len().is_multiple_of(2) {
        return Err(bad(format!(
            "{path:?} is not a node path: kind/id pairs, such as ui/usage"
        )));
    }
    let mut at = plugin.clone();
    for pair in parts.chunks(2) {
        at = at
            .child(pair[0], pair[1])
            .map_err(|e| bad(format!("{path:?}: {e}")))?;
    }
    Ok(at)
}

fn props(lua: &Lua, tree: &Tree, at: &Address) -> mlua::Result<Option<Table>> {
    let mut found = false;
    let t = lua.create_table()?;
    for ((a, prop), v) in &tree.0 {
        if a == at {
            found = true;
            t.raw_set(prop.as_str(), tree_value(lua, v)?)?;
        }
    }
    Ok(found.then_some(t))
}

/// An enum prop as a plugin reads it (`screen`); nil when it is not set.
fn enum_prop(
    tree: &Tree,
    at: &Address,
    prop: &str,
    full_name: &str,
) -> mlua::Result<Option<String>> {
    let n = match tree.get(at, prop) {
        Some(Sv::I64(n)) => *n,
        Some(Sv::U64(n)) => i64::try_from(*n).unwrap_or(0),
        _ => 0,
    };
    if n == 0 {
        return Ok(None);
    }
    codec::enum_value(full_name, i32::try_from(n).unwrap_or(0)).map(Some)
}

/// A list prop of encoded `full_name` messages, each as the plugin's table.
fn messages(
    lua: &Lua,
    tree: &Tree,
    at: &Address,
    prop: &str,
    full_name: &str,
) -> mlua::Result<Table> {
    let desc = codec::message(full_name)?;
    let out = lua.create_table()?;
    if let Some(Sv::List(items)) = tree.get(at, prop) {
        for item in items {
            if let Sv::Bytes(b) = item {
                out.raw_push(codec::decode_to_lua(lua, &desc, b)?)?;
            }
        }
    }
    Ok(out)
}

fn str_prop(tree: &Tree, at: &Address, prop: &str) -> String {
    match tree.get(at, prop) {
        Some(Sv::Str(s)) => s.clone(),
        _ => String::new(),
    }
}

/// Mount `at` (spec 9.6) as a spec reads it: `{ Slot, Show, Title, Order,
/// Target, At, Problem, Nodes }` (Show nil when not set), each node a
/// UiNode in the bindings' shape, in pre-order.
fn mount_table(lua: &Lua, tree: &Tree, at: &Address) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set(
        "Slot",
        enum_prop(tree, at, "slot", "h7.svc.plugins.UiSlot")?,
    )?;
    t.raw_set(
        "Show",
        enum_prop(tree, at, "show", "h7.svc.plugins.UiShow")?,
    )?;
    t.raw_set("Title", str_prop(tree, at, "title"))?;
    let order = match tree.get(at, "order") {
        Some(Sv::F64(x)) => *x,
        _ => 0.0,
    };
    t.raw_set("Order", order)?;
    t.raw_set("Target", str_prop(tree, at, "target"))?;
    let seq = match tree.get(at, "at") {
        Some(Sv::U64(n)) => *n as f64,
        _ => 0.0,
    };
    t.raw_set("At", seq)?;
    t.raw_set("Problem", str_prop(tree, at, "problem"))?;
    t.raw_set(
        "Nodes",
        messages(lua, tree, at, "nodes", "h7.svc.plugins.UiNode")?,
    )?;
    Ok(t)
}

/// Accent `at` (spec 9.6) as a spec reads it: `{ Kind, Label, Colors,
/// Words }`, each colour `{ Tone, Color }`.
fn accent_table(lua: &Lua, tree: &Tree, at: &Address) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set(
        "Kind",
        enum_prop(tree, at, "kind", "h7.svc.plugins.AccentKind")?,
    )?;
    t.raw_set("Label", str_prop(tree, at, "label"))?;
    t.raw_set(
        "Colors",
        messages(lua, tree, at, "colors", "h7.svc.plugins.UiColor")?,
    )?;
    let words = lua.create_table()?;
    if let Some(Sv::List(items)) = tree.get(at, "words") {
        for item in items {
            if let Sv::Str(w) = item {
                words.raw_push(w.as_str())?;
            }
        }
    }
    t.raw_set("Words", words)?;
    Ok(t)
}

/// The caller the spec's window stamps on a call, as the gateway does
/// (contract spec 5.3). A window opens if none is.
fn caller(parts: &Parts, kind: i::CallerKind, thread: Option<&str>) -> i::Caller {
    let w = parts.windows.open();
    i::Caller {
        kind: kind as i32,
        client: Some(w.client.to_string()),
        thread: thread.map(String::from),
        token: w.token,
    }
}

/// Keeps the intents a command's or key's reply carried.
fn keep(parts: &Parts, reply: Option<i::CommandReply>) {
    if let Some(reply) = reply {
        parts.windows.record(reply.intents);
    }
}

/// A node's path as `plugin.ui_event` names it: `"0.1"`, or a panel
/// element's index.
fn path_of(v: Lv, what: &str) -> mlua::Result<String> {
    match v {
        Lv::String(s) => Ok(s.to_str()?.to_string()),
        Lv::Integer(n) if n >= 0 => Ok(n.to_string()),
        Lv::Number(x) if x >= 0.0 && x.fract() == 0.0 => Ok((x as i64).to_string()),
        other => Err(bad(format!(
            "{what}: a path is a string such as \"0.1\" (\"\" is the root), or a panel element's index, got {}",
            other.type_name()
        ))),
    }
}

/// The view `Close` names: one of the plugin's own mounts by id (a panel
/// is `panel.<id>`), or a View as `Intents` gives it.
fn view_of(plugin: &str, v: Lv) -> mlua::Result<i::View> {
    let mut view = match v {
        Lv::String(s) => i::View {
            kind: i::ViewKind::Mount as i32,
            mount: Some(s.to_str()?.to_string()),
            ..i::View::default()
        },
        Lv::Table(t) => {
            let desc = codec::message("h7.svc.intents.View")?;
            let bytes = codec::encode_from_lua(&desc, Lv::Table(t), "Close's view")?;
            i::View::decode(bytes.as_slice()).map_err(mlua::Error::external)?
        }
        other => {
            return Err(bad(format!(
                "Close takes a mount id or a View, got {}",
                other.type_name()
            )));
        }
    };
    if view.kind == i::ViewKind::Mount as i32 && view.plugin.as_deref().unwrap_or("").is_empty() {
        view.plugin = Some(plugin.to_string());
    }
    Ok(view)
}

/// The prompt `Answer` names: its address or id, an Ask, or an ask intent.
fn prompt_of(v: &Lv) -> mlua::Result<String> {
    let usage = || bad("Answer takes a prompt: its address, an Ask, or an ask intent from Intents");
    match v {
        Lv::String(s) => Ok(s.to_str()?.to_string()),
        Lv::Table(t) => {
            let ask = match t.raw_get::<Lv>("Ask")? {
                Lv::Table(ask) => ask,
                _ => t.clone(),
            };
            match ask.raw_get::<Lv>("Prompt")? {
                Lv::String(s) => Ok(s.to_str()?.to_string()),
                _ => Err(usage()),
            }
        }
        _ => Err(usage()),
    }
}

/// A UI event from the spec's window, through the real `plugin.ui_event`
/// path: whether the plugin handled it.
fn ui_event(
    lua: &Lua,
    this: &TestRef,
    mount: String,
    path: String,
    kind: &str,
    value: String,
) -> mlua::Result<MultiValue> {
    this.drive(lua, async |lua, test, parts| {
        let req = UiEventRequest {
            mount: mount.clone(),
            path: path.clone(),
            kind: kind.to_string(),
            value: value.clone(),
            thread: None,
            caller: Some(caller(parts, i::CallerKind::Window, None)),
        }
        .encode_to_vec();
        match call_plugin(lua, test, parts, "ui_event", req).await? {
            Ok(b) => {
                let handled = UiEventReply::decode(b.as_slice())
                    .map_err(mlua::Error::external)?
                    .handled;
                done(lua, handled)
            }
            Err(f) => Ok(f),
        }
    })
}

/// `thread/<id>` on the fake H7's node, or a full thread address.
fn thread_addr(node: &Address, thread: &str) -> mlua::Result<Address> {
    let addr = match thread.strip_prefix("thread/") {
        Some(id) => node.child("thread", id),
        None => thread.parse::<Address>(),
    }
    .map_err(|e| bad(format!("{thread:?} is not a thread: {e}")))?;
    if addr.pairs().next().map(|(k, _)| k) != Some("thread") {
        return Err(bad(format!("{thread:?} is not a thread: use thread/<id>")));
    }
    Ok(addr)
}

/// The backend an entry names, as the thread deriver reads it, from the
/// spec's body table.
fn backend_of(kind: &str, body: &Lv) -> Option<String> {
    let Lv::Table(t) = body else {
        return None;
    };
    let text = |t: &Table, k: &str| t.raw_get::<Option<String>>(k).ok().flatten();
    match kind {
        "thread.created" | "thread.backend_swapped" => text(t, "Backend"),
        "thread.route_changed" => {
            (t.raw_get::<Option<Table>>("Route").ok().flatten()).and_then(|r| text(&r, "Backend"))
        }
        _ => None,
    }
}

/// `h:Emit(thread, kind, body)` (plugin API v3 16.6): appends an entry of
/// log kind `kind` (`tool_result` is `thread.tool_result`) to `thread`'s
/// log, stamps `turn` and `backend` as the thread deriver would, and sends
/// its `threads.appended`, which `Threads.Events` delivers typed. Returns
/// the entry's seq.
fn emit_thread(
    lua: &Lua,
    this: &TestRef,
    thread: &str,
    kind: &str,
    body: Lv,
) -> mlua::Result<MultiValue> {
    let kind = h7_plugins_runtime::events::log_kind(kind);
    let Some(info) = registry::event_by_log_kind(&kind) else {
        return Err(bad(format!("{kind} is not a log kind")));
    };
    let desc = codec::message(info.message)?;
    let backend = backend_of(&kind, &body);
    // Always a table, as the plugin gets the body: even a one-field kind.
    let bytes = codec::message_from_lua(&desc, body, &format!("the {kind} entry"))?;
    let bytes = bytes.encode_to_vec();
    this.drive(lua, async |lua, test, parts| {
        let addr = thread_addr(&parts.node, thread)?;
        let now = (test.node.borrow().as_ref())
            .map(|n| n.clock.now())
            .unwrap_or_default();
        let (from_seq, seq) = parts.threads.append(&addr, &kind, now, bytes, backend);
        let event = AppendedEvent {
            thread: addr.to_string(),
            seq,
            kind: kind.clone(),
            from_seq,
            from_hash: Vec::new(),
        };
        let svc = (parts.node)
            .child("svc", "threads")
            .map_err(|e| bad(format!("svc/threads: {e}")))?;
        let _ = parts.subs.publish(&svc, "appended", &event.encode_to_vec());
        done(lua, seq)
    })
}

impl TestRef {
    /// Runs `f` on the running fake H7 inside its runtime, then settles.
    fn drive<R>(
        &self,
        lua: &Lua,
        f: impl AsyncFnOnce(&Lua, &Test, &Parts) -> mlua::Result<R>,
    ) -> mlua::Result<R> {
        let test = &*self.0;
        if test.busy.get() {
            return Err(bad(
                "a stub cannot drive its H7Test: return the reply, and act after the call",
            ));
        }
        let node = test.node.borrow();
        let Some(node) = node.as_ref() else {
            return Err(bad("the H7Test has not started: call h:Start() first"));
        };
        let (Some(rt), Some(parts)) = (node.rt(), node.parts.as_ref()) else {
            return Err(bad("the H7Test has stopped"));
        };
        test.busy.set(true);
        let out = rt.block_on(async {
            let r = f(lua, test, parts).await?;
            settle(lua, test, parts).await?;
            Ok(r)
        });
        test.busy.set(false);
        test.judge(parts);
        out
    }

    /// Reads the running fake H7 without moving it.
    fn read<R>(&self, f: impl FnOnce(&Node, &Parts) -> mlua::Result<R>) -> mlua::Result<R> {
        let node = self.0.node.borrow();
        let Some(node) = node.as_ref() else {
            return Err(bad("the H7Test has not started: call h:Start() first"));
        };
        let Some(parts) = node.parts.as_ref() else {
            return Err(bad("the H7Test has stopped"));
        };
        f(node, parts)
    }
}

impl UserData for TestRef {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_method(
            "Stub",
            |lua, this, (service, method, value): (String, String, Lv)| {
                let key = service_key(&service)?;
                let name = method.to_snake_case();
                if registry::method(&key, &name).is_none() {
                    let have: Vec<&str> = registry::METHODS
                        .iter()
                        .filter(|x| x.service == key)
                        .map(|x| x.method)
                        .collect();
                    return Err(bad(format!(
                        "{key} has no call {method} (it has {})",
                        have.join(", ")
                    )));
                }
                this.0.stubs.borrow_mut().insert((key, name), value);
                done(lua, ())
            },
        );

        m.add_method("Start", |lua, this, ()| {
            let test = &*this.0;
            if test.busy.get() {
                return Err(bad("a stub cannot start an H7Test"));
            }
            if test.node.borrow().is_some() {
                return Err(bad("the H7Test has started already"));
            }
            let settings = test.settings.borrow().clone();
            let gates = Gates {
                workspaces: Arc::clone(&test.workspaces),
                consents: Arc::clone(&test.consents),
                dry: test.dry,
            };
            let mut plugins = vec![&*test.plugin];
            plugins.extend(test.others.iter());
            let node = Node::start(&plugins, test.start_ms, &settings, gates)
                .map_err(|e| bad(chain(&e)))?;
            test.judged.set(0);
            *test.node.borrow_mut() = Some(node);
            this.drive(lua, async |_, _, _| Ok(()))?;
            done(lua, ())
        });

        m.add_method(
            "Command",
            |lua, this, (name, args, thread): (String, Option<String>, Option<String>)| {
                this.drive(lua, async |lua, test, parts| {
                    let req = CommandRequest {
                        name: name.clone(),
                        args: args.clone().unwrap_or_default(),
                        thread: thread.clone(),
                        caller: Some(caller(parts, i::CallerKind::Window, thread.as_deref())),
                        request: Some(test.next_request()),
                    }
                    .encode_to_vec();
                    // The reply's intents come before any the settle sends.
                    let answer = ask_plugin(lua, test, parts, "command", req).await?;
                    let ran = match answer {
                        Ok(b) => {
                            let r = CommandReply::decode(b.as_slice())
                                .map_err(mlua::Error::external)?;
                            keep(parts, r.reply);
                            Ok(r.ran)
                        }
                        Err(f) => Err(f),
                    };
                    settle(lua, test, parts).await?;
                    match ran {
                        Ok(ran) => done(lua, ran),
                        Err(f) => Ok(f),
                    }
                })
            },
        );

        m.add_method(
            "Key",
            |lua, this, (action, thread): (String, Option<String>)| {
                this.drive(lua, async |lua, test, parts| {
                    let req = KeyRequest {
                        action: action.clone(),
                        thread: thread.clone(),
                        caller: Some(caller(parts, i::CallerKind::Key, thread.as_deref())),
                        request: Some(test.next_request()),
                    }
                    .encode_to_vec();
                    // The reply's intents come before any the settle sends.
                    let answer = ask_plugin(lua, test, parts, "key", req).await?;
                    let ran = match answer {
                        Ok(b) => {
                            let r =
                                KeyReply::decode(b.as_slice()).map_err(mlua::Error::external)?;
                            keep(parts, r.reply);
                            Ok(r.ran)
                        }
                        Err(f) => Err(f),
                    };
                    settle(lua, test, parts).await?;
                    match ran {
                        Ok(ran) => done(lua, ran),
                        Err(f) => Ok(f),
                    }
                })
            },
        );

        m.add_method(
            "Invoke",
            |lua, this, (function, args): (String, MultiValue)| {
                let list: Vec<serde_json::Value> = args
                    .into_iter()
                    .map(|v| lua.from_value::<serde_json::Value>(v))
                    .collect::<mlua::Result<_>>()?;
                let req = InvokeRequest {
                    function,
                    args: serde_json::Value::Array(list).to_string(),
                    depth: 0,
                }
                .encode_to_vec();
                this.drive(lua, async |lua, test, parts| {
                    match call_plugin(lua, test, parts, "invoke", req).await? {
                        Ok(b) => {
                            let json = InvokeReply::decode(b.as_slice())
                                .map_err(mlua::Error::external)?
                                .result;
                            let value: serde_json::Value =
                                serde_json::from_str(&json).map_err(mlua::Error::external)?;
                            done(lua, lua.to_value(&value)?)
                        }
                        Err(f) => Ok(f),
                    }
                })
            },
        );

        m.add_method("Health", |lua, this, ()| {
            this.drive(lua, async |lua, test, parts| {
                let req = HealthRequest {}.encode_to_vec();
                match call_plugin(lua, test, parts, "health", req).await? {
                    Ok(b) => {
                        let r = HealthReply::decode(b.as_slice()).map_err(mlua::Error::external)?;
                        let list = lua.create_table()?;
                        for (n, h) in (1..).zip(r.items) {
                            let t = lua.create_table()?;
                            t.raw_set("Level", h.level)?;
                            t.raw_set("Text", h.text)?;
                            t.raw_set("Next", h.next)?;
                            t.raw_set("Code", h.code)?;
                            t.raw_set("Class", h.class)?;
                            list.raw_set(n, t)?;
                        }
                        done(lua, list)
                    }
                    Err(f) => Ok(f),
                }
            })
        });

        m.add_method("Hook", |lua, this, (point, input): (String, Lv)| {
            let Some(info) = registry::hook_named(&point) else {
                let names: Vec<&str> = registry::HOOKS.iter().map(|h| h.name).collect();
                return Err(bad(format!(
                    "there is no hook point {point:?}; the points are {}",
                    names.join(", ")
                )));
            };
            let desc = codec::message(info.input)?;
            let bytes = codec::encode_from_lua(&desc, input, &format!("the {point} input"))?;
            this.drive(lua, async |lua, test, parts| {
                let plugin = test.plugin.name.clone();
                match run_hook(lua, test, parts, info.name, bytes.clone()).await? {
                    Ran::Outcome(Outcome::Verdict(v)) => done(lua, verdict_value(lua, &v)?),
                    Ran::Outcome(Outcome::Fault { code, why }) => failed(
                        lua,
                        code.as_str(),
                        &why,
                        "the plugin's log (h:Log()) shows what it did",
                    ),
                    Ran::Outcome(Outcome::NoHandler) => failed(
                        lua,
                        UNAVAILABLE.as_str(),
                        &format!("{plugin} has no handler for {point}"),
                        &format!("call Hooks:On({point:?}, fn) as the plugin loads"),
                    ),
                    Ran::Lost => failed(
                        lua,
                        h7_errors::codes::PLUGIN_ERROR.as_str(),
                        &format!("{plugin} was stopped by faults: it counts as its fail choice"),
                        "h:Log() shows why it stopped",
                    ),
                    Ran::Stopped => failed(
                        lua,
                        UNAVAILABLE.as_str(),
                        &format!("{plugin} does not hold {point}"),
                        &format!(
                            "declare [hooks.{}] in plugin.toml and call Hooks:On({point:?}, fn) as the plugin loads",
                            info.key
                        ),
                    ),
                }
            })
        });

        m.add_method(
            "CallTool",
            |lua, this, (name, input, thread): (String, Lv, Option<String>)| {
                let json = match input {
                    Lv::Nil => serde_json::json!({}),
                    v => lua.from_value::<serde_json::Value>(v)?,
                };
                // An empty Luau table reads as a list; a tool takes an object.
                let json = match json {
                    serde_json::Value::Array(a) if a.is_empty() => serde_json::json!({}),
                    other => other,
                };
                let input = json.to_string();
                this.drive(lua, async |lua, test, parts| {
                    let plugin = test.plugin.name.clone();
                    let ran = run_tool(lua, test, parts, &name, input.clone(), thread.clone());
                    let ran = ran.await?;
                    if ran == ToolRan::Unknown {
                        return failed(
                            lua,
                            UNAVAILABLE.as_str(),
                            &format!("{plugin} declares no tool {name}"),
                            &format!("declare [tools.{name}] in plugin.toml"),
                        );
                    }
                    let (text, is_error) = host_tools::answer(&format!("{plugin}.{name}"), ran);
                    done(lua, (text, is_error))
                })
            },
        );

        m.add_method(
            "Search",
            |lua, this, (source, query, thread): (String, Option<String>, Option<String>)| {
                this.drive(lua, async |lua, test, parts| {
                    let plugin = test.plugin.name.clone();
                    let thread = context_thread(parts, thread.as_deref())?;
                    let query = query.clone().unwrap_or_default();
                    // A lazy plugin starts before the deadline does, as
                    // for a job: no time passes while it starts.
                    parts.host.source_called(&plugin, &source).await;
                    let context = parts.host.context();
                    let limit = h7_plugins_host::context::MAX_RESULTS;
                    let search = context.search(&plugin, &source, &query, limit, &thread);
                    let ms = h7_plugins_host::context::SEARCH_MS;
                    match run_context(lua, test, parts, ms, search).await? {
                        Ok(choices) => {
                            let reply = h7_services_api::pb::context::SearchReply { choices };
                            let desc = codec::message("h7.svc.context.SearchReply")?;
                            // An empty list may decode as nil: it is an empty table.
                            let got =
                                match codec::decode_to_lua(lua, &desc, &reply.encode_to_vec())? {
                                    Lv::Table(t) => t.get::<Option<Table>>("Choices")?,
                                    _ => None,
                                };
                            match got {
                                Some(t) => done(lua, t),
                                None => done(lua, lua.create_table()?),
                            }
                        }
                        Err(e) => context_failed(lua, e),
                    }
                })
            },
        );

        m.add_method(
            "Fetch",
            |lua, this, (source, id, thread): (String, String, Option<String>)| {
                this.drive(lua, async |lua, test, parts| {
                    let plugin = test.plugin.name.clone();
                    let thread = context_thread(parts, thread.as_deref())?;
                    parts.host.source_called(&plugin, &source).await;
                    let context = parts.host.context();
                    let fetch = context.fetch(&plugin, &source, &id, &thread);
                    let ms = h7_plugins_host::context::FETCH_MS;
                    match run_context(lua, test, parts, ms, fetch).await? {
                        Ok(item) => {
                            let desc = codec::message("h7.svc.context.ContextItem")?;
                            done(
                                lua,
                                codec::decode_to_lua(lua, &desc, &item.encode_to_vec())?,
                            )
                        }
                        Err(e) => context_failed(lua, e),
                    }
                })
            },
        );

        m.add_method(
            "Emit",
            |lua, this, (service, event, value): (String, String, Lv)| {
                // A thread's address and a log kind: a typed thread event.
                if service.contains('/') {
                    return emit_thread(lua, this, &service, &event, value);
                }
                let key = service_key(&service)?;
                let name = event.to_snake_case();
                let Some(info) = registry::event(&key, &name) else {
                    return Err(bad(format!("{key} has no event {event}")));
                };
                let desc = codec::message(info.message)?;
                let bytes =
                    codec::encode_from_lua(&desc, value, &format!("the {key}.{name} event"))?;
                this.drive(lua, async |lua, _, parts| {
                    let svc = parts
                        .node
                        .child("svc", &key)
                        .map_err(|e| bad(format!("svc/{key}: {e}")))?;
                    let sent = parts.subs.publish(&svc, info.event, &bytes);
                    done(lua, sent)
                })
            },
        );

        m.add_method("Advance", |lua, this, ms: f64| {
            if ms.is_nan() || ms < 0.0 || ms.fract() != 0.0 {
                return Err(bad(
                    "Advance takes a whole number of milliseconds, 0 or more",
                ));
            }
            this.drive(lua, async |lua, test, parts| {
                let clock = this
                    .0
                    .node
                    .borrow()
                    .as_ref()
                    .map(|n| n.clock.clone())
                    .ok_or_else(|| bad("the H7Test has stopped"))?;
                let target = clock.now().saturating_add(ms as u64);
                fire_jobs(parts).await?;
                loop {
                    settle(lua, test, parts).await?;
                    let now = clock.now();
                    if now >= target {
                        break;
                    }
                    // The next Tasks timer, job or run deadline, or the target.
                    let job = parts.schedule.next_due().await.ok().flatten();
                    let next = [
                        clock.next_due(target),
                        job.filter(|at| *at > now),
                        parts.jobs.next_deadline(now),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|at| *at < target)
                    .min()
                    .unwrap_or(target);
                    clock.set(next);
                    parts.jobs.clock.set(next);
                    tokio::time::advance(Duration::from_millis(next - now)).await;
                    fire_jobs(parts).await?;
                }
                done(lua, ())
            })
        });

        m.add_method("Now", |lua, this, ()| {
            let now = match this.0.node.borrow().as_ref() {
                Some(n) => n.clock.now(),
                None => this.0.start_ms,
            };
            done(lua, now as f64)
        });

        m.add_method("Calls", |lua, this, service: Option<String>| {
            let key = service.as_deref().map(service_key).transpose()?;
            this.read(|_, parts| {
                let calls = lock(&parts.fakes.calls).clone();
                let out = lua.create_table()?;
                for c in calls {
                    if key.as_ref().is_some_and(|k| *k != c.key) {
                        continue;
                    }
                    let Some(info) = registry::method(&c.key, &c.method) else {
                        continue;
                    };
                    let req = codec::message(info.request)?;
                    let t = lua.create_table()?;
                    t.raw_set("Service", c.key.as_str())?;
                    t.raw_set("Method", c.method.as_str())?;
                    t.raw_set("From", c.from.to_string())?;
                    t.raw_set("Args", codec::decode_to_lua(lua, &req, &c.args)?)?;
                    out.raw_push(t)?;
                }
                done(lua, out)
            })
        });

        // The dry run's trace (`Dry`): each call it held back, oldest
        // first, as `{ Method, Args, At }`.
        m.add_method("Effects", |lua, this, ()| {
            this.read(|_, parts| {
                let Some(dry) = parts.dry.as_ref() else {
                    return Err(bad(
                        "the H7Test is not dry: H7Test.new({ Dry = true }) runs the plugin dry",
                    ));
                };
                let out = lua.create_table()?;
                for e in dry.effects() {
                    let t = lua.create_table()?;
                    t.raw_set("Method", e.method)?;
                    t.raw_set("Args", e.args_summary)?;
                    t.raw_set("At", e.at_ms)?;
                    out.raw_push(t)?;
                }
                done(lua, out)
            })
        });

        // The plugin under test's calls H7 refused, oldest first.
        m.add_method("Refused", |lua, this, ()| {
            this.read(|_, parts| {
                let out = lua.create_table()?;
                for r in ours_refused(parts) {
                    out.raw_push(refusal_table(lua, &r)?)?;
                }
                done(lua, out)
            })
        });

        // The last of the plugin's calls H7 refused, or nil.
        m.add_method("LastRefusal", |lua, this, ()| {
            this.read(|_, parts| {
                let refused = ours_refused(parts);
                match refused.last() {
                    Some(r) => done(lua, refusal_table(lua, r)?),
                    None => done(lua, Lv::Nil),
                }
            })
        });

        // A workspace at `path`: "read", or "write" where the plugin may
        // change files once it has write consent.
        m.add_method("Workspace", |lua, this, (path, level): (String, String)| {
            let write = match level.as_str() {
                "read" => false,
                "write" => true,
                other => {
                    return Err(bad(format!(
                        "Workspace takes \"read\" or \"write\", got {other:?}"
                    )));
                }
            };
            if path.is_empty() {
                return Err(bad("Workspace needs a folder, such as \"/work/app\""));
            }
            this.0
                .workspaces
                .set(PathBuf::from(path), write)
                .map_err(|e| bad(format!("Workspace: {e}")))?;
            done(lua, ())
        });

        // The person's answer when the plugin asks for `scope`
        // (`exec:run`): yes or declined, the default.
        m.add_method("Consent", |lua, this, (scope, yes): (String, bool)| {
            let usage = || {
                bad(format!(
                    "Consent takes a scope that asks for consent, such as \"exec:run\", got {scope:?}"
                ))
            };
            let (service, name) = scope.split_once(':').ok_or_else(usage)?;
            let tool = format!("{}:{name}", service_key(service)?);
            if h7_plugins_host::consent::scope(&tool).is_none() {
                return Err(usage());
            }
            lock(&this.0.consents).insert(tool, yes);
            done(lua, ())
        });

        // `ExpectRefusal` begins: refusals with `code` do not fail the spec.
        m.add_method("ExpectBegin", |lua, this, code: String| {
            let mut expecting = this.0.expecting.borrow_mut();
            if expecting.is_some() {
                return Err(bad("ExpectRefusal runs one at a time: it does not nest"));
            }
            *expecting = Some(Expecting {
                code,
                came: Vec::new(),
            });
            done(lua, ())
        });

        // `ExpectRefusal` ends: the first refusal it let through, or nil.
        m.add_method("ExpectEnd", |lua, this, ()| {
            let ended = this.0.expecting.borrow_mut().take();
            match ended.and_then(|e| e.came.into_iter().next()) {
                Some(r) => done(lua, refusal_table(lua, &r)?),
                None => done(lua, Lv::Nil),
            }
        });

        // What failed the spec since the last step, or nil.
        m.add_method("TakeFaults", |lua, this, ()| {
            let faults = this.0.take_faults();
            if faults.is_empty() {
                done(lua, Lv::Nil)
            } else {
                done(lua, faults.join("\n"))
            }
        });

        m.add_method("Node", |lua, this, path: Option<String>| {
            this.read(|_, parts| {
                let at = node_at(&parts.plugin, path.as_deref().unwrap_or(""))?;
                let tree = derive(parts);
                done(lua, props(lua, &tree, &at)?)
            })
        });

        m.add_method("Mount", |lua, this, id: String| {
            this.read(|_, parts| {
                let at = node_at(&parts.plugin, &format!("ui/{id}"))?;
                let tree = derive(parts);
                if !tree.exists(&at) {
                    return done(lua, Lv::Nil);
                }
                done(lua, mount_table(lua, &tree, &at)?)
            })
        });

        m.add_method("Accent", |lua, this, id: String| {
            this.read(|_, parts| {
                let at = node_at(&parts.plugin, &format!("accent/{id}"))?;
                let tree = derive(parts);
                if !tree.exists(&at) {
                    return done(lua, Lv::Nil);
                }
                done(lua, accent_table(lua, &tree, &at)?)
            })
        });

        // A panel is a listed screen mount, `panel.<id>` (spec 9.6): its
        // elements are the nodes under the root, each with its Id and Kind.
        m.add_method("Panel", |lua, this, id: String| {
            this.read(|_, parts| {
                let at = node_at(
                    &parts.plugin,
                    &format!("ui/{}{id}", h7_plugins_runtime::ui::PANEL_PREFIX),
                )?;
                let tree = derive(parts);
                if !tree.exists(&at) {
                    return done(lua, Lv::Nil);
                }
                let mount = mount_table(lua, &tree, &at)?;
                let t = lua.create_table()?;
                t.raw_set("Title", mount.get::<String>("Title")?)?;
                let elements = lua.create_table()?;
                let nodes: Table = mount.get("Nodes")?;
                for node in nodes.sequence_values::<Table>().skip(1) {
                    let node = node?;
                    node.raw_set("Id", node.get::<Lv>("Key")?)?;
                    let kind: Lv = node.get("Component")?;
                    // A button's words are its label.
                    if let Lv::String(k) = &kind
                        && &*k.to_str()? == "button"
                    {
                        node.raw_set("Label", node.get::<Lv>("Text")?)?;
                    }
                    node.raw_set("Kind", kind)?;
                    elements.raw_push(node)?;
                }
                t.raw_set("Elements", elements)?;
                done(lua, t)
            })
        });

        // The log of the plugin under test, or of another it loaded.
        m.add_method("Log", |lua, this, name: Option<String>| {
            this.read(|node, parts| {
                let name = name.as_deref().unwrap_or(&node.name);
                let lines = parts.host.log(name).map_err(mlua::Error::external)?;
                let out = lua.create_table()?;
                for l in lines {
                    let level = match l.level {
                        h7_plugins_runtime::faults::Level::Info => "info",
                        h7_plugins_runtime::faults::Level::Warn => "warn",
                        h7_plugins_runtime::faults::Level::Error => "error",
                    };
                    out.raw_push(format!("{level}: {}", l.text))?;
                }
                done(lua, out)
            })
        });

        // The plugin under test as /plugins lists it, or another it loaded.
        m.add_method("Status", |lua, this, name: Option<String>| {
            this.read(|node, parts| {
                let name = name.as_deref().unwrap_or(&node.name);
                let info = parts.host.list().into_iter().find(|p| p.name == name);
                let Some(info) = info else {
                    return done(lua, Lv::Nil);
                };
                let desc = codec::message("h7.svc.plugins.PluginInfo")?;
                done(
                    lua,
                    codec::decode_to_lua(lua, &desc, &info.encode_to_vec())?,
                )
            })
        });

        m.add_method("Notices", |lua, this, ()| {
            this.read(|_, parts| {
                let out = lua.create_table()?;
                for n in parts.notices() {
                    if !n.addr.is_within(&parts.plugin) {
                        continue;
                    }
                    let t = lua.create_table()?;
                    t.raw_set("Code", n.code)?;
                    t.raw_set("Detail", n.detail)?;
                    out.raw_push(t)?;
                }
                done(lua, out)
            })
        });

        m.add_method("SetSetting", |lua, this, (key, value): (String, Lv)| {
            let what = format!("SetSetting({key:?})");
            let value = setting_value(value, &what)?;
            {
                let mut settings = this.0.settings.borrow_mut();
                match value {
                    Some(v) => settings.insert(key, v),
                    None => settings.remove(&key),
                };
            }
            if this.0.node.borrow().is_none() {
                // Saved when the H7Test starts.
                return done(lua, ());
            }
            let (name, settings) = (this.0.plugin.name.clone(), this.0.settings.borrow().clone());
            this.drive(lua, async |lua, _, parts| {
                parts
                    .save_settings(&name, &settings)
                    .map_err(|e| bad(format!("{what}: {e}")))?;
                parts.host.settings_saved(&name).await;
                done(lua, ())
            })
        });

        m.add_method("Options", |lua, this, ()| {
            let name = this.0.plugin.name.clone();
            let settings = this.0.settings.borrow().clone();
            this.read(|_, parts| {
                let listing = parts.host.listings().borrow().get(&name).cloned();
                let desc = codec::message("h7.svc.catalog.Option")?;
                let out = lua.create_table()?;
                for mut option in listing.map(|l| l.options).unwrap_or_default() {
                    option.value = settings.get(&option.id).and_then(option_text);
                    out.raw_push(codec::decode_to_lua(lua, &desc, &option.encode_to_vec())?)?;
                }
                done(lua, out)
            })
        });

        m.add_method("Press", |lua, this, (mount, path): (String, Lv)| {
            let path = path_of(path, "Press")?;
            ui_event(lua, this, mount, path, "press", String::new())
        });

        m.add_method(
            "Change",
            |lua, this, (mount, path, value): (String, Lv, String)| {
                let path = path_of(path, "Change")?;
                ui_event(lua, this, mount, path, "change", value)
            },
        );

        m.add_method("Submit", |lua, this, (mount, path): (String, Lv)| {
            let path = path_of(path, "Submit")?;
            ui_event(lua, this, mount, path, "submit", String::new())
        });

        // Every intent the plugin sent, oldest first, with where it went.
        m.add_method("Intents", |lua, this, ()| {
            this.read(|_, parts| {
                let desc = codec::message("h7.svc.intents.Intent")?;
                let out = lua.create_table()?;
                for s in parts.windows.sent() {
                    let t = codec::decode_to_lua(lua, &desc, &s.intent.encode_to_vec())?;
                    if let Lv::Table(t) = &t {
                        t.raw_set("To", s.to.word())?;
                    }
                    out.raw_push(t)?;
                }
                done(lua, out)
            })
        });

        // The replies the person read: each reply intent's Reply, with
        // the Request a later one answers.
        m.add_method("Replies", |lua, this, ()| {
            this.read(|_, parts| {
                let desc = codec::message("h7.svc.intents.Reply")?;
                let out = lua.create_table()?;
                for s in parts.windows.sent() {
                    let Some(reply) = s.intent.reply.as_ref() else {
                        continue;
                    };
                    let t = codec::decode_to_lua(lua, &desc, &reply.encode_to_vec())?;
                    if let Lv::Table(t) = &t {
                        t.raw_set("Request", s.intent.request.as_deref())?;
                        t.raw_set("To", s.to.word())?;
                    }
                    out.raw_push(t)?;
                }
                done(lua, out)
            })
        });

        // Answers an open ask as the prompt desk does: first answer wins.
        // The gateway's shape check runs first, as on a real server.
        m.add_method("Answer", |lua, this, (prompt, value): (Lv, String)| {
            let prompt = prompt_of(&prompt)?;
            this.drive(lua, async |lua, test, parts| {
                let at = match prompt.parse::<Address>() {
                    Ok(a) => a,
                    Err(_) => parts
                        .plugin
                        .child("prompt", &prompt)
                        .map_err(|e| bad(format!("prompt {prompt:?}: {e}")))?,
                };
                let nodes = parts.ui_nodes();
                let prop = |name: &str| {
                    nodes
                        .iter()
                        .find(|((a, p), _)| *a == at && p == name)
                        .map(|(_, v)| v)
                };
                if prop("status").is_none() {
                    return Err(bad(format!(
                        "no ask waits at {at}: it was answered, timed out or declined"
                    )));
                }
                let choices: Vec<&str> = match prop("choices") {
                    Some(Sv::List(ids)) => ids.iter().filter_map(Sv::as_str).collect(),
                    _ => Vec::new(),
                };
                let paged = prop("source").and_then(Sv::as_str).is_some();
                if let Err(e) = h7_gateway::prompt::check_answer(
                    prop("form").and_then(Sv::as_i64),
                    (!paged).then_some(&choices[..]),
                    prop("pattern").and_then(Sv::as_str),
                    &value,
                ) {
                    return failed(lua, codes::GATEWAY_BAD_REQUEST.as_str(), &e.to_string(), "");
                }
                let req = ReplyRequest {
                    prompt: at.to_string(),
                    answer: Some(value.clone()),
                    by: parts.windows.current().map(|w| w.client.to_string()),
                    timed_out: false,
                }
                .encode_to_vec();
                let rx = match parts.send_plugin_from(&parts.desk, "reply", req) {
                    Ok(rx) => rx,
                    Err(e) => return send_failed(lua, &e),
                };
                match wait_reply(lua, test, parts, rx).await? {
                    Some(Answer::Ok(_)) => done(lua, ()),
                    Some(Answer::Failed(e)) => failed(lua, &e.code, &e.message, &e.next),
                    None => failed(lua, UNAVAILABLE.as_str(), "the plugin never answered", ""),
                }
            })
        });

        // One page of a paged ask, as the window that shows it asks for
        // it through plugin.ask_page: `{ Choices, More }`. Page 1 is the
        // first, as the plugin's Source sees it.
        m.add_method(
            "Page",
            |lua, this, (prompt, query, page): (Lv, Option<String>, Option<u32>)| {
                let prompt = prompt_of(&prompt)?;
                let page = page.unwrap_or(1);
                if page == 0 {
                    return Err(bad("Page counts pages from 1"));
                }
                this.drive(lua, async |lua, test, parts| {
                    let at = match prompt.parse::<Address>() {
                        Ok(a) => a,
                        Err(_) => parts
                            .plugin
                            .child("prompt", &prompt)
                            .map_err(|e| bad(format!("prompt {prompt:?}: {e}")))?,
                    };
                    let req = AskPageRequest {
                        prompt: at.to_string(),
                        query: query.clone().unwrap_or_default(),
                        page: page - 1,
                        thread: None,
                        caller: Some(caller(parts, i::CallerKind::Window, None)),
                    }
                    .encode_to_vec();
                    match call_plugin(lua, test, parts, "ask_page", req).await? {
                        Ok(b) => {
                            let desc = codec::message("h7.svc.plugin.AskPageReply")?;
                            let t = codec::decode_to_lua(lua, &desc, &b)?;
                            done(lua, t)
                        }
                        Err(f) => Ok(f),
                    }
                })
            },
        );

        // Completes one argument of one of the plugin's commands, as a
        // window does through plugin.complete (plugin API v3 10.1): the
        // choices its completer gives, `{ Id, Label, ... }` each.
        m.add_method(
            "Complete",
            |lua, this, (command, arg, partial, thread): (String, String, Option<String>, Option<String>)| {
                this.drive(lua, async |lua, test, parts| {
                    let req = CompleteRequest {
                        name: command.clone(),
                        arg: arg.clone(),
                        partial: partial.clone().unwrap_or_default(),
                        thread: thread.clone(),
                        caller: Some(caller(parts, i::CallerKind::Window, thread.as_deref())),
                    }
                    .encode_to_vec();
                    match call_plugin(lua, test, parts, "complete", req).await? {
                        Ok(b) => {
                            let desc = codec::message("h7.svc.plugin.CompleteReply")?;
                            // An empty list may decode as nil: it is an empty table.
                            let choices = match codec::decode_to_lua(lua, &desc, &b)? {
                                Lv::Table(t) => t.get::<Option<Table>>("Choices")?,
                                _ => None,
                            };
                            match choices {
                                Some(t) => done(lua, t),
                                None => done(lua, lua.create_table()?),
                            }
                        }
                        Err(f) => Ok(f),
                    }
                })
            },
        );

        // The person closes a view: its OnClose runs.
        m.add_method("Close", |lua, this, view: Lv| {
            let view = view_of(&this.0.plugin.name, view)?;
            this.drive(lua, async |lua, _, parts| {
                parts.host.intents().closed(&view);
                done(lua, ())
            })
        });

        // The window's session ends: the mounts only it drew go, and the
        // asks shown there end as declined. The next command, key or UI
        // event comes from a new window.
        m.add_method("EndSession", |lua, this, ()| {
            this.drive(lua, async |lua, _, parts| {
                if let Some(w) = parts.windows.end() {
                    parts.host.intents().ended(&w.client);
                }
                done(lua, ())
            })
        });

        m.add_method("Reload", |lua, this, ()| {
            let name = this.0.plugin.name.clone();
            this.drive(lua, async |lua, _, parts| {
                match parts.host.reload(&name).await {
                    Ok(()) => done(lua, ()),
                    Err(e) => failed(lua, UNAVAILABLE.as_str(), &e.to_string(), ""),
                }
            })
        });
    }
}

/// The refusals of the plugin under test's calls, not the other loaded
/// plugins' (those fail the spec at their step).
fn ours_refused(parts: &Parts) -> Vec<Refused> {
    let ours = parts.plugin.to_string();
    parts
        .refused()
        .into_iter()
        .filter(|r| r.from == ours)
        .collect()
}

/// A refusal as a spec reads it: `{ Code, Tool, Action, To, From }`.
fn refusal_table(lua: &Lua, r: &Refused) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("From", r.from.as_str())?;
    t.raw_set("Code", r.code.as_str())?;
    t.raw_set("Tool", r.tool.as_str())?;
    t.raw_set("Action", r.action.as_str())?;
    t.raw_set("To", r.to.as_str())?;
    Ok(t)
}

/// The `H7Test` table specs use: the Luau wrapper over the native methods.
pub(crate) fn h7test(lua: &Lua, plugin: Rc<Plugin>, made: Made) -> mlua::Result<Table> {
    let new = lua.create_function(move |lua, opts: Option<Table>| {
        let test = Rc::new(Test::new(Rc::clone(&plugin), opts)?);
        made.borrow_mut().push(Rc::clone(&test));
        lua.create_userdata(TestRef(test))
    })?;
    let error_mt = lua.create_table()?;
    lua.set_named_registry_value(ERROR_MT, &error_mt)?;
    lua.load(include_str!("h7test.luau"))
        .set_name("=H7Test")
        .call((new, error_mt))
}

/// The scratch thread `h7-server plugin dry-run` runs a plugin on.
pub const SCRATCH_THREAD: &str = "thread/dry-run";

/// The scratch thread's folder: a workspace the plugin may read, so its
/// workspace reads there go through.
pub const SCRATCH_FOLDER: &str = "/work/dry-run";

/// What a dry run saw (plugin API v3 16.6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DryTrace {
    pub name: String,
    /// The scratch thread it ran on.
    pub thread: String,
    /// The calls held back, oldest first.
    pub effects: Vec<h7_plugins_host::dry::DryEffect>,
    /// The reads that went through, as `<service>.<method>`, oldest first.
    /// Each got an empty success: nobody stubs them.
    pub reads: Vec<String>,
    /// Its calls H7 refused, as `<code> <tool>`.
    pub refused: Vec<String>,
    /// The errors in its log (a handler that raised, say), oldest first.
    pub faults: Vec<String>,
    /// Where the plugin ended: `running`, or its status and why.
    pub status: String,
}

/// The entries the scratch thread gets: a thread made, one turn.
fn scratch_entries(lua: &Lua) -> mlua::Result<Vec<(&'static str, Table)>> {
    let text = |k: &str, v: &str| -> mlua::Result<Table> {
        let t = lua.create_table()?;
        t.raw_set(k, v)?;
        Ok(t)
    };
    let created = text("Title", "dry run")?;
    created.raw_set("Cwd", SCRATCH_FOLDER)?;
    Ok(vec![
        ("created", created),
        ("user_message", text("Text", "dry run")?),
        ("turn_started", lua.create_table()?),
        ("text", text("Text", "dry run")?),
        ("turn_ended", text("Status", "completed")?),
    ])
}

/// A native method's `(false, err)` as text.
fn step(values: MultiValue, what: &str) -> mlua::Result<()> {
    let mut it = values.into_iter();
    if matches!(it.next(), Some(Lv::Boolean(true))) {
        return Ok(());
    }
    let why = match it.next() {
        Some(Lv::Table(t)) => {
            let code: Option<String> = t.raw_get("code")?;
            let message: Option<String> = t.raw_get("message")?;
            format!(
                "{}: {}",
                code.unwrap_or_default(),
                message.unwrap_or_default()
            )
        }
        _ => "it failed".into(),
    };
    Err(bad(format!("{what}: {why}")))
}

/// Starts the H7Test `ud`, then makes the scratch thread and runs its turn.
fn run_scratch(lua: &Lua, ud: &mlua::AnyUserData) -> mlua::Result<()> {
    step(ud.call_method("Start", ())?, "start")?;
    for (kind, body) in scratch_entries(lua)? {
        step(
            ud.call_method("Emit", (SCRATCH_THREAD, kind, body))?,
            &format!("the scratch thread's {kind} entry"),
        )?;
    }
    Ok(())
}

/// Runs `plugin` dry on a fresh fake H7, with the plugins it depends on
/// (`deps`) beside it as [`find_plugin`] finds them: it starts, then a
/// scratch thread is made and runs one turn. Reads go through and get an
/// empty success; every other call is held back and listed.
pub(crate) fn dry_trace(lua: &Lua, plugin: Rc<Plugin>, deps: &[String]) -> mlua::Result<DryTrace> {
    let opts = if deps.is_empty() {
        None
    } else {
        let opts = lua.create_table()?;
        opts.raw_set(
            "Plugins",
            lua.create_sequence_from(deps.iter().map(String::as_str))?,
        )?;
        Some(opts)
    };
    let mut test = Test::new(Rc::clone(&plugin), opts)?;
    test.dry = true;
    test.empty_reads = true;
    test.workspaces
        .set(PathBuf::from(SCRATCH_FOLDER), false)
        .map_err(|e| bad(format!("the scratch workspace: {e}")))?;
    let test = Rc::new(test);
    let ud = lua.create_userdata(TestRef(Rc::clone(&test)))?;
    let run = run_scratch(lua, &ud);
    let trace = {
        let node = test.node.borrow();
        let parts = node.as_ref().and_then(|n| n.parts.as_ref());
        let mut trace = DryTrace {
            name: plugin.name.clone(),
            thread: SCRATCH_THREAD.into(),
            ..DryTrace::default()
        };
        if let Some(parts) = parts {
            trace.effects = parts.dry.as_ref().map(|d| d.effects()).unwrap_or_default();
            trace.reads = (lock(&parts.fakes.calls).iter())
                .filter(|c| c.from == parts.plugin)
                .map(|c| format!("{}.{}", c.key, c.method))
                .collect();
            trace.refused = (ours_refused(parts).iter())
                .map(|r| format!("{} {}", r.code, r.tool))
                .collect();
            // The harness's own faults are the refusals above; a handler
            // that raised is in the plugin's log.
            trace.faults = (parts.host.log(&plugin.name).unwrap_or_default())
                .into_iter()
                .filter(|l| matches!(l.level, h7_plugins_runtime::faults::Level::Error))
                .map(|l| l.text)
                .collect();
            let info = parts
                .host
                .list()
                .into_iter()
                .find(|p| p.name == plugin.name);
            trace.status = match info {
                Some(p) if p.message.is_empty() => p.status,
                Some(p) => format!("{}: {} {}", p.status, p.code, p.message),
                None => "not loaded".into(),
            };
        }
        trace
    };
    test.stop();
    run?;
    Ok(trace)
}

#[cfg(test)]
mod tests {
    use h7_services_api::pb::common::{Reply, reply};

    use super::*;

    /// A held call's empty success reads as the method's reply type, for
    /// every method of the schema (plugin API v3 16.6).
    #[test]
    fn the_dry_reply_decodes_as_every_methods_reply() {
        let lua = Lua::new();
        let bytes = h7_plugins_host::dry::empty_reply();
        let ok = match Reply::decode(bytes.as_slice()) {
            Ok(Reply {
                result: Some(reply::Result::Ok(ok)),
                ..
            }) => ok,
            other => panic!("the dry reply is not a success: {other:?}"),
        };
        for info in registry::METHODS {
            let decoded =
                codec::message(info.reply).and_then(|desc| codec::decode_to_lua(&lua, &desc, &ok));
            assert!(
                decoded.is_ok(),
                "{}.{}: {:?}",
                info.service,
                info.method,
                decoded.err()
            );
        }
    }
}
