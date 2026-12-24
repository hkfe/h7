//! Windows (apis/windows, design spec 5.6): the windows attached to this
//! server, each a handle with live values.
//!
//! - The hub's windows seam (D3) is reached through [`WindowPort`]. The
//!   runtime calls [`WindowsService::refresh`] when a window attaches,
//!   leaves, resizes, switches thread, gains or loses focus, or gets
//!   input. A new id fires `Opened`; an id that left fires `Closed`.
//! - A window id is never reused while the server runs: an id that comes
//!   back after it closed is ignored, so old handles stay closed.
//! - Reading needs no scope. A window's `Session` is a Sessions handle,
//!   so it is nil to a plugin without the Sessions `read` scope.
//! - The methods need the `drive` scope. On a closed window they do
//!   nothing, even one that closed before the last refresh saw it.
//! - Size, focus and input are what the window reports (`view.size`,
//!   `window.state`), read live through the port: input needs no
//!   refresh. Until it does, Size is 0 by 0, Focused is true (a
//!   terminal that never reports focus leaves it so) and IdleMs is 0.
//!   `Windows.Focused` is the focused window with the latest key or
//!   click; with no input known, the focused one that connected last.
//! - A Session argument must be a handle this plugin got from Sessions;
//!   a table that only copies its `Id` is refused.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use mlua::{Lua, Table, Value};

use super::Clock;
use super::api::{Grant, WindowsHost, bad_argument, thrown};
use super::sessions::{self, SessionsService};
use super::value::{Signal, read_value};

pub const SERVICE: &str = "Windows";

/// Signals waiting for one plugin's pump. Past this, the oldest go.
const QUEUE_CAP: usize = 256;

/// Closed windows whose last values old handles still read.
const LAST_CAP: usize = 64;

/// What a client says it is.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientInfo {
    /// `tui`, `remote` or `other`.
    pub kind: String,
    pub name: String,
    pub version: String,
    /// The terminal or host, when the client knows it.
    pub host: Option<String>,
}

/// One window as the hub lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowSnap {
    pub id: u64,
    pub client: ClientInfo,
    pub columns: u32,
    pub rows: u32,
    /// The session it shows; none on the home screen.
    pub session: Option<String>,
    /// False when the terminal reported it lost focus.
    pub focused: bool,
    /// The last key or click, Unix ms; 0 for none yet.
    pub last_input_ms: u64,
}

/// The hub's windows seam (D3), as Windows needs it.
pub trait WindowPort: Send + Sync {
    /// Every open window.
    fn list(&self) -> Vec<WindowSnap>;

    /// Window `window`'s size now, columns and rows, when it is known
    /// apart from [`WindowPort::list`] (a window says it with each key):
    /// `None` reads the listed size.
    fn size(&self, _window: u64) -> Option<(u32, u32)> {
        None
    }

    /// Window `window`'s focus and last key or click (Unix ms) now, when
    /// they are known apart from [`WindowPort::list`] (a window says them
    /// as input comes, with no refresh): `None` reads the listed ones.
    fn presence(&self, _window: u64) -> Option<(bool, u64)> {
        None
    }

    fn open_session(&self, window: u64, session: &str) -> Result<(), String>;

    /// Esc there runs `back` (an Input action id) or returns to the chat.
    fn open_agent(
        &self,
        window: u64,
        session: &str,
        agent: &str,
        back: Option<&str>,
    ) -> Result<(), String>;

    fn compose(&self, window: u64, text: &str) -> Result<(), String>;

    /// A new chat in the window's thread's folder, or `cwd`.
    fn new_chat(&self, window: u64, cwd: Option<&str>) -> Result<(), String>;

    /// Open the chat picker.
    fn resume(&self, window: u64) -> Result<(), String>;

    /// A new, empty thread on `backend` in `session`'s folder, named
    /// `name` if given, shown in the window (`Window:SwitchBackend`).
    fn switch_backend(
        &self,
        window: u64,
        session: &str,
        backend: &str,
        name: Option<&str>,
    ) -> Result<(), String>;
}

