//! Intents (contract spec 5.4): a plugin asks one window to open, focus
//! or close a view, to ask the person something, to show a reply or a
//! short note.
//!
//! Who asked rides the Luau thread. A command, key or button handler runs
//! with a [`Context`]: the caller the gateway stamped, and for a command
//! or key its invocation. `Tasks:Spawn` copies the context into the task
//! it makes. Code with no context (a timer, an event handler) has no
//! caller, so what it sends goes to the person's most recently active
//! window.
//!
//! While a command or key handler's first slice runs, what it sends its
//! own caller is kept for its reply (`CommandReply.intents`). Anything
//! else goes out as [`Outgoing::Emit`], and the host delivers it. A
//! handler's return value is its reply. A reply that comes later goes
//! out as a `reply` intent with the request it answers; one that never
//! comes is closed by [`expire`]. `inv:Ask` and `UI:Ask` post
//! [`Outgoing::Ask`] and wait for [`answered`]. A paged ask keeps its
//! `Source` until it ends; [`page`] runs it for `plugin.ask_page`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use h7_errors::{Code, codes};
use h7_services_api::pb::intents as i;
use mlua::{
    AnyUserData, Function, Lua, MetaMethod, MultiValue, Table, Thread, UserData, UserDataMethods,
    Value,
};

use super::{Ui, state, valid_id};
use crate::error::{PLUGIN_ERROR, TOO_MANY, bad_argument, thrown};
use crate::future;
use crate::glue::{field, receiver};
use crate::outbox::{AnswerError, CallId, Outbox, Outgoing};
use crate::rt::signal::{self, OnError};
use crate::rt::{Entry, Signal, Vm};

/// A plugin named a view it does not own, or a caller it was not given.
pub const INTENT_NOT_YOURS: Code = codes::INTENT_NOT_YOURS;
/// A command or key ran no handler, or its reply did not come in time.
pub const COMMAND_UNHANDLED: Code = codes::PLUGIN_COMMAND_UNHANDLED;

/// How long a pending reply may take before the host closes it.
pub const REPLY_WAIT: Duration = Duration::from_secs(60);
/// Pending replies one VM holds; one more closes the oldest.
pub const MAX_PENDING: usize = 256;
/// Asks one VM waits on at once.
pub const MAX_ASKS: usize = 64;
/// Intents one handler keeps for its reply.
pub const MAX_KEPT: usize = 64;
/// The longest reply, note or question, in bytes.
pub const MAX_TEXT: usize = 4096;
/// How many choices an ask lists inline, and one page of a `Source`
/// holds. A longer list is paged with a `Source`.
pub const MAX_CHOICES: usize = 200;
/// How many keywords one choice carries.
pub const MAX_KEYWORDS: usize = 16;
/// The longest pattern a text ask names, in bytes.
pub const MAX_PATTERN: usize = 512;
/// The longest a note shows, in ms (`Note.ttl_ms`).
pub const MAX_TTL_MS: u32 = 60_000;

/// Runs a handler as a task: its return value goes to `done`.
const RUN: &str = r#"
return function(f, done, inv)
    done(f(inv))
end
"#;

/// Runs a paged ask's `Source` as a task: what it returns goes to `done`.
const PAGE: &str = r#"
return function(f, done, query, page)
    done(f(query, page))
end
"#;

/// Runs a command's completer as a task: what it returns goes to `done`.
const COMPLETE: &str = r#"
return function(f, done, arg, partial, thread)
    done(f(arg, partial, thread))
end
"#;

/// Makes a waiting method from one that returns a Future. Luau, since it
/// yields.
const WAIT: &str = r#"
return function(begin)
    return function(...)
        local value, err = begin(...):Await()
        if err ~= nil then
            error(err, 0)
        end
        return value
    end
end
"#;

/// The window that started the work (`Caller` in UI.d.luau). Opaque:
/// a plugin compares two with `==` and passes one to UI calls.
#[derive(Clone)]
pub struct Caller(Rc<i::Caller>);

impl Caller {
    /// The token to target, if a window started the work.
    fn token(&self) -> Option<String> {
        (!self.0.token.is_empty()).then(|| self.0.token.clone())
    }

    /// The window's address, if a window started the work.
    fn client(&self) -> Option<String> {
        self.0.client.clone().filter(|c| !c.is_empty())
    }
}

impl UserData for Caller {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_function(MetaMethod::Eq, |_, (a, b): (AnyUserData, AnyUserData)| {
            let (Ok(a), Ok(b)) = (a.borrow::<Caller>(), b.borrow::<Caller>()) else {
                return Ok(false);
            };
            Ok(a.0.kind == b.0.kind && a.0.token == b.0.token && a.0.client == b.0.client)
        });
        methods.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("Caller"));
    }
}

/// What started a handler, as the plugin service got it.
#[derive(Clone, Debug, Default)]
pub struct Call<'a> {
    /// The thread the window showed.
    pub thread: Option<&'a str>,
    /// Stamped by the gateway; None when no window started it.
    pub caller: Option<i::Caller>,
    /// The `commands.run` request a late reply answers.
    pub request: Option<String>,
}

/// One command or key run: its reply, while it is owed.
struct Inv {
    /// Its place in the order runs began, for closing the oldest.
    seq: u64,
    request: Option<String>,
    caller: Option<Caller>,
    /// A command or key: what goes to the caller rides the reply. A
    /// button's command has no reply to ride.
    collect: bool,
    /// The handler's first slice runs.
    first: Cell<bool>,
    /// The handler returned.
    returned: Cell<bool>,
    /// The handler returned nothing while a task it spawned still ran:
    /// with no reply by the end of the wait, it is handled with no text.
    quiet: Cell<bool>,
    /// The reply was given, or the wait for it ended.
    closed: Cell<bool>,
    /// The reply given in the first slice.
    reply: RefCell<Option<i::Reply>>,
    /// The intents to the caller from the first slice.
    kept: RefCell<Vec<i::Intent>>,
    /// Spawned tasks that carry this run and have not ended.
    tasks: Cell<usize>,
}

/// Who asked, as the code that runs now sees it.
#[derive(Clone, Default)]
pub struct Context {
    caller: Option<Caller>,
    inv: Option<Rc<Inv>>,
}

impl Context {
    /// A spawned task now carries this context.
    pub(crate) fn spawned(&self) {
        if let Some(inv) = &self.inv {
            inv.tasks.set(inv.tasks.get() + 1);
        }
    }

    /// A spawned task that carried this context ended. The last one to
    /// end after the handler returned nothing closes the reply.
    pub(crate) fn task_ended(&self, lua: &Lua) {
        let Some(inv) = &self.inv else {
            return;
        };
        inv.tasks.set(inv.tasks.get().saturating_sub(1));
        if inv.tasks.get() == 0
            && inv.returned.get()
            && !inv.closed.get()
            && let Err(err) = settle(lua, inv, None, false)
        {
            Vm::note(lua, &err);
        }
    }

    fn is_empty(&self) -> bool {
        self.caller.is_none() && self.inv.is_none()
    }
}

