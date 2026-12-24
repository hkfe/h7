//! The Tools host, driven from Luau as a plugin uses it, and a tool call
//! end to end through the MCP shim.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::mpsc;
use std::thread;

use serde_json::json;

use super::*;
use crate::mcp::shim::Shim;
use crate::services::api::TasksHost;
use crate::services::tasks::TasksService;
use crate::services::{Clock, FakeClock};

fn tool(name: &str, timeout_ms: Option<u64>) -> Declared {
    Declared {
        decl: ToolDecl {
            name: name.to_owned(),
            description: format!("the {name} tool"),
            input_schema: json!({"type": "object"}),
        },
        read_only: false,
        timeout_ms,
    }
}

/// A VM of plugin `demo` with `Tools` and `Tasks` as `h7:GetService`
/// gives them, and `out`.
struct Vm {
    lua: Lua,
    tools: Arc<ToolsService>,
    tasks: Arc<TasksService>,
    clock: FakeClock,
    /// What the host wrote to plugin logs: (plugin, message).
    logged: Arc<Mutex<Vec<(String, String)>>>,
}

fn vm(declared: Vec<Declared>) -> Vm {
    let clock = FakeClock::at(1_000);
    let tasks = Arc::new(TasksService::new(Arc::new(clock.clone())));
    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&logged);
    let log: ToolLog = Arc::new(move |plugin: &str, message: &str| {
        sink.lock()
            .unwrap()
            .push((plugin.to_owned(), message.to_owned()));
    });
    let tools = Arc::new(ToolsService::new().with_log(log));
    tools.declare("demo", declared).unwrap();
    let lua = Lua::new();
    bind(&lua, "demo", &tools, &tasks);
    Vm {
        lua,
        tools,
        tasks,
        clock,
        logged,
    }
}

fn bind(lua: &Lua, plugin: &str, tools: &Arc<ToolsService>, tasks: &Arc<TasksService>) {
    let grant = Arc::new(Grant::new(plugin));
    let t = lua.create_table().unwrap();
    let (h, g) = (Arc::clone(tools), Arc::clone(&grant));
    let register = lua
        .create_function(move |lua, (_this, spec): (Value, Table)| h.register(lua, &g, spec))
        .unwrap();
    t.set("Register", register).unwrap();
    t.set("Called", tools.called(lua, &grant).unwrap()).unwrap();
    lua.globals().set("Tools", t).unwrap();
    let t = lua.create_table().unwrap();
    let (h, g) = (Arc::clone(tasks), Arc::clone(&grant));
    let sleep = lua
        .create_function(move |lua, (_this, ms): (Value, f64)| h.sleep(lua, &g, ms))
        .unwrap();
    t.set("Sleep", sleep).unwrap();
    let (h, g) = (Arc::clone(tasks), Arc::clone(&grant));
    let spawn = lua
        .create_function(move |lua, (_this, f): (Value, Function)| h.spawn(lua, &g, f))
        .unwrap();
    t.set("Spawn", spawn).unwrap();
    lua.globals().set("Tasks", t).unwrap();
    lua.load("out = {}").exec().unwrap();
}

fn run(lua: &Lua, code: &str) {
    lua.load(code).exec().unwrap();
}

fn fails(lua: &Lua, code: &str) -> String {
    lua.load(code).exec().unwrap_err().to_string()
}

fn cx() -> CallContext {
    CallContext {
        thread: "t1".into(),
        agent_id: None,
        call_id: "tool-1".into(),
    }
}

/// Starts a call and pumps the VM, moving the fake clock to each next
/// due time, until it answers.
fn finish(lua: &Lua, tasks: &TasksService, clock: &FakeClock, pending: &PendingCall) -> CallOutput {
    for _ in 0..1_000 {
        let pump = tasks.pump(lua).unwrap();
        if let Some(output) = pending.poll(lua) {
            return output;
        }
        let due = pump.next_due_ms.expect("a call that can never answer");
        clock.advance(due.saturating_sub(clock.mono_ms()).max(1));
    }
    panic!("the call did not answer");
}

