#![allow(clippy::unwrap_used)]

use std::sync::{Condvar, Mutex};
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::services::FakeClock;

/// A registry in memory that records what drove it.
#[derive(Default)]
pub struct FakePort {
    pub list: Mutex<Vec<Snapshot>>,
    pub calls: Mutex<Vec<String>>,
    /// Set: every drive call fails with this.
    pub refuse: Mutex<Option<String>>,
    /// The modes the catalog marks bypass; none set is Claude's.
    pub bypass: Mutex<Option<Vec<String>>>,
    /// Run once inside the next drive call, before it answers.
    pub during: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Set: the next list answers this old list, but only after another
    /// list read the current one (or 300 ms passed).
    pub stale: Mutex<Option<Vec<Snapshot>>>,
    pub fresh_reads: (Mutex<u32>, Condvar),
}

impl FakePort {
    pub fn set(&self, list: Vec<Snapshot>) {
        *self.list.lock().unwrap() = list;
    }

    fn call(&self, what: String) -> Result<(), String> {
        let during = self.during.lock().unwrap().take();
        if let Some(during) = during {
            during();
        }
        if let Some(why) = self.refuse.lock().unwrap().clone() {
            return Err(why);
        }
        self.calls.lock().unwrap().push(what);
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl SessionPort for FakePort {
    fn list(&self) -> Vec<Snapshot> {
        let stale = self.stale.lock().unwrap().take();
        if let Some(old) = stale {
            wait_for_fresh(&self.fresh_reads);
            return old;
        }
        let list = self.list.lock().unwrap().clone();
        fresh_read(&self.fresh_reads);
        list
    }

    fn send(&self, id: &str, text: &str, from: &str) -> Result<(), String> {
        self.call(format!("send {id} {text} by {from}"))
    }

    fn steer(&self, id: &str, text: &str, from: &str) -> Result<(), String> {
        self.call(format!("steer {id} {text} by {from}"))
    }

    fn interrupt(&self, id: &str) -> Result<(), String> {
        self.call(format!("interrupt {id}"))
    }

    fn set_model(&self, id: &str, model: &str) -> Result<(), String> {
        self.call(format!("model {id} {model}"))
    }

    fn set_mode(&self, id: &str, mode: &str) -> Result<(), String> {
        self.call(format!("mode {id} {mode}"))
    }

    fn set_effort(&self, id: &str, effort: &str) -> Result<(), String> {
        self.call(format!("effort {id} {effort}"))
    }

    fn bypasses(&self, _id: &str, mode: &str) -> bool {
        match &*self.bypass.lock().unwrap() {
            Some(modes) => modes.iter().any(|m| m == mode),
            None => mode == "bypassPermissions",
        }
    }
}

pub fn fresh_read(reads: &(Mutex<u32>, Condvar)) {
    *reads.0.lock().unwrap() += 1;
    reads.1.notify_all();
}

pub fn wait_for_fresh(reads: &(Mutex<u32>, Condvar)) {
    let count = reads.0.lock().unwrap();
    let wait = Duration::from_millis(300);
    let _ = reads
        .1
        .wait_timeout_while(count, wait, |n| *n == 0)
        .unwrap();
}

/// Runs `refresh` on a thread whose list is the port's stale one, then
/// `refresh` here while that list is still in flight.
pub fn race(stale: &Mutex<Option<Vec<impl Sized>>>, refresh: impl Fn() + Clone + Send + 'static) {
    let slow = std::thread::spawn({
        let refresh = refresh.clone();
        move || refresh()
    });
    while stale.lock().unwrap().is_some() {
        std::thread::sleep(Duration::from_millis(1));
    }
    refresh();
    slow.join().unwrap();
}

pub fn snap(id: &str, rev: u64) -> Snapshot {
    Snapshot {
        info: SessionInfo {
            session_id: id.into(),
            rev,
            chat_id: Some(format!("chat-{id}")),
            title: format!("title {id}"),
            cwd: "/work/a".into(),
            mode: "default".into(),
            model: Some("opus".into()),
            attached_clients: 1,
            ..SessionInfo::default()
        },
        backend: "claude".into(),
        seed: Seed::default(),
        queued: Vec::new(),
    }
}

struct Kit {
    port: Arc<FakePort>,
    clock: FakeClock,
    svc: SessionsService,
    lua: Lua,
    grant: Grant,
}

fn kit(scopes: &[&str]) -> Kit {
    let port = Arc::new(FakePort::default());
    let clock = FakeClock::at(1_000);
    let svc = SessionsService::new(port.clone(), Arc::new(clock.clone()));
    let lua = Lua::new();
    let grant = Grant::new("demo").with(SERVICE, scopes);
    Kit {
        port,
        clock,
        svc,
        lua,
        grant,
    }
}

impl Kit {
    /// `Sessions` as a global with `All`, `Get`, `ByChat` and the signals.
    fn expose(&self) {
        let t = self.lua.create_table().unwrap();
        t.set("All", self.svc.all(&self.lua, &self.grant).unwrap())
            .unwrap();
        for name in SIGNALS {
            let signal = self.svc.signal(&self.lua, &self.grant, (*name).into());
            t.set(*name, signal.unwrap()).unwrap();
        }
        let (svc, grant) = (self.svc.clone(), self.grant.clone());
        let get = self
            .lua
            .create_function(move |lua, (_t, id): (Value, String)| svc.get(lua, &grant, id))
            .unwrap();
        t.set("Get", get).unwrap();
        let (svc, grant) = (self.svc.clone(), self.grant.clone());
        let by_chat = self
            .lua
            .create_function(move |lua, (_t, id): (Value, String)| svc.by_chat(lua, &grant, id))
            .unwrap();
        t.set("ByChat", by_chat).unwrap();
        self.lua.globals().set("Sessions", t).unwrap();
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

fn code_of(err: &mlua::Error) -> String {
    err.to_string()
}

#[test]
fn every_read_needs_the_read_scope() {
    let k = kit(&[]);
    for err in [
        k.svc.all(&k.lua, &k.grant).unwrap_err(),
        k.svc.get(&k.lua, &k.grant, "s1".into()).unwrap_err(),
        k.svc.by_chat(&k.lua, &k.grant, "c".into()).unwrap_err(),
        k.svc.signal(&k.lua, &k.grant, "Opened".into()).unwrap_err(),
    ] {
        assert!(code_of(&err).contains("h7/scope_denied"), "{err}");
        assert!(code_of(&err).contains("read scope of Sessions"), "{err}");
    }
}

#[test]
fn values_follow_newer_revs_only() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 5)]);
    k.svc.refresh();
    k.expose();
    k.run("s = Sessions:Get('s1')");
    assert_eq!(k.eval::<String>("return s.Title:Get()"), "title s1");
    assert!(k.eval::<bool>("return Sessions:Get('s1') == s"));
    assert_eq!(k.eval::<String>("return s.State:Get()"), "idle");

