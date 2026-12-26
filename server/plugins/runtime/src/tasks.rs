//! `Tasks`: timers and spawned tasks inside the VM, the frozen Plugin API
//! v2 surface (`apis/tasks/Tasks.d.luau`, milliseconds). A timer is an
//! `Outgoing::Timer`; the host wakes the plugin with [`fire`]. A timer's
//! callback and a spawned function run as tasks at the next
//! `Vm::deliver`, under the event budget, so an error there is a fault the
//! fault book counts.
//!
//! The limits stop a runaway (a loop that arms timers and never lets them
//! fire), not load: one more is `h7/too_many`. A timer the outbox cannot
//! take now waits in its backlog like any other item.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use h7_errors::Code;
use mlua::{Function, Lua, MultiValue, Table, UserData, UserDataMethods, Value};

use crate::error::{INTERNAL, bad_argument, thrown};
use crate::future::{self, Failure};
use crate::outbox::{CallId, Outbox, Outgoing};
use crate::rt::Signal;

/// The plugin holds as many timers, sleeps or spawned tasks as it may.
pub const TOO_MANY: Code = Code::new("h7/too_many");
/// A spawned task raised an error without a code.
pub const TASK_FAILED: Code = Code::new("h7/task_failed");

/// The shortest `Every`: a shorter one is raised to it.
pub const MIN_EVERY: Duration = Duration::from_millis(250);
/// The longest wait: a longer one is clamped to it (a day).
pub const MAX_DELAY: Duration = Duration::from_millis(86_400_000);
/// Live timers a plugin holds: `Delay`, `Every` and a pending `Debounce`.
pub const MAX_TIMERS: usize = 64;
/// `Sleep`s whose timer has not come due.
pub const MAX_SLEEPS: usize = 256;
/// Spawned tasks that have not finished.
pub const MAX_TASKS: usize = 32;

/// The signals whose firing starts a timer's callback and a spawned task:
/// their slices show under these names in the profile.
const TIMER_SIGNAL: &str = "Tasks.Timer";
const SPAWN_SIGNAL: &str = "Tasks.Spawn";

/// Makes a spawned task's body: it runs `f` under the (guarded, yieldable)
/// `pcall`, so an `Await` inside still parks the task, and hands the
/// outcome to `done`. Luau, since it yields.
const RUN: &str = r#"
local done = ...
return function(id, f, args)
    return function()
        done(id, table.pack(pcall(f, table.unpack(args, 1, args.n))))
    end
end
"#;

/// One timer. A `Timer` handle holds it too, so `Remove` and `Next` see
/// the newest call id after an `Every` re-arms.
struct TimerState {
    /// Taken on `Remove` and on a one-shot's fire: that frees the closure,
    /// which may hold the handle.
    f: RefCell<Option<Function>>,
    every: Option<Duration>,
    /// The id of its newest `Outgoing::Timer`.
    call: Cell<CallId>,
    /// When that timer comes due, Unix ms.
    due_ms: Cell<f64>,
}

impl TimerState {
    fn new(f: Function, every: Option<Duration>) -> Rc<TimerState> {
        Rc::new(TimerState {
            f: RefCell::new(Some(f)),
            every,
            call: Cell::new(0),
            due_ms: Cell::new(0.0),
        })
    }
}

/// What `Tasks` keeps in a VM's app data, set once by [`tasks_table`].
struct Tasks {
    /// Live timers, by their current call id.
    timers: RefCell<BTreeMap<CallId, Rc<TimerState>>>,
    /// The ids of `Sleep` timers that have not come due.
    sleeps: RefCell<BTreeSet<CallId>>,
    /// Spawned tasks that have not finished.
    spawned: Cell<usize>,
    /// [`RUN`], loaded once.
    run: Function,
}

fn tasks(lua: &Lua) -> mlua::Result<mlua::AppDataRef<'_, Tasks>> {
    lua.app_data_ref::<Tasks>()
        .ok_or_else(|| thrown(INTERNAL, "Tasks is not set up in this VM"))
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