fn call(vm: &Vm, tool: &str, input: Json) -> CallOutput {
    let route = vm.tools.route(&format!("demo_{tool}")).unwrap();
    let left = Duration::from_millis(route.timeout_ms);
    call_by(vm, route, input, left)
}

/// A call whose budget has `left` of it remaining as it starts.
fn call_by(vm: &Vm, route: Route, input: Json, left: Duration) -> CallOutput {
    let call = Call {
        plugin: route.plugin,
        tool: route.tool,
        input,
        timeout_ms: route.timeout_ms,
        deadline: Instant::now() + left,
        cx: cx(),
    };
    let pending = vm.tools.start_call(&vm.lua, &call).unwrap();
    finish(&vm.lua, &vm.tasks, &vm.clock, &pending)
}

fn error_of(output: CallOutput) -> String {
    match output {
        CallOutput::Error(text) => text,
        CallOutput::Text(text) => panic!("not an error: {text}"),
    }
}

#[test]
fn a_tool_answers_text_json_or_error() {
    let vm = vm(vec![
        tool("echo", None),
        tool("data", None),
        tool("no", None),
    ]);
    run(
        &vm.lua,
        r#"
local any = {type = "object"}
Tools:Register{Name = "echo", Input = any, Handler = function(input, cx)
  return {Text = input.msg .. " in " .. cx.Session.Id .. " " .. cx.CallId}
end}
Tools:Register{Name = "data", Input = any, Handler = function(input)
  return {Json = {n = input.n + 1, list = {1, 2}}}
end}
Tools:Register{Name = "no", Input = any, Handler = function()
  return {Error = "nothing to do"}
end}
"#,
    );
    assert_eq!(
        call(&vm, "echo", json!({"msg": "hi"})),
        CallOutput::Text("hi in t1 tool-1".into())
    );
    let CallOutput::Text(data) = call(&vm, "data", json!({"n": 1})) else {
        panic!("not text");
    };
    assert_eq!(
        serde_json::from_str::<Json>(&data).unwrap(),
        json!({"n": 2, "list": [1, 2]})
    );
    assert_eq!(
        call(&vm, "no", json!({})),
        CallOutput::Error("nothing to do".into())
    );
}

#[test]
fn the_context_is_read_only() {
    let vm = vm(vec![tool("poke", None)]);
    run(
        &vm.lua,
        r#"Tools:Register{Name = "poke", Input = {type = "object"}, Handler = function(_, cx)
  cx.Session.Id = "t2"
  return {Text = "changed"}
end}"#,
    );
    let text = error_of(call(&vm, "poke", json!({})));
    assert_eq!(
        text,
        "demo: the tool poke failed; the plugin's log has the detail"
    );
}

#[test]
fn register_serves_only_declared_tools_once() {
    let vm = vm(vec![tool("status", None)]);
    let err = fails(
        &vm.lua,
        r#"Tools:Register{Name = "other", Input = {type = "object"}, Handler = print}"#,
    );
    assert!(err.contains("h7/bad_argument"), "{err}");
    assert!(err.contains("add [tools.other] to plugin.toml"), "{err}");
    run(
        &vm.lua,
        r#"first = Tools:Register{Name = "status", Input = {type = "object"},
  Handler = function() return {Text = "one"} end}"#,
    );
    let err = fails(
        &vm.lua,
        r#"Tools:Register{Name = "status", Input = {type = "object"}, Handler = print}"#,
    );
    assert!(err.contains("registered already"), "{err}");
    run(
        &vm.lua,
        r#"first:Remove()
second = Tools:Register{Name = "status", Input = {type = "object"},
  Handler = function() return {Text = "two"} end}
first:Remove()"#,
    );
    // The old handle no longer removes anything.
    assert_eq!(
        call(&vm, "status", json!({})),
        CallOutput::Text("two".into())
    );
    for bad in [
        r#"Tools:Register{Input = {type = "object"}, Handler = print}"#,
        r#"Tools:Register{Name = "status", Input = {type = "object"}}"#,
    ] {
        assert!(fails(&vm.lua, bad).contains("h7/bad_argument"), "{bad}");
    }
}