/// Holds a task's context in [`State::contexts`].
struct Held(Context);

impl UserData for Held {}

/// The intent state of one VM, part of its UI state.
pub(super) struct State {
    /// Each task's context, by its thread; weak keys.
    contexts: Table,
    /// The contexts of code that runs now outside a task (a button's
    /// handler), innermost last.
    direct: RefCell<Vec<Context>>,
    /// Pending replies by request.
    pending: RefCell<BTreeMap<String, Rc<Inv>>>,
    /// The `seq` of the next run.
    next_seq: Cell<u64>,
    /// Asks waiting for an answer, with their form.
    asks: RefCell<BTreeMap<CallId, i32>>,
    /// The `Source` of each paged ask that waits.
    sources: RefCell<BTreeMap<CallId, Function>>,
    run: Function,
    page: Function,
    complete: Function,
    wait: Function,
}

impl State {
    pub(super) fn new(lua: &Lua) -> mlua::Result<State> {
        Ok(State {
            contexts: signal::weak_keys(lua)?,
            direct: RefCell::default(),
            pending: RefCell::default(),
            next_seq: Cell::new(0),
            asks: RefCell::default(),
            sources: RefCell::default(),
            run: lua.load(RUN).set_name("=h7.intent.run").call(())?,
            page: lua.load(PAGE).set_name("=h7.intent.page").call(())?,
            complete: lua
                .load(COMPLETE)
                .set_name("=h7.intent.complete")
                .call(())?,
            wait: lua.load(WAIT).set_name("=h7.intent.wait").call(())?,
        })
    }

    /// `begin`, a function that returns a Future, as a method that waits
    /// for it.
    pub(super) fn waiting(&self, begin: Function) -> mlua::Result<Function> {
        self.wait.call(begin)
    }
}

/// Whether this plugin may send to every window (`"all"`).
struct Broadcast(bool);

/// Lets this VM's plugin send to every window, or not (the default). Until
/// scopes land (contract part c), the host allows it for official plugins
/// only. Call it before the plugin loads.
pub fn allow_broadcast(lua: &Lua, yes: bool) {
    lua.set_app_data(Broadcast(yes));
}

fn may_broadcast(lua: &Lua) -> bool {
    lua.app_data_ref::<Broadcast>().is_some_and(|b| b.0)
}

/// The context of the code that runs now: its task's, else the one a
/// direct call set, else none.
pub(crate) fn current(lua: &Lua) -> Context {
    let Some(ui) = state(lua) else {
        return Context::default();
    };
    if let Some(task) = signal::current(lua)
        && let Ok(Some(held)) = ui.intents.contexts.raw_get::<Option<AnyUserData>>(task)
        && let Ok(held) = held.borrow::<Held>()
    {
        return held.0.clone();
    }
    ui.intents
        .direct
        .borrow()
        .last()
        .cloned()
        .unwrap_or_default()
}

/// Gives `task` the context `ctx` (a task `Tasks:Spawn` made).
pub(crate) fn adopt(lua: &Lua, task: &Thread, ctx: &Context) -> mlua::Result<()> {
    if ctx.is_empty() {
        return Ok(());
    }
    match state(lua) {
        Some(ui) => ui.intents.contexts.raw_set(task.clone(), Held(ctx.clone())),
        None => Ok(()),
    }
}

/// Gives `task` the context of a scheduled run (plugin API v3 23.5):
/// caller kind `schedule`, with no window and no token, so what it sends
/// goes to the person's most recently active window. The UI state is made
/// here if the plugin has none yet, so the context is kept.
pub(crate) fn adopt_scheduled(lua: &Lua, task: &Thread) -> mlua::Result<()> {
    let ui = super::ensure(lua)?;
    let caller = i::Caller {
        kind: i::CallerKind::Schedule as i32,
        ..i::Caller::default()
    };
    let ctx = Context {
        caller: Some(Caller(Rc::new(caller))),
        inv: None,
    };
    ui.intents.contexts.raw_set(task.clone(), Held(ctx))
}

/// Whether the code that runs now is a scheduled run, or a task one
/// spawned: no person is there to answer or to see a turn start.
pub fn scheduled(lua: &Lua) -> bool {
    is_scheduled(&current(lua))
}

fn is_scheduled(ctx: &Context) -> bool {
    (ctx.caller.as_ref()).is_some_and(|c| c.0.kind == i::CallerKind::Schedule as i32)
}

/// Runs `f` with `call`'s caller as the context of code that is not in a
/// task: a button's handler.
pub(super) fn with_caller<R>(
    lua: &Lua,
    call: Call<'_>,
    f: impl FnOnce() -> mlua::Result<R>,
) -> mlua::Result<R> {
    let Some(ui) = state(lua) else {
        return f();
    };
    let ctx = Context {
        caller: call.caller.map(|c| Caller(Rc::new(c))),
        inv: None,
    };
    ui.intents.direct.borrow_mut().push(ctx);
    let out = f();
    ui.intents.direct.borrow_mut().pop();
    out
}

fn is_all(s: &mlua::LuaString) -> bool {
    s.to_str().is_ok_and(|s| &*s == "all")
}

/// The window a mount or panel is drawn by (its `To`): a caller's, none
/// for `"all"`, and by default the caller of the code that runs now.
/// Empty means every window. `what` names the call for its errors.
pub(super) fn client_of(lua: &Lua, to: Value, what: &str) -> mlua::Result<String> {
    match to {
        Value::Nil => Ok(current(lua)
            .caller
            .and_then(|c| c.client())
            .unwrap_or_default()),
        Value::String(s) if is_all(&s) => Ok(String::new()),
        Value::UserData(ud) => match ud.borrow::<Caller>() {
            Ok(c) => Ok(c.client().unwrap_or_default()),
            Err(_) => Err(bad_argument(format!("{what}: To is a Caller or \"all\""))),
        },
        _ => Err(bad_argument(format!("{what}: To is a Caller or \"all\""))),
    }
}

