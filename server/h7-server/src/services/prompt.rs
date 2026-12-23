//! Prompt (apis/prompt, design spec 5.6 and 10.4): context chips a plugin
//! adds to a thread's next message, over h7-core's chips.
//!
//! - `Attach(session, {Title, Body, Kind, Sticky})` adds a chip above the
//!   composer of every window on the thread, and returns its handle
//!   (`Remove`, and the `Dismissed` and `Sent` signals), or `nil` and
//!   `h7/prompt_full` past 8 chips or 64 KiB of body.
//! - `Chips(session)` is every chip on the thread, from every plugin.
//! - The session keeps the chips; [`PromptService::heard`] passes what
//!   changed (the user removed one, a message took them) to the handles.
//!
//! Stand-ins until the pieces they wait for land: a session is its id (or
//! a table with `Id`) until the Sessions service hands out `Session`
//! values, and the signals are plain tables with `Connect` and `Once`
//! until the v2 runtime (M3.1) brings its own.

use std::sync::Arc;

use h7_core::{ChipChange, ChipKind, NewChip, Session};
use mlua::{Function, Lua, Table, Value};

use super::api::{Grant, PromptHost, bad_argument};
use super::error_value;

/// Finds a thread by its id: the hub, in the server.
pub trait Threads: Send + Sync {
    fn session(&self, session_id: &str) -> Option<Session>;
}

/// The Prompt host.
pub struct PromptService {
    threads: Arc<dyn Threads>,
}

/// Where the handles' signals are kept, by `<session>#<chip>`, and each
/// thread's `Chips(...).Changed`, by `<session>`.
const HANDLES: &str = "h7.prompt.handles";
const WATCHERS: &str = "h7.prompt.watchers";

/// Makes a stand-in signal: `Connect(fn)` and `Once(fn)` return a
/// connection with `Disconnect`; `_fire(...)` calls them in order. One
/// that fails does not stop the rest: `_fire` returns the errors.
const SIGNAL: &str = r#"
return function()
  local fns = {}
  local signal = {}
  local function add(fn, once)
    local c = { Connected = true }
    function c.Disconnect(self)
      self.Connected = false
      for i, entry in fns do
        if entry.c == self then table.remove(fns, i) break end
      end
    end
    table.insert(fns, { c = c, fn = fn, once = once })
    return c
  end
  function signal.Connect(_, fn) return add(fn, false) end
  function signal.Once(_, fn) return add(fn, true) end
  function signal._fire(...)
    local errors = {}
    for _, entry in table.clone(fns) do
      if entry.once then entry.c:Disconnect() end
      local ok, err = pcall(entry.fn, ...)
      if not ok then table.insert(errors, tostring(err)) end
    end
    return errors
  end
  return signal
end
"#;

fn new_signal(lua: &Lua) -> mlua::Result<Table> {
    const KEY: &str = "h7.prompt.signal";
    let make = match lua.named_registry_value::<Option<Function>>(KEY)? {
        Some(make) => make,
        None => {
            let make: Function = lua.load(SIGNAL).set_name("=prompt").eval()?;
            lua.set_named_registry_value(KEY, &make)?;
            make
        }
    };
    make.call(())
}

fn registry_table(lua: &Lua, key: &str) -> mlua::Result<Table> {
    if let Some(table) = lua.named_registry_value::<Option<Table>>(key)? {
        return Ok(table);
    }
    let table = lua.create_table()?;
    lua.set_named_registry_value(key, &table)?;
    Ok(table)
}

/// Fires `signal` with `args`, and logs each handler that failed.
fn fire(signal: &Table, args: impl mlua::IntoLuaMulti) -> mlua::Result<()> {
    let fire: Function = signal.get("_fire")?;
    for error in fire.call::<Vec<String>>(args)? {
        crate::log::write(format!("Prompt: a handler failed: {error}"));
    }
    Ok(())
}

/// The thread a `session` argument names: its id, or a table with `Id`.
fn session_id(method: &str, session: &Value) -> mlua::Result<String> {
    match session {
        Value::String(id) => Ok(id.to_str()?.to_owned()),
        Value::Table(t) => match t.get::<Value>("Id")? {
            Value::String(id) => Ok(id.to_str()?.to_owned()),
            _ => Err(bad_argument(format!(
                "Prompt:{method}: session is a Session"
            ))),
        },
        _ => Err(bad_argument(format!(
            "Prompt:{method}: session is a Session"
        ))),
    }
}