#[test]
fn register_input_must_match_the_declared_schema() {
    // A client that listed before the plugin loaded is never told of a
    // change, so the declared schema stays what every thread sees.
    let declared = json!({
        "type": "object",
        "properties": {"q": {"type": "string"}, "n": {"type": "integer", "minimum": 1}},
        "required": ["q"],
    });
    let mut find = tool("find", None);
    find.decl.input_schema = declared.clone();
    let vm = vm(vec![find, tool("bare", None)]);
    let listed = |vm: &Vm| vm.tools.list(&|_| true)[1].input_schema.clone();
    assert_eq!(listed(&vm), declared);
    for bad in [
        r#"Tools:Register{Name = "find", Input = {type = "string"}, Handler = print}"#,
        r#"Tools:Register{Name = "find", Handler = print, Input = {
  type = "object", properties = {q = {type = "number"}}, required = {"q"},
}}"#,
    ] {
        let err = fails(&vm.lua, bad);
        // The code Tools.d.luau documents.
        assert!(
            err.contains("h7/tool_schema: Tools:Register: Input differs"),
            "{err}"
        );
        assert!(
            err.contains("Input differs from the schema [tools.find]"),
            "{err}"
        );
    }
    assert_eq!(listed(&vm), declared);
    // The same schema as Luau writes it (numbers are floats) is fine, and
    // so is no Input at all.
    run(
        &vm.lua,
        r#"Tools:Register{Name = "find", Handler = function() return {Text = "found"} end, Input = {
  type = "object", required = {"q"},
  properties = {q = {type = "string"}, n = {type = "integer", minimum = 1}},
}}
Tools:Register{Name = "bare", Handler = function() return {Text = "bare"} end}"#,
    );
    assert_eq!(listed(&vm), declared);
    assert_eq!(
        call(&vm, "find", json!({"q": "x"})),
        CallOutput::Text("found".into())
    );
    assert_eq!(
        call(&vm, "bare", json!({})),
        CallOutput::Text("bare".into())
    );
    assert!(same_json(&json!({"a": []}), &json!({"a": {}})));
    assert!(!same_json(&json!({"a": [1]}), &json!({"a": {}})));
}

#[test]
fn json_null_in_the_input_is_nil() {
    let vm = vm(vec![tool("null", None)]);
    run(
        &vm.lua,
        r#"Tools:Register{Name = "null", Input = {type = "object"}, Handler = function(input)
  return {Text = type(input.a) .. " " .. type(input.b.c)}
end}"#,
    );
    assert_eq!(
        call(&vm, "null", json!({"a": null, "b": {"c": null}})),
        CallOutput::Text("nil nil".into())
    );
}

#[test]
fn a_spawned_task_past_its_wall_is_not_the_tools_timeout() {
    let vm = vm(vec![tool("long", Some(120_000))]);
    run(
        &vm.lua,
        r#"Tools:Register{Name = "long", Input = {type = "object"}, Handler = function()
  local _, err = Tasks:Spawn(function() Tasks:Sleep(90000):Await() end):Await()
  error(err)
end}"#,
    );
    let text = error_of(call(&vm, "long", json!({})));
    assert!(!text.contains("did not answer"), "{text}");
    assert!(text.starts_with("h7/deadline_exceeded"), "{text}");
    assert!(text.contains("60 s wall cap"), "{text}");
}

#[test]
fn a_handler_may_await_within_its_budget() {
    let vm = vm(vec![tool("slow", None), tool("long", Some(120_000))]);
    run(
        &vm.lua,
        r#"
for _, name in {"slow", "long"} do
  Tools:Register{Name = name, Input = {type = "object"}, Handler = function(input)
    Tasks:Sleep(input.ms):Await()
    return {Text = "woke"}
  end}
end
"#,
    );
    assert_eq!(
        call(&vm, "slow", json!({"ms": 29_000})),
        CallOutput::Text("woke".into())
    );
    assert_eq!(
        error_of(call(&vm, "slow", json!({"ms": 31_000}))),
        "demo: the tool slow did not answer within 30 s"
    );
    // Its own timeout_ms, past the 60 s wall of other tasks.
    assert_eq!(
        call(&vm, "long", json!({"ms": 90_000})),
        CallOutput::Text("woke".into())
    );
    assert_eq!(
        error_of(call(&vm, "long", json!({"ms": 121_000}))),
        "demo: the tool long did not answer within 120 s"
    );
}

