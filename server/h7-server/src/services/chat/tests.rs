#![allow(clippy::unwrap_used)]

use super::*;
use crate::services::FakeClock;
use crate::services::api::{SCOPE_DENIED, SessionsHost};
use crate::services::history::tests::{FakePort as FakeHistory, Inline, chat, user};
use crate::services::history::{ClaudeHistory, HistoryPort, NoLedger};
use crate::services::sessions::tests::{FakePort as FakeSessions, snap};
use crate::services::tasks::TasksService;

/// chats.json in memory, and a fork verb that adds a session.
struct FakeChats {
    records: Mutex<BTreeMap<String, ChatRecord>>,
    calls: Mutex<Vec<String>>,
    sessions: Arc<FakeSessions>,
    refuse: Mutex<Option<String>>,
}

impl ChatPort for FakeChats {
    fn get(&self, chat_id: &str) -> Option<ChatRecord> {
        self.records.lock().unwrap().get(chat_id).cloned()
    }

    fn rename(&self, chat_id: &str, name: &str, by: &str) -> Result<Option<String>, String> {
        if let Some(why) = self.refuse.lock().unwrap().clone() {
            return Err(why);
        }
        let cleaned = Some(name.trim().to_string()).filter(|n| !n.is_empty());
        let mut records = self.records.lock().unwrap();
        let record = records.get_mut(chat_id).ok_or("no chat")?;
        record.name = cleaned.clone();
        record.named_by = Some(by.to_string());
        self.calls
            .lock()
            .unwrap()
            .push(format!("rename {chat_id} {name} by {by}"));
        Ok(cleaned)
    }

    fn pin(&self, chat_id: &str, pinned: bool) -> Result<(), String> {
        let mut records = self.records.lock().unwrap();
        records.get_mut(chat_id).ok_or("no chat")?.pinned = pinned;
        Ok(())
    }

    fn fork(&self, session_id: &str, name: &str, at_entry: Option<&str>) -> Result<String, String> {
        if let Some(why) = self.refuse.lock().unwrap().clone() {
            return Err(why);
        }
        self.calls.lock().unwrap().push(format!(
            "fork {session_id} as {name} at {}",
            at_entry.unwrap_or("-")
        ));
        let mut list = self.sessions.list.lock().unwrap();
        if !list.iter().any(|s| s.info.session_id == "forked") {
            list.push(snap("forked", 1));
        }
        Ok("forked".into())
    }
}

fn record(id: &str) -> ChatRecord {
    ChatRecord {
        id: id.into(),
        name: None,
        named_by: None,
        pinned: false,
        cwd: "/work/a".into(),
        updated_at_ms: 9,
    }
}

/// Runs a job at once, or keeps it for the test while `hold` is set.
#[derive(Default)]
struct Held {
    hold: std::sync::atomic::AtomicBool,
    jobs: Mutex<VecDeque<Box<dyn FnOnce() + Send>>>,
}

impl Spawn for Held {
    fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
        match self.hold.load(std::sync::atomic::Ordering::Relaxed) {
            true => self.jobs.lock().unwrap().push_back(job),
            false => job(),
        }
        Ok(())
    }
}

struct Kit {
    port: Arc<FakeChats>,
    svc: ChatService,
    /// The forks not made yet, once `hold` is set.
    held: Arc<Held>,
    sessions: SessionsService,
    tasks: TasksService,
    lua: Lua,
    grant: Grant,
}

fn kit(scopes: &[&str]) -> Kit {
    let mut claude = FakeHistory::new("claude");
    claude.chats = vec![chat("claude", "chat-a")];
    claude.entries.insert(
        "chat-a".into(),
        vec![user("1", "one"), user("2", "two"), user("3", "three")],
    );
    kit_on(scopes, Arc::new(claude))
}