/// Runs handler `f` of a command or key (`collect`) or of a button's
/// command, as a task with its own context, and returns its reply. The
/// task's first slice runs now; an error there is the call's own.
pub(super) fn run(
    lua: &Lua,
    ui: &Ui,
    f: Function,
    args: Option<&str>,
    call: Call<'_>,
    collect: bool,
) -> mlua::Result<i::CommandReply> {
    let caller = call.caller.map(|c| Caller(Rc::new(c)));
    let seq = ui.intents.next_seq.get();
    ui.intents.next_seq.set(seq.wrapping_add(1));
    let inv = Rc::new(Inv {
        seq,
        request: call.request.filter(|r| !r.is_empty()),
        caller: caller.clone(),
        collect,
        first: Cell::new(true),
        returned: Cell::new(false),
        quiet: Cell::new(false),
        closed: Cell::new(false),
        reply: RefCell::new(None),
        kept: RefCell::new(Vec::new()),
        tasks: Cell::new(0),
    });
    let ctx = Context {
        caller,
        inv: Some(Rc::clone(&inv)),
    };
    let table = invocation(lua, &ui.intents, &ctx, args, call.thread)?;
    let done = {
        let inv = Rc::clone(&inv);
        lua.create_function(move |lua, out: MultiValue| {
            returned(lua, &inv, out.into_iter().next().unwrap_or(Value::Nil))
        })?
    };
    let task = lua.create_thread(ui.intents.run.clone())?;
    ui.intents.contexts.raw_set(task.clone(), Held(ctx))?;
    let weak = lua.weak();
    let failed = Rc::clone(&inv);
    let on_error: OnError = Box::new(move |err| {
        // The first slice's error is the call's own. A later one fails
        // the reply that is still owed.
        if failed.first.get() {
            return;
        }
        if let Some(lua) = weak.try_upgrade() {
            let reply = i::Reply {
                text: first_line(err),
                tone: i::Tone::Error as i32,
                code: Some(PLUGIN_ERROR.to_string()),
                next: Some("/plugin log shows the error".into()),
                problem: None,
            };
            if let Err(e) = settle(&lua, &failed, Some(reply), false) {
                Vm::note(&lua, &e);
            }
        }
    });
    let args = MultiValue::from_vec(vec![
        Value::Function(f),
        Value::Function(done),
        Value::Table(table),
    ]);
    let name: Rc<str> = "Input.Handler".into();
    let started = signal::start(lua, task, args, Entry::Key, Some(name), on_error);
    inv.first.set(false);
    if let Err(err) = started {
        inv.closed.set(true);
        return Err(err);
    }
    let mut intents = std::mem::take(&mut *inv.kept.borrow_mut());
    let reply = inv.reply.borrow_mut().take();
    let outcome = if inv.closed.get() {
        if let Some(reply) = reply {
            let it = reply_intent(reply, None);
            if collect {
                intents.push(it);
            } else {
                Outbox::post(
                    lua,
                    Outgoing::Emit {
                        intent: Box::new(it),
                        target: caller_target(&inv.caller),
                    },
                )?;
            }
        }
        i::Outcome::Handled
    } else if let Some(request) = &inv.request {
        let oldest = {
            let mut pending = ui.intents.pending.borrow_mut();
            let full = pending.len() >= MAX_PENDING && !pending.contains_key(request);
            let oldest = if full {
                // The run that began first, not the smallest request.
                let first = pending
                    .iter()
                    .min_by_key(|(_, old)| old.seq)
                    .map(|(r, _)| r.clone());
                first.and_then(|r| pending.remove(&r))
            } else {
                None
            };
            pending.insert(request.clone(), Rc::clone(&inv));
            oldest
        };
        if let Some(old) = oldest {
            close_owed(lua, &old)?;
        }
        i::Outcome::Pending
    } else {
        // No request to answer later: a late reply goes out on its own.
        i::Outcome::Handled
    };
    Ok(i::CommandReply {
        outcome: outcome as i32,
        request: inv.request.clone().unwrap_or_default(),
        intents,
        message: None,
    })
}

/// The handler returned `value`: its reply, unless it gave one already.
/// Nothing, while a task it spawned still runs, leaves the reply owed:
/// the task may still give it. If it does not, the reply closes with no
/// text when the last task ends or the wait runs out.
fn returned(lua: &Lua, inv: &Rc<Inv>, value: Value) -> mlua::Result<()> {
    inv.returned.set(true);
    if inv.closed.get() {
        return Ok(());
    }
    match value {
        Value::Nil if inv.tasks.get() > 0 => {
            inv.quiet.set(true);
            Ok(())
        }
        Value::Nil => settle(lua, inv, None, false),
        value => {
            let reply = reply_of("the handler's return value", value)?;
            settle(lua, inv, Some(reply), false)
        }
    }
}

/// Gives `inv` its reply (None: handled with no text). An explicit
/// second reply is an error; a return value after a reply is ignored.
fn settle(lua: &Lua, inv: &Rc<Inv>, reply: Option<i::Reply>, explicit: bool) -> mlua::Result<()> {
    if inv.closed.replace(true) {
        return if explicit {
            Err(bad_argument(
                "inv:Reply and inv:Fail answer once, and this run has its answer",
            ))
        } else {
            Ok(())
        };
    }
    if inv.first.get() {
        *inv.reply.borrow_mut() = reply;
        return Ok(());
    }
    if let (Some(ui), Some(request)) = (state(lua), &inv.request) {
        let mut pending = ui.intents.pending.borrow_mut();
        // Only this run's own entry: a newer run may use the same request.
        if pending.get(request).is_some_and(|p| Rc::ptr_eq(p, inv)) {
            pending.remove(request);
        }
    }
    // A pending request always hears its end; with none, only text goes.
    let reply = match (reply, &inv.request) {
        (Some(reply), _) => reply,
        (None, Some(_)) => i::Reply {
            tone: i::Tone::Normal as i32,
            ..i::Reply::default()
        },
        (None, None) => return Ok(()),
    };
    Outbox::post(
        lua,
        Outgoing::Emit {
            intent: Box::new(reply_intent(reply, inv.request.clone())),
            target: caller_target(&inv.caller),
        },
    )
}

