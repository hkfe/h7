#![allow(clippy::unwrap_used)]

use serde_json::json;

use super::*;
use crate::services::FakeClock;
use crate::services::api::SCOPE_DENIED;
use crate::services::tasks::TasksService;

/// One backend's chats in memory.
#[derive(Default)]
pub struct FakePort {
    pub backend: String,
    pub usage: Vec<UsageRow>,
    pub chats: Vec<ChatSummary>,
    pub entries: BTreeMap<String, Vec<Entry>>,
    /// Set: every read fails with this.
    pub broken: Option<String>,
    pub since: Mutex<Vec<Option<u64>>>,
}

impl FakePort {
    pub fn new(backend: &str) -> Self {
        Self {
            backend: backend.into(),
            ..Self::default()
        }
    }

    fn check(&self) -> io::Result<()> {
        match &self.broken {
            Some(why) => Err(io::Error::other(why.clone())),
            None => Ok(()),
        }
    }
}

impl HistoryPort for FakePort {
    fn backend(&self) -> &str {
        &self.backend
    }

    fn usage(&self, since_ms: Option<u64>) -> io::Result<Vec<UsageRow>> {
        self.check()?;
        self.since.lock().unwrap().push(since_ms);
        Ok(self.usage.clone())
    }

    fn chats(&self) -> io::Result<Vec<ChatSummary>> {
        self.check()?;
        Ok(self.chats.clone())
    }

    fn read(&self, chat_id: &str) -> io::Result<Option<Vec<Entry>>> {
        self.check()?;
        Ok(self.entries.get(chat_id).cloned())
    }
}

/// Runs a job only when told to.
#[derive(Default)]
pub struct Manual {
    jobs: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

impl Manual {
    /// Runs the jobs queued so far (not those they queue); how many.
    pub fn run(&self) -> usize {
        let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
        let n = jobs.len();
        for job in jobs {
            job();
        }
        n
    }

    /// Runs the oldest queued job only.
    pub fn run_one(&self) {
        let job = self.jobs.lock().unwrap().remove(0);
        job();
    }

    pub fn queued(&self) -> usize {
        self.jobs.lock().unwrap().len()
    }
}

impl Spawn for Manual {
    fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        self.jobs.lock().unwrap().push(job);
        Ok(())
    }
}

/// Runs a job at once.
pub struct Inline;

impl Spawn for Inline {
    fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        job();
        Ok(())
    }
}

/// Refuses the first `refuse` jobs, as an OS out of threads would; runs
/// the rest at once.
pub struct Refusing {
    refuse: Mutex<usize>,
}

impl Spawn for Refusing {
    fn spawn(&self, job: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        let mut refuse = self.refuse.lock().unwrap();
        if *refuse > 0 {
            *refuse -= 1;
            return Err(io::Error::other("no threads left"));
        }
        drop(refuse);
        job();
        Ok(())
    }
}

struct Ledger;

impl PluginLedger for Ledger {
    fn rows(&self, since_ms: Option<u64>) -> Vec<PluginUsageRow> {
        vec![PluginUsageRow {
            day: "2026-12-20".into(),
            plugin: "autotitle".into(),
            model: format!("haiku since {}", since_ms.unwrap_or(0)),
            calls: 3,
            input_tokens: 30,
            output_tokens: 9,
            cost_usd: 0.01,
        }]
    }
}

pub fn chat(backend: &str, id: &str) -> ChatSummary {
    ChatSummary {
        chat_id: id.into(),
        backend: backend.into(),
        cwd: "/work/a".into(),
        title: format!("title {id}"),
        updated_at_ms: 5,
    }
}

pub fn user(id: &str, text: &str) -> Entry {
    Entry::User {
        id: id.into(),
        text: text.into(),
        at_ms: Some(10),
    }
}