/// A chip as `Chips` lists it: `{Plugin, Title, Sticky}`.
fn chip_info(lua: &Lua, chip: &h7_core::Chip) -> mlua::Result<Table> {
    let info = lua.create_table()?;
    info.set("Plugin", chip.plugin.as_str())?;
    info.set("Title", chip.title.as_str())?;
    info.set("Sticky", chip.sticky)?;
    Ok(info)
}

fn chip_list(lua: &Lua, chips: &[h7_core::Chip]) -> mlua::Result<Table> {
    let list = lua.create_table()?;
    for chip in chips {
        list.push(chip_info(lua, chip)?)?;
    }
    Ok(list)
}

impl PromptService {
    pub fn new(threads: Arc<dyn Threads>) -> Self {
        Self { threads }
    }

    fn thread(&self, method: &str, session: &Value) -> mlua::Result<(String, Session)> {
        let id = session_id(method, session)?;
        let found = self.threads.session(&id);
        let session =
            found.ok_or_else(|| bad_argument(format!("Prompt:{method}: no thread {id}")))?;
        Ok((id, session))
    }

    /// Passes a change of thread `session_id`'s chips (`chips`, as they
    /// are now) to the handles: `Dismissed` when the user removed one,
    /// `Sent` when a message took it, and each `Chips(...).Changed`. A
    /// handle whose chip is gone is let go.
    pub fn heard(
        &self,
        lua: &Lua,
        session_id: &str,
        chips: &[h7_core::Chip],
        change: &ChipChange,
    ) -> mlua::Result<()> {
        let handles = registry_table(lua, HANDLES)?;
        let key = |id: u64| format!("{session_id}#{id}");
        let (fired, ids): (&str, Vec<u64>) = match change {
            ChipChange::Dismissed(id) => ("Dismissed", vec![*id]),
            ChipChange::Sent(ids) => ("Sent", ids.clone()),
            ChipChange::Removed(id) => ("", vec![*id]),
            ChipChange::Attached(_) => ("", vec![]),
        };
        for id in ids {
            let Some(handle) = handles.get::<Option<Table>>(key(id))? else {
                continue;
            };
            if !chips.iter().any(|chip| chip.id == id) {
                handles.set(key(id), Value::Nil)?;
            }
            // One handle that fails does not keep the rest from hearing.
            if !fired.is_empty()
                && let Err(e) = handle
                    .get(fired)
                    .and_then(|signal: Table| fire(&signal, ()))
            {
                crate::log::write(format!("Prompt: {fired} failed: {e}"));
            }
        }
        let watchers = registry_table(lua, WATCHERS)?;
        if let Some(changed) = watchers.get::<Option<Table>>(session_id)? {
            fire(&changed, chip_list(lua, chips)?)?;
        }
        Ok(())
    }
}

impl PromptHost for PromptService {
    fn attach(
        &self,
        lua: &Lua,
        grant: &Grant,
        session: Value,
        block: Table,
    ) -> mlua::Result<(Value, Value)> {
        let (id, thread) = self.thread("Attach", &session)?;
        let text = |field: &str| -> mlua::Result<Option<String>> {
            match block.get::<Value>(field)? {
                Value::Nil => Ok(None),
                Value::String(s) => Ok(Some(s.to_str()?.to_owned())),
                _ => Err(bad_argument(format!("Prompt:Attach: {field} is a string"))),
            }
        };
        let missing = |field: &str| bad_argument(format!("Prompt:Attach: {field} is a string"));
        let title = text("Title")?.ok_or_else(|| missing("Title"))?;
        let body = text("Body")?.ok_or_else(|| missing("Body"))?;
        let kind = match text("Kind")? {
            None => ChipKind::Text,
            Some(kind) => ChipKind::parse(&kind).ok_or_else(|| {
                bad_argument("Prompt:Attach: Kind is \"text\", \"diff\" or \"log\"")
            })?,
        };
        let sticky = match block.get::<Value>("Sticky")? {
            Value::Nil => false,
            Value::Boolean(sticky) => sticky,
            _ => return Err(bad_argument("Prompt:Attach: Sticky is a boolean")),
        };
        let chip = NewChip {
            plugin: grant.plugin().to_owned(),
            title,
            body,
            kind,
            sticky,
        };
        let chip_id = match thread.attach_chip(chip) {
            Ok(chip_id) => chip_id,
            Err(e) => {
                return Ok((
                    Value::Nil,
                    error_value(lua, e.code(), &e.to_string(), None)?,
                ));
            }
        };
        let handle = lua.create_table()?;
        handle.set("Dismissed", new_signal(lua)?)?;
        handle.set("Sent", new_signal(lua)?)?;
        let remove = lua.create_function(move |_, _: Value| {
            thread.remove_chip(chip_id);
            Ok(())
        })?;
        handle.set("Remove", remove)?;
        registry_table(lua, HANDLES)?.set(format!("{id}#{chip_id}"), &handle)?;
        Ok((Value::Table(handle), Value::Nil))
    }