/// Closes the pending reply of `request`, if it is still owed. The host
/// calls it [`REPLY_WAIT`] after it answered `pending`.
pub fn expire(lua: &Lua, request: &str) -> mlua::Result<bool> {
    let Some(ui) = state(lua) else {
        return Ok(false);
    };
    let inv = ui.intents.pending.borrow_mut().remove(request);
    match inv {
        Some(inv) => {
            close_owed(lua, &inv)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Closes a reply whose wait ran out. A handler that returned nothing
/// while its tasks ran is handled with no text (spec 5.4: returning
/// nothing is handled). Any other is `h7/plugin_command_unhandled`.
fn close_owed(lua: &Lua, inv: &Rc<Inv>) -> mlua::Result<()> {
    if inv.quiet.get() {
        settle(lua, inv, None, false)
    } else {
        unhandled(lua, inv)
    }
}

fn unhandled(lua: &Lua, inv: &Rc<Inv>) -> mlua::Result<()> {
    if inv.closed.replace(true) {
        return Ok(());
    }
    let reply = i::Reply {
        text: format!(
            "the command did not answer within {} s",
            REPLY_WAIT.as_secs()
        ),
        tone: i::Tone::Error as i32,
        code: Some(COMMAND_UNHANDLED.to_string()),
        next: Some("/plugin log shows what it did".into()),
        problem: None,
    };
    Outbox::post(
        lua,
        Outgoing::Emit {
            intent: Box::new(reply_intent(reply, inv.request.clone())),
            target: caller_target(&inv.caller),
        },
    )
}

/// How many replies wait to be given.
pub fn pending_replies(lua: &Lua) -> usize {
    state(lua).map_or(0, |ui| ui.intents.pending.borrow().len())
}

fn first_line(err: &mlua::Error) -> String {
    let text = err.to_string();
    let line = text.lines().next().unwrap_or_default();
    let line = line.strip_prefix("runtime error: ").unwrap_or(line);
    clip(line)
}

/// At most [`MAX_TEXT`] bytes, on a char boundary.
fn clip(text: &str) -> String {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn caller_target(caller: &Option<Caller>) -> i::Target {
    i::Target {
        caller: caller.as_ref().and_then(Caller::token),
        all: false,
    }
}

fn intent(kind: i::IntentKind) -> i::Intent {
    i::Intent {
        kind: kind as i32,
        ..i::Intent::default()
    }
}

fn reply_intent(reply: i::Reply, request: Option<String>) -> i::Intent {
    i::Intent {
        reply: Some(reply),
        request,
        ..intent(i::IntentKind::Reply)
    }
}

/// Where an intent goes, and whether that is the context's own caller.
/// `all` says whether `"all"` is allowed.
fn target_of(
    lua: &Lua,
    ctx: &Context,
    to: Value,
    what: &str,
    all: bool,
) -> mlua::Result<(i::Target, bool)> {
    let usage = || {
        bad_argument(if all {
            format!("{what}: to is a Caller or \"all\"")
        } else {
            format!("{what}: to is a Caller")
        })
    };
    match to {
        Value::Nil => Ok((caller_target(&ctx.caller), true)),
        Value::String(s) if all && is_all(&s) => {
            if !may_broadcast(lua) {
                // `"all"` without the ui scope `broadcast`: a missing
                // scope, the caller's to fix (error codes spec 6.4).
                return Err(thrown(
                    codes::TOOL_NOT_GRANTED,
                    format!(
                        "{what}: \"all\" needs the ui scope broadcast, which only official plugins have"
                    ),
                ));
            }
            Ok((
                i::Target {
                    caller: None,
                    all: true,
                },
                false,
            ))
        }
        Value::UserData(ud) => {
            let c = ud.borrow::<Caller>().map_err(|_| usage())?;
            let own = ctx
                .caller
                .as_ref()
                .is_some_and(|o| o.0.token == c.0.token && o.0.client == c.0.client);
            Ok((caller_target(&Some(Caller::clone(&c))), own))
        }
        _ => Err(usage()),
    }
}

/// Keeps `it` for the reply when it goes to the run's own caller while
/// its first slice runs; else posts it.
fn send(lua: &Lua, ctx: &Context, it: i::Intent, target: i::Target, own: bool) -> mlua::Result<()> {
    if own
        && let Some(inv) = &ctx.inv
        && inv.collect
        && inv.first.get()
    {
        let mut kept = inv.kept.borrow_mut();
        if kept.len() >= MAX_KEPT {
            return Err(thrown(
                TOO_MANY,
                format!("a handler sends at most {MAX_KEPT} intents with its reply"),
            ));
        }
        kept.push(it);
        return Ok(());
    }
    Outbox::post(
        lua,
        Outgoing::Emit {
            intent: Box::new(it),
            target,
        },
    )
}

fn string_of(what: &str, name: &str, value: Value) -> mlua::Result<String> {
    match value {
        Value::String(s) => Ok(s.to_str()?.to_string()),
        other => Err(bad_argument(format!(
            "{what}: {name} is a string, got {}",
            other.type_name()
        ))),
    }
}

/// The reply `inv:Fail(err)` sends for the error table `err`: its message,
/// code and next step.
fn failed_with(err: &Table) -> mlua::Result<i::Reply> {
    let text = |key: &str| -> mlua::Result<Option<String>> {
        Ok(match err.raw_get::<Value>(key)? {
            Value::String(s) => Some(s.to_string_lossy()),
            _ => None,
        })
    };
    let Some(code) = text("code")? else {
        return Err(bad_argument(
            "inv:Fail takes text or an error value with a code",
        ));
    };
    let message = text("message")?.unwrap_or_else(|| code.clone());
    Ok(i::Reply {
        text: clip(&message),
        tone: i::Tone::Error as i32,
        code: Some(code),
        next: text("next")?.filter(|n| !n.is_empty()),
        problem: None,
    })
}

fn text_of(what: &str, name: &str, text: String) -> mlua::Result<String> {
    if text.len() > MAX_TEXT {
        return Err(bad_argument(format!(
            "{what}: {name} is at most {MAX_TEXT} bytes, got {}",
            text.len()
        )));
    }
    Ok(text)
}

fn tone_of(what: &str, tone: Option<String>) -> mlua::Result<i32> {
    Ok(match tone.as_deref() {
        None | Some("normal") => i::Tone::Normal,
        Some("ok") => i::Tone::Ok,
        Some("warn") => i::Tone::Warn,
        Some("error") => i::Tone::Error,
        Some(other) => {
            return Err(bad_argument(format!(
                "{what}: Tone is normal, ok, warn or error, got {other:?}"
            )));
        }
    } as i32)
}

/// A `ReplySpec`: a string, or `{ Text = ..., Tone = ... }`.
fn reply_of(what: &str, spec: Value) -> mlua::Result<i::Reply> {
    match spec {
        Value::String(s) => Ok(i::Reply {
            text: text_of(what, "the text", s.to_str()?.to_string())?,
            tone: i::Tone::Normal as i32,
            code: None,
            next: None,
            problem: None,
        }),
        Value::Table(t) => {
            let text: String = field(&t, "ReplySpec", "Text")?;
            let tone: Option<String> = field(&t, "ReplySpec", "Tone")?;
            Ok(i::Reply {
                text: text_of(what, "Text", text)?,
                tone: tone_of(what, tone)?,
                code: None,
                next: None,
                problem: None,
            })
        }
        other => Err(bad_argument(format!(
            "{what}: a reply is a string or {{ Text = ..., Tone = ... }}, got {}",
            other.type_name()
        ))),
    }
}

/// A `ViewRef`: one of the plugin's own mounts by id, `"settings"`,
/// `"plugins"`, `"help"`, `{ Thread = address }` or `{ Picker = id }`.
fn view_of(what: &str, view: Value) -> mlua::Result<i::View> {
    let mut v = i::View::default();
    match view {
        Value::String(s) => {
            let s = s.to_str()?.to_string();
            match s.as_str() {
                "settings" => v.kind = i::ViewKind::Settings as i32,
                "plugins" => v.kind = i::ViewKind::Plugins as i32,
                "help" => v.kind = i::ViewKind::Help as i32,
                id if id.contains('/') => {
                    return Err(thrown(
                        INTENT_NOT_YOURS,
                        format!(
                            "{what}: {id:?} names another plugin's mount; a plugin opens only its own"
                        ),
                    ));
                }
                id if valid_id(id) && id != "." && id != ".." => {
                    v.kind = i::ViewKind::Mount as i32;
                    v.mount = Some(id.to_string());
                }
                id => {
                    return Err(bad_argument(format!(
                        "{what}: a view is a mount id of this plugin, \"settings\", \"plugins\", \"help\", {{ Thread = ... }} or {{ Picker = ... }}, got {id:?}"
                    )));
                }
            }
        }
        Value::Table(t) => {
            let thread: Option<String> = field(&t, "ViewRef", "Thread")?;
            let picker: Option<String> = field(&t, "ViewRef", "Picker")?;
            match (thread, picker) {
                (Some(thread), None) if thread.starts_with("h7://") => {
                    v.kind = i::ViewKind::Thread as i32;
                    v.thread = Some(thread);
                }
                (None, Some(option)) if !option.is_empty() => {
                    v.kind = i::ViewKind::Picker as i32;
                    v.option = Some(option);
                }
                _ => {
                    return Err(bad_argument(format!(
                        "{what}: a view table is {{ Thread = \"h7://...\" }} or {{ Picker = \"model\" }}"
                    )));
                }
            }
        }
        other => {
            return Err(bad_argument(format!(
                "{what}: a view is a string or a table, got {}",
                other.type_name()
            )));
        }
    }
    Ok(v)
}

/// `open`, `focus` or `close` a view.
fn view_intent(
    lua: &Lua,
    ctx: &Context,
    kind: i::IntentKind,
    what: &str,
    view: Value,
    to: Value,
) -> mlua::Result<()> {
    let view = view_of(what, view)?;
    let (target, own) = target_of(lua, ctx, to, what, true)?;
    let it = i::Intent {
        view: Some(view),
        ..intent(kind)
    };
    send(lua, ctx, it, target, own)
}

/// A note: `text`, a tone, how long it shows, its group.
fn note_intent(
    lua: &Lua,
    ctx: &Context,
    what: &str,
    text: Value,
    opts: NoteOpts,
) -> mlua::Result<()> {
    let text = text_of(what, "the text", string_of(what, "the text", text)?)?;
    let ttl_ms = match opts.ttl_ms {
        None => 0,
        Some(ms) if ms.is_finite() && ms >= 0.0 => {
            (ms.round() as u64).min(u64::from(MAX_TTL_MS)) as u32
        }
        Some(ms) => {
            return Err(bad_argument(format!(
                "{what}: TtlMs is a number from 0, got {ms}"
            )));
        }
    };
    let (target, own) = target_of(lua, ctx, opts.to, what, true)?;
    let it = i::Intent {
        note: Some(i::Note {
            text,
            tone: tone_of(what, opts.tone)?,
            ttl_ms,
            group: opts.group.filter(|g| !g.is_empty()),
            problem: None,
        }),
        ..intent(i::IntentKind::Notify)
    };
    send(lua, ctx, it, target, own)
}

struct NoteOpts {
    tone: Option<String>,
    ttl_ms: Option<f64>,
    group: Option<String>,
    to: Value,
}

impl NoteOpts {
    fn of(opts: Value) -> mlua::Result<NoteOpts> {
        match opts {
            Value::Nil => Ok(NoteOpts {
                tone: None,
                ttl_ms: None,
                group: None,
                to: Value::Nil,
            }),
            Value::Table(t) => Ok(NoteOpts {
                tone: field(&t, "NotifyOpts", "Tone")?,
                ttl_ms: field(&t, "NotifyOpts", "TtlMs")?,
                group: field(&t, "NotifyOpts", "Group")?,
                to: t.raw_get("To")?,
            }),
            other => Err(bad_argument(format!(
                "UI:Notify: opts is a table, got {}",
                other.type_name()
            ))),
        }
    }
}

/// One `Choice` table: `{ Id, Label, Detail?, Group?, Keywords? }`.
pub(crate) fn choice_of(what: &str, item: &Table) -> mlua::Result<i::AskChoice> {
    let keywords: Option<Vec<String>> = field(item, "Choice", "Keywords")?;
    let keywords = keywords.unwrap_or_default();
    if keywords.len() > MAX_KEYWORDS {
        return Err(bad_argument(format!(
            "{what}: a choice has at most {MAX_KEYWORDS} Keywords"
        )));
    }
    Ok(i::AskChoice {
        id: field(item, "Choice", "Id")?,
        label: field(item, "Choice", "Label")?,
        detail: field(item, "Choice", "Detail")?,
        group: field::<Option<String>>(item, "Choice", "Group")?.filter(|g| !g.is_empty()),
        keywords,
    })
}

/// A `Preview`: the id of one of the plugin's own mounts. The host fills
/// in the plugin.
fn preview_of(what: &str, id: String) -> mlua::Result<i::View> {
    if id.contains('/') {
        return Err(thrown(
            INTENT_NOT_YOURS,
            format!("{what}: Preview {id:?} names another plugin's mount; a preview is your own"),
        ));
    }
    if !valid_id(&id) || id == "." || id == ".." {
        return Err(bad_argument(format!(
            "{what}: Preview is a mount id of this plugin, got {id:?}"
        )));
    }
    Ok(i::View {
        kind: i::ViewKind::Mount as i32,
        mount: Some(id),
        ..i::View::default()
    })
}

/// The regex a text answer must match as a whole, as the server checks it.
pub fn whole_match(pattern: &str) -> Result<regex_lite::Regex, regex_lite::Error> {
    regex_lite::Regex::new(&format!("^(?:{pattern})$"))
}

/// A `Pattern`: a regex the server can read, at most [`MAX_PATTERN`] bytes.
fn pattern_of(what: &str, pattern: String) -> mlua::Result<String> {
    if pattern.len() > MAX_PATTERN {
        return Err(bad_argument(format!(
            "{what}: Pattern is at most {MAX_PATTERN} bytes, got {}",
            pattern.len()
        )));
    }
    if let Err(e) = whole_match(&pattern) {
        return Err(bad_argument(format!(
            "{what}: Pattern is not a regex H7 reads: {e}"
        )));
    }
    Ok(pattern)
}

/// Opens an ask and returns the Future its answer settles.
fn begin_ask(
    lua: &Lua,
    ctx: &Context,
    what: &str,
    spec: Value,
    to: Value,
) -> mlua::Result<AnyUserData> {
    if is_scheduled(ctx) {
        return Err(crate::schedule::no_person("open an ask"));
    }
    let Value::Table(spec) = spec else {
        return Err(bad_argument(format!(
            "{what}: takes an AskSpec table: {{ Form = \"confirm\", Question = \"...\" }}"
        )));
    };
    let form_name: String = field(&spec, "AskSpec", "Form")?;
    let form = match form_name.as_str() {
        "confirm" => i::AskForm::Confirm,
        "pick" => i::AskForm::Pick,
        "multi" => i::AskForm::Multi,
        "text" => i::AskForm::Text,
        other => {
            return Err(bad_argument(format!(
                "{what}: Form is confirm, pick, multi or text, got {other:?}"
            )));
        }
    };
    let picks = matches!(form, i::AskForm::Pick | i::AskForm::Multi);
    let question: String = field(&spec, "AskSpec", "Question")?;
    let question = text_of(what, "Question", question)?;
    let listed: Option<Table> = field(&spec, "AskSpec", "Choices")?;
    let mut choices = Vec::new();
    if let Some(listed) = listed {
        for item in listed.sequence_values::<Table>() {
            let item = item.map_err(|_| {
                bad_argument(format!(
                    "{what}: Choices holds {{ Id, Label, Detail?, Group?, Keywords? }} tables"
                ))
            })?;
            choices.push(choice_of(what, &item)?);
        }
    }
    let source: Option<Function> = field(&spec, "AskSpec", "Source")?;
    if source.is_some() && !picks {
        return Err(bad_argument(format!(
            "{what}: only a pick or a multi has a Source"
        )));
    }
    if source.is_some() && !choices.is_empty() {
        return Err(bad_argument(format!(
            "{what}: give Choices or a Source, not both"
        )));
    }
    if picks && source.is_none() && choices.is_empty() {
        return Err(bad_argument(format!(
            "{what}: a {form_name} needs Choices or a Source"
        )));
    }
    if !picks && !choices.is_empty() {
        return Err(bad_argument(format!(
            "{what}: only a pick or a multi has Choices"
        )));
    }
    if choices.len() > MAX_CHOICES {
        return Err(bad_argument(format!(
            "{what}: a {form_name} lists at most {MAX_CHOICES} Choices, got {}; page a longer list with a Source",
            choices.len()
        )));
    }
    let preview = match field::<Option<String>>(&spec, "AskSpec", "Preview")? {
        None => None,
        Some(_) if !picks => {
            return Err(bad_argument(format!(
                "{what}: only a pick or a multi has a Preview"
            )));
        }
        Some(id) => Some(preview_of(what, id)?),
    };
    let pattern = match field::<Option<String>>(&spec, "AskSpec", "Pattern")? {
        None => None,
        Some(_) if form != i::AskForm::Text => {
            return Err(bad_argument(format!("{what}: only a text has a Pattern")));
        }
        Some(p) => Some(pattern_of(what, p)?),
    };
    let who = match field::<Option<String>>(&spec, "AskSpec", "Who")?.as_deref() {
        None => None,
        Some("any") => Some(i::AskWho::Any),
        Some("caller") => Some(i::AskWho::Caller),
        Some(other) => {
            return Err(bad_argument(format!(
                "{what}: Who is any or caller, got {other:?}"
            )));
        }
    };
    let timeout_ms = match field::<Option<f64>>(&spec, "AskSpec", "TimeoutMs")? {
        None => None,
        Some(ms) if ms.is_finite() && ms > 0.0 => Some(ms.round() as u64),
        Some(ms) => {
            return Err(bad_argument(format!(
                "{what}: TimeoutMs is a number above 0, got {ms}"
            )));
        }
    };
    let client = match &to {
        Value::UserData(ud) => ud.borrow::<Caller>().ok().and_then(|c| c.client()),
        _ => ctx.caller.as_ref().and_then(Caller::client),
    };
    let (target, _) = target_of(lua, ctx, to, what, false)?;
    if who == Some(i::AskWho::Caller) && target.caller.is_none() {
        return Err(bad_argument(format!(
            "{what}: Who = \"caller\" needs a caller: ask from a handler, or pass one"
        )));
    }
    let ui = state(lua).ok_or_else(|| thrown(PLUGIN_ERROR, "the UI state is gone"))?;
    if ui.intents.asks.borrow().len() >= MAX_ASKS {
        return Err(thrown(
            TOO_MANY,
            format!("{what}: a plugin waits on at most {MAX_ASKS} asks; let some end first"),
        ));
    }
    let id = Outbox::of(lua)?.next_id();
    let fut = future::pending(lua, id)?;
    let it = i::Intent {
        ask: Some(i::Ask {
            prompt: String::new(),
            form: form as i32,
            question,
            choices,
            default: field(&spec, "AskSpec", "Default")?,
            placeholder: field(&spec, "AskSpec", "Placeholder")?,
            timeout_ms,
            preview,
            pattern,
            who: who.map(|w| w as i32),
            // The host stamps the plugin's name.
            source: source.is_some().then(String::new),
        }),
        ..intent(i::IntentKind::Ask)
    };
    let posted = Outbox::post(
        lua,
        Outgoing::Ask {
            id,
            intent: Box::new(it),
            target,
            client,
        },
    );
    if let Err(err) = posted {
        future::forget(lua, id);
        return Err(err);
    }
    ui.intents.asks.borrow_mut().insert(id, form as i32);
    if let Some(source) = source {
        ui.intents.sources.borrow_mut().insert(id, source);
    }
    lua.create_userdata(fut)
}

/// One page of choices, as `plugin.ask_page` returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub choices: Vec<i::AskChoice>,
    pub more: bool,
}

/// What a `Source` returned, as a page: `{ Choices, More? }` with at most
/// [`MAX_CHOICES`] choices. Err is the `h7/plugin_error` that says what is
/// wrong with it.
fn page_of(value: &Value) -> Result<Page, AnswerError> {
    let Value::Table(t) = value else {
        return Err(bad_page(format!(
            "{}, not a {{ Choices, More }} table",
            value.type_name()
        )));
    };
    let more = match t
        .raw_get::<Value>("More")
        .map_err(|e| bad_page(e.to_string()))?
    {
        Value::Nil => false,
        Value::Boolean(b) => b,
        other => {
            return Err(bad_page(format!(
                "More as {}, not a boolean",
                other.type_name()
            )));
        }
    };
    let listed = match t
        .raw_get::<Value>("Choices")
        .map_err(|e| bad_page(e.to_string()))?
    {
        Value::Nil => {
            return Ok(Page {
                choices: Vec::new(),
                more,
            });
        }
        Value::Table(listed) => listed,
        other => {
            return Err(bad_page(format!(
                "Choices as {}, not a table",
                other.type_name()
            )));
        }
    };
    let mut choices = Vec::new();
    for item in listed.sequence_values::<Table>() {
        let item = item.map_err(|_| {
            bad_page(
                "Choices that are not { Id, Label, Detail?, Group?, Keywords? } tables".to_owned(),
            )
        })?;
        choices.push(choice_of("Source", &item).map_err(|e| bad_page(first_line(&e)))?);
        if choices.len() > MAX_CHOICES {
            return Err(bad_page(format!(
                "more than {MAX_CHOICES} choices; a page holds at most {MAX_CHOICES}"
            )));
        }
    }
    Ok(Page { choices, more })
}

/// The `h7/plugin_error` for a `Source` that returned what is not a page.
fn bad_page(why: String) -> AnswerError {
    page_error(
        PLUGIN_ERROR,
        format!("the Source returned {why}"),
        PAGE_NEXT,
    )
}

/// What a failed page says next.
const PAGE_NEXT: &str = "/plugin log shows what the plugin's Source did";

/// Posts the answer to the incoming page call `id`.
fn paged(lua: &Lua, id: CallId, result: Result<Page, AnswerError>) -> mlua::Result<()> {
    Outbox::post(lua, Outgoing::Page { id, result })
}

fn page_error(code: Code, message: String, next: &str) -> AnswerError {
    AnswerError {
        code: code.to_string(),
        message,
        next: next.to_string(),
    }
}

/// Serves the incoming `plugin.ask_page` the host numbered `id` for ask
/// `ask`: runs the ask's `Source` with `query` and `page` (from 0 on the
/// wire, from 1 in Luau) as a task queued for the next
/// [`Vm::deliver`](crate::rt::Vm::deliver), and answers with
/// [`Outgoing::Page`]. The task acts for `caller`, the window that pages.
///
/// An ask that is not waiting, or has no `Source`, answers
/// `h7/prompt_unknown` at once. A `Source` that raises, or returns what
/// is not a page, answers `h7/plugin_error`.
pub fn page(
    lua: &Lua,
    id: CallId,
    ask: CallId,
    query: &str,
    page: u32,
    caller: Option<i::Caller>,
) -> mlua::Result<()> {
    let out = begin_page(lua, id, ask, query, page, caller);
    if let Err(err) = &out {
        let message = format!("the page could not start: {}", first_line(err));
        let _ = paged(lua, id, Err(page_error(PLUGIN_ERROR, message, PAGE_NEXT)));
    }
    out
}

fn begin_page(
    lua: &Lua,
    id: CallId,
    ask: CallId,
    query: &str,
    page: u32,
    caller: Option<i::Caller>,
) -> mlua::Result<()> {
    let ui = state(lua).ok_or_else(|| thrown(PLUGIN_ERROR, "the UI state is gone"))?;
    let source = ui.intents.sources.borrow().get(&ask).cloned();
    let Some(source) = source else {
        let message = "no paged ask waits there".to_string();
        let next = "the ask was answered, timed out or has no Source";
        return paged(
            lua,
            id,
            Err(page_error(codes::PROMPT_UNKNOWN, message, next)),
        );
    };
    let once = Rc::new(Cell::new(false));
    let done = {
        let once = Rc::clone(&once);
        lua.create_function(move |lua, out: MultiValue| {
            if once.replace(true) {
                return Ok(());
            }
            let first = out.into_iter().next().unwrap_or(Value::Nil);
            paged(lua, id, page_of(&first))
        })?
    };
    let task = lua.create_thread(ui.intents.page.clone())?;
    let ctx = Context {
        caller: caller.map(|c| Caller(Rc::new(c))),
        inv: None,
    };
    adopt(lua, &task, &ctx)?;
    let weak = lua.weak();
    let on_error: OnError = Box::new(move |err| {
        if once.replace(true) {
            return;
        }
        if let Some(lua) = weak.try_upgrade() {
            let message = format!("the Source failed: {}", first_line(err));
            let _ = paged(&lua, id, Err(page_error(PLUGIN_ERROR, message, PAGE_NEXT)));
        }
    });
    let args = vec![
        Value::Function(source),
        Value::Function(done),
        Value::String(lua.create_string(query)?),
        Value::Number(f64::from(page) + 1.0),
    ];
    signal::queue(
        lua,
        task,
        MultiValue::from_vec(args),
        Entry::Call,
        Some(Rc::from("ask.Source")),
        on_error,
    )
}

/// What a completer returned, as choices: a list of `Choice` tables, at
/// most [`MAX_CHOICES`]; nil for none. Err is the `h7/plugin_error` that
/// says what is wrong with it.
fn completions_of(value: &Value) -> Result<Vec<i::AskChoice>, AnswerError> {
    let bad = |why: String| {
        page_error(
            PLUGIN_ERROR,
            format!("the completer returned {why}"),
            COMPLETE_NEXT,
        )
    };
    let listed = match value {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(t) => t,
        other => {
            return Err(bad(format!("{}, not a list of choices", other.type_name())));
        }
    };
    let mut choices = Vec::new();
    for item in listed.sequence_values::<Table>() {
        let item = item.map_err(|_| {
            bad("items that are not { Id, Label, Detail?, Group?, Keywords? } tables".to_owned())
        })?;
        choices.push(choice_of("Complete", &item).map_err(|e| bad(first_line(&e)))?);
        if choices.len() > MAX_CHOICES {
            return Err(bad(format!(
                "more than {MAX_CHOICES} choices; give at most {MAX_CHOICES}"
            )));
        }
    }
    Ok(choices)
}

/// What a failed completion says next.
const COMPLETE_NEXT: &str = "/plugin log shows what the plugin's completer did";

/// Posts the answer to the incoming completion call `id`.
fn completed(
    lua: &Lua,
    id: CallId,
    result: Result<Vec<i::AskChoice>, AnswerError>,
) -> mlua::Result<()> {
    Outbox::post(lua, Outgoing::Completed { id, result })
}

/// What one `plugin.complete` asks for (plugin API v3 10.1).
#[derive(Clone, Debug, Default)]
pub struct Completing<'a> {
    pub arg: &'a str,
    pub partial: &'a str,
    pub thread: Option<&'a str>,
    pub caller: Option<i::Caller>,
}

/// Serves the incoming `plugin.complete` the host numbered `id` with
/// `completer`, the function `Input:Complete` registered: runs it with
/// the argument's name, what is typed of it and the thread, as a task
/// queued for the next [`Vm::deliver`](crate::rt::Vm::deliver) that acts
/// for the window that completes, and answers with
/// [`Outgoing::Completed`]. A completer that raises, or returns what is
/// not a list of choices, answers `h7/plugin_error`.
pub(super) fn complete(
    lua: &Lua,
    ui: &Ui,
    id: CallId,
    completer: Function,
    call: Completing<'_>,
) -> mlua::Result<()> {
    let out = begin_complete(lua, ui, id, completer, call);
    if let Err(err) = &out {
        complete_failed(lua, id, err);
    }
    out
}

/// Answers the incoming completion call `id` with the `h7/plugin_error`
/// of a completion that could not start.
pub(super) fn complete_failed(lua: &Lua, id: CallId, err: &mlua::Error) {
    let message = format!("the completion could not start: {}", first_line(err));
    let _ = completed(
        lua,
        id,
        Err(page_error(PLUGIN_ERROR, message, COMPLETE_NEXT)),
    );
}

fn begin_complete(
    lua: &Lua,
    ui: &Ui,
    id: CallId,
    completer: Function,
    call: Completing<'_>,
) -> mlua::Result<()> {
    let once = Rc::new(Cell::new(false));
    let done = {
        let once = Rc::clone(&once);
        lua.create_function(move |lua, out: MultiValue| {
            if once.replace(true) {
                return Ok(());
            }
            let first = out.into_iter().next().unwrap_or(Value::Nil);
            completed(lua, id, completions_of(&first))
        })?
    };
    let task = lua.create_thread(ui.intents.complete.clone())?;
    let ctx = Context {
        caller: call.caller.map(|c| Caller(Rc::new(c))),
        inv: None,
    };
    adopt(lua, &task, &ctx)?;
    let weak = lua.weak();
    let on_error: OnError = Box::new(move |err| {
        if once.replace(true) {
            return;
        }
        if let Some(lua) = weak.try_upgrade() {
            let message = format!("the completer failed: {}", first_line(err));
            let _ = completed(
                &lua,
                id,
                Err(page_error(PLUGIN_ERROR, message, COMPLETE_NEXT)),
            );
        }
    });
    let thread = match call.thread {
        Some(t) => Value::String(lua.create_string(t)?),
        None => Value::Nil,
    };
    let args = vec![
        Value::Function(completer),
        Value::Function(done),
        Value::String(lua.create_string(call.arg)?),
        Value::String(lua.create_string(call.partial)?),
        thread,
    ];
    signal::queue(
        lua,
        task,
        MultiValue::from_vec(args),
        Entry::Call,
        Some(Rc::from("Input.Complete")),
        on_error,
    )
}

/// Answers the incoming completion call `id` with no choices: the plugin
/// registered no completer for the command.
pub(super) fn complete_none(lua: &Lua, id: CallId) -> mlua::Result<()> {
    completed(lua, id, Ok(Vec::new()))
}

/// How an ask ended (`Answer.Outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskOutcome {
    Answered,
    Timeout,
    Cancelled,
    Declined,
}

impl AskOutcome {
    pub fn word(self) -> &'static str {
        match self {
            AskOutcome::Answered => "answered",
            AskOutcome::Timeout => "timeout",
            AskOutcome::Cancelled => "cancelled",
            AskOutcome::Declined => "declined",
        }
    }
}