#[derive(Default)]
struct State {
    open: BTreeMap<u64, WindowSnap>,
    /// Ids that closed; never opened again.
    closed: BTreeSet<u64>,
    /// The last snapshot of each closed window still referenced.
    last: BTreeMap<u64, WindowSnap>,
    queues: BTreeMap<String, VecDeque<(bool, u64)>>,
}

/// The Windows host. Clones share the state.
#[derive(Clone)]
pub struct WindowsService {
    state: Arc<Mutex<State>>,
    /// Held across a refresh's list and apply, so an older list never
    /// lands after a newer one.
    refreshing: Arc<Mutex<()>>,
    port: Arc<dyn WindowPort>,
    clock: Arc<dyn Clock>,
    sessions: SessionsService,
}

#[derive(Default)]
struct Vm {
    handles: RefCell<BTreeMap<u64, Table>>,
    opened: RefCell<Option<Signal>>,
    closed: RefCell<Option<Signal>>,
}

#[derive(Clone, Copy)]
enum Field {
    Size,
    Session,
    Focused,
    IdleMs,
    Open,
}

impl WindowsService {
    pub fn new(
        port: Arc<dyn WindowPort>,
        clock: Arc<dyn Clock>,
        sessions: SessionsService,
    ) -> Self {
        Self {
            state: Arc::default(),
            refreshing: Arc::default(),
            port,
            clock,
            sessions,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The windows changed: read them. New ids fire `Opened`, ids gone
    /// fire `Closed`.
    pub fn refresh(&self) {
        let _one = self.refreshing.lock().unwrap_or_else(|e| e.into_inner());
        let list = self.port.list();
        let mut st = self.state();
        let mut now = BTreeMap::new();
        for snap in list {
            if !st.closed.contains(&snap.id) {
                now.insert(snap.id, snap);
            }
        }
        let opened: Vec<u64> = now
            .keys()
            .filter(|id| !st.open.contains_key(id))
            .copied()
            .collect();
        let gone: Vec<u64> = st
            .open
            .keys()
            .filter(|id| !now.contains_key(id))
            .copied()
            .collect();
        for id in &gone {
            if let Some(snap) = st.open.remove(id) {
                st.last.insert(*id, snap);
            }
            st.closed.insert(*id);
        }
        while st.last.len() > LAST_CAP {
            st.last.pop_first();
        }
        st.open = now;
        let fired = (opened.iter().map(|id| (true, *id))).chain(gone.iter().map(|id| (false, *id)));
        let fired: Vec<(bool, u64)> = fired.collect();
        for queue in st.queues.values_mut() {
            for f in &fired {
                if queue.len() == QUEUE_CAP {
                    queue.pop_front();
                }
                queue.push_back(*f);
            }
        }
    }

    /// The plugin unloaded: its queue goes.
    pub fn unload(&self, plugin: &str) {
        self.state().queues.remove(plugin);
    }

    /// Runs the plugin's queued `Opened` and `Closed` in its VM.
    pub fn pump(&self, lua: &Lua, grant: &Grant) -> Vec<mlua::Error> {
        let fired: Vec<(bool, u64)> = match self.state().queues.get_mut(grant.plugin()) {
            Some(queue) => queue.drain(..).collect(),
            None => return Vec::new(),
        };
        let mut errors = Vec::new();
        for (opened, id) in fired {
            let signal = lua.app_data_ref::<Vm>().and_then(|vm| {
                let slot = if opened { &vm.opened } else { &vm.closed };
                slot.borrow().clone()
            });
            let Some(signal) = signal else { continue };
            match self.handle(lua, grant, id) {
                Ok(Some(window)) => errors.extend(signal.deliver(window)),
                Ok(None) => {}
                Err(err) => errors.push(err),
            }
        }
        errors
    }

    fn vm(lua: &Lua) -> mlua::AppDataRef<'_, Vm> {
        if lua.app_data_ref::<Vm>().is_none() {
            lua.set_app_data(Vm::default());
        }
        #[allow(clippy::expect_used)]
        lua.app_data_ref::<Vm>().expect("set above")
    }

    /// `snap`'s focus and last input as the window says them now.
    fn presence(&self, snap: &WindowSnap) -> (bool, u64) {
        (self.port.presence(snap.id)).unwrap_or((snap.focused, snap.last_input_ms))
    }

    fn snap(&self, id: u64) -> Option<(WindowSnap, bool)> {
        let st = self.state();
        if let Some(snap) = st.open.get(&id) {
            return Some((snap.clone(), true));
        }
        st.last.get(&id).map(|snap| (snap.clone(), false))
    }

    /// The VM's handle for window `id`, made on first use; none for a
    /// window never seen.
    fn handle(&self, lua: &Lua, grant: &Grant, id: u64) -> mlua::Result<Option<Table>> {
        if let Some(handle) = Self::vm(lua).handles.borrow().get(&id) {
            return Ok(Some(handle.clone()));
        }
        let Some((snap, _)) = self.snap(id) else {
            return Ok(None);
        };
        let handle = lua.create_table()?;
        handle.set("Id", id)?;
        let client = lua.create_table()?;
        client.set("Kind", snap.client.kind.as_str())?;
        client.set("Name", snap.client.name.as_str())?;
        client.set("Version", snap.client.version.as_str())?;
        client.set("Host", snap.client.host.as_deref())?;
        client.set_readonly(true);
        handle.set("Client", client)?;
        for (name, field) in [
            ("Size", Field::Size),
            ("Session", Field::Session),
            ("Focused", Field::Focused),
            ("IdleMs", Field::IdleMs),
            ("Open", Field::Open),
        ] {
            let (me, grant) = (self.clone(), grant.clone());
            let get = lua.create_function(move |lua, ()| me.read(lua, &grant, id, field))?;
            handle.set(name, read_value(lua, get)?)?;
        }
        self.methods(lua, grant, id, &handle)?;
        handle.set_readonly(true);
        let vm = Self::vm(lua);
        let mut handles = vm.handles.borrow_mut();
        // Windows whose last values went keep no handle here.
        {
            let st = self.state();
            handles.retain(|h, _| st.open.contains_key(h) || st.last.contains_key(h));
        }
        Ok(Some(handles.entry(id).or_insert(handle).clone()))
    }

    #[cfg(test)]
    fn handle_count(lua: &Lua) -> usize {
        Self::vm(lua).handles.borrow().len()
    }

    fn methods(&self, lua: &Lua, grant: &Grant, id: u64, handle: &Table) -> mlua::Result<()> {
        let me = (self.clone(), grant.clone());
        let (svc, g) = me.clone();
        handle.set(
            "OpenSession",
            lua.create_function(move |lua, (_this, session): (Value, Value)| {
                let session = session_id(lua, &session)?;
                svc.drive(&g, id, |port| port.open_session(id, &session))
            })?,
        )?;
        let (svc, g) = me.clone();
        handle.set(
            "OpenAgent",
            lua.create_function(
                move |lua, (_this, session, agent, opts): (Value, Value, String, Option<Table>)| {
                    let session = session_id(lua, &session)?;
                    let back = match &opts {
                        Some(o) => o.get::<Option<String>>("Back")?,
                        None => None,
                    };
                    svc.drive(&g, id, |port| {
                        port.open_agent(id, &session, &agent, back.as_deref())
                    })
                },
            )?,
        )?;
        let (svc, g) = me.clone();
        handle.set(
            "Compose",
            lua.create_function(move |_, (_this, text): (Value, String)| {
                svc.drive(&g, id, |port| port.compose(id, &text))
            })?,
        )?;
        let (svc, g) = me.clone();
        handle.set(
            "NewChat",
            lua.create_function(move |_, (_this, cwd): (Value, Option<String>)| {
                svc.drive(&g, id, |port| port.new_chat(id, cwd.as_deref()))
            })?,
        )?;
        let (svc, g) = me.clone();
        handle.set(
            "SwitchBackend",
            lua.create_function(
                move |lua, (_this, session, backend, opts): (Value, Value, String, Option<Table>)| {
                    let session = session_id(lua, &session)?;
                    if backend.trim().is_empty() {
                        return Err(bad_argument("SwitchBackend needs a backend id"));
                    }
                    let name = match &opts {
                        Some(o) => o.get::<Option<String>>("Name")?,
                        None => None,
                    };
                    svc.drive(&g, id, |port| {
                        port.switch_backend(id, &session, &backend, name.as_deref())
                    })
                },
            )?,
        )?;
        let (svc, g) = me;
        handle.set(
            "Resume",
            lua.create_function(move |_, _this: Value| svc.drive(&g, id, |port| port.resume(id)))?,
        )?;
        Ok(())
    }

    /// Runs a drive method: needs `drive`; a closed window does nothing.
    /// One that failed because the window closed since the last refresh
    /// did nothing too: the refresh it missed runs now.
    fn drive(
        &self,
        grant: &Grant,
        id: u64,
        run: impl FnOnce(&dyn WindowPort) -> Result<(), String>,
    ) -> mlua::Result<()> {
        grant.require(SERVICE, "drive")?;
        if !self.state().open.contains_key(&id) {
            return Ok(());
        }
        match run(self.port.as_ref()) {
            Ok(()) => Ok(()),
            Err(_) if !self.port.list().iter().any(|w| w.id == id) => {
                self.refresh();
                Ok(())
            }
            Err(why) => Err(thrown(sessions::UNAVAILABLE, why)),
        }
    }

    fn read(&self, lua: &Lua, grant: &Grant, id: u64, field: Field) -> mlua::Result<Value> {
        let Some((snap, open)) = self.snap(id) else {
            return Ok(Value::Nil);
        };
        Ok(match field {
            Field::Open => Value::Boolean(open),
            Field::Focused => Value::Boolean(open && self.presence(&snap).0),
            Field::Size => {
                let (columns, rows) = (self.port.size(id)).unwrap_or((snap.columns, snap.rows));
                let t = lua.create_table()?;
                t.set("Columns", columns)?;
                t.set("Rows", rows)?;
                Value::Table(t)
            }
            // No input known yet (the window has not said): 0, as if
            // the user were there, never the time since 1970.
            #[allow(clippy::cast_precision_loss)]
            Field::IdleMs => match self.presence(&snap).1 {
                0 => Value::Number(0.0),
                last => Value::Number(self.clock.now_ms().saturating_sub(last) as f64),
            },
            Field::Session => match snap.session {
                Some(s) if open && grant.has(sessions::SERVICE, "read") => {
                    if self.sessions.is_open(&s) {
                        Value::Table(self.sessions.handle(lua, grant, &s)?)
                    } else {
                        Value::Nil
                    }
                }
                _ => Value::Nil,
            },
        })
    }

    /// The open windows' ids, lowest first.
    fn open_ids(&self) -> Vec<u64> {
        self.state().open.keys().copied().collect()
    }

    fn list(&self, lua: &Lua, grant: &Grant, ids: Vec<u64>) -> mlua::Result<Table> {
        let list = lua.create_table()?;
        for id in ids {
            if let Some(handle) = self.handle(lua, grant, id)? {
                list.raw_push(handle)?;
            }
        }
        Ok(list)
    }

    /// The window that last had a key or click, a focused one before one
    /// whose terminal lost the focus; with no input known, the one that
    /// connected last.
    fn focused_id(&self) -> Option<u64> {
        // Not under the lock: the port asks the hub.
        let open: Vec<WindowSnap> = self.state().open.values().cloned().collect();
        (open.iter())
            .max_by_key(|w| {
                let (focused, last_input_ms) = self.presence(w);
                (focused, last_input_ms, w.id)
            })
            .map(|w| w.id)
    }
}

/// The VM's Id-only Session stand-ins, weak keys (each to its id): what
/// Workspace hands a plugin without sessions:read in `Folder.Sessions`.
const STAND_INS: &str = "h7.v2.session_stand_ins";

/// A read-only table with only `Id`, for session `id`. `OpenSession`,
/// `OpenAgent` and `Showing` take it as the Session it names, so a
/// plugin with Windows drive but not Sessions read can open a thread
/// (Workspace.d.luau); nothing else that takes a Session does.
pub fn session_stand_in(lua: &Lua, id: &str) -> mlua::Result<Table> {
    let made: Table = match lua.named_registry_value::<Option<Table>>(STAND_INS)? {
        Some(made) => made,
        None => {
            let made = lua.create_table()?;
            let meta = lua.create_table()?;
            meta.set("__mode", "k")?;
            made.set_metatable(Some(meta))?;
            lua.set_named_registry_value(STAND_INS, made.clone())?;
            made
        }
    };
    let t = lua.create_table()?;
    t.raw_set("Id", id)?;
    t.set_readonly(true);
    made.raw_set(t.clone(), id)?;
    Ok(t)
}

/// The id of a stand-in [`session_stand_in`] made in this VM.
fn stand_in_id(lua: &Lua, value: &Value) -> Option<String> {
    let Value::Table(t) = value else { return None };
    let made = lua
        .named_registry_value::<Option<Table>>(STAND_INS)
        .ok()??;
    made.raw_get::<Option<String>>(t.clone()).ok().flatten()
}

fn session_id(lua: &Lua, value: &Value) -> mlua::Result<String> {
    (SessionsService::id_of(lua, value))
        .or_else(|| stand_in_id(lua, value))
        .ok_or_else(|| bad_argument("expects a Session"))
}

impl WindowsHost for WindowsService {
    fn all(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        let (me, grant) = (self.clone(), grant.clone());
        let get = lua.create_function(move |lua, ()| me.list(lua, &grant, me.open_ids()))?;
        read_value(lua, get)
    }