fn colon(this: &Value, method: &str) -> mlua::Result<()> {
    if this.is_table() {
        Ok(())
    } else {
        Err(crate::glue::colon("Tasks", method))
    }
}

/// A wait of `ms`: at least `min`, at most [`MAX_DELAY`]; a negative one
/// is 0.
fn wait_of(method: &str, ms: &Value, min: Duration) -> mlua::Result<Duration> {
    let ms = match ms {
        Value::Integer(i) => *i as f64,
        Value::Number(n) => *n,
        other => {
            return Err(bad_argument(format!(
                "Tasks:{method}: ms is a number, not a {}",
                other.type_name()
            )));
        }
    };
    if !ms.is_finite() {
        return Err(bad_argument(format!(
            "Tasks:{method}: ms is a finite number, not {ms}"
        )));
    }
    let max = MAX_DELAY.as_millis() as f64;
    let wait = Duration::from_millis(ms.clamp(0.0, max).round() as u64);
    Ok(wait.max(min))
}

fn function_of(method: &str, f: Value) -> mlua::Result<Function> {
    match f {
        Value::Function(f) => Ok(f),
        other => Err(bad_argument(format!(
            "Tasks:{method}: fn is a function, not a {}",
            other.type_name()
        ))),
    }
}

fn too_many(method: &str, what: &str, max: usize, next: &str) -> mlua::Error {
    thrown(
        TOO_MANY,
        format!("Tasks:{method}: a plugin holds at most {max} {what}; {next}"),
    )
}

/// Posts a timer for `state` and makes it live under the new id. If the
/// post fails nothing is left behind.
fn arm(lua: &Lua, method: &str, state: Rc<TimerState>, after: Duration) -> mlua::Result<()> {
    if tasks(lua)?.timers.borrow().len() >= MAX_TIMERS {
        return Err(too_many(method, "timers", MAX_TIMERS, "Remove one first"));
    }
    let id = Outbox::of(lua)?.next_id();
    Outbox::post(lua, Outgoing::Timer { id, after })?;
    state.call.set(id);
    state.due_ms.set(now_ms() + after.as_millis() as f64);
    tasks(lua)?.timers.borrow_mut().insert(id, state);
    Ok(())
}

/// Whether `state` is live: it will fire.
fn live(lua: &Lua, state: &Rc<TimerState>) -> bool {
    lua.app_data_ref::<Tasks>().is_some_and(|t| {
        (t.timers.borrow().get(&state.call.get())).is_some_and(|s| Rc::ptr_eq(s, state))
    })
}

/// Stops `state` and frees its callback. Removing it twice does nothing.
fn remove(lua: &Lua, state: &Rc<TimerState>) {
    if live(lua, state)
        && let Some(t) = lua.app_data_ref::<Tasks>()
    {
        let gone = t.timers.borrow_mut().remove(&state.call.get());
        drop(gone);
    }
    let f = state.f.borrow_mut().take();
    drop(f);
}

/// Queues `f` as a task on `name`: it runs at the next `Vm::deliver`.
fn queue(lua: &Lua, name: &str, f: Function) -> mlua::Result<()> {
    let signal = Signal::named(lua, name)?;
    signal.connect(lua, f, true)?;
    signal.fire(lua, ())
}