/// Ask `id` ended: its waiting code gets `{ Ok, Value, Values, Outcome }`.
/// A confirm is Ok only for "yes". A multi's Value is a JSON list of ids,
/// and Values the same list as a table; one that is not such a list is not
/// Ok. An id no ask waits on does nothing.
pub fn answered(
    lua: &Lua,
    id: CallId,
    outcome: AskOutcome,
    value: Option<String>,
) -> mlua::Result<()> {
    let form = state(lua).and_then(|ui| {
        ui.intents.sources.borrow_mut().remove(&id);
        ui.intents.asks.borrow_mut().remove(&id)
    });
    let Some(form) = form else {
        return Ok(());
    };
    let multi = form == i::AskForm::Multi as i32;
    let values = if multi {
        value
            .as_deref()
            .and_then(|v| serde_json::from_str::<Vec<String>>(v).ok())
    } else {
        None
    };
    let ok = outcome == AskOutcome::Answered
        && (form != i::AskForm::Confirm as i32 || value.as_deref() == Some("yes"))
        && (!multi || values.is_some());
    let answer = lua.create_table()?;
    answer.raw_set("Ok", ok)?;
    if let Some(values) = values {
        answer.raw_set("Values", lua.create_sequence_from(values)?)?;
    }
    if let Some(value) = value {
        answer.raw_set("Value", value)?;
    }
    answer.raw_set("Outcome", outcome.word())?;
    future::settle(lua, id, Ok(Value::Table(answer)))
}