    let mut newer = snap("s1", 6);
    newer.info.title = "renamed".into();
    newer.info.busy = true;
    newer.info.action = Some("Run cargo test".into());
    k.port.set(vec![newer]);
    k.svc.refresh();
    assert_eq!(k.eval::<String>("return s.Title:Get()"), "renamed");
    assert_eq!(k.eval::<String>("return s.State:Get()"), "busy");
    assert_eq!(k.eval::<String>("return s.Action:Get()"), "Run cargo test");

    // A late snapshot with an older rev changes nothing.
    k.port.set(vec![snap("s1", 4)]);
    k.svc.refresh();
    assert_eq!(k.eval::<String>("return s.Title:Get()"), "renamed");
}

#[test]
fn states_map_from_the_snapshot() {
    let k = kit(&["read"]);
    let mut waiting = snap("w", 1);
    (waiting.info.busy, waiting.info.waiting) = (true, true);
    let mut dormant = snap("d", 1);
    dormant.info.dormant = true;
    k.port.set(vec![waiting, dormant]);
    k.svc.refresh();
    k.expose();
    assert_eq!(
        k.eval::<String>("return Sessions:Get('w').State:Get()"),
        "waiting"
    );
    assert_eq!(
        k.eval::<String>("return Sessions:Get('d').State:Get()"),
        "dormant"
    );
    let all: Vec<String> =
        k.eval("local o = {} for _, s in Sessions.All:Get() do table.insert(o, s.Id) end return o");
    assert_eq!(all, ["w", "d"]);
}

