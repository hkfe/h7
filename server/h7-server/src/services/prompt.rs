//! Prompt (apis/prompt, design spec 5.6 and 10.4): context chips a plugin
//! adds to a thread's next message, over h7-core's chips.
//!
//! - `Attach(session, {Title, Body, Kind, Sticky})` adds a chip above the
//!   composer of every window on the thread, and returns its handle
//!   (`Remove`, and the `Dismissed` and `Sent` signals), or `nil` and
//!   `h7/prompt_full` past 8 chips or 64 KiB of body.
//! - `Chips(session)` is every chip on the thread, from every plugin: a
//!   host value, asked again at each pump, so `Changed` fires when they
//!   change.
//! - A session is a `Session` handle this VM's Sessions made
//!   ([`SessionsService::id_of`]): a bare id or a table that copies `Id`
//!   is refused.
//! - The session keeps the chips. The hub passes each change on
//!   ([`PromptService::chips_changed`]); the plugin's next pump
//!   ([`PromptService::pump`]) fires its handles' signals, the runtime's
//!   own ([`h7_api::rt::Signal`]), so `Wait` works and unload disconnects
//!   them.
//! - A plugin that stops takes its chips with it
//!   ([`PromptService::unload`]), sticky ones too.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_api::rt::Signal;
use h7_core::{ChipChange, ChipKind, NewChip, Session};
use mlua::{Lua, Table, Value};

use super::api::{Grant, PromptHost, bad_argument};
use super::sessions::SessionsService;
use super::{error_value, value};

/// Finds a thread by its id: the hub, in the server.
pub trait Threads: Send + Sync {
    fn session(&self, session_id: &str) -> Option<Session>;
}

/// The most chip changes a plugin's queue keeps between two pumps.
const QUEUE_CAP: usize = 256;

/// A change of a thread's chips, as the hub heard it.
struct Heard {
    session_id: String,
    chips: Vec<h7_core::Chip>,
    change: ChipChange,
}

#[derive(Default)]
struct State {
    /// Per plugin that attached a chip: the changes since its last pump.
    queues: BTreeMap<String, VecDeque<Arc<Heard>>>,
    /// Per plugin: the threads that may hold its chips, by id.
    holding: BTreeMap<String, BTreeMap<String, Session>>,
}

/// The Prompt host. Clones share the state.
#[derive(Clone)]
pub struct PromptService {
    threads: Arc<dyn Threads>,
    state: Arc<Mutex<State>>,
}

/// A chip handle's signals.
struct Signals {
    dismissed: Signal,
    sent: Signal,
}

/// A VM's chip handles, by `<session>#<chip>`.
#[derive(Default)]
struct Vm {
    handles: RefCell<HashMap<String, Signals>>,
}

fn vm(lua: &Lua) -> mlua::AppDataRef<'_, Vm> {
    if lua.app_data_ref::<Vm>().is_none() {
        lua.set_app_data(Vm::default());
    }
    #[allow(clippy::expect_used)]
    lua.app_data_ref::<Vm>().expect("set above")
}

