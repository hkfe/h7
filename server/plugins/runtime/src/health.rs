//! A plugin's `health()` (plugin API v3 16.3). `src/health.luau` returns
//! the function, or a table with it as `health`. It returns a list of
//! `{ Level = "ok" | "info" | "warn" | "error", Text = string, Next =
//! string?, Code = string? }`.
//!
//! [`serve`] runs it for the host as a task of its own, queued for the
//! next [`Vm::deliver`](crate::rt::Vm::deliver), so it may wait like any
//! task. The file is required the first time, as `require("./health")`
//! would. An error it raises becomes one `error` item: a coded one keeps
//! its code. The host gives each run a deadline and calls [`stop`] past
//! it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use mlua::thread::ThreadStatus;
use mlua::{Function, Lua, MultiValue, Table, Thread, Value};

use crate::error::{INTERNAL, thrown};
use crate::faults::cause_of;
use crate::future::Failure;
use crate::rt::Entry;
use crate::rt::signal::{self, OnError};

/// The body of a health task. `pcall` keeps what it raised, so a coded
/// error keeps its code. An overrun is not caught: the scheduler runs
/// the task's `on_error`.
const RUNNER: &str = "local reply = ...\n\
reply(pcall(function()\n\
\tlocal m = require(\"./health\")\n\
\tlocal f = if type(m) == \"table\" then m.health else m\n\
\tif type(f) ~= \"function\" then\n\
\t\terror(\"src/health.luau returns no health function: return it, or a table with it as health\", 0)\n\
\tend\n\
\treturn f()\n\
end))";

/// The most items one answer keeps; the rest are dropped.
pub const MAX_ITEMS: usize = 20;
/// The most characters an item's `Text` or `Next` keeps.
pub const MAX_TEXT: usize = 500;
/// The levels an item may have, mildest first.
pub const LEVELS: [&str; 4] = ["ok", "info", "warn", "error"];

/// One item, as the plugin wrote it. The host gives it its class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub level: String,
    pub text: String,
    pub next: Option<String>,
    pub code: Option<String>,
}

/// What the host hears back from one run.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The items it returned.
    Items(Vec<Item>),
    /// It raised an error, overran, or returned something that is not a
    /// list of items. An uncoded error is `h7/plugin_task_failed`.
    Failed(Failure),
}

/// Where [`serve`] sends the outcome, once. It is dropped unsent when the
/// VM unloads while health() runs.
pub type Reply = Box<dyn FnOnce(Outcome)>;

/// One VM's health state (app data, made the first time it is needed).
struct Held {
    /// By the host's run number: the task of each run that may still
    /// run, for [`stop`].
    running: RefCell<BTreeMap<u64, Thread>>,
    /// [`RUNNER`], compiled once.
    runner: Function,
}

fn held(lua: &Lua) -> mlua::Result<Rc<Held>> {
    if let Some(held) = lua.app_data_ref::<Rc<Held>>() {
        return Ok(Rc::clone(&held));
    }
    let runner = lua.load(RUNNER).set_name("=h7.health").into_function()?;
    let held = Rc::new(Held {
        running: RefCell::default(),
        runner,
    });
    lua.try_set_app_data(Rc::clone(&held))
        .map_err(|_| thrown(INTERNAL, "the health state could not be set up"))?;
    Ok(held)
}

/// Runs the plugin's health() as a task queued for the next
/// [`Vm::deliver`](crate::rt::Vm::deliver). `run` is the host's number
/// for it, which [`stop`] takes. `reply` gets the outcome once. When the
/// task cannot start, `reply` gets a failure and the error comes back
/// too.
pub fn serve(lua: &Lua, run: u64, reply: Reply) -> mlua::Result<()> {
    let reply = Rc::new(RefCell::new(Some(reply)));
    let out = begin(lua, run, &reply);
    if let Err(err) = &out {
        let why = format!("health() could not start: {}", cause_of(&err.to_string()));
        send(&reply, Outcome::Failed(failed(&why)));
    }
    out
}

/// Stops run `run`, past its deadline: its task is dropped, queued or
/// waiting, so it never runs again, and it answers nothing. False when
/// it had ended already.
pub fn stop(lua: &Lua, run: u64) -> mlua::Result<bool> {
    let held = held(lua)?;
    let task = held.running.borrow_mut().remove(&run);
    let Some(task) = task.filter(|t| t.status() == ThreadStatus::Resumable) else {
        return Ok(false);
    };
    signal::abandon(lua, &task)?;
    Ok(true)
}

/// Sends `outcome` unless something was sent already.
fn send(reply: &Rc<RefCell<Option<Reply>>>, outcome: Outcome) {
    if let Some(reply) = reply.borrow_mut().take() {
        reply(outcome);
    }
}

/// `h7/plugin_task_failed` with `why` as its message.
fn failed(why: &str) -> Failure {
    let code = h7_errors::codes::PLUGIN_TASK_FAILED;
    let next = (h7_errors::global().get(code))
        .map(|s| s.next.to_string())
        .unwrap_or_default();
    Failure {
        code: code.to_string(),
        message: why.to_string(),
        next,
    }
}