/// Timer `id` came due. A timer's callback is queued as a task (an
/// `Every` re-arms first, so a `Remove` inside the callback finds the new
/// id); a `Sleep` only leaves the books, and the host then settles its
/// Future (`future::settle`). An id that is not a live timer (removed,
/// debounced away, a stale letter) does nothing, as does a VM that never
/// asked for `Tasks`.
pub fn fire(lua: &Lua, id: CallId) -> mlua::Result<()> {
    let state = {
        let Some(t) = lua.app_data_ref::<Tasks>() else {
            return Ok(());
        };
        t.sleeps.borrow_mut().remove(&id);
        t.timers.borrow_mut().remove(&id)
    };
    let Some(state) = state else {
        return Ok(());
    };
    let f = match state.every {
        Some(every) => {
            let f = state.f.borrow().clone();
            if let Err(err) = arm(lua, "Every", Rc::clone(&state), every) {
                state.f.borrow_mut().take();
                return Err(err);
            }
            f
        }
        None => state.f.borrow_mut().take(),
    };
    match f {
        Some(f) => queue(lua, TIMER_SIGNAL, f),
        None => Ok(()),
    }
}

/// A timer as Luau sees it (`Timer` in Core.d.luau): `Remove`, `Next`.
struct TimerHandle(Rc<TimerState>);

impl UserData for TimerHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Remove", |lua, this, ()| {
            remove(lua, &this.0);
            Ok(())
        });
        methods.add_method("Next", |lua, this, ()| {
            let due = this.0.due_ms.get();
            Ok(live(lua, &this.0).then_some(due))
        });
    }
}

fn timer(
    lua: &Lua,
    method: &str,
    f: Function,
    after: Duration,
    every: Option<Duration>,
) -> mlua::Result<mlua::AnyUserData> {
    let state = TimerState::new(f, every);
    arm(lua, method, Rc::clone(&state), after)?;
    lua.create_userdata(TimerHandle(state))
}

/// Runs `f(args...)` as its own task after the current entry; its Future
/// settles when the task ends.
fn spawn(lua: &Lua, f: Function, args: MultiValue) -> mlua::Result<mlua::AnyUserData> {
    let run = {
        let t = tasks(lua)?;
        if t.spawned.get() >= MAX_TASKS {
            return Err(too_many(
                "Spawn",
                "spawned tasks",
                MAX_TASKS,
                "let some finish first",
            ));
        }
        t.run.clone()
    };
    let id = Outbox::of(lua)?.next_id();
    let n = args.len();
    let packed = lua.create_sequence_from(args)?;
    packed.raw_set("n", n)?;
    let body: Function = run.call((id, f, packed))?;
    let fut = future::pending(lua, id)?;
    if let Err(err) = queue(lua, SPAWN_SIGNAL, body) {
        future::forget(lua, id);
        return Err(err);
    }
    let t = tasks(lua)?;
    t.spawned.set(t.spawned.get() + 1);
    lua.create_userdata(fut)
}

/// A spawned task ended: `packed` is `pcall`'s results. Settles its
/// Future. A failure nothing observes (no `Then`, no `Await`) is raised
/// again, so the fault book counts it (spec 1.2: no silent failures).
fn done(lua: &Lua, (id, packed): (CallId, Table)) -> mlua::Result<()> {
    if let Some(t) = lua.app_data_ref::<Tasks>() {
        t.spawned.set(t.spawned.get().saturating_sub(1));
    }
    let ok: bool = packed.raw_get(1)?;
    let first: Value = packed.raw_get(2)?;
    if ok {
        return future::settle(lua, id, Ok(first));
    }
    let failure = failure_of(&first);
    let unobserved = future::unobserved(lua, id);
    future::settle(lua, id, Err(failure.clone()))?;
    if unobserved {
        return Err(mlua::Error::runtime(format!(
            "{}: {} (a spawned task failed and nothing awaited its Future)",
            failure.code, failure.message
        )));
    }
    Ok(())
}

/// The failure a task that raised `err` hands its Future: a table's code
/// and message when it has a valid code; else the code its text starts
/// with, after the `file:line: ` place Luau adds; else
/// [`TASK_FAILED`] and the text.
fn failure_of(err: &Value) -> Failure {
    match err {
        Value::Table(t) => {
            let text = |key: &str| t.raw_get::<Option<String>>(key).ok().flatten();
            match text("code").filter(|c| valid_code(c)) {
                Some(code) => Failure {
                    code,
                    message: text("message").unwrap_or_default(),
                    next: text("next").unwrap_or_default(),
                },
                None => failure_from_text(
                    &text("message").unwrap_or_else(|| "a task raised a table".into()),
                ),
            }
        }
        Value::String(s) => failure_from_text(&s.to_string_lossy()),
        Value::Error(e) => failure_from_text(&error_text(e)),
        other => failure_from_text(&format!("a task raised a {}", other.type_name())),
    }
}