/// The invocation a handler gets: `Args`, `Thread`, `Caller` and the
/// intent methods, which act for `ctx`.
fn invocation(
    lua: &Lua,
    st: &State,
    ctx: &Context,
    args: Option<&str>,
    thread: Option<&str>,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("Args", args.unwrap_or_default())?;
    if let Some(thread) = thread {
        t.raw_set("Thread", thread)?;
    }
    if let Some(caller) = &ctx.caller {
        t.raw_set("Caller", caller.clone())?;
    }
    let at = t.to_pointer() as usize;
    {
        let ctx = ctx.clone();
        t.raw_set(
            "Reply",
            lua.create_function(move |lua, (this, spec): (Value, Value)| {
                receiver(&this, at, "Invocation", "Reply")?;
                let reply = reply_of("inv:Reply", spec)?;
                match &ctx.inv {
                    Some(inv) => settle(lua, inv, Some(reply), true),
                    None => Ok(()),
                }
            })?,
        )?;
    }
    {
        let ctx = ctx.clone();
        t.raw_set(
            "Fail",
            lua.create_function(move |lua, (this, text): (Value, Value)| {
                receiver(&this, at, "Invocation", "Fail")?;
                let reply = match text {
                    // An H7Error answers with its code and next step
                    // (error codes spec 8.2).
                    Value::Table(_) => match crate::errors::checked(lua, text)? {
                        Value::Table(err) => failed_with(&err)?,
                        _ => return Err(bad_argument("inv:Fail takes text or an error value")),
                    },
                    text => i::Reply {
                        text: text_of(
                            "inv:Fail",
                            "the text",
                            string_of("inv:Fail", "the text", text)?,
                        )?,
                        tone: i::Tone::Error as i32,
                        code: None,
                        next: None,
                        problem: None,
                    },
                };
                match &ctx.inv {
                    Some(inv) => settle(lua, inv, Some(reply), true),
                    None => Ok(()),
                }
            })?,
        )?;
    }
    for (method, kind) in [
        ("Open", i::IntentKind::Open),
        ("Focus", i::IntentKind::Focus),
        ("Close", i::IntentKind::Close),
    ] {
        let ctx = ctx.clone();
        t.raw_set(
            method,
            lua.create_function(move |lua, (this, view): (Value, Value)| {
                receiver(&this, at, "Invocation", method)?;
                view_intent(lua, &ctx, kind, &format!("inv:{method}"), view, Value::Nil)
            })?,
        )?;
    }
    {
        let ctx = ctx.clone();
        t.raw_set(
            "Notify",
            lua.create_function(
                move |lua, (this, text, tone): (Value, Value, Option<String>)| {
                    receiver(&this, at, "Invocation", "Notify")?;
                    let opts = NoteOpts {
                        tone,
                        ttl_ms: None,
                        group: None,
                        to: Value::Nil,
                    };
                    note_intent(lua, &ctx, "inv:Notify", text, opts)
                },
            )?,
        )?;
    }
    {
        let ctx = ctx.clone();
        let begin = lua.create_function(move |lua, (this, spec): (Value, Value)| {
            receiver(&this, at, "Invocation", "Ask")?;
            begin_ask(lua, &ctx, "inv:Ask", spec, Value::Nil)
        })?;
        t.raw_set("Ask", st.waiting(begin)?)?;
    }
    Ok(t)
}