/// [`kit`] with `claude` as Claude's history.
fn kit_on(scopes: &[&str], claude: Arc<dyn HistoryPort>) -> Kit {
    let session_port = Arc::new(FakeSessions::default());
    let mut a = snap("a", 1);
    a.info.title = "Fix the build".into();
    let mut fresh = snap("fresh", 1);
    fresh.info.chat_id = None;
    let mut coded = snap("coded", 1);
    coded.backend = "codex".into();
    // Has a chat id, but nothing is stored under it yet.
    let unwritten = snap("unwritten", 1);
    // A backend no History port reads: production's only port is Claude's.
    let mut gem = snap("gem", 1);
    gem.backend = "gemini".into();
    session_port.set(vec![a, fresh, coded, unwritten, gem]);
    let sessions = SessionsService::new(session_port.clone(), Arc::new(FakeClock::at(1_000)));
    sessions.refresh();
    // A stand-in for a second backend History reads (production has only
    // Claude's port today), with a chat of the same id: a thread reads its
    // own backend's.
    let mut codex = FakeHistory::new("codex");
    codex
        .entries
        .insert("chat-coded".into(), vec![user("1", "from codex")]);
    codex
        .entries
        .insert("chat-a".into(), vec![user("1", "wrong backend")]);
    let history = HistoryService::new(
        vec![Arc::new(codex), claude],
        Arc::new(NoLedger),
        Arc::new(Inline),
        Arc::new(|_: &str| {}),
    );
    let port = Arc::new(FakeChats {
        records: Mutex::new(
            [("chat-a".to_string(), record("chat-a"))]
                .into_iter()
                .collect(),
        ),
        calls: Mutex::default(),
        sessions: session_port,
        refuse: Mutex::default(),
    });
    let held = Arc::new(Held::default());
    let svc = ChatService::new(
        port.clone(),
        sessions.clone(),
        history,
        held.clone(),
        Arc::new(|| {}),
    );
    let lua = Lua::new();
    let grant = Grant::new("demo")
        .with(SERVICE, scopes)
        .with("Sessions", &["read"]);
    let kit = Kit {
        port,
        svc,
        held,
        sessions,
        tasks: TasksService::new(Arc::new(FakeClock::at(1_000))),
        lua,
        grant,
    };
    kit.expose();
    kit
}

impl Kit {
    fn expose(&self) {
        let t = self.lua.create_table().unwrap();
        macro_rules! method {
            ($name:literal, $args:ty, |$lua:ident, $h:ident, $g:ident, $a:pat_param| $body:expr) => {{
                let ($h, $g) = (self.svc.clone(), self.grant.clone());
                let f = self
                    .lua
                    .create_function(move |$lua, (_this, $a): (Value, $args)| $body)
                    .unwrap();
                t.set($name, f).unwrap();
            }};
        }
        method!("Get", String, |l, h, g, id| h.get(l, &g, id));
        method!("Of", Value, |l, h, g, s| h.of(l, &g, s));
        method!("Transcript", (Value, Option<f64>), |l, h, g, (s, n)| h
            .transcript(l, &g, s, n));
        method!("Rename", (Value, String), |l, h, g, (s, n)| h
            .rename(l, &g, s, n));
        method!("Pin", (Value, bool), |l, h, g, (s, p)| h.pin(l, &g, s, p));
        method!("Fork", (Value, Option<Table>), |l, h, g, (s, o)| h
            .fork(l, &g, s, o));
        if self.grant.has(SERVICE, "read") {
            t.set("Changed", self.svc.changed(&self.lua, &self.grant).unwrap())
                .unwrap();
        }
        self.lua.globals().set("Chat", t).unwrap();
        let get = {
            let (svc, grant) = (self.sessions.clone(), self.grant.clone());
            self.lua
                .create_function(move |lua, id: String| svc.get(lua, &grant, id))
                .unwrap()
        };
        self.lua.globals().set("session", get).unwrap();
        self.lua.load("out = {}").exec().unwrap();
    }

    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn eval<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }

    fn error(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }

    fn pump(&self) {
        let errors = self.svc.pump(&self.lua, &self.grant);
        assert!(errors.is_empty(), "{errors:?}");
        self.svc.history.pump(&self.lua, &self.grant).unwrap();
        let pump = self.tasks.pump(&self.lua).unwrap();
        assert!(pump.failed.is_empty(), "{:?}", pump.failed);
    }
}

#[test]
fn read_and_write_scopes_guard_their_methods() {
    let none = kit(&[]);
    for call in [
        "Chat:Get('chat-a')",
        "Chat:Of(session('a'))",
        "Chat:Transcript(session('a'))",
        "Chat:Rename(session('a'), 'x')",
    ] {
        assert!(none.error(call).contains(SCOPE_DENIED), "{call}");
    }
    let read = kit(&["read"]);
    read.run("Chat:Get('chat-a'); Chat:Of(session('a')); Chat:Transcript(session('a'))");
    for call in [
        "Chat:Rename(session('a'), 'x')",
        "Chat:Pin(session('a'), true)",
        "Chat:Fork(session('a'))",
    ] {
        let denied = read.error(call);
        assert!(denied.contains("needs the write scope of Chat"), "{denied}");
    }
    kit(&["write"]).run("Chat:Get('chat-a'); Chat:Pin(session('a'), true)");
}