#[test]
fn opened_and_closed_fire_after_the_entry_and_closed_handles_read_ended() {
    let k = kit(&["read"]);
    k.expose();
    k.run(
        "seen = {}
         Sessions.Opened:Connect(function(s) table.insert(seen, 'open ' .. s.Id) end)
         Sessions.Closed:Connect(function(s) table.insert(seen, 'close ' .. s.Id .. ' ' .. s.State:Get()) end)",
    );
    k.port.set(vec![snap("s1", 1), snap("s2", 1)]);
    k.svc.refresh();
    // Nothing runs until the pump.
    assert_eq!(k.eval::<i64>("return #seen"), 0);
    k.pump();
    k.port.set(vec![snap("s2", 2)]);
    k.svc.refresh();
    k.pump();
    let seen: Vec<String> = k.eval("return seen");
    assert_eq!(seen, ["open s1", "open s2", "close s1 ended"]);
    assert!(k.eval::<bool>("return Sessions:Get('s1') == nil"));
}

#[test]
fn by_chat_finds_the_chat_or_an_earlier_alias() {
    let k = kit(&["read"]);
    let mut s = snap("s1", 1);
    s.info.aliases = vec!["old-chat".into()];
    k.port.set(vec![s]);
    k.svc.refresh();
    k.expose();
    assert_eq!(
        k.eval::<String>("return Sessions:ByChat('chat-s1').Id"),
        "s1"
    );
    assert_eq!(
        k.eval::<String>("return Sessions:ByChat('old-chat').Id"),
        "s1"
    );
    assert!(k.eval::<bool>("return Sessions:ByChat('nope') == nil"));
}