/// Claude with two chats, Codex with one.
fn ports() -> Vec<Arc<dyn HistoryPort>> {
    let mut claude = FakePort::new("claude");
    claude.chats = vec![chat("claude", "c2"), chat("claude", "c1")];
    claude.usage = vec![
        UsageRow {
            day: "2026-12-20".into(),
            model: "opus".into(),
            backend: "claude".into(),
            input_tokens: 10,
            ..UsageRow::default()
        },
        UsageRow {
            day: "2026-12-19".into(),
            model: "opus".into(),
            backend: "claude".into(),
            output_tokens: 4,
            ..UsageRow::default()
        },
    ];
    claude.entries.insert(
        "c1".into(),
        vec![
            user("1", "first"),
            Entry::Tool {
                id: "2".into(),
                call_id: "t1".into(),
                name: "Bash".into(),
                input: json!({"command": "ls -la\nmore"}),
                at_ms: Some(20),
                result: Some(ToolOutcome {
                    output: "a\nb".into(),
                    is_error: false,
                }),
            },
            Entry::Text {
                id: "3".into(),
                text: "done".into(),
                at_ms: None,
            },
            Entry::Compacted {
                pre_tokens: 0,
                post_tokens: 0,
                at_ms: Some(30),
            },
        ],
    );
    let mut codex = FakePort::new("codex");
    codex.chats = vec![chat("codex", "x1")];
    codex.usage = vec![UsageRow {
        day: "2026-12-20".into(),
        model: "gpt".into(),
        backend: "codex".into(),
        input_tokens: 7,
        ..UsageRow::default()
    }];
    codex
        .entries
        .insert("x1".into(), vec![user("1", "codex chat")]);
    vec![Arc::new(claude), Arc::new(codex)]
}

pub struct Kit {
    pub svc: HistoryService,
    pub tasks: TasksService,
    pub lua: Lua,
    pub grant: Grant,
    pub woken: Arc<Mutex<Vec<String>>>,
}

pub fn kit_with(ports: Vec<Arc<dyn HistoryPort>>, spawn: Arc<dyn Spawn>, scopes: &[&str]) -> Kit {
    let woken: Arc<Mutex<Vec<String>>> = Arc::default();
    let wake = {
        let woken = Arc::clone(&woken);
        Arc::new(move |p: &str| woken.lock().unwrap().push(p.to_string()))
    };
    let svc = HistoryService::new(ports, Arc::new(Ledger), spawn, wake);
    let lua = Lua::new();
    let grant = Grant::new("demo").with(SERVICE, scopes);
    let kit = Kit {
        svc,
        tasks: TasksService::new(Arc::new(FakeClock::at(1_000))),
        lua,
        grant,
        woken,
    };
    kit.expose("History", &kit.grant.clone());
    kit.lua.load("out = {}").exec().unwrap();
    kit
}

fn kit(scopes: &[&str]) -> Kit {
    kit_with(ports(), Arc::new(Inline), scopes)
}

impl Kit {
    /// `History` (or `name`) as a global for `grant`.
    pub fn expose(&self, name: &str, grant: &Grant) {
        let t = self.lua.create_table().unwrap();
        macro_rules! method {
            ($name:literal, $args:ty, |$lua:ident, $h:ident, $g:ident, $a:pat_param| $body:expr) => {{
                let ($h, $g) = (self.svc.clone(), grant.clone());
                let f = self
                    .lua
                    .create_function(move |$lua, (_this, $a): (Value, $args)| $body)
                    .unwrap();
                t.set($name, f).unwrap();
            }};
        }
        method!("Usage", Option<Table>, |l, h, g, o| h.usage(l, &g, o));
        method!("PluginUsage", Option<Table>, |l, h, g, o| h
            .plugin_usage(l, &g, o));
        method!("Scan", Option<String>, |l, h, g, c| h.scan(l, &g, c));
        method!("Read", (String, Option<f64>), |l, h, g, (id, n)| h
            .read(l, &g, id, n));
        self.lua.globals().set(name, t).unwrap();
    }