#[test]
fn get_and_of_give_the_chat_info() {
    let k = kit(&["read"]);
    let info: String = k.eval(
        "local c = Chat:Get('chat-a')
         return c.Id .. ' ' .. tostring(c.Name) .. ' ' .. tostring(c.Pinned) .. ' ' .. c.Cwd .. ' ' .. c.UpdatedAtMs",
    );
    assert_eq!(info, "chat-a nil false /work/a 9");
    assert!(k.eval::<bool>("Chat:Get('nope') == nil"));
    assert_eq!(k.eval::<String>("Chat:Of(session('a')).Id"), "chat-a");
    assert!(k.eval::<bool>("Chat:Of(session('fresh')) == nil"));
    let fake = k.error("Chat:Of({Id = 'a'})");
    assert!(fake.contains("h7/bad_argument"), "{fake}");
}

#[test]
fn transcript_reads_the_threads_own_backend_off_the_vm() {
    let k = kit(&["read"]);
    k.run(
        "Chat:Transcript(session('a')):Then(function(e) out.all = e end)
         Chat:Transcript(session('a'), 2):Then(function(e) out.two = e end)
         Chat:Transcript(session('coded')):Then(function(e) out.codex = e[1].Text end)
         Chat:Transcript(session('fresh')):Then(function(e) out.fresh = #e end)
         Chat:Transcript(session('unwritten')):Then(function(e, err)
           out.unwritten = e and #e or err.code
         end)",
    );
    assert!(k.eval::<bool>("out.all == nil"));
    k.pump();
    let all: Vec<String> = k.eval("{out.all[1].Text, out.all[2].Text, out.all[3].Text}");
    assert_eq!(all, ["one", "two", "three"]);
    let two: Vec<String> = k.eval("{out.two[1].Text, out.two[2].Text}");
    assert_eq!(two, ["two", "three"]);
    assert_eq!(k.eval::<String>("out.codex"), "from codex");
    assert_eq!(k.eval::<i64>("out.fresh"), 0);
    assert_eq!(k.eval::<i64>("out.unwritten"), 0);
}

#[test]
fn rename_and_pin_write_through_the_port_and_fire_changed() {
    let k = kit(&["write"]);
    k.run(
        "Chat.Changed:Connect(function(c)
           table.insert(out, c.Id .. ' ' .. tostring(c.Name) .. ' ' .. tostring(c.NamedBy) .. ' ' .. tostring(c.Pinned))
         end)
         out.name = Chat:Rename(session('a'), '  Build fix ')",
    );
    // Handlers run at the pump, not inside Rename.
    assert_eq!(k.eval::<i64>("#out"), 0);
    k.pump();
    assert_eq!(k.eval::<String>("out.name"), "Build fix");
    k.run("Chat:Pin(session('a'), true)");
    k.svc.chat_changed("chat-a");
    k.pump();
    let fired: Vec<String> = k.eval("out");
    assert_eq!(
        fired,
        [
            "chat-a Build fix demo false",
            "chat-a Build fix demo true",
            "chat-a Build fix demo true"
        ]
    );
    assert_eq!(
        *k.port.calls.lock().unwrap(),
        ["rename chat-a   Build fix  by demo"]
    );
    let no_chat = k.error("Chat:Rename(session('fresh'), 'x')");
    assert!(no_chat.contains(UNAVAILABLE), "{no_chat}");
    *k.port.refuse.lock().unwrap() = Some("disk full".into());
    let refused = k.error("Chat:Rename(session('a'), 'y')");
    assert!(refused.contains("disk full"), "{refused}");
}

#[test]
fn an_unloaded_plugin_queues_no_changes() {
    let k = kit(&["read"]);
    k.svc.chat_changed("chat-a");
    k.svc.unload("demo");
    k.svc.chat_changed("chat-a");
    k.pump();
    assert!(k.svc.queues().is_empty());
}

#[test]
fn fork_starts_a_named_thread_and_gives_its_session() {
    let k = kit(&["write"]);
    k.run(
        "Chat:Fork(session('a')):Then(function(s) out.id = s.Id end)
         Chat:Fork(session('a'), {Name = 'try two', AtEntry = 'm-2#3'}):Then(function(s) out.same = s == session('forked') end)",
    );
    k.pump();
    assert_eq!(k.eval::<String>("out.id"), "forked");
    assert!(k.eval::<bool>("out.same"));
    assert_eq!(
        *k.port.calls.lock().unwrap(),
        [
            "fork a as fork: Fix the build at -",
            "fork a as try two at m-2"
        ]
    );
    *k.port.refuse.lock().unwrap() = Some("busy".into());
    k.run("Chat:Fork(session('a')):Then(function(_, e) out.err = e.code .. ' ' .. e.message end)");
    k.pump();
    assert_eq!(
        k.eval::<String>("out.err"),
        "h7/unavailable Chat:Fork: busy"
    );
    let bad = k.error("Chat:Fork(session('a'), {Name = {}})");
    assert!(bad.contains("h7/bad_argument"), "{bad}");
    // A line with no uuid has a positional id: no message to fork at.
    let positional = k.error("Chat:Fork(session('a'), {AtEntry = '7'})");
    assert!(positional.contains("h7/bad_argument"), "{positional}");
    assert_eq!(k.port.calls.lock().unwrap().len(), 2);
}