#[test]
fn a_turn_fires_its_signals_and_feeds_the_values() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run(
        "seen = {}
         local function log(x) table.insert(seen, x) end
         Sessions.UserSent:Connect(function(s, m) log('sent ' .. m.Text .. ' from ' .. m.From) end)
         Sessions.TurnStarted:Connect(function(s) log('start ' .. s.Id) end)
         Sessions.ToolCalled:Connect(function(s, c) log('call ' .. c.Kind .. ' ' .. c.Verb .. ' ' .. c.Target .. ' ' .. tostring(c.AgentId)) end)
         Sessions.ToolFinished:Connect(function(s, c, r) log('done ' .. c.Id .. ' ' .. r.Summary .. ' ' .. r.DurationMs) end)
         Sessions.TextFinished:Connect(function(s, b) log('text ' .. b.Text) end)
         Sessions.ThinkingFinished:Connect(function(s, b) log('think ' .. b.DurationMs) end)
         Sessions.Notice:Connect(function(s, n) log('notice ' .. n.Level .. ' ' .. n.Text) end)
         Sessions.TurnEnded:Connect(function(s, r) log('end ' .. r.OutputTokens .. ' ' .. r.LastText .. ' ' .. tostring(r.Interrupted)) end)
         s = Sessions:Get('s1')
         s:Send('hi')",
    );
    let events = [
        Event::UserMessage {
            text: "hi".into(),
            send_id: None,
        },
        Event::ThinkingStarted,
        Event::ThinkingDelta {
            text: "secret".into(),
        },
        Event::Thinking { text: "hmm".into() },
        Event::TextDelta {
            text: "partial".into(),
        },
        Event::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            input: json!({"command": "cargo test\n--all"}),
        },
        Event::Nested {
            parent: "t9".into(),
            event: Box::new(Event::ToolCall {
                id: "n1".into(),
                name: "Read".into(),
                input: json!({"file_path": "src/lib.rs"}),
            }),
        },
        Event::ToolResult {
            id: "t1".into(),
            output: "a\nb".into(),
            is_error: false,
        },
        Event::ToolCall {
            id: "t2".into(),
            name: "TodoWrite".into(),
            input: json!({"todos": [{"content": "fix", "status": "in_progress", "activeForm": "Fixing"}]}),
        },
        Event::Usage { output_tokens: 7 },
        Event::Text {
            text: "all good".into(),
        },
        Event::Notice {
            text: "compacted".into(),
        },
        Event::Limits(Limits {
            session: Some(0.5),
            ..Limits::default()
        }),
        Event::Usage { output_tokens: 3 },
        Event::TurnEnded {
            usage: json!({}),
            context_tokens: 1200,
            context_window: 200_000,
            cost_usd: 0.25,
            duration_ms: 900,
            is_error: false,
        },
    ];
    for (i, event) in events.iter().enumerate() {
        if i == 3 || i == 7 {
            k.clock.advance(40);
        }
        k.svc.event("s1", event);
    }
    k.pump();
    let seen: Vec<String> = k.eval("return seen");
    assert_eq!(
        seen,
        [
            "sent hi from demo",
            "start s1",
            "think 40",
            "call run Run cargo test nil",
            "call look Read src/lib.rs t9",
            "done t1 2 lines 40",
            "call plan Plan  nil",
            "text all good",
            "notice info compacted",
            "end 10 all good false",
        ]
    );
    assert_eq!(k.port.calls(), ["send s1 hi by demo"]);
    assert_eq!(k.eval::<f64>("return s.CostUsd:Get()"), 0.25);
    assert_eq!(k.eval::<i64>("return s.Context:Get().Used"), 1200);
    assert_eq!(k.eval::<i64>("return s.Context:Get().Window"), 200_000);
    assert_eq!(
        k.eval::<String>("return s.Todos:Get()[1].ActiveForm"),
        "Fixing"
    );
    assert_eq!(k.eval::<f64>("return s.Limits:Get().Session"), 0.5);
    assert!(!k.eval::<bool>("return s.Limits:Get().Limited"));
}

// The status line's `◎ goal` / `✓ goal met` (P-STATUS-05) reads this.
#[test]
fn the_goal_follows_its_events() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("s = Sessions:Get('s1')");
    assert!(k.eval::<bool>("return s.Goal:Get() == nil"));
    let goal = |state: &str, reason: Option<&str>| Event::Goal {
        condition: "tests pass".into(),
        state: state.into(),
        reason: reason.map(Into::into),
    };
    k.svc.event("s1", &goal("set", None));
    assert_eq!(k.eval::<String>("return s.Goal:Get().State"), "set");
    assert_eq!(
        k.eval::<String>("return s.Goal:Get().Condition"),
        "tests pass"
    );
    k.clock.advance(500);
    k.svc.event("s1", &goal("unmet", Some("2 tests fail")));
    assert_eq!(
        k.eval::<String>("local g = s.Goal:Get() return g.State .. ' ' .. g.Reason"),
        "unmet 2 tests fail"
    );
    k.clock.advance(500);
    k.svc.event("s1", &goal("met", None));
    assert_eq!(
        k.eval::<String>(
            "local g = s.Goal:Get() return g.State .. ' ' .. tostring(g.Reason) .. ' ' .. g.AtMs"
        ),
        "met nil 2000"
    );
}