#[test]
fn the_handler_gets_only_what_is_left_of_the_budget() {
    let vm = vm(vec![tool("slow", None)]);
    run(
        &vm.lua,
        r#"
Tools:Register{Name = "slow", Input = {type = "object"}, Handler = function(input)
  out.ran = true
  Tasks:Sleep(input.ms):Await()
  return {Text = "woke"}
end}
"#,
    );
    let route = || vm.tools.route("demo_slow").unwrap();
    // Load and queue time took 25 s of the 30: a 10 s sleep is too long.
    assert_eq!(
        error_of(call_by(
            &vm,
            route(),
            json!({"ms": 10_000}),
            Duration::from_secs(5)
        )),
        "demo: the tool slow did not answer within 30 s"
    );
    run(&vm.lua, "out.ran = nil");
    // Past the deadline before it starts: the handler never runs.
    assert_eq!(
        error_of(call_by(&vm, route(), json!({"ms": 1}), Duration::ZERO)),
        "demo: the tool slow did not answer within 30 s"
    );
    let ran: Option<bool> = vm.lua.load("return out.ran").eval().unwrap();
    assert_eq!(ran, None);
}

#[test]
fn timeout_ms_is_capped_at_ten_minutes() {
    let vm = vm(vec![
        tool("a", None),
        tool("b", Some(10_000_000)),
        tool("c", Some(0)),
    ]);
    let budget = |name: &str| vm.tools.route(&format!("demo_{name}")).unwrap().timeout_ms;
    assert_eq!(budget("a"), DEFAULT_TIMEOUT_MS);
    assert_eq!(budget("b"), MAX_TIMEOUT_MS);
    assert_eq!(budget("c"), 1);
}

#[test]
fn a_failing_handler_shows_its_problem_text_never_a_trace() {
    let vm = vm(vec![
        tool("plain", None),
        tool("coded", None),
        tool("table", None),
    ]);
    run(
        &vm.lua,
        r#"
local any = {type = "object"}
Tools:Register{Name = "plain", Input = any, Handler = function()
  error("token=hunter2")
end}
Tools:Register{Name = "coded", Input = any, Handler = function()
  error("demo/no_repo: no repository here\nstack traceback: a.luau:3", 0)
end}
Tools:Register{Name = "table", Input = any, Handler = function()
  error({code = "demo/offline", message = "the server is offline"})
end}
"#,
    );
    let plain = error_of(call(&vm, "plain", json!({})));
    assert_eq!(
        plain,
        "demo: the tool plain failed; the plugin's log has the detail"
    );
    assert_eq!(
        error_of(call(&vm, "coded", json!({}))),
        "demo/no_repo: no repository here"
    );
    assert_eq!(
        error_of(call(&vm, "table", json!({}))),
        "demo/offline: the server is offline"
    );
}

#[test]
fn a_handler_that_returns_no_tool_output_fails() {
    let vm = vm(vec![tool("bad", None)]);
    run(
        &vm.lua,
        r#"Tools:Register{Name = "bad", Input = {type = "object"}, Handler = function(input)
  local outs = {nil, "text", {Text = 1}, {Text = "a", Json = 1}, {Other = "x"}, {Json = print}}
  return outs[input.i]
end}"#,
    );
    // The agent gets the sentence Tools.d.luau documents, and the plugin's
    // log a line naming the tool.
    for i in 1..=5 {
        let text = error_of(call(&vm, "bad", json!({"i": i})));
        assert_eq!(
            text, "h7/tool_output: return one of Text, Json or Error",
            "{i}"
        );
    }
    let logged = vm.logged.lock().unwrap().clone();
    assert_eq!(logged.len(), 5, "{logged:?}");
    for (plugin, message) in &logged {
        assert_eq!(plugin, "demo");
        assert!(
            message.contains("the tool bad returned no ToolOutput"),
            "{message}"
        );
    }
    let text = error_of(call(&vm, "bad", json!({"i": 6})));
    assert_eq!(text, "demo: the tool bad returned Json that is not JSON");
}