    fn chips(&self, lua: &Lua, _: &Grant, session: Value) -> mlua::Result<Value> {
        let (id, thread) = self.thread("Chips", &session)?;
        let watchers = registry_table(lua, WATCHERS)?;
        let changed = match watchers.get::<Option<Table>>(id.as_str())? {
            Some(changed) => changed,
            None => {
                let changed = new_signal(lua)?;
                watchers.set(id.as_str(), &changed)?;
                changed
            }
        };
        let value = lua.create_table()?;
        let get = lua.create_function(move |lua, _: Value| chip_list(lua, &thread.chips()))?;
        value.set("Get", get)?;
        value.set("Changed", changed)?;
        Ok(Value::Table(value))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use h7_core::{Core, Open, Update};

    use super::*;

    struct Book(Mutex<HashMap<String, Session>>);

    impl Threads for Book {
        fn session(&self, session_id: &str) -> Option<Session> {
            self.0.lock().unwrap().get(session_id).cloned()
        }
    }

    struct World {
        _temp: tempfile::TempDir,
        _core: Core,
        session: Session,
        updates: Receiver<Update>,
        lua: Lua,
        host: Arc<PromptService>,
    }

    /// A thread `t1` that never starts Claude, and `Prompt` as
    /// `h7:GetService("Prompt")` gives it to plugin `git`.
    fn world() -> World {
        let temp = tempfile::tempdir().unwrap();
        let h7 = temp.path().join("h7");
        std::fs::create_dir_all(&h7).unwrap();
        let core = Core::new(
            h7,
            temp.path().join("claude"),
            Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap();
        let session = core.open(Open::New(temp.path().to_path_buf())).unwrap();
        let updates = session.listen();
        let book = Book(Mutex::new(HashMap::from([(
            "t1".to_owned(),
            session.clone(),
        )])));
        let host = Arc::new(PromptService::new(Arc::new(book)));
        let lua = Lua::new();
        let grant = Arc::new(Grant::new("git"));
        let t = lua.create_table().unwrap();
        let (h, g) = (Arc::clone(&host), Arc::clone(&grant));
        let attach = lua
            .create_function(move |lua, (_this, s, b): (Value, Value, Table)| {
                h.attach(lua, &g, s, b)
            })
            .unwrap();
        t.set("Attach", attach).unwrap();
        let (h, g) = (Arc::clone(&host), Arc::clone(&grant));
        let chips = lua
            .create_function(move |lua, (_this, s): (Value, Value)| h.chips(lua, &g, s))
            .unwrap();
        t.set("Chips", chips).unwrap();
        lua.globals().set("Prompt", t).unwrap();
        lua.load("out = {}").exec().unwrap();
        World {
            _temp: temp,
            _core: core,
            session,
            updates,
            lua,
            host,
        }
    }

    impl World {
        fn run(&self, code: &str) {
            self.lua.load(code).exec().unwrap();
        }

        fn out<T: mlua::FromLua>(&self, code: &str) -> T {
            self.lua.load(format!("return {code}")).eval().unwrap()
        }

        /// Passes the session's chip changes on, as the hub will.
        fn pump(&self) {
            while let Ok(update) = self.updates.recv_timeout(Duration::from_millis(50)) {
                if let Update::Chips { chips, change } = update {
                    self.host.heard(&self.lua, "t1", &chips, &change).unwrap();
                }
            }
        }
    }

    #[test]
    fn attach_adds_a_chip_every_plugin_sees() {
        let w = world();
        w.run(
            r#"chip, err = Prompt:Attach("t1", {Title = "PR #212", Body = "tail", Kind = "log"})
               out.err = err
               list = Prompt:Chips({Id = "t1"})"#,
        );
        assert!(w.out::<Value>("out.err").is_nil());
        assert_eq!(w.out::<String>("list:Get()[1].Plugin"), "git");
        assert_eq!(w.out::<String>("list:Get()[1].Title"), "PR #212");
        assert!(!w.out::<bool>("list:Get()[1].Sticky"));
        let chips = w.session.chips();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].kind, ChipKind::Log);
        assert_eq!(chips[0].body, "tail");
    }