/// `UI:Open`, `UI:Focus` and `UI:Close`: for the code that runs now.
pub(super) fn ui_view(
    lua: &Lua,
    kind: i::IntentKind,
    method: &str,
    view: Value,
    to: Value,
) -> mlua::Result<()> {
    let ctx = current(lua);
    view_intent(lua, &ctx, kind, &format!("UI:{method}"), view, to)
}

/// `UI:Notify(text, opts)`.
pub(super) fn ui_notify(lua: &Lua, text: Value, opts: Value) -> mlua::Result<()> {
    let ctx = current(lua);
    note_intent(lua, &ctx, "UI:Notify", text, NoteOpts::of(opts)?)
}

/// `UI:Ask(spec, to)`, up to its Future.
pub(super) fn ui_ask(lua: &Lua, spec: Value, to: Value) -> mlua::Result<AnyUserData> {
    let ctx = current(lua);
    begin_ask(lua, &ctx, "UI:Ask", spec, to)
}

/// Runs `f` (a mount's `OnClose`) as a task at the next delivery, so an
/// error there is the plugin's fault and it may wait.
pub(super) fn queue_close(lua: &Lua, f: Function) -> mlua::Result<()> {
    let signal = Signal::named(lua, "UI.OnClose")?;
    signal.connect(lua, f, true)?;
    signal.fire(lua, ())
}