#[test]
fn long_output_is_cut_with_a_note() {
    let vm = vm(vec![tool("big", None), tool("bigerr", None)]);
    run(
        &vm.lua,
        r#"
Tools:Register{Name = "big", Input = {type = "object"}, Handler = function()
  return {Text = string.rep("é", 200000)}
end}
Tools:Register{Name = "bigerr", Input = {type = "object"}, Handler = function()
  return {Error = string.rep("x", 300000)}
end}
"#,
    );
    let CallOutput::Text(text) = call(&vm, "big", json!({})) else {
        panic!("not text");
    };
    assert!(text.len() <= MAX_OUTPUT, "{}", text.len());
    assert!(text.starts_with("éé"));
    assert!(
        text.ends_with("[cut by H7: the output was 400000 bytes; a tool returns at most 256 KiB]"),
        "{}",
        &text[text.len() - 100..]
    );
    let error = error_of(call(&vm, "bigerr", json!({})));
    assert!(error.len() <= MAX_OUTPUT && error.ends_with("256 KiB]"));
    assert_eq!(cut("short".into()), "short");
}

#[test]
fn a_declared_tool_without_a_handler_says_so() {
    let vm = vm(vec![tool("later", None)]);
    let text = error_of(call(&vm, "later", json!({})));
    assert_eq!(
        text,
        "demo: the tool later is not available; the plugin declares it but did not register it"
    );
    run(
        &vm.lua,
        r#"h = Tools:Register{Name = "later", Input = {type = "object"},
  Handler = function() return {Text = "here"} end}"#,
    );
    assert_eq!(
        call(&vm, "later", json!({})),
        CallOutput::Text("here".into())
    );
    run(&vm.lua, "h:Remove()");
    assert!(error_of(call(&vm, "later", json!({}))).contains("not available"));
}

#[test]
fn called_fires_after_the_firing_code_returns() {
    let vm = vm(vec![tool("status", None)]);
    run(
        &vm.lua,
        r#"
out.seen = {}
c = Tools.Called:Connect(function(cx, name, outcome)
  table.insert(out.seen, cx.Session.Id .. " " .. name .. " " .. outcome)
end)
Tools.Called:Once(function(cx, name, outcome)
  table.insert(out.seen, "once " .. outcome)
end)
"#,
    );
    let seen = |vm: &Vm| -> Vec<String> { vm.lua.load("return out.seen").eval().unwrap() };
    vm.tools
        .fire_called(&vm.lua, &cx(), "status", true)
        .unwrap();
    assert!(seen(&vm).is_empty(), "handlers run as tasks, later");
    vm.tasks.pump(&vm.lua).unwrap();
    assert_eq!(seen(&vm), ["t1 status allowed", "once allowed"]);
    vm.tools
        .fire_called(&vm.lua, &cx(), "status", false)
        .unwrap();
    vm.tasks.pump(&vm.lua).unwrap();
    assert_eq!(seen(&vm).len(), 3);
    assert_eq!(seen(&vm)[2], "t1 status denied");
    run(
        &vm.lua,
        "assert(c.Connected); c:Disconnect(); c:Disconnect(); assert(not c.Connected)",
    );
    vm.tools
        .fire_called(&vm.lua, &cx(), "status", true)
        .unwrap();
    vm.tasks.pump(&vm.lua).unwrap();
    assert_eq!(seen(&vm).len(), 3);
}

#[test]
fn declare_and_remove_set_what_is_listed() {
    let tools = ToolsService::new();
    tools.declare("git", vec![tool("status", None)]).unwrap();
    tools.declare("other", vec![tool("x", None)]).unwrap();
    let names = |enabled: &dyn Fn(&str) -> bool| -> Vec<String> {
        tools.list(enabled).into_iter().map(|t| t.name).collect()
    };
    assert_eq!(names(&|_| true), ["git_status", "other_x"]);
    assert_eq!(names(&|p| p == "git"), ["git_status"]);
    assert!(tools.declare("bad", vec![tool("a b", None)]).is_err());
    assert!(tools.route("bad_a b").is_none());
    tools.remove("git");
    assert_eq!(names(&|_| true), ["other_x"]);
    tools.declare("other", Vec::new()).unwrap();
    assert!(names(&|_| true).is_empty());
    assert_ne!(tools.call_id(), tools.call_id());
}