#[test]
fn a_message_from_the_user_and_an_interrupted_turn() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run(
        "seen = {}
         Sessions.UserSent:Connect(function(s, m) table.insert(seen, m.From) end)
         Sessions.TurnEnded:Connect(function(s, r) table.insert(seen, tostring(r.Interrupted)) end)
         Sessions.Ended:Connect(function(s, why) table.insert(seen, why .. ' ' .. s.State:Get()) end)",
    );
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "go".into(),
            send_id: None,
        },
    );
    k.run("Sessions:Get('s1'):Interrupt()");
    let end = Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 1,
        is_error: false,
    };
    k.svc.event("s1", &end);
    k.svc.event(
        "s1",
        &Event::Ended {
            reason: "crashed".into(),
        },
    );
    k.pump();
    let seen: Vec<String> = k.eval("return seen");
    assert_eq!(seen, ["user", "true", "crashed ended"]);
    assert_eq!(k.port.calls(), ["interrupt s1"]);
}

#[test]
fn events_before_the_registry_lists_a_session_come_after_opened() {
    let k = kit(&["read"]);
    k.expose();
    k.run(
        "seen = {}
         Sessions.Opened:Connect(function(s) table.insert(seen, 'open') end)
         Sessions.UserSent:Connect(function(s, m) table.insert(seen, m.Text) end)",
    );
    k.svc.event(
        "new",
        &Event::UserMessage {
            text: "first".into(),
            send_id: None,
        },
    );
    k.port.set(vec![snap("new", 1)]);
    k.svc.refresh();
    k.pump();
    let seen: Vec<String> = k.eval("return seen");
    assert_eq!(seen, ["open", "first"]);
}

#[test]
fn drive_methods_need_drive_and_bypass_needs_bypass() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    let err = k
        .lua
        .load("Sessions:Get('s1'):Send('x')")
        .exec()
        .unwrap_err();
    assert!(code_of(&err).contains("needs the drive scope"), "{err}");

    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run(
        "local s = Sessions:Get('s1')
         s:SetModel('sonnet'); s:SetMode('plan'); s:SetEffort('high'); s:Steer('also')",
    );
    let err = (k
        .lua
        .load("Sessions:Get('s1'):SetMode('bypassPermissions')")
        .exec())
    .unwrap_err();
    assert!(code_of(&err).contains("needs the bypass scope"), "{err}");
    assert_eq!(
        k.port.calls(),
        [
            "model s1 sonnet",
            "mode s1 plan",
            "effort s1 high",
            "steer s1 also by demo"
        ]
    );

    let k = kit(&["bypass"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("Sessions:Get('s1'):SetMode('bypassPermissions')");
    assert_eq!(k.port.calls(), ["mode s1 bypassPermissions"]);
}

#[test]
fn a_closed_session_or_a_refusing_port_fails_with_unavailable() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("s = Sessions:Get('s1')");
    *k.port.refuse.lock().unwrap() = Some("no backend".into());
    let err = k.lua.load("s:Send('x')").exec().unwrap_err();
    assert!(
        code_of(&err).contains("h7/unavailable: no backend"),
        "{err}"
    );
    // A refused send is not taken for the next user message.
    k.run("seen = {} Sessions.UserSent:Connect(function(_, m) table.insert(seen, m.From) end)");
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "x".into(),
            send_id: None,
        },
    );
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("return seen"), ["user"]);

    *k.port.refuse.lock().unwrap() = None;
    k.port.set(Vec::new());
    k.svc.refresh();
    let err = k.lua.load("s:Send('x')").exec().unwrap_err();
    assert!(code_of(&err).contains("h7/unavailable"), "{err}");
    assert!(k.port.calls().is_empty());
}

#[test]
fn an_unloaded_plugin_gets_no_more_signals() {
    let k = kit(&["read"]);
    k.expose();
    k.run("n = 0 Sessions.Opened:Connect(function() n += 1 end)");
    k.svc.unload("demo");
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.pump();
    assert_eq!(k.eval::<i64>("return n"), 0);
}

#[test]
fn tool_output_is_cut_at_a_character_boundary() {
    let text = "é".repeat(OUTPUT_CAP);
    let out = cut(&text, OUTPUT_CAP);
    assert!(out.len() <= OUTPUT_CAP && out.chars().all(|c| c == 'é'));
    assert_eq!(tool_view("mcp__h7__git", &json!({})).0, "mcp");
    assert_eq!(tool_view("Mystery", &json!({})).0, "other");
}