    pub fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    pub fn eval<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }

    pub fn error(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }

    /// Settles what finished and runs the waiting tasks.
    pub fn pump(&self) {
        self.svc.pump(&self.lua, &self.grant).unwrap();
        let pump = self.tasks.pump(&self.lua).unwrap();
        assert!(pump.failed.is_empty(), "{:?}", pump.failed);
    }
}

#[test]
fn each_method_needs_its_scope_and_read_implies_usage() {
    let none = kit(&[]);
    for call in [
        "History:Usage()",
        "History:PluginUsage()",
        "History:Scan()",
        "History:Read('c1')",
    ] {
        assert!(none.error(call).contains(SCOPE_DENIED), "{call}");
    }
    let usage = kit(&["usage"]);
    usage.run("History:Usage(); History:PluginUsage()");
    let denied = usage.error("History:Scan()");
    assert!(
        denied.contains("needs the read scope of History"),
        "{denied}"
    );
    assert!(usage.error("History:Read('c1')").contains(SCOPE_DENIED));
    kit(&["read"]).run("History:Usage(); History:Scan(); History:Read('c1')");
}

#[test]
fn usage_merges_every_backend_by_day_and_passes_since() {
    let k = kit(&["usage"]);
    k.run(
        "History:Usage({SinceMs = 1234}):Then(function(rows)
           for _, r in rows do table.insert(out, r.Day .. ' ' .. r.Backend .. ' ' .. r.Model .. ' ' .. r.InputTokens) end
         end)",
    );
    k.pump();
    let rows: Vec<String> = k.eval("out");
    assert_eq!(
        rows,
        [
            "2026-12-19 claude opus 0",
            "2026-12-20 claude opus 10",
            "2026-12-20 codex gpt 7"
        ]
    );
    let bad = k.error("History:Usage({SinceMs = 'yesterday'})");
    assert!(bad.contains("h7/bad_argument"), "{bad}");
}

#[test]
fn plugin_usage_reads_models_ledger() {
    let k = kit(&["usage"]);
    k.run(
        "History:PluginUsage({SinceMs = 5}):Then(function(rows)
           local r = rows[1]
           out.row = r.Plugin .. ' ' .. r.Model .. ' ' .. r.Calls .. ' ' .. r.CostUsd
         end)",
    );
    k.pump();
    assert_eq!(
        k.eval::<String>("out.row"),
        "autotitle haiku since 5 3 0.01"
    );
}

#[test]
fn read_gives_entries_with_tool_results_joined_and_keeps_the_newest() {
    let k = kit(&["read"]);
    k.run(
        "History:Read('c1'):Then(function(entries) out.all = entries end)
         History:Read('c1', 2):Then(function(entries) out.two = entries end)",
    );
    k.pump();
    assert_eq!(k.eval::<i64>("#out.all"), 4);
    assert_eq!(
        k.eval::<String>("out.all[1].Type .. out.all[1].Id .. out.all[1].Text"),
        "user1first"
    );
    let tool: String = k.eval(
        "local t = out.all[2]
         return t.Type .. ' ' .. t.Id .. ' ' .. t.Call.Id .. ' ' .. t.Call.Kind .. ' ' .. t.Call.Verb .. ' ' .. t.Call.Target
           .. ' ' .. t.Call.Input.command .. ' | ' .. t.Result.Summary .. ' ' .. tostring(t.Result.IsError)",
    );
    assert_eq!(
        tool,
        "tool 2 t1 run Run ls -la ls -la\nmore | 2 lines false"
    );
    // Subjects as Approvals gives them, so a policy can match past calls.
    let subjects: Vec<String> = k.eval("out.all[2].Call.Subjects");
    assert_eq!(subjects, ["ls -la\nmore", "ls -la", "more"]);
    assert_eq!(k.eval::<String>("out.all[4].Type"), "compacted");
    let two: Vec<String> = k.eval("{out.two[1].Type, out.two[2].Type}");
    assert_eq!(two, ["text", "compacted"]);
    // Another backend's chat is found too.
    k.run("History:Read('x1'):Then(function(e) out.codex = e[1].Text end)");
    k.pump();
    assert_eq!(k.eval::<String>("out.codex"), "codex chat");
    let bad = k.error("History:Read('c1', 0)");
    assert!(bad.contains("h7/bad_argument"), "{bad}");
}

