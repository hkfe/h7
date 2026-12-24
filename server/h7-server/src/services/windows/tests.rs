#![allow(clippy::unwrap_used)]

use super::*;
use crate::services::FakeClock;
use crate::services::sessions::tests::{
    FakePort as FakeSessions, fresh_read, race, snap, wait_for_fresh,
};

#[derive(Default)]
struct FakePort {
    list: Mutex<Vec<WindowSnap>>,
    calls: Mutex<Vec<String>>,
    /// Set: the next list answers this old list, but only after another
    /// list read the current one (or 300 ms passed).
    stale: Mutex<Option<Vec<WindowSnap>>>,
    fresh_reads: (Mutex<u32>, std::sync::Condvar),
    /// Set: every call fails, as the hub's does for a window gone.
    gone: Mutex<bool>,
}

impl FakePort {
    fn set(&self, list: Vec<WindowSnap>) {
        *self.list.lock().unwrap() = list;
    }

    fn call(&self, what: String) -> Result<(), String> {
        if *self.gone.lock().unwrap() {
            return Err("no window".into());
        }
        self.calls.lock().unwrap().push(what);
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl WindowPort for FakePort {
    fn list(&self) -> Vec<WindowSnap> {
        let stale = self.stale.lock().unwrap().take();
        if let Some(old) = stale {
            wait_for_fresh(&self.fresh_reads);
            return old;
        }
        let list = self.list.lock().unwrap().clone();
        fresh_read(&self.fresh_reads);
        list
    }

    fn open_session(&self, window: u64, session: &str) -> Result<(), String> {
        self.call(format!("{window} open {session}"))
    }

    fn open_agent(
        &self,
        window: u64,
        session: &str,
        agent: &str,
        back: Option<&str>,
    ) -> Result<(), String> {
        self.call(format!("{window} agent {session} {agent} {back:?}"))
    }

    fn compose(&self, window: u64, text: &str) -> Result<(), String> {
        self.call(format!("{window} compose {text}"))
    }

    fn new_chat(&self, window: u64, cwd: Option<&str>) -> Result<(), String> {
        self.call(format!("{window} new {cwd:?}"))
    }

    fn resume(&self, window: u64) -> Result<(), String> {
        self.call(format!("{window} resume"))
    }

    fn switch_backend(
        &self,
        window: u64,
        session: &str,
        backend: &str,
        name: Option<&str>,
    ) -> Result<(), String> {
        if backend == "off" {
            return Err("off is turned off".into());
        }
        self.call(format!("{window} switch {session} {backend} {name:?}"))
    }
}

fn win(id: u64, session: Option<&str>, last_input_ms: u64) -> WindowSnap {
    WindowSnap {
        id,
        client: ClientInfo {
            kind: "tui".into(),
            name: "h7".into(),
            version: "0.5.0".into(),
            host: Some("wezterm".into()),
        },
        columns: 120,
        rows: 40,
        session: session.map(str::to_string),
        focused: true,
        last_input_ms,
    }
}

struct Kit {
    port: Arc<FakePort>,
    sessions_port: Arc<FakeSessions>,
    sessions: SessionsService,
    clock: FakeClock,
    svc: WindowsService,
    lua: Lua,
    grant: Grant,
}

fn kit(grant: Grant) -> Kit {
    let port = Arc::new(FakePort::default());
    let sessions_port = Arc::new(FakeSessions::default());
    let clock = FakeClock::at(10_000);
    let sessions = SessionsService::new(sessions_port.clone(), Arc::new(clock.clone()));
    let svc = WindowsService::new(port.clone(), Arc::new(clock.clone()), sessions.clone());
    let lua = Lua::new();
    Kit {
        port,
        sessions_port,
        sessions,
        clock,
        svc,
        lua,
        grant,
    }
}

impl Kit {
    fn expose(&self) {
        let t = self.lua.create_table().unwrap();
        t.set("All", self.svc.all(&self.lua, &self.grant).unwrap())
            .unwrap();
        let focused = self.svc.focused(&self.lua, &self.grant).unwrap();
        t.set("Focused", focused).unwrap();
        for name in ["Opened", "Closed"] {
            let signal = self.svc.signal(&self.lua, &self.grant, name.into());
            t.set(name, signal.unwrap()).unwrap();
        }
        let (svc, grant) = (self.svc.clone(), self.grant.clone());
        let get = (self.lua)
            .create_function(move |lua, (_t, id): (Value, f64)| svc.get(lua, &grant, id))
            .unwrap();
        t.set("Get", get).unwrap();
        let (svc, grant) = (self.svc.clone(), self.grant.clone());
        let showing = (self.lua)
            .create_function(move |lua, (_t, s): (Value, Value)| svc.showing(lua, &grant, s))
            .unwrap();
        t.set("Showing", showing).unwrap();
        self.lua.globals().set("Windows", t).unwrap();
        let (sessions, grant) = (self.sessions.clone(), self.grant.clone());
        let get = (self.lua)
            .create_function(move |lua, id: String| sessions.handle(lua, &grant, &id))
            .unwrap();
        self.lua.globals().set("session", get).unwrap();
    }

    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn eval<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }

    fn pump(&self) {
        let errors = self.svc.pump(&self.lua, &self.grant);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn windows_open_and_close_with_their_signals_and_ids_are_never_reused() {
    let k = kit(Grant::new("demo"));
    k.expose();
    k.run(
        "seen = {}
         Windows.Opened:Connect(function(w) table.insert(seen, 'open ' .. w.Id) end)
         Windows.Closed:Connect(function(w) table.insert(seen, 'close ' .. w.Id .. ' ' .. tostring(w.Open:Get())) end)",
    );
    k.port.set(vec![win(1, None, 0), win(2, None, 0)]);
    k.svc.refresh();
    assert_eq!(k.eval::<i64>("return #seen"), 0);
    k.pump();
    k.run("w1 = Windows:Get(1)");
    assert!(k.eval::<bool>("return w1 == Windows:Get(1) and w1.Open:Get()"));
    assert_eq!(k.eval::<String>("return w1.Client.Host"), "wezterm");
    assert_eq!(k.eval::<i64>("return w1.Size:Get().Columns"), 120);

    k.port.set(vec![win(2, None, 0)]);
    k.svc.refresh();
    k.pump();
    // Id 1 coming back is ignored: the old handle stays closed.
    k.port.set(vec![win(1, None, 0), win(2, None, 0)]);
    k.svc.refresh();
    k.pump();
    let seen: Vec<String> = k.eval("return seen");
    assert_eq!(seen, ["open 1", "open 2", "close 1 false"]);
    assert!(k.eval::<bool>("return Windows:Get(1) == nil and not w1.Open:Get()"));
    assert_eq!(k.eval::<i64>("return #Windows.All:Get()"), 1);
}

#[test]
fn focused_is_the_window_with_the_latest_input_and_idle_counts_from_it() {
    let k = kit(Grant::new("demo"));
    k.expose();
    k.port.set(vec![win(1, None, 0), win(2, None, 0)]);
    k.svc.refresh();
    // No input known yet (the windows have not said): the window that
    // connected last, and idle 0, never the time since 1970.
    assert_eq!(k.eval::<i64>("return Windows.Focused:Get().Id"), 2);
    assert_eq!(k.eval::<i64>("return Windows:Get(1).IdleMs:Get()"), 0);
    k.port.set(vec![win(1, None, 9_000), win(2, None, 9_500)]);
    k.svc.refresh();
    assert_eq!(k.eval::<i64>("return Windows.Focused:Get().Id"), 2);
    k.clock.advance(1_000);
    assert_eq!(k.eval::<i64>("return Windows:Get(2).IdleMs:Get()"), 1_500);
    let mut blurred = win(1, None, 9_000);
    blurred.focused = false;
    k.port.set(vec![blurred, win(2, None, 9_500)]);
    k.svc.refresh();
    assert!(!k.eval::<bool>("return Windows:Get(1).Focused:Get()"));
    // A window whose terminal lost the focus comes after a focused one,
    // even with later input; one with no input yet too.
    let mut away = win(2, None, 9_500);
    away.focused = false;
    k.port.set(vec![win(1, None, 9_000), away.clone()]);
    k.svc.refresh();
    assert_eq!(k.eval::<i64>("return Windows.Focused:Get().Id"), 1);
    k.port.set(vec![away, win(3, None, 0)]);
    k.svc.refresh();
    assert_eq!(k.eval::<i64>("return Windows.Focused:Get().Id"), 3);
}

#[test]
fn a_windows_session_needs_the_sessions_read_scope() {
    let k = kit(Grant::new("demo").with("Sessions", &["read"]));
    k.sessions_port.set(vec![snap("s1", 1)]);
    k.sessions.refresh();
    k.port.set(vec![
        win(1, Some("s1"), 0),
        win(2, None, 0),
        win(3, Some("s1"), 0),
    ]);
    k.svc.refresh();
    k.expose();
    assert!(k.eval::<bool>("return Windows:Get(1).Session:Get() == session('s1')"));
    assert!(k.eval::<bool>("return Windows:Get(2).Session:Get() == nil"));
    let showing: Vec<i64> =
        k.eval("local o = {} for _, w in Windows:Showing(session('s1')) do table.insert(o, w.Id) end return o");
    assert_eq!(showing, [1, 3]);

    let k = kit(Grant::new("demo"));
    k.sessions_port.set(vec![snap("s1", 1)]);
    k.sessions.refresh();
    k.port.set(vec![win(1, Some("s1"), 0)]);
    k.svc.refresh();
    k.expose();
    assert!(k.eval::<bool>("return Windows:Get(1).Session:Get() == nil"));
}

#[test]
fn drive_methods_need_drive_and_do_nothing_on_a_closed_window() {
    let k = kit(Grant::new("demo").with("Sessions", &["read"]));
    k.sessions_port.set(vec![snap("s1", 1)]);
    k.sessions.refresh();
    k.port.set(vec![win(1, None, 0)]);
    k.svc.refresh();
    k.expose();
    let err = k
        .lua
        .load("Windows:Get(1):Compose('x')")
        .exec()
        .unwrap_err();
    assert!(
        err.to_string().contains("needs the drive scope of Windows"),
        "{err}"
    );

    let k = kit(Grant::new("demo")
        .with("Sessions", &["read"])
        .with(SERVICE, &["drive"]));
    k.sessions_port.set(vec![snap("s1", 1)]);
    k.sessions.refresh();
    k.port.set(vec![win(1, None, 0)]);
    k.svc.refresh();
    k.expose();
    k.run(
        "w = Windows:Get(1)
         w:OpenSession(session('s1'))
         w:OpenAgent(session('s1'), 'a7', { Back = 'agents.open' })
         w:Compose('draft')
         w:NewChat('/work/b')
         w:NewChat()
         w:Resume()
         w:SwitchBackend(session('s1'), 'codex', { Name = 'app · Codex' })
         w:SwitchBackend(session('s1'), 'codex')",
    );
    let err = k.lua.load("w:OpenSession('s1')").exec().unwrap_err();
    assert!(err.to_string().contains("expects a Session"), "{err}");
    let err = (k.lua.load("w:SwitchBackend(session('s1'), 'off')").exec()).unwrap_err();
    assert!(
        err.to_string()
            .contains("h7/unavailable: off is turned off"),
        "{err}"
    );
    let err = (k.lua.load("w:SwitchBackend(session('s1'), ' ')").exec()).unwrap_err();
    assert!(err.to_string().contains("needs a backend id"), "{err}");
    k.port.set(Vec::new());
    k.svc.refresh();
    k.run("w:Compose('after close')");
    assert_eq!(
        k.port.calls(),
        [
            "1 open s1",
            "1 agent s1 a7 Some(\"agents.open\")",
            "1 compose draft",
            "1 new Some(\"/work/b\")",
            "1 new None",
            "1 resume",
            "1 switch s1 codex Some(\"app · Codex\")",
            "1 switch s1 codex None",
        ]
    );
}

#[test]
fn an_unloaded_plugin_gets_no_more_signals() {
    let k = kit(Grant::new("demo"));
    k.expose();
    k.run("n = 0 Windows.Opened:Connect(function() n += 1 end)");
    k.svc.unload("demo");
    k.port.set(vec![win(1, None, 0)]);
    k.svc.refresh();
    k.pump();
    assert_eq!(k.eval::<i64>("return n"), 0);
}

#[test]
fn handles_of_forgotten_windows_are_dropped() {
    let k = kit(Grant::new("demo"));
    let ids: Vec<u64> = (1..=u64::try_from(LAST_CAP).unwrap() + 1).collect();
    k.port.set(ids.iter().map(|id| win(*id, None, 0)).collect());
    k.svc.refresh();
    for id in &ids {
        k.svc.handle(&k.lua, &k.grant, *id).unwrap().unwrap();
    }
    assert_eq!(WindowsService::handle_count(&k.lua), LAST_CAP + 1);
    k.port.set(vec![win(500, None, 0)]);
    k.svc.refresh();
    k.svc.handle(&k.lua, &k.grant, 500).unwrap().unwrap();
    // Window 1's last values went, so its handle did too.
    assert_eq!(WindowsService::handle_count(&k.lua), LAST_CAP + 1);
}

#[test]
fn a_session_argument_must_be_a_real_handle() {
    let k = kit(Grant::new("demo").with(SERVICE, &["drive"]));
    k.sessions_port.set(vec![snap("s1", 1)]);
    k.sessions.refresh();
    k.port.set(vec![win(1, Some("s1"), 0)]);
    k.svc.refresh();
    k.expose();
    for code in [
        "Windows:Showing({ Id = 's1' })",
        "Windows:Get(1):OpenSession({ Id = 's1' })",
        "Windows:Get(1):OpenAgent({ Id = 's1' }, 'a7')",
    ] {
        let err = k.lua.load(code).exec().unwrap_err();
        assert!(
            err.to_string().contains("expects a Session"),
            "{code}: {err}"
        );
    }
    assert!(k.port.calls().is_empty());
}

#[test]
fn an_id_only_stand_in_opens_its_thread() {
    // Workspace's Folder.Sessions without sessions:read: Id-only tables
    // that OpenSession, OpenAgent and Showing take, though a copy is not.
    let k = kit(Grant::new("demo").with(SERVICE, &["drive"]));
    k.sessions_port.set(vec![snap("s1", 1)]);
    k.sessions.refresh();
    k.port.set(vec![win(1, Some("s1"), 0)]);
    k.svc.refresh();
    k.expose();
    let stand_in = session_stand_in(&k.lua, "s1").unwrap();
    k.lua.globals().set("standIn", stand_in).unwrap();
    k.run("Windows:Get(1):OpenSession(standIn)");
    k.run("Windows:Get(1):OpenAgent(standIn, 'a7')");
    let showing: Vec<u64> = k.eval(
        "local o = {} for _, w in Windows:Showing(standIn) do table.insert(o, w.Id) end return o",
    );
    assert_eq!(showing, [1]);
    assert_eq!(k.port.calls(), ["1 open s1", "1 agent s1 a7 None"]);
    // Only an Id, read-only.
    assert_eq!(k.eval::<Option<String>>("return standIn.Cwd"), None);
    assert!(k.lua.load("standIn.Id = 's2'").exec().is_err());
    let copy = "Windows:Get(1):OpenSession({ Id = standIn.Id })";
    let err = k.lua.load(copy).exec().unwrap_err();
    assert!(err.to_string().contains("expects a Session"), "{err}");
}

#[test]
fn an_older_list_never_lands_after_a_newer_one() {
    let k = kit(Grant::new("demo"));
    k.port.set(vec![win(1, None, 0)]);
    *k.port.stale.lock().unwrap() = Some(Vec::new());
    let svc = k.svc.clone();
    race(&k.port.stale, move || svc.refresh());
    assert_eq!(k.svc.state().open.keys().copied().collect::<Vec<_>>(), [1]);
    assert!(k.svc.state().closed.is_empty());
}

#[test]
fn a_window_gone_before_the_refresh_saw_it_does_nothing() {
    // The hub dropped the window, but no refresh ran yet: the drive
    // method does nothing (no h7/unavailable), and the window closes.
    let k = kit(Grant::new("demo").with(SERVICE, &["drive"]));
    k.port.set(vec![win(1, None, 0)]);
    k.svc.refresh();
    k.expose();
    k.run("w = Windows:Get(1) closed = 0 Windows.Closed:Connect(function() closed += 1 end)");
    k.port.set(Vec::new());
    *k.port.gone.lock().unwrap() = true;
    k.run("w:Compose('late')");
    k.pump();
    assert!(k.eval::<bool>("return not w.Open:Get() and Windows:Get(1) == nil"));
    assert_eq!(k.eval::<i64>("return closed"), 1);
    // A window still there that fails says why.
    *k.port.gone.lock().unwrap() = false;
    k.port.set(vec![win(2, None, 0)]);
    k.svc.refresh();
    *k.port.gone.lock().unwrap() = true;
    let err = k
        .lua
        .load("Windows:Get(2):Compose('x')")
        .exec()
        .unwrap_err();
    assert!(
        err.to_string().contains("h7/unavailable: no window"),
        "{err}"
    );
}