fn key(session_id: &str, chip: u64) -> String {
    format!("{session_id}#{chip}")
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
        Self {
            threads,
            state: Arc::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The thread behind a Session handle this VM's Sessions made.
    fn thread(&self, lua: &Lua, method: &str, session: &Value) -> mlua::Result<(String, Session)> {
        let Some(id) = SessionsService::id_of(lua, session) else {
            return Err(bad_argument(format!("Prompt:{method} expects a Session")));
        };
        let found = self.threads.session(&id);
        let session =
            found.ok_or_else(|| bad_argument(format!("Prompt:{method}: no thread {id}")))?;
        Ok((id, session))
    }

    /// Thread `session_id`'s chips changed (`chips`, as they are now):
    /// each plugin that attached one hears it at its next pump.
    pub fn chips_changed(&self, session_id: &str, chips: &[h7_core::Chip], change: &ChipChange) {
        let heard = Arc::new(Heard {
            session_id: session_id.to_string(),
            chips: chips.to_vec(),
            change: change.clone(),
        });
        // Asked before the lock: the hub is never asked under it.
        let session = match chips.is_empty() {
            true => None,
            false => self.threads.session(session_id),
        };
        let mut state = self.state();
        for queue in state.queues.values_mut() {
            if queue.len() >= QUEUE_CAP {
                queue.pop_front();
            }
            queue.push_back(Arc::clone(&heard));
        }
        // A thread that holds none of a plugin's chips now is let go:
        // one it attaches later is held again.
        for threads in state.holding.values_mut() {
            threads.retain(|id, _| id != session_id);
        }
        if let Some(session) = session {
            for chip in chips {
                if let Some(threads) = state.holding.get_mut(&chip.plugin) {
                    threads.insert(session_id.to_string(), session.clone());
                }
            }
        }
    }

    /// Plugin `plugin` stopped: its queue goes, and its chips on every
    /// thread (it has no handle left to remove them).
    pub fn unload(&self, plugin: &str) {
        let threads = {
            let mut state = self.state();
            state.queues.remove(plugin);
            state.holding.remove(plugin).unwrap_or_default()
        };
        for session in threads.values() {
            session.remove_chips_of(plugin);
        }
    }

    /// Fires what the plugin of `grant` heard since its last pump in its
    /// VM: the handlers run when the runtime delivers.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> Vec<mlua::Error> {
        let heard: Vec<Arc<Heard>> = match self.state().queues.get_mut(grant.plugin()) {
            Some(queue) => queue.drain(..).collect(),
            None => return Vec::new(),
        };
        let mut errors = Vec::new();
        for h in heard {
            if let Err(e) = self.heard(lua, &h.session_id, &h.chips, &h.change) {
                errors.push(e);
            }
        }
        errors
    }

    /// Passes a change of thread `session_id`'s chips (`chips`, as they
    /// are now) to this VM's handles: `Dismissed` when the user removed
    /// one, `Sent` when a message took it. A handle whose chip is gone is
    /// let go.
    pub fn heard(
        &self,
        lua: &Lua,
        session_id: &str,
        chips: &[h7_core::Chip],
        change: &ChipChange,
    ) -> mlua::Result<()> {
        let (fired, ids): (&str, &[u64]) = match change {
            ChipChange::Dismissed(id) => ("Dismissed", std::slice::from_ref(id)),
            ChipChange::Sent(ids) => ("Sent", ids),
            ChipChange::Removed(id) => ("", std::slice::from_ref(id)),
            ChipChange::Attached(_) => return Ok(()),
        };
        let vm = vm(lua);
        let mut due = Vec::new();
        {
            let mut handles = vm.handles.borrow_mut();
            for &id in ids {
                let k = key(session_id, id);
                let gone = !chips.iter().any(|chip| chip.id == id);
                let signal = match (handles.get(&k), fired) {
                    (Some(s), "Dismissed") => Some(s.dismissed.clone()),
                    (Some(s), "Sent") => Some(s.sent.clone()),
                    _ => None,
                };
                due.extend(signal);
                if gone {
                    handles.remove(&k);
                }
            }
        }
        drop(vm);
        for signal in due {
            signal.fire(lua, ())?;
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
        let (id, thread) = self.thread(lua, "Attach", &session)?;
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
        let plugin = grant.plugin().to_owned();
        let chip = NewChip {
            plugin: plugin.clone(),
            title,
            body,
            kind,
            sticky,
        };
        let signals = Signals {
            dismissed: Signal::new(lua)?,
            sent: Signal::new(lua)?,
        };
        {
            // Before the chip exists, so no change of it goes unheard.
            let mut state = self.state();
            state.queues.entry(plugin.clone()).or_default();
            (state.holding.entry(plugin).or_default()).insert(id.clone(), thread.clone());
        }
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
        handle.set("Dismissed", signals.dismissed.clone())?;
        handle.set("Sent", signals.sent.clone())?;
        let k = key(&id, chip_id);
        vm(lua).handles.borrow_mut().insert(k.clone(), signals);
        let remove = lua.create_function(move |lua, _: Value| {
            thread.remove_chip(chip_id);
            vm(lua).handles.borrow_mut().remove(&k);
            Ok(())
        })?;
        handle.set("Remove", remove)?;
        handle.set_readonly(true);
        Ok((Value::Table(handle), Value::Nil))
    }

    fn chips(&self, lua: &Lua, _: &Grant, session: Value) -> mlua::Result<Value> {
        let (_, thread) = self.thread(lua, "Chips", &session)?;
        let get =
            lua.create_function(move |lua, _: mlua::MultiValue| chip_list(lua, &thread.chips()))?;
        value::read_value(lua, get)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use h7_api::rt::{Entry, Vm as Luau, VmConfig};
    use h7_core::{Core, Open, Update};

    use super::*;
    use crate::services::FakeClock;
    use crate::services::sessions::tests::{FakePort, snap};

    struct Book(Session);

    impl Threads for Book {
        fn session(&self, session_id: &str) -> Option<Session> {
            (session_id == "t1").then(|| self.0.clone())
        }
    }

    struct World {
        _temp: tempfile::TempDir,
        _core: Core,
        session: Session,
        updates: Receiver<Update>,
        luau: Luau,
        host: PromptService,
        grant: Grant,
    }

    /// A thread `t1` that never starts Claude, `Prompt` as
    /// `h7:GetService("Prompt")` gives it to plugin `git` in a v2 VM, and
    /// `s`, the plugin's Session handle for `t1`.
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
        let host = PromptService::new(Arc::new(Book(session.clone())));
        let port = Arc::new(FakePort::default());
        port.set(vec![snap("t1", 1)]);
        let sessions = SessionsService::new(port, Arc::new(FakeClock::at(1_000)));
        sessions.refresh();
        let grant = Grant::new("git")
            .with("Prompt", &[])
            .with("Sessions", &["read"]);
        let mut luau = Luau::new("git", VmConfig::default()).unwrap();
        let (h, g) = (host.clone(), grant.clone());
        luau.run(Entry::Load, move |lua| {
            let t = lua.create_table()?;
            let (h1, g1) = (h.clone(), g.clone());
            let attach =
                lua.create_function(move |lua, (_this, s, b): (Value, Value, Table)| {
                    h1.attach(lua, &g1, s, b)
                })?;
            t.set("Attach", attach)?;
            let (h2, g2) = (h, g.clone());
            let chips =
                lua.create_function(move |lua, (_this, s): (Value, Value)| h2.chips(lua, &g2, s))?;
            t.set("Chips", chips)?;
            lua.globals().set("Prompt", t)?;
            lua.globals().set("s", sessions.handle(lua, &g, "t1")?)?;
            lua.load("out = {}").exec()
        })
        .unwrap();
        World {
            _temp: temp,
            _core: core,
            session,
            updates,
            luau,
            host,
            grant,
        }
    }

    impl World {
        fn run(&mut self, code: &str) {
            let code = code.to_string();
            (self.luau)
                .run(Entry::Event, move |lua| lua.load(code).exec())
                .unwrap();
        }

        fn try_run(&mut self, code: &str) -> String {
            let code = code.to_string();
            match self
                .luau
                .run(Entry::Event, move |lua| lua.load(code).exec())
            {
                Ok(()) => String::new(),
                Err(fault) => fault.to_string(),
            }
        }

        fn out<T: mlua::FromLua + 'static>(&mut self, code: &str) -> T {
            let code = format!("return {code}");
            (self.luau)
                .run(Entry::Event, move |lua| lua.load(code).eval())
                .unwrap()
        }

        /// Passes the session's chip changes on, as the hub does, then
        /// runs the plugin's pump and what it fired: the handlers' faults.
        fn pump(&mut self) -> Vec<String> {
            while let Ok(update) = self.updates.recv_timeout(Duration::from_millis(50)) {
                if let Update::Chips { chips, change } = update {
                    self.host.chips_changed("t1", &chips, &change);
                }
            }
            self.fire()
        }

        /// The plugin's pump, and the handlers it fired.
        fn fire(&mut self) -> Vec<String> {
            let (host, grant) = (self.host.clone(), self.grant.clone());
            let errors = (self.luau)
                .run(Entry::Event, move |lua| Ok(host.pump(lua, &grant)))
                .unwrap();
            assert!(errors.is_empty(), "{errors:?}");
            (self.luau.deliver().iter())
                .map(ToString::to_string)
                .collect()
        }

        fn handles(&mut self) -> usize {
            (self.luau)
                .run(Entry::Event, |lua| Ok(vm(lua).handles.borrow().len()))
                .unwrap()
        }
    }

    #[test]
    fn attach_adds_a_chip_every_plugin_sees() {
        let mut w = world();
        w.run(
            r#"chip, err = Prompt:Attach(s, {Title = "PR #212", Body = "tail", Kind = "log"})
               out.err = err
               list = Prompt:Chips(s)"#,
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
        let mut w = world();
        w.run(
            r#"out.dismissed = 0
               a = Prompt:Attach(s, {Title = "a", Body = "x"})
               a.Dismissed:Connect(function() out.dismissed += 1 end)
               b = Prompt:Attach(s, {Title = "b", Body = "y"})
               b.Dismissed:Connect(function() out.dismissed += 10 end)
               list = Prompt:Chips(s)"#,
        );
        assert!(w.pump().is_empty());
        assert_eq!(w.handles(), 2);
        let first = w.session.chips()[0].id;
        assert!(w.session.dismiss_chip(first));
        assert!(w.pump().is_empty());
        assert_eq!(w.out::<u32>("out.dismissed"), 1);
        assert_eq!(w.out::<usize>("#list:Get()"), 1);
        assert_eq!(w.handles(), 1, "the dismissed chip's handle is let go");
        w.run("b:Remove()");
        assert!(w.pump().is_empty());
        assert!(w.session.chips().is_empty());
        assert_eq!(w.out::<u32>("out.dismissed"), 1, "Remove is not Dismissed");
        assert_eq!(w.out::<usize>("#list:Get()"), 0);
        assert_eq!(w.handles(), 0);
    }

    #[test]
    fn sent_fires_for_each_chip_a_message_took_and_wait_works() {
        let mut w = world();
        w.run(
            r#"out.sent = 0
               out.pinned = 0
               out.waited = "no"
               a = Prompt:Attach(s, {Title = "a", Body = "x"})
               a.Sent:Once(function() out.sent += 1 end)
               p = Prompt:Attach(s, {Title = "p", Body = "y", Sticky = true})
               p.Sent:Connect(function() out.pinned += 1 end)
               a.Sent:Connect(function()
                 out.waited = "waiting"
                 p.Sent:Wait()
                 out.waited = "woke"
               end)"#,
        );
        assert!(w.pump().is_empty());
        let ids: Vec<u64> = w.session.chips().iter().map(|c| c.id).collect();
        let sticky = [w.session.chips()[1].clone()];
        // As a message takes them (h7-core tests the send itself).
        w.host
            .chips_changed("t1", &sticky, &ChipChange::Sent(ids.clone()));
        assert!(w.fire().is_empty());
        assert_eq!(w.out::<String>("out.waited"), "waiting");
        w.host
            .chips_changed("t1", &sticky, &ChipChange::Sent(vec![ids[1]]));
        assert!(w.fire().is_empty());
        assert_eq!(w.out::<u32>("out.sent"), 1);
        assert_eq!(w.out::<u32>("out.pinned"), 2);
        assert_eq!(w.out::<String>("out.waited"), "woke");
        assert_eq!(w.handles(), 1, "the sticky chip keeps its handle");
    }

    #[test]
    fn a_failing_handler_does_not_stop_the_others() {
        let mut w = world();
        w.run(
            r#"out.sent = 0
               a = Prompt:Attach(s, {Title = "a", Body = "x"})
               a.Sent:Connect(function() error("boom") end)
               a.Sent:Connect(function() out.sent += 1 end)
               b = Prompt:Attach(s, {Title = "b", Body = "y"})
               b.Sent:Connect(function() out.sent += 1 end)"#,
        );
        assert!(w.pump().is_empty());
        let ids: Vec<u64> = w.session.chips().iter().map(|c| c.id).collect();
        w.host.chips_changed("t1", &[], &ChipChange::Sent(ids));
        let faults = w.fire();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("boom"), "{faults:?}");
        assert_eq!(w.out::<u32>("out.sent"), 2);
    }

    #[test]
    fn a_stopped_plugin_takes_its_chips_with_it() {
        let mut w = world();
        w.run(
            r#"assert(Prompt:Attach(s, {Title = "a", Body = "x"}))
               assert(Prompt:Attach(s, {Title = "p", Body = "y", Sticky = true}))"#,
        );
        w.pump();
        let other = NewChip {
            plugin: "usage".into(),
            title: "limit".into(),
            body: "96".into(),
            kind: ChipKind::Text,
            sticky: true,
        };
        w.session.attach_chip(other).unwrap();
        w.pump();
        w.host.unload("git");
        let left: Vec<String> = w.session.chips().into_iter().map(|c| c.plugin).collect();
        assert_eq!(left, ["usage"]);
        // Its queue went too: nothing is kept for a VM that is gone.
        w.pump();
        assert!(w.host.state().queues.is_empty());
    }

    #[test]
    fn past_the_limits_attach_gives_prompt_full() {
        let mut w = world();
        w.run(
            r#"for i = 1, 8 do assert(Prompt:Attach(s, {Title = "c" .. i, Body = "x"})) end
               out.chip, out.err = Prompt:Attach(s, {Title = "nine", Body = "x"})"#,
        );
        assert!(w.out::<Value>("out.chip").is_nil());
        assert_eq!(w.out::<String>("out.err.code"), "h7/prompt_full");
        w.session.remove_chip(1);
        w.run(
            r#"out.chip, out.err = Prompt:Attach(s, {Title = "big", Body = string.rep("x", 65537)})"#,
        );
        assert_eq!(w.out::<String>("out.err.code"), "h7/prompt_full");
    }

    #[test]
    fn bad_blocks_and_forged_sessions_are_refused() {
        let mut w = world();
        for code in [
            r#"Prompt:Attach(s, {Body = "x"})"#,
            r#"Prompt:Attach(s, {Title = "t"})"#,
            r#"Prompt:Attach(s, {Title = "t", Body = "x", Kind = "pdf"})"#,
            r#"Prompt:Attach(s, {Title = "t", Body = "x", Sticky = "yes"})"#,
            r#"Prompt:Attach("t1", {Title = "t", Body = "x"})"#,
            r#"Prompt:Attach({Id = "t1"}, {Title = "t", Body = "x"})"#,
            r#"Prompt:Chips("t1")"#,
            r#"Prompt:Chips({Id = "t1"})"#,
            r#"Prompt:Chips(42)"#,
        ] {
            let err = w.try_run(code);
            assert!(err.contains("h7/bad_argument"), "{code}: {err}");
        }
        let err = w.try_run(r#"Prompt:Attach({Id = "t1"}, {Title = "t", Body = "x"})"#);
        assert!(err.contains("Prompt:Attach expects a Session"), "{err}");
        assert!(w.session.chips().is_empty());
    }
}