#[test]
fn a_missing_chat_or_a_broken_backend_fails_the_future_with_a_code() {
    let mut broken = FakePort::new("claude");
    broken.broken = Some("disk on fire".into());
    let k = kit_with(vec![Arc::new(broken)], Arc::new(Inline), &["read"]);
    k.run(
        "History:Scan():Then(function(_, e) out.scan = e.code .. ' ' .. e.message end)
         History:Usage():Then(function(_, e) out.usage = e.code end)",
    );
    k.pump();
    assert_eq!(
        k.eval::<String>("out.scan"),
        "h7/history_failed claude: disk on fire"
    );
    assert_eq!(k.eval::<String>("out.usage"), FAILED);
    let k = kit(&["read"]);
    k.run("History:Read('nope'):Then(function(_, e) out.code = e.code end)");
    k.pump();
    assert_eq!(k.eval::<String>("out.code"), NOT_FOUND);
}

#[test]
fn scan_walks_every_backend_in_batches_with_a_cursor() {
    let mut many = FakePort::new("claude");
    many.chats = (0..SCAN_BATCH + 5)
        .map(|n| chat("claude", &format!("c{n:04}")))
        .collect();
    let mut codex = FakePort::new("codex");
    codex.chats = vec![chat("codex", "x1")];
    let k = kit_with(
        vec![Arc::new(many), Arc::new(codex)],
        Arc::new(Inline),
        &["read"],
    );
    k.run(
        "out.seen = 0
         local function step(cursor)
           History:Scan(cursor):Then(function(batch)
             out.seen += #batch.Chats
             out.last = batch.Chats[#batch.Chats]
             table.insert(out, #batch.Chats)
             if batch.Cursor then step(batch.Cursor) end
           end)
         end
         step(nil)",
    );
    for _ in 0..4 {
        k.pump();
    }
    let sizes: Vec<i64> = k.eval("out");
    assert_eq!(sizes, [SCAN_BATCH as i64, 6]);
    assert_eq!(
        k.eval::<String>("out.last.Backend .. ' ' .. out.last.ChatId"),
        "codex x1"
    );
    assert_eq!(
        k.eval::<String>("out.last.Title .. ' ' .. out.last.Cwd .. ' ' .. out.last.UpdatedAtMs"),
        "title x1 /work/a 5"
    );
}

#[test]
fn reads_run_off_the_vm_one_at_a_time_per_plugin_in_order() {
    let manual = Arc::new(Manual::default());
    let k = kit_with(ports(), manual.clone(), &["read"]);
    let other = Grant::new("other").with(SERVICE, &["read"]);
    k.expose("Other", &other);
    k.run(
        "History:Read('c1', 1):Then(function() table.insert(out, 'a') end)
         History:Read('x1', 1):Then(function() table.insert(out, 'b') end)
         Other:Usage()",
    );
    // demo's first read and other's read run; demo's second waits.
    assert_eq!(manual.run(), 2);
    assert_eq!(*k.woken.lock().unwrap(), ["demo", "other"]);
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("out"), ["a"]);
    assert_eq!(manual.run(), 1);
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("out"), ["a", "b"]);
    assert_eq!(manual.run(), 0);
}

#[test]
fn a_read_on_its_own_thread_wakes_the_runtime_when_done() {
    let k = kit_with(ports(), Arc::new(Threads("h7-history-read")), &["usage"]);
    k.run("History:Usage():Then(function(rows) out.n = #rows end)");
    let start = std::time::Instant::now();
    while k.woken.lock().unwrap().is_empty() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "never woke"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    k.pump();
    assert_eq!(k.eval::<i64>("out.n"), 3);
}