fn error_text(err: &mlua::Error) -> String {
    match err {
        mlua::Error::RuntimeError(text) => text.clone(),
        mlua::Error::CallbackError { cause, .. } => error_text(cause),
        other => other.to_string(),
    }
}

fn failure_from_text(text: &str) -> Failure {
    let text = text.split("\nstack traceback:").next().unwrap_or(text);
    let body = strip_place(text).unwrap_or(text);
    match split_code(body) {
        Some((code, message)) => Failure {
            code: code.to_string(),
            message: message.to_string(),
            next: String::new(),
        },
        None => Failure {
            code: TASK_FAILED.to_string(),
            message: body.trim().to_string(),
            next: String::new(),
        },
    }
}

/// `text` after a leading `place:line: ` (what Luau's `error` adds), if
/// it has one before any `": "`.
fn strip_place(text: &str) -> Option<&str> {
    for (i, _) in text.match_indices(':') {
        let after = &text[i + 1..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with(": ") {
            return Some(&after[digits + 2..]);
        }
        if after.starts_with(' ') {
            return None;
        }
    }
    None
}

/// `("owner/name", rest)` when `text` starts with a valid code and a
/// colon.
fn split_code(text: &str) -> Option<(&str, &str)> {
    let (code, rest) = text.split_once(':')?;
    let rest = rest.trim_start();
    valid_code(code).then_some((code, rest))
}

/// `owner/name`: owner `[a-z0-9-]+`, name `[a-z0-9_]+`.
fn valid_code(code: &str) -> bool {
    let Some((owner, name)) = code.split_once('/') else {
        return false;
    };
    let owner_ok = !owner.is_empty()
        && (owner.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    let name_ok = !name.is_empty()
        && (name.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    owner_ok && name_ok
}

/// The `Tasks` table (a `bridge::LocalFn` body). `Tasks` is not a schema
/// service, so `generated` is always `None`. Sets up the VM's books the
/// first time; the bridge calls it with no app data borrowed.
pub fn tasks_table(lua: &Lua, _generated: Option<Table>) -> mlua::Result<Table> {
    if lua.app_data_ref::<Tasks>().is_none() {
        let done = lua.create_function(done)?;
        let run: Function = lua.load(RUN).set_name("=h7.tasks").call(done)?;
        lua.set_app_data(Tasks {
            timers: RefCell::new(BTreeMap::new()),
            sleeps: RefCell::new(BTreeSet::new()),
            spawned: Cell::new(0),
            run,
        });
    }
    let t = lua.create_table()?;
    t.set(
        "Delay",
        lua.create_function(|lua, (this, ms, f): (Value, Value, Value)| {
            colon(&this, "Delay")?;
            let after = wait_of("Delay", &ms, Duration::ZERO)?;
            timer(lua, "Delay", function_of("Delay", f)?, after, None)
        })?,
    )?;
    t.set(
        "Every",
        lua.create_function(|lua, (this, ms, f): (Value, Value, Value)| {
            colon(&this, "Every")?;
            let every = wait_of("Every", &ms, MIN_EVERY)?;
            timer(lua, "Every", function_of("Every", f)?, every, Some(every))
        })?,
    )?;
    t.set(
        "Spawn",
        lua.create_function(|lua, (this, f, args): (Value, Value, MultiValue)| {
            colon(&this, "Spawn")?;
            spawn(lua, function_of("Spawn", f)?, args)
        })?,
    )?;
    t.set(
        "Sleep",
        lua.create_function(|lua, (this, ms): (Value, Value)| {
            colon(&this, "Sleep")?;
            let after = wait_of("Sleep", &ms, Duration::ZERO)?;
            if tasks(lua)?.sleeps.borrow().len() >= MAX_SLEEPS {
                return Err(too_many(
                    "Sleep",
                    "pending sleeps",
                    MAX_SLEEPS,
                    "wait for some to end first",
                ));
            }
            let id = Outbox::of(lua)?.next_id();
            let fut = future::pending(lua, id)?;
            if let Err(err) = Outbox::post(lua, Outgoing::Timer { id, after }) {
                future::forget(lua, id);
                return Err(err);
            }
            tasks(lua)?.sleeps.borrow_mut().insert(id);
            lua.create_userdata(fut)
        })?,
    )?;
    t.set(
        "Debounce",
        lua.create_function(|lua, (this, ms, f): (Value, Value, Value)| {
            colon(&this, "Debounce")?;
            let wait = wait_of("Debounce", &ms, Duration::ZERO)?;
            let f = function_of("Debounce", f)?;
            let pending: RefCell<Option<Rc<TimerState>>> = RefCell::new(None);
            lua.create_function(move |lua, _: MultiValue| {
                let old = pending.borrow_mut().take();
                if let Some(old) = old {
                    remove(lua, &old);
                }
                let state = TimerState::new(f.clone(), None);
                arm(lua, "Debounce", Rc::clone(&state), wait)?;
                *pending.borrow_mut() = Some(state);
                Ok(())
            })
        })?,
    )?;
    t.set(
        "Now",
        lua.create_function(|_, this: Value| {
            colon(&this, "Now")?;
            Ok(now_ms())
        })?,
    )?;
    t.set_readonly(true);
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_coded_text_keeps_its_code_after_the_place() {
        let f = failure_from_text("src/init.luau:12: demo/broke: it broke");
        assert_eq!(
            (f.code.as_str(), f.message.as_str()),
            ("demo/broke", "it broke")
        );
        let f = failure_from_text("[string \"x\"]:1: plain words");
        assert_eq!(
            (f.code.as_str(), f.message.as_str()),
            ("h7/task_failed", "plain words")
        );
        let f = failure_from_text("h7/bad_argument: Tasks:Delay: ms is a number");
        assert_eq!(f.code, "h7/bad_argument");
        assert_eq!(f.message, "Tasks:Delay: ms is a number");
        let f = failure_from_text("C:\\p\\init.luau:3: x/y: z\nstack traceback:\n...");
        assert_eq!((f.code.as_str(), f.message.as_str()), ("x/y", "z"));
    }

    #[test]
    fn a_code_is_owner_slash_name() {
        assert!(valid_code("h7/too_many"));
        assert!(valid_code("my-plugin/bad_2"));
        assert!(!valid_code("h7/"));
        assert!(!valid_code("/x"));
        assert!(!valid_code("Demo/x"));
        assert!(!valid_code("src/init.luau"));
        assert!(!valid_code("plain"));
    }

    #[test]
    fn waits_clamp_round_and_refuse_nan() {
        let n = |ms: f64| wait_of("Delay", &Value::Number(ms), Duration::ZERO);
        assert_eq!(n(-1.0).unwrap(), Duration::ZERO);
        assert_eq!(n(0.4).unwrap(), Duration::ZERO);
        assert_eq!(n(1.6).unwrap(), Duration::from_millis(2));
        assert_eq!(n(1e18).unwrap(), MAX_DELAY);
        assert!(n(f64::NAN).is_err());
        assert!(n(f64::INFINITY).is_err());
        let every = wait_of("Every", &Value::Integer(1), MIN_EVERY).unwrap();
        assert_eq!(every, MIN_EVERY);
        assert!(wait_of("Delay", &Value::Boolean(true), Duration::ZERO).is_err());
    }
}