#[test]
fn esc_from_a_window_marks_the_turn_interrupted() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("seen = {} Sessions.TurnEnded:Connect(function(_, r) table.insert(seen, r.Interrupted) end)");
    let end = Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 1,
        is_error: false,
    };
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "a".into(),
            send_id: None,
        },
    );
    k.svc.interrupted("s1");
    k.svc.event("s1", &end);
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "b".into(),
            send_id: None,
        },
    );
    k.svc.event("s1", &end);
    k.pump();
    assert_eq!(k.eval::<Vec<bool>>("return seen"), [true, false]);
}

fn turn_ended() -> Event {
    Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 1,
        is_error: false,
    }
}

#[test]
fn events_of_a_closed_session_are_dropped_not_replayed_on_reopen() {
    let k = kit(&["read"]);
    k.expose();
    k.run(
        "seen = {}
         Sessions.Opened:Connect(function(s) table.insert(seen, 'open ' .. s.Id) end)
         Sessions.Ended:Connect(function(s, why) table.insert(seen, 'ended ' .. why) end)",
    );
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.port.set(Vec::new());
    k.svc.refresh();
    let ended = Event::Ended {
        reason: "exit".into(),
    };
    k.svc.event("s1", &ended);
    // A delta of an unknown id leaves nothing behind.
    k.svc.event(
        "other",
        &Event::TextDelta {
            text: "partial".into(),
        },
    );
    assert!(k.svc.state().early.is_empty());
    k.port.set(vec![snap("s1", 2)]);
    k.svc.refresh();
    k.pump();
    let seen: Vec<String> = k.eval("return seen");
    assert_eq!(seen, ["open s1", "open s1"]);
}

#[test]
fn early_events_keep_few_ids_and_forgotten_sessions_keep_none() {
    let k = kit(&["read"]);
    for i in 0..EARLY_IDS + 10 {
        k.svc
            .event(&format!("n{i}"), &Event::Notice { text: "x".into() });
    }
    {
        let st = k.svc.state();
        assert_eq!(st.early.len(), EARLY_IDS);
        assert_eq!(st.early_order.len(), EARLY_IDS);
        assert!(!st.early.contains_key("n0"));
    }

    let ids: Vec<String> = (0..=CLOSED_CAP).map(|i| format!("c{i}")).collect();
    k.port.set(ids.iter().map(|id| snap(id, 1)).collect());
    k.svc.refresh();
    k.port.set(Vec::new());
    k.svc.refresh();
    // c0 left `live`; its late event is still dropped.
    assert!(!k.svc.state().live.contains_key("c0"));
    k.svc.event(
        "c0",
        &Event::Notice {
            text: "late".into(),
        },
    );
    assert!(!k.svc.state().early.contains_key("c0"));
}

#[test]
fn bypass_follows_the_catalog_not_the_mode_id() {
    let k = kit(&["drive"]);
    *k.port.bypass.lock().unwrap() = Some(vec!["yolo".into()]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    let err = (k.lua.load("Sessions:Get('s1'):SetMode('yolo')").exec()).unwrap_err();
    assert!(code_of(&err).contains("needs the bypass scope"), "{err}");
    // This backend does not mark `bypassPermissions` bypass.
    k.run("Sessions:Get('s1'):SetMode('bypassPermissions')");
    assert_eq!(k.port.calls(), ["mode s1 bypassPermissions"]);
}

#[test]
fn a_failed_interrupt_does_not_mark_the_turn_interrupted() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("seen = {} Sessions.TurnEnded:Connect(function(_, r) table.insert(seen, r.Interrupted) end)");
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "go".into(),
            send_id: None,
        },
    );
    *k.port.refuse.lock().unwrap() = Some("gone".into());
    let err = k
        .lua
        .load("Sessions:Get('s1'):Interrupt()")
        .exec()
        .unwrap_err();
    assert!(code_of(&err).contains("h7/unavailable: gone"), "{err}");
    k.svc.event("s1", &turn_ended());
    k.pump();
    assert_eq!(k.eval::<Vec<bool>>("return seen"), [false]);
}