#[test]
fn a_read_that_cannot_start_fails_and_later_reads_still_run() {
    let refusing = Arc::new(Refusing {
        refuse: Mutex::new(2),
    });
    let k = kit_with(ports(), refusing, &["read", "usage"]);
    k.run("History:Read('c1', 1):Then(function(e, err) out.first = err and err.code end)");
    k.pump();
    assert_eq!(k.eval::<String>("out.first"), FAILED);
    assert_eq!(*k.woken.lock().unwrap(), ["demo"]);
    // The second refusal fails this read too; the queue is not stuck.
    k.run("History:Usage():Then(function(rows, err) out.second = err and err.code end)");
    k.pump();
    assert_eq!(k.eval::<String>("out.second"), FAILED);
    k.run("History:Usage():Then(function(rows) out.third = #rows end)");
    k.pump();
    assert_eq!(k.eval::<i64>("out.third"), 3);
}

#[test]
fn too_many_waiting_reads_are_refused_and_unload_drops_answers() {
    let manual = Arc::new(Manual::default());
    let k = kit_with(ports(), manual.clone(), &["read"]);
    k.run(&format!(
        "for i = 1, {} do History:Usage() end",
        MAX_WAITING + 1
    ));
    let refused = k.error("History:Usage()");
    assert!(refused.contains(TOO_MANY), "{refused}");
    k.svc.unload("demo");
    while manual.run() > 0 {}
    k.pump();
    assert!(k.svc.state().plugins.is_empty());
}

#[test]
fn a_read_from_before_a_reload_does_not_start_a_second_read() {
    let manual = Arc::new(Manual::default());
    let k = kit_with(ports(), manual.clone(), &["read"]);
    k.run("History:Usage():Then(function() out.old = true end)");
    k.svc.unload("demo");
    // Loaded again: one read runs, one waits.
    k.run(
        "History:Usage():Then(function() table.insert(out, 'a') end)
         History:Usage():Then(function() table.insert(out, 'b') end)",
    );
    assert_eq!(manual.queued(), 2);
    // The old read ends: its answer goes, and the new queue still has
    // only its own read running.
    manual.run_one();
    assert_eq!(manual.queued(), 1);
    k.pump();
    assert_eq!(k.eval::<Option<bool>>("out.old"), None);
    assert_eq!(k.eval::<Vec<String>>("out"), Vec::<String>::new());
    manual.run_one();
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("out"), ["a"]);
    manual.run_one();
    k.pump();
    assert_eq!(k.eval::<Vec<String>>("out"), ["a", "b"]);
}