/// What the test runtime's VM thread is asked.
enum Ask {
    Load(String, String, mpsc::Sender<Result<(), String>>),
    Call(Call, mpsc::Sender<CallOutput>),
}

/// A runtime of one plugin, `git`, whose VM lives on its own thread (a
/// VM is not `Send`), loaded on its first trigger.
struct OneVm {
    asks: Mutex<mpsc::Sender<Ask>>,
}

impl OneVm {
    /// Starts the VM thread; `triggers` gets what loaded it.
    fn start(
        tools: Arc<ToolsService>,
        source: &'static str,
        triggers: mpsc::Sender<String>,
    ) -> Self {
        let (asks, inbox) = mpsc::channel::<Ask>();
        thread::spawn(move || {
            let clock = FakeClock::at(1_000);
            let tasks = Arc::new(TasksService::new(Arc::new(clock.clone())));
            let lua = Lua::new();
            bind(&lua, "git", &tools, &tasks);
            let mut loaded = false;
            for ask in inbox {
                match ask {
                    Ask::Load(plugin, trigger, reply) => {
                        if plugin != "git" {
                            let _ = reply.send(Err(format!(
                                "[string \"{plugin}/src/init.luau\"]:3: Expected 'end'"
                            )));
                            continue;
                        }
                        if !loaded {
                            lua.load(source).exec().unwrap();
                            loaded = true;
                            triggers.send(trigger).unwrap();
                        }
                        let _ = reply.send(Ok(()));
                    }
                    Ask::Call(call, reply) => {
                        let pending = tools.start_call(&lua, &call).unwrap();
                        let _ = reply.send(finish(&lua, &tasks, &clock, &pending));
                    }
                }
            }
        });
        Self {
            asks: Mutex::new(asks),
        }
    }

    fn ask(&self, ask: Ask) {
        self.asks.lock().unwrap().send(ask).unwrap();
    }
}

impl Runtime for OneVm {
    fn load(&self, plugin: &str, trigger: &str) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.ask(Ask::Load(plugin.into(), trigger.into(), reply));
        answer.recv().unwrap()
    }

    fn call(&self, call: Call) -> mpsc::Receiver<CallOutput> {
        let (reply, answer) = mpsc::channel();
        self.ask(Ask::Call(call, reply));
        answer
    }
}

/// A runtime whose VM never pumps: every call stays queued.
#[derive(Default)]
struct Stuck {
    queued: Mutex<Vec<mpsc::Sender<CallOutput>>>,
}

impl Runtime for Stuck {
    fn load(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }

    fn call(&self, _: Call) -> mpsc::Receiver<CallOutput> {
        let (reply, answer) = mpsc::channel();
        self.queued.lock().unwrap().push(reply);
        answer
    }
}

#[test]
fn a_call_answers_by_its_deadline_when_the_vm_never_pumps() {
    let tools = Arc::new(ToolsService::new());
    tools
        .declare("git", vec![tool("status", Some(10))])
        .unwrap();
    let host = ThreadTools::new(
        Arc::clone(&tools),
        Stuck::default(),
        "t7",
        Box::new(|_: &str| true),
    );
    let started = std::time::Instant::now();
    let output = host.call("git_status", json!({})).unwrap();
    assert_eq!(
        output,
        CallOutput::Error("git: the tool status did not answer within 1 s".into())
    );
    let waited = started.elapsed().as_millis();
    assert!(
        (u128::from(10 + ANSWER_SLACK_MS)..5_000).contains(&waited),
        "waited {waited} ms"
    );
}

/// A runtime whose plugin takes `delay` to load.
struct SlowLoad {
    vm: OneVm,
    delay: Duration,
}