#[test]
fn handles_of_forgotten_sessions_are_dropped() {
    let k = kit(&["read"]);
    let ids: Vec<String> = (0..=CLOSED_CAP).map(|i| format!("c{i}")).collect();
    k.port.set(ids.iter().map(|id| snap(id, 1)).collect());
    k.svc.refresh();
    for id in &ids {
        k.svc.handle(&k.lua, &k.grant, id).unwrap();
    }
    assert_eq!(SessionsService::handle_count(&k.lua), CLOSED_CAP + 1);
    k.port.set(vec![snap("fresh", 1)]);
    k.svc.refresh();
    k.svc.handle(&k.lua, &k.grant, "fresh").unwrap();
    // c0 left `live`, so its handle went; the closed ones stay.
    assert_eq!(SessionsService::handle_count(&k.lua), CLOSED_CAP + 1);
    assert_eq!(k.svc.state().live.len(), CLOSED_CAP + 1);
}

#[test]
fn a_send_that_never_arrives_is_forgotten_on_ended_and_past_the_cap() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("seen = {} Sessions.UserSent:Connect(function(_, m) table.insert(seen, m.From) end)");
    // The backend drops the send; the session ends and starts again.
    k.run("Sessions:Get('s1'):Send('again')");
    let ended = Event::Ended {
        reason: "crashed".into(),
    };
    k.svc.event("s1", &ended);
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "again".into(),
            send_id: None,
        },
    );
    // Past the cap the oldest send goes.
    k.run(
        "local s = Sessions:Get('s1')
         s:Send('old')
         for i = 1, 32 do s:Send('m' .. i) end",
    );
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "old".into(),
            send_id: None,
        },
    );
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "m32".into(),
            send_id: None,
        },
    );
    k.pump();
    assert_eq!(
        k.eval::<Vec<String>>("return seen"),
        ["user", "user", "demo"]
    );
}

#[test]
fn a_failed_send_takes_back_its_own_entry_only() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("seen = {} Sessions.UserSent:Connect(function(_, m) table.insert(seen, m.From) end)");
    // Another plugin sends while this send waits on the port.
    let svc = k.svc.clone();
    *k.port.during.lock().unwrap() = Some(Box::new(move || {
        let mut st = svc.state();
        let live = st.live.get_mut("s1").unwrap();
        live.sent_by.push_back(("theirs".into(), "other".into()));
    }));
    *k.port.refuse.lock().unwrap() = Some("no backend".into());
    k.lua
        .load("Sessions:Get('s1'):Send('mine')")
        .exec()
        .unwrap_err();
    k.svc.event(
        "s1",
        &Event::UserMessage {
            text: "theirs".into(),
            send_id: None,
        },
    );
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("return seen"), ["other"]);
}

#[test]
fn calls_with_no_result_go_at_turn_end_and_ended() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    let call = |id: &str| Event::ToolCall {
        id: id.into(),
        name: "Bash".into(),
        input: json!({"command": "sleep 99"}),
    };
    let nested = Event::Nested {
        parent: "t9".into(),
        event: Box::new(call("n1")),
    };
    let end = Event::TurnEnded {
        usage: json!({}),
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 1,
        is_error: false,
    };
    let count = || k.svc.state().live["s1"].calls.len();
    k.svc.event("s1", &call("t1"));
    k.svc.event("s1", &nested);
    assert_eq!(count(), 2);
    k.svc.event("s1", &end);
    assert_eq!(count(), 1, "a subagent's call outlives the turn");
    let ended = Event::Ended {
        reason: "crashed".into(),
    };
    k.svc.event("s1", &ended);
    assert_eq!(count(), 0);
}