/// [`serve`] up to the queued task.
fn begin(lua: &Lua, run: u64, reply: &Rc<RefCell<Option<Reply>>>) -> mlua::Result<()> {
    let held = held(lua)?;
    let answer = {
        let reply = Rc::clone(reply);
        lua.create_function(move |lua, out: MultiValue| {
            let mut out = out.into_iter();
            let ok = matches!(out.next(), Some(Value::Boolean(true)));
            let first = out.next().unwrap_or(Value::Nil);
            let outcome = if ok {
                match items(&first) {
                    Ok(items) => Outcome::Items(items),
                    Err(NotItems(why)) => Outcome::Failed(failed(&why)),
                }
            } else {
                let raised = crate::errors::checked(lua, first)?;
                Outcome::Failed(crate::tasks::failure_of(&raised))
            };
            send(&reply, outcome);
            Ok(())
        })?
    };
    let task = lua.create_thread(held.runner.clone())?;
    {
        // A task that ended can no longer be stopped: forget it.
        let mut running = held.running.borrow_mut();
        running.retain(|_, t| t.status() == ThreadStatus::Resumable);
        running.insert(run, task.clone());
    }
    let on_error: OnError = {
        let reply = Rc::clone(reply);
        Box::new(move |err| {
            let why = format!("health() failed: {}", cause_of(&err.to_string()));
            send(&reply, Outcome::Failed(failed(&why)));
        })
    };
    signal::queue(
        lua,
        task,
        MultiValue::from_vec(vec![Value::Function(answer)]),
        Entry::Call,
        Some(Rc::from("health")),
        on_error,
    )
}

/// `s` cut to [`MAX_TEXT`] characters.
fn cut(s: String) -> String {
    match s.char_indices().nth(MAX_TEXT) {
        Some((at, _)) => s[..at].to_string(),
        None => s,
    }
}

/// Why what health() returned is not a list of items: the failure's
/// message.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct NotItems(String);

impl From<mlua::Error> for NotItems {
    fn from(e: mlua::Error) -> NotItems {
        NotItems(cause_of(&e.to_string()))
    }
}

fn not(why: impl Into<String>) -> NotItems {
    NotItems(why.into())
}

/// What health() returned, as items. Err: why it is not a list of items.
fn items(v: &Value) -> Result<Vec<Item>, NotItems> {
    const SHAPE: &str = "return a list of { Level = \"ok\" | \"info\" | \"warn\" | \"error\", Text = string, Next = string?, Code = string? }";
    let Value::Table(list) = v else {
        return Err(not(format!(
            "health() returned a {}: {SHAPE}",
            v.type_name()
        )));
    };
    let mut out = Vec::new();
    for (i, entry) in list.sequence_values::<Value>().enumerate() {
        let entry = entry?;
        if out.len() == MAX_ITEMS {
            break;
        }
        let Value::Table(t) = entry else {
            return Err(not(format!(
                "item {} of health() is a {}: {SHAPE}",
                i + 1,
                entry.type_name()
            )));
        };
        out.push(item(&t, i + 1).map_err(|NotItems(why)| not(format!("{why}: {SHAPE}")))?);
    }
    Ok(out)
}

/// Item `n` of the list.
fn item(t: &Table, n: usize) -> Result<Item, NotItems> {
    let text = |key: &str, needed: bool| -> Result<Option<String>, NotItems> {
        match t.raw_get::<Value>(key)? {
            Value::String(s) => Ok(Some(s.to_string_lossy())),
            Value::Nil if !needed => Ok(None),
            other => Err(not(format!(
                "item {n} of health() has {key} = a {}",
                other.type_name()
            ))),
        }
    };
    let level = text("Level", true)?.unwrap_or_default();
    if !LEVELS.contains(&level.as_str()) {
        return Err(not(format!("item {n} of health() has Level = {level:?}")));
    }
    Ok(Item {
        level,
        text: cut(text("Text", true)?.unwrap_or_default()),
        next: text("Next", false)?.map(cut),
        code: text("Code", false)?.filter(|c| !c.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_take_the_shape_and_cut_long_text() {
        let lua = Lua::new();
        let v: Value = lua
            .load(
                r#"return {
                    { Level = "ok", Text = "logged in" },
                    { Level = "error", Text = string.rep("x", 600), Next = "log in", Code = "offline" },
                }"#,
            )
            .eval()
            .unwrap_or(Value::Nil);
        let got = items(&v).unwrap_or_default();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].level, "ok");
        assert_eq!(got[0].next, None);
        assert_eq!(got[1].text.chars().count(), MAX_TEXT);
        assert_eq!(got[1].code.as_deref(), Some("offline"));
    }

    #[test]
    fn a_bad_level_or_a_missing_text_is_refused() {
        let lua = Lua::new();
        for src in [
            "return { { Level = \"red\", Text = \"x\" } }",
            "return { { Level = \"ok\" } }",
            "return \"fine\"",
            "return { \"fine\" }",
        ] {
            let v: Value = lua.load(src).eval().unwrap_or(Value::Nil);
            assert!(items(&v).is_err(), "{src}");
        }
    }

    #[test]
    fn at_most_max_items_are_kept() {
        let lua = Lua::new();
        let v: Value = lua
            .load("local t = {} for i = 1, 30 do t[i] = { Level = \"info\", Text = tostring(i) } end return t")
            .eval()
            .unwrap_or(Value::Nil);
        assert_eq!(items(&v).map(|i| i.len()).unwrap_or(0), MAX_ITEMS);
    }
}