#[test]
fn a_read_that_cannot_be_handed_over_fails_alone() {
    let mut big = FakePort::new("claude");
    big.entries.insert(
        "big".into(),
        vec![Entry::Text {
            id: "1".into(),
            text: "x".repeat(4 << 20),
            at_ms: None,
        }],
    );
    big.usage = vec![UsageRow::default()];
    let manual = Arc::new(Manual::default());
    let k = kit_with(vec![Arc::new(big)], manual.clone(), &["read"]);
    k.run(
        "History:Read('big'):Then(function(e, err) out.big = err and err.code end)
         History:Usage():Then(function(rows) out.usage = #rows end)",
    );
    while manual.run() > 0 {}
    // Too little memory for the big answer, enough for the rest.
    k.lua
        .set_memory_limit(k.lua.used_memory() + (1 << 20))
        .unwrap();
    k.svc.pump(&k.lua, &k.grant).unwrap();
    k.lua.set_memory_limit(0).unwrap();
    let pump = k.tasks.pump(&k.lua).unwrap();
    assert!(pump.failed.is_empty(), "{:?}", pump.failed);
    assert_eq!(k.eval::<String>("out.big"), FAILED);
    assert_eq!(k.eval::<i64>("out.usage"), 1);
}

#[test]
fn claude_entries_join_results_and_take_their_message_ids() {
    use h7_history::Entry as E;
    let line = |id: Option<&str>| id.map(str::to_string);
    let entries = claude_entries(vec![
        (Some(1), line(Some("u1")), E::User("hi".into())),
        (
            Some(2),
            line(Some("a1")),
            E::ToolCall {
                id: "t".into(),
                name: "Read".into(),
                input: json!({"file_path": "a.rs"}),
            },
        ),
        (
            Some(3),
            line(Some("u2")),
            E::ToolResult {
                id: "t".into(),
                output: "x".into(),
                is_error: true,
            },
        ),
        (
            None,
            line(None),
            E::ToolResult {
                id: "unknown".into(),
                output: "y".into(),
                is_error: false,
            },
        ),
        (Some(4), line(Some("a2")), E::Text("ok".into())),
        (Some(4), line(Some("a2")), E::Text("and more".into())),
        (Some(5), line(None), E::Compacted),
        (Some(6), line(None), E::Text("no uuid".into())),
    ]);
    assert_eq!(entries.len(), 6);
    assert_eq!(
        entries[0],
        Entry::User {
            id: "u1".into(),
            text: "hi".into(),
            at_ms: Some(1)
        }
    );
    let Entry::Tool {
        id,
        call_id,
        result,
        ..
    } = &entries[1]
    else {
        panic!("{entries:?}")
    };
    assert_eq!((id.as_str(), call_id.as_str()), ("a1", "t"));
    assert_eq!(
        result,
        &Some(ToolOutcome {
            output: "x".into(),
            is_error: true
        })
    );
    let ids: Vec<&str> = (entries.iter())
        .filter_map(|e| match e {
            Entry::Text { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["a2", "a2#2", "8"]);
    assert_eq!(message_of("a2#2"), "a2");
    assert_eq!(message_of("a2"), "a2");
}

#[test]
fn claude_history_reads_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("-work-a");
    std::fs::create_dir_all(&project).unwrap();
    let lines = [
        json!({"type": "user", "uuid": "u1", "timestamp": "2026-12-20T10:00:00.000Z", "cwd": "/work/a",
               "message": {"role": "user", "content": "hello there"}}),
        json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1", "timestamp": "2026-12-20T10:00:01.000Z",
               "message": {"id": "m1", "role": "assistant", "model": "opus",
                           "content": [{"type": "text", "text": "hi"}],
                           "usage": {"input_tokens": 3, "output_tokens": 2}}}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(project.join("chat-1.jsonl"), text).unwrap();
    let port = ClaudeHistory {
        dir: dir.path().to_path_buf(),
    };
    assert_eq!(port.backend(), "claude");
    let chats = port.chats().unwrap();
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert_eq!(chats[0].chat_id, "chat-1");
    assert_eq!(chats[0].cwd, "/work/a");
    let entries = port.read("chat-1").unwrap().unwrap();
    assert!(matches!(&entries[0], Entry::User { text, .. } if text == "hello there"));
    assert!(matches!(&entries[1], Entry::Text { id, text, .. } if id == "a1" && text == "hi"));
    assert!(port.read("missing").unwrap().is_none());
    // An id that climbs out of the projects folder reads nothing.
    std::fs::copy(
        project.join("chat-1.jsonl"),
        dir.path().join("outside.jsonl"),
    )
    .unwrap();
    assert!(port.read("../../outside").unwrap().is_none());
    let absolute = dir.path().join("outside");
    assert!(port.read(&absolute.to_string_lossy()).unwrap().is_none());
    let usage = port.usage(None).unwrap();
    assert_eq!(usage.len(), 1, "{usage:?}");
    assert_eq!(
        (usage[0].backend.as_str(), usage[0].input_tokens),
        ("claude", 3)
    );
}