    fn focused(&self, lua: &Lua, grant: &Grant) -> mlua::Result<Value> {
        let (me, grant) = (self.clone(), grant.clone());
        let get = lua.create_function(move |lua, ()| match me.focused_id() {
            Some(id) => Ok(me.handle(lua, &grant, id)?.map_or(Value::Nil, Value::Table)),
            None => Ok(Value::Nil),
        })?;
        read_value(lua, get)
    }

    fn get(&self, lua: &Lua, grant: &Grant, id: f64) -> mlua::Result<Value> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let id = id as u64;
        if !self.state().open.contains_key(&id) {
            return Ok(Value::Nil);
        }
        Ok(self
            .handle(lua, grant, id)?
            .map_or(Value::Nil, Value::Table))
    }

    fn showing(&self, lua: &Lua, grant: &Grant, session: Value) -> mlua::Result<Value> {
        let session = session_id(lua, &session)?;
        let ids: Vec<u64> = (self.state().open.values())
            .filter(|w| w.session.as_deref() == Some(session.as_str()))
            .map(|w| w.id)
            .collect();
        Ok(Value::Table(self.list(lua, grant, ids)?))
    }

    fn signal(&self, lua: &Lua, grant: &Grant, name: String) -> mlua::Result<Value> {
        let opened = match name.as_str() {
            "Opened" => true,
            "Closed" => false,
            _ => return Err(bad_argument(format!("{name} is not a signal of Windows"))),
        };
        (self.state().queues)
            .entry(grant.plugin().to_string())
            .or_default();
        let vm = Self::vm(lua);
        let slot = if opened { &vm.opened } else { &vm.closed };
        let mut slot = slot.borrow_mut();
        if let Some(signal) = slot.as_ref() {
            return Ok(Value::Table(signal.table()));
        }
        let signal = Signal::new(lua)?;
        let table = signal.table();
        *slot = Some(signal);
        Ok(Value::Table(table))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod hub_tests;