    #[test]
    fn the_handle_hears_dismissed_and_remove_takes_it_back() {
        let w = world();
        w.run(
            r#"out.dismissed = 0
               out.changed = -1
               a = Prompt:Attach("t1", {Title = "a", Body = "x"})
               a.Dismissed:Connect(function() out.dismissed += 1 end)
               b = Prompt:Attach("t1", {Title = "b", Body = "y"})
               Prompt:Chips("t1").Changed:Connect(function(list) out.changed = #list end)"#,
        );
        w.pump();
        let first = w.session.chips()[0].id;
        assert!(w.session.dismiss_chip(first));
        w.pump();
        assert_eq!(w.out::<u32>("out.dismissed"), 1);
        assert_eq!(w.out::<i32>("out.changed"), 1);
        w.run("b:Remove()");
        w.pump();
        assert!(w.session.chips().is_empty());
        assert_eq!(w.out::<u32>("out.dismissed"), 1, "Remove is not Dismissed");
        assert_eq!(w.out::<i32>("out.changed"), 0);
    }

    #[test]
    fn sent_fires_for_each_chip_a_message_took() {
        let w = world();
        w.run(
            r#"out.sent = 0
               out.pinned = 0
               a = Prompt:Attach("t1", {Title = "a", Body = "x"})
               a.Sent:Once(function() out.sent += 1 end)
               p = Prompt:Attach("t1", {Title = "p", Body = "y", Sticky = true})
               p.Sent:Connect(function() out.pinned += 1 end)"#,
        );
        w.pump();
        let ids: Vec<u64> = w.session.chips().iter().map(|c| c.id).collect();
        let sticky = [w.session.chips()[1].clone()];
        // As a message takes them (h7-core tests the send itself).
        let change = ChipChange::Sent(ids.clone());
        w.host.heard(&w.lua, "t1", &sticky, &change).unwrap();
        w.host
            .heard(&w.lua, "t1", &sticky, &ChipChange::Sent(vec![ids[1]]))
            .unwrap();
        assert_eq!(w.out::<u32>("out.sent"), 1);
        assert_eq!(w.out::<u32>("out.pinned"), 2);
    }

    #[test]
    fn a_failing_handler_does_not_stop_the_others() {
        let w = world();
        w.run(
            r#"out.sent = 0
               out.changed = -1
               a = Prompt:Attach("t1", {Title = "a", Body = "x"})
               a.Sent:Connect(function() error("boom") end)
               a.Sent:Connect(function() out.sent += 1 end)
               b = Prompt:Attach("t1", {Title = "b", Body = "y"})
               b.Sent:Connect(function() out.sent += 1 end)
               Prompt:Chips("t1").Changed:Connect(function() error("boom") end)
               Prompt:Chips("t1").Changed:Connect(function(list) out.changed = #list end)"#,
        );
        w.pump();
        let ids: Vec<u64> = w.session.chips().iter().map(|c| c.id).collect();
        w.host
            .heard(&w.lua, "t1", &[], &ChipChange::Sent(ids))
            .unwrap();
        assert_eq!(w.out::<u32>("out.sent"), 2);
        assert_eq!(w.out::<i32>("out.changed"), 0);
    }

    #[test]
    fn past_the_limits_attach_gives_prompt_full() {
        let w = world();
        w.run(
            r#"for i = 1, 8 do assert(Prompt:Attach("t1", {Title = "c" .. i, Body = "x"})) end
               out.chip, out.err = Prompt:Attach("t1", {Title = "nine", Body = "x"})"#,
        );
        assert!(w.out::<Value>("out.chip").is_nil());
        assert_eq!(w.out::<String>("out.err.code"), "h7/prompt_full");
        w.session.remove_chip(1);
        w.run(
            r#"out.chip, out.err = Prompt:Attach("t1", {Title = "big", Body = string.rep("x", 65537)})"#,
        );
        assert_eq!(w.out::<String>("out.err.code"), "h7/prompt_full");
    }

    #[test]
    fn bad_blocks_and_unknown_threads_are_refused() {
        let w = world();
        for code in [
            r#"Prompt:Attach("t1", {Body = "x"})"#,
            r#"Prompt:Attach("t1", {Title = "t"})"#,
            r#"Prompt:Attach("t1", {Title = "t", Body = "x", Kind = "pdf"})"#,
            r#"Prompt:Attach("t1", {Title = "t", Body = "x", Sticky = "yes"})"#,
            r#"Prompt:Attach("nope", {Title = "t", Body = "x"})"#,
            r#"Prompt:Chips(42)"#,
        ] {
            let err = w.lua.load(code).exec().unwrap_err().to_string();
            assert!(err.contains("h7/bad_argument"), "{code}: {err}");
        }
    }
}