#[test]
fn an_older_list_never_lands_after_a_newer_one() {
    let k = kit(&["read"]);
    k.expose();
    k.run(
        "seen = {}
         Sessions.Opened:Connect(function(s) table.insert(seen, 'open ' .. s.Id) end)
         Sessions.Closed:Connect(function(s) table.insert(seen, 'close ' .. s.Id) end)",
    );
    k.port.set(vec![snap("s1", 1)]);
    *k.port.stale.lock().unwrap() = Some(Vec::new());
    let svc = k.svc.clone();
    race(&k.port.stale, move || svc.refresh());
    k.pump();
    assert!(k.svc.is_open("s1"));
    assert_eq!(k.eval::<Vec<String>>("return seen"), ["open s1"]);
}

#[test]
fn turn_ended_passes_every_turn_result_field() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run(
        "seen = {}
         Sessions.TurnEnded:Connect(function(_, r)
             table.insert(seen, table.concat({ r.Id, tostring(r.AtMs > 0), tostring(r.Model),
                 tostring(r.InputTokens), tostring(r.OutputTokens), tostring(r.CacheReadTokens),
                 tostring(r.CacheCreationTokens), tostring(r.LastText) }, ' '))
         end)",
    );
    let usage = json!({"input_tokens": 12, "output_tokens": 5,
                       "cache_read_input_tokens": 300, "cache_creation_input_tokens": 40});
    for usage in [usage, json!({})] {
        k.svc.event(
            "s1",
            &Event::Text {
                text: "done".into(),
            },
        );
        let end = Event::TurnEnded {
            usage,
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.1,
            duration_ms: 1,
            is_error: false,
        };
        let turn = k.svc.event("s1", &end).unwrap();
        assert_eq!(turn.last_text.as_deref(), Some("done"));
    }
    k.pump();
    assert_eq!(
        k.eval::<Vec<String>>("return seen"),
        [
            "s1:1 true opus 12 5 300 40 done",
            "s1:2 true opus nil 0 nil nil done",
        ]
    );
    // Another event ends no turn.
    assert_eq!(k.svc.event("s1", &Event::Notice { text: "x".into() }), None);
}

#[test]
fn turn_cost_is_what_the_total_grew_by() {
    let k = kit(&["read"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run("seen = {} Sessions.TurnEnded:Connect(function(_, r) table.insert(seen, r.CostUsd or -1) end)");
    for total in [0.25, 0.75, 0.5] {
        k.svc.event(
            "s1",
            &Event::UserMessage {
                text: "a".into(),
                send_id: None,
            },
        );
        let end = Event::TurnEnded {
            usage: json!({}),
            context_tokens: 0,
            context_window: 0,
            cost_usd: total,
            duration_ms: 1,
            is_error: false,
        };
        k.svc.event("s1", &end);
    }
    k.pump();
    assert_eq!(k.eval::<Vec<f64>>("return seen"), [-1.0, 0.5, 0.0]);
    assert_eq!(
        k.eval::<f64>("return Sessions:Get('s1').CostUsd:Get()"),
        0.5
    );
}

#[test]
fn a_turn_the_cli_starts_itself_fires_turn_started() {
    let k = kit(&["drive"]);
    k.port.set(vec![snap("s1", 1)]);
    k.svc.refresh();
    k.expose();
    k.run(
        "seen = {}
         Sessions.TurnStarted:Connect(function() table.insert(seen, 'start') end)
         Sessions.TurnEnded:Connect(function(_, r) table.insert(seen, 'end ' .. tostring(r.Interrupted)) end)",
    );
    k.svc.event(
        "s1",
        &Event::Text {
            text: "agent done".into(),
        },
    );
    k.run("Sessions:Get('s1'):Interrupt()");
    k.svc.event("s1", &Event::Usage { output_tokens: 2 });
    k.svc.event("s1", &turn_ended());
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("return seen"), ["start", "end true"]);
}