impl Runtime for SlowLoad {
    fn load(&self, plugin: &str, trigger: &str) -> Result<(), String> {
        thread::sleep(self.delay);
        self.vm.load(plugin, trigger)
    }

    fn call(&self, call: Call) -> mpsc::Receiver<CallOutput> {
        self.vm.call(call)
    }
}

#[test]
fn loading_counts_against_the_budget() {
    let tools = Arc::new(ToolsService::new());
    tools
        .declare("git", vec![tool("status", Some(10))])
        .unwrap();
    let (triggers, _loads) = mpsc::channel();
    let vm = OneVm::start(
        Arc::clone(&tools),
        r#"Tools:Register{Name = "status", Input = {type = "object"}, Handler = function()
  return {Text = "ran"}
end}"#,
        triggers,
    );
    let runtime = SlowLoad {
        vm,
        delay: Duration::from_millis(50),
    };
    let host = ThreadTools::new(Arc::clone(&tools), runtime, "t7", Box::new(|_: &str| true));
    let started = Instant::now();
    let output = host.call("git_status", json!({})).unwrap();
    assert_eq!(
        output,
        CallOutput::Error("git: the tool status did not answer within 1 s".into()),
        "the load used the whole budget, so the handler never ran"
    );
    let waited = started.elapsed().as_millis();
    assert!(
        waited < u128::from(50 + ANSWER_SLACK_MS),
        "the VM answered at once, not the hub's wait: {waited} ms"
    );
}

fn rpc(shim: &mut Shim, host: &impl ToolHost, message: Json) -> Json {
    let line = shim.handle(host, &message.to_string()).expect("an answer");
    serde_json::from_str(&line).unwrap()
}

#[test]
fn the_agent_sees_lazy_tools_and_its_first_call_loads_the_plugin() {
    let tools = Arc::new(ToolsService::new());
    tools.declare("git", vec![tool("status", None)]).unwrap();
    tools.declare("broken", vec![tool("x", None)]).unwrap();
    tools.declare("off", vec![tool("y", None)]).unwrap();
    let (triggers, loads) = mpsc::channel();
    let runtime = OneVm::start(
        Arc::clone(&tools),
        r#"Tools:Register{Name = "status", Input = {type = "object"}, Handler = function(_, cx)
  Tasks:Sleep(10):Await()
  return {Text = "clean in " .. cx.Session.Id}
end}"#,
        triggers,
    );
    let host = ThreadTools::new(
        Arc::clone(&tools),
        runtime,
        "t7",
        Box::new(|p: &str| p != "off"),
    );
    let mut shim = Shim::new();
    rpc(
        &mut shim,
        &host,
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
               "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
    );
    assert!(
        shim.handle(
            &host,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#
        )
        .is_none()
    );

    let list = rpc(
        &mut shim,
        &host,
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    );
    let names: Vec<&str> = (list["result"]["tools"].as_array().unwrap().iter())
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["broken_x", "git_status"], "listed before any load");
    assert!(loads.try_recv().is_err());

    let status = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                        "params": {"name": "git_status", "arguments": {}}});
    for _ in 0..2 {
        let answer = rpc(&mut shim, &host, status.clone());
        assert_eq!(answer["result"]["isError"], json!(false), "{answer}");
        assert_eq!(answer["result"]["content"][0]["text"], json!("clean in t7"));
    }
    assert_eq!(
        loads.try_iter().collect::<Vec<_>>(),
        ["tool:status"],
        "loads once"
    );

    let broken = rpc(
        &mut shim,
        &host,
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
               "params": {"name": "broken_x", "arguments": {}}}),
    );
    assert_eq!(broken["result"]["isError"], json!(true));
    assert_eq!(
        broken["result"]["content"][0]["text"],
        json!("broken: the plugin could not load; the plugin's log has the detail"),
        "the load error's chunk and line stay in the log"
    );

    let off = rpc(
        &mut shim,
        &host,
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
               "params": {"name": "off_y", "arguments": {}}}),
    );
    assert_eq!(
        off["error"]["code"],
        json!(crate::mcp::shim::INVALID_PARAMS),
        "{off}"
    );
}