#[test]
fn a_name_the_user_set_is_named_by_user() {
    let k = kit(&["read"]);
    let mut by_user = record("chat-a");
    by_user.name = Some("Mine".into());
    k.port
        .records
        .lock()
        .unwrap()
        .insert("chat-a".into(), by_user);
    assert_eq!(k.eval::<String>("Chat:Get('chat-a').NamedBy"), "user");
    let mut unnamed = record("chat-a");
    unnamed.named_by = None;
    k.port
        .records
        .lock()
        .unwrap()
        .insert("chat-a".into(), unnamed);
    assert!(k.eval::<bool>("Chat:Get('chat-a').NamedBy == nil"));
}

#[test]
fn fork_at_a_transcript_entry_ends_at_its_claude_message() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("-work-a");
    std::fs::create_dir_all(&project).unwrap();
    let lines = [
        serde_json::json!({"type": "user", "uuid": "u-1", "cwd": "/work/a",
            "message": {"role": "user", "content": "first"}}),
        serde_json::json!({"type": "assistant", "uuid": "a-1", "parentUuid": "u-1",
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "one"}, {"type": "text", "text": "two"}]}}),
        serde_json::json!({"type": "user", "uuid": "u-2", "parentUuid": "a-1",
            "message": {"role": "user", "content": "second"}}),
        serde_json::json!({"type": "assistant", "uuid": "a-2", "parentUuid": "u-2",
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "looking"},
                {"type": "tool_use", "id": "toolu_1", "name": "Read",
                 "input": {"file_path": "a.rs"}}]}}),
        serde_json::json!({"type": "user", "uuid": "u-3", "parentUuid": "a-2",
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "fn a() {}"}]}}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(project.join("chat-a.jsonl"), text).unwrap();
    let claude = ClaudeHistory {
        dir: dir.path().to_path_buf(),
    };
    let k = kit_on(&["write"], Arc::new(claude));
    k.run("Chat:Transcript(session('a')):Then(function(e) out.entries = e end)");
    k.pump();
    k.run(
        "for _, e in out.entries do
           Chat:Fork(session('a'), {Name = e.Text or e.Call.Id, AtEntry = e.Id})
         end",
    );
    k.pump();
    assert_eq!(
        *k.port.calls.lock().unwrap(),
        [
            "fork a as first at u-1",
            "fork a as one at a-1",
            "fork a as two at a-1",
            "fork a as second at u-2",
            "fork a as looking at a-2",
            "fork a as toolu_1 at a-2"
        ]
    );
}

#[test]
fn a_fork_is_made_off_the_vm_one_at_a_time_in_order() {
    let k = kit(&["write"]);
    (k.held.hold).store(true, std::sync::atomic::Ordering::Relaxed);
    let next = || k.held.jobs.lock().unwrap().pop_front();
    k.run(
        "Chat:Fork(session('a'), {Name = 'one'}):Then(function(s) table.insert(out, 'one ' .. s.Id) end)
         Chat:Fork(session('a'), {Name = 'two'}):Then(function(s) table.insert(out, 'two ' .. s.Id) end)",
    );
    // Nothing was made inside the call, which the plugin's budget counts.
    assert!(k.port.calls.lock().unwrap().is_empty());
    let first = next().unwrap();
    assert!(next().is_none(), "the second waits for the first");
    k.pump();
    assert_eq!(k.eval::<i64>("#out"), 0);
    first();
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("out"), ["one forked"]);
    next().unwrap()();
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("out"), ["one forked", "two forked"]);
    assert_eq!(
        *k.port.calls.lock().unwrap(),
        ["fork a as one at -", "fork a as two at -"]
    );
}

#[test]
fn a_backend_history_cannot_read_is_refused_not_empty() {
    let k = kit(&["read"]);
    k.run(
        "Chat:Transcript(session('gem')):Then(function(e, err)
           out.gem = e and #e or (err.code .. ' ' .. err.message)
         end)",
    );
    k.pump();
    assert_eq!(
        k.eval::<String>("out.gem"),
        "h7/unavailable Chat:Transcript: gemini chats cannot be read yet"
    );
}
