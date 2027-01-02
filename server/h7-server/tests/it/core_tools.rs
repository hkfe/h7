#![allow(clippy::expect_used, clippy::unwrap_used)]

//! H7's agent tools on the MCP endpoint (plugin API v3 17.5): a fake MCP
//! client, standing for an agent, makes a plugin, checks it, tests it,
//! runs it dry and asks to install it, each call through the gate once.
//! Fake tools stand for `svc/tools`, a counting gate for the thread's,
//! and a fake plugin host, which answers as the person's window would.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use h7_backend_contract::Reach;
use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_plugins_host::host::HostError;
use h7_plugins_host::probation::{self, Answered, DryRun};
use h7_server::mcp::core_tools::{CoreTools, Installs, NAMES, WithCore, agent_dir};
use h7_server::mcp::{Endpoint, Gated, McpError, Session, ToolGate, ToolSource};
use h7_services_api::pb::tools as t;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// `svc/tools` with one plugin tool, `notes.search`, and one that claims
/// a core tool's name; it records each name it runs.
#[derive(Default)]
struct Tools {
    ran: Mutex<Vec<String>>,
}

fn tool(name: &str) -> t::ToolInfo {
    t::ToolInfo {
        name: name.into(),
        description: format!("{name} does things."),
        input_schema_json: r#"{"type":"object"}"#.into(),
        owner: "h7://you/laptop/plugin/notes".into(),
        model_doc: None,
        confirm: None,
    }
}

impl ToolSource for Tools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async { Ok(vec![tool("notes.search"), tool("h7.plugin_new")]) })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        _input_json: &'a str,
        _thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>> {
        Box::pin(async move {
            self.ran.lock().unwrap().push(name.to_owned());
            Ok((String::from("ran"), false))
        })
    }
}

/// A gate that allows and records each tool it is asked about.
#[derive(Default)]
struct Gate {
    asked: Mutex<Vec<String>>,
}

impl ToolGate for Gate {
    fn check<'a>(
        &'a self,
        _thread: &'a Address,
        tool: &'a str,
        _input: &'a Value,
        _call: Option<&'a str>,
    ) -> BoxFuture<'a, Gated> {
        self.asked.lock().unwrap().push(tool.to_owned());
        Box::pin(async { Gated::Allow { input: None } })
    }
}

struct Rig {
    endpoint: Endpoint,
    tools: Arc<Tools>,
    gate: Arc<Gate>,
    home: tempfile::TempDir,
}

async fn rig() -> Rig {
    rig_with(None).await
}

/// A rig whose install requests go to `installs`.
async fn rig_with(installs: Option<Arc<dyn Installs>>) -> Rig {
    let home = tempfile::tempdir().unwrap();
    let tools = Arc::new(Tools::default());
    let gate = Arc::new(Gate::default());
    let mut core = CoreTools::new(home.path(), "h7://you/laptop/system/mcp");
    if let Some(installs) = installs {
        core = core.with_installs(installs);
    }
    let source = Arc::new(WithCore {
        core,
        inner: tools.clone(),
    });
    let endpoint = Endpoint::start(source, gate.clone()).await.unwrap();
    Rig {
        endpoint,
        tools,
        gate,
        home,
    }
}

fn thread() -> Address {
    "h7://you/laptop/thread/1".parse().unwrap()
}

/// A JSON-RPC request's answer in session `s`, POSTed as an MCP client
/// does.
async fn rpc(rig: &Rig, s: &Session, method: &str, params: Value) -> Value {
    let port = rig.endpoint.port();
    let path = (s.url)
        .strip_prefix(&format!("http://127.0.0.1:{port}"))
        .unwrap();
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\ncontent-type: application/json\r\n\
         authorization: Bearer {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        s.token,
        body.len()
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    serde_json::from_str(out.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// Calls core tool `name` (its wire name) with `args`: the text it gave
/// and whether it is an error.
async fn call(rig: &Rig, s: &Session, name: &str, args: Value) -> (String, bool) {
    let params = json!({"name": name, "arguments": args});
    let answer = rpc(rig, s, "tools/call", params).await;
    let result = &answer["result"];
    let text = result["content"][0]["text"].as_str().unwrap().to_owned();
    (text, result["isError"].as_bool().unwrap())
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/plugin_test")
        .join(name)
}

#[tokio::test]
async fn the_core_tools_are_listed_before_the_plugin_tools() {
    let rig = rig().await;
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let listed = rpc(&rig, &s, "tools/list", json!({})).await;
    let names: Vec<&str> = (listed["result"]["tools"].as_array().unwrap().iter())
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    let mut want: Vec<String> = NAMES.iter().map(|n| n.replace('.', "_")).collect();
    want.push("notes_search".into());
    assert_eq!(names, want, "a plugin tool cannot take a core tool's name");
    let new = &listed["result"]["tools"][0];
    assert_eq!(new["inputSchema"]["required"], json!(["name"]));
    assert!(
        new["description"]
            .as_str()
            .unwrap()
            .contains("h7_plugin_check")
    );
}

#[tokio::test]
async fn an_agent_makes_checks_tests_and_dry_runs_a_plugin() {
    let rig = rig().await;
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let agent = agent_dir(rig.home.path());

    // Scaffold: into <home>/plugins/dev/agent/<name>/.
    let (text, is_error) = call(&rig, &s, "h7_plugin_new", json!({"name": "hello"})).await;
    assert!(!is_error, "{text}");
    let made: Value = serde_json::from_str(&text).unwrap();
    let dir = agent.join("hello");
    assert_eq!(made["dir"], json!(dir));
    assert!(dir.join("plugin.toml").is_file());
    let files = made["files"].as_array().unwrap();
    assert!(files.contains(&json!("tests/hello.spec.luau")), "{files:?}");

    // Check: the new plugin is clean, a broken one has coded problems.
    let (text, is_error) = call(&rig, &s, "h7_plugin_check", json!({"name": "hello"})).await;
    let checked: Value = serde_json::from_str(&text).unwrap();
    assert!(!is_error, "{text}");
    assert_eq!(checked["ok"], true, "{text}");
    call(&rig, &s, "h7_plugin_new", json!({"name": "broken"})).await;
    let manifest = agent.join("broken").join("plugin.toml");
    let bad = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("input = \"^3.0\"", "input = \"^3.0\"\nsessions = \"^2.0\"");
    std::fs::write(&manifest, bad).unwrap();
    let (text, is_error) = call(&rig, &s, "h7_plugin_check", json!({"name": "broken"})).await;
    let checked: Value = serde_json::from_str(&text).unwrap();
    assert!(is_error, "{text}");
    assert_eq!(checked["ok"], false, "{text}");
    let problems = checked["problems"].as_array().unwrap();
    assert!(
        (problems.iter()).any(|p| p["level"] == "error"),
        "{problems:?}"
    );
    for p in problems {
        let code = p["code"].as_str().unwrap();
        assert!(code.starts_with("h7/"), "every problem is coded: {p}");
    }

    // Test: the scaffold's own specs pass.
    let (text, is_error) = call(&rig, &s, "h7_plugin_test", json!({"name": "hello"})).await;
    assert!(!is_error, "{text}");
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(2), Some(0))
    );

    // Dry run: a plugin the agent wrote (here the harness's fixture, with
    // the provider it needs beside it) gives its trace, and writes nothing.
    copy_dir(&fixture("dry"), &agent.join("dry"));
    copy_dir(&fixture("provider"), &agent.join("provider"));
    let (text, is_error) = call(&rig, &s, "h7_plugin_dry_run", json!({"name": "dry"})).await;
    assert!(!is_error, "{text}");
    let trace: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(trace["status"], "running", "{text}");
    assert_eq!(trace["effects"][0]["method"], "files.write", "{text}");
    assert_eq!(trace["effects"].as_array().unwrap().len(), 1, "{text}");

    // Each call passed the gate once, by its H7 name; none reached the
    // plugin tools.
    let asked = rig.gate.asked.lock().unwrap().clone();
    assert_eq!(
        asked,
        [
            "h7.plugin_new",
            "h7.plugin_check",
            "h7.plugin_new",
            "h7.plugin_check",
            "h7.plugin_test",
            "h7.plugin_dry_run",
        ]
    );
    assert!(rig.tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn on_an_all_backend_a_core_tool_is_not_gated_again() {
    let rig = rig().await;
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let (text, is_error) = call(&rig, &s, "h7_plugin_new", json!({"name": "hello"})).await;
    assert!(!is_error, "{text}");
    assert!(
        rig.gate.asked.lock().unwrap().is_empty(),
        "the backend's own request was the gate's one look"
    );
    // Plugin tools still run through `svc/tools`.
    call(&rig, &s, "notes_search", json!({})).await;
    assert_eq!(*rig.tools.ran.lock().unwrap(), ["notes.search"]);
}

#[tokio::test]
async fn a_core_tool_stays_in_the_agent_folder() {
    let rig = rig().await;
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    for name in ["../escape", "a/b", "h7", ""] {
        let (text, is_error) = call(&rig, &s, "h7_plugin_new", json!({"name": name})).await;
        assert!(is_error, "{name}: {text}");
        assert!(text.contains("h7/plugin_folder"), "{name}: {text}");
    }
    assert!(
        !rig.home
            .path()
            .join("plugins")
            .join("dev")
            .join("escape")
            .exists()
    );
    let (text, is_error) = call(&rig, &s, "h7_plugin_check", json!({"name": "ghost"})).await;
    assert!(is_error, "{text}");
    assert!(text.contains("no agent plugin ghost"), "{text}");
    assert!(text.contains("h7/plugin_folder"), "{text}");
    // A second plugin of the same name writes over nothing.
    call(&rig, &s, "h7_plugin_new", json!({"name": "hello"})).await;
    let (text, is_error) = call(&rig, &s, "h7_plugin_new", json!({"name": "hello"})).await;
    assert!(is_error, "{text}");
}

/// A plugin host that answers each request with the next of `answers`,
/// as the person's window would, and records the requests and notices.
#[derive(Default)]
struct FakeInstalls {
    kept: bool,
    answers: Mutex<VecDeque<Answered>>,
    /// Each request: the plugin and the trace that came with it.
    requests: Mutex<Vec<(String, Option<String>)>>,
    /// The hash of the files each dry run ran on.
    hashes: Mutex<Vec<String>>,
    told: Mutex<Vec<(Address, String)>>,
}

impl FakeInstalls {
    fn answering(kept: bool, answers: Vec<Answered>) -> Arc<FakeInstalls> {
        Arc::new(FakeInstalls {
            kept,
            answers: Mutex::new(answers.into()),
            ..FakeInstalls::default()
        })
    }
}

impl Installs for FakeInstalls {
    fn kept(&self, _name: &str) -> bool {
        self.kept
    }

    fn request<'a>(
        &'a self,
        name: &'a str,
        dry: Option<DryRun>,
    ) -> BoxFuture<'a, Option<Result<Answered, HostError>>> {
        if let Some(d) = &dry {
            self.hashes.lock().unwrap().push(d.hash.clone());
        }
        let trace = dry.map(|d| d.trace);
        self.requests.lock().unwrap().push((name.to_owned(), trace));
        let next = self.answers.lock().unwrap().pop_front();
        Box::pin(async move { Some(Ok(next.unwrap_or(Answered::Refused))) })
    }

    fn tell<'a>(&'a self, thread: &'a Address, text: String) -> BoxFuture<'a, ()> {
        self.told.lock().unwrap().push((thread.clone(), text));
        Box::pin(async {})
    }
}

/// The harness's `dry` fixture, with its provider, as the agent's plugin.
fn agent_plugin(rig: &Rig) {
    let agent = agent_dir(rig.home.path());
    copy_dir(&fixture("dry"), &agent.join("dry"));
    copy_dir(&fixture("provider"), &agent.join("provider"));
}

#[tokio::test]
async fn an_install_request_runs_the_dry_run_first_and_notes_the_install() {
    let installed = Answered::Installed {
        version: "1.0.0".into(),
        on: vec!["files:write".into()],
    };
    let installs = FakeInstalls::answering(false, vec![installed]);
    let rig = rig_with(Some(installs.clone())).await;
    agent_plugin(&rig);
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "dry"}),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(out["installed"], true, "{text}");
    assert_eq!(out["on"], json!(["files:write"]), "{text}");

    // On probation: one request, with the trace in it.
    let requests = installs.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0, "dry");
    let trace = requests[0].1.clone().expect("the dry run ran first");
    assert!(trace.contains("files.write"), "{trace}");
    // The install is a notice in the thread.
    let told = installs.told.lock().unwrap().clone();
    assert_eq!(
        told,
        [(
            thread(),
            "you installed agent-written plugin dry 1.0.0 with scopes files:write".to_string()
        )]
    );
    assert_eq!(
        *rig.gate.asked.lock().unwrap(),
        ["h7.plugin_request_install"]
    );
}

#[tokio::test]
async fn a_kept_plugin_asks_without_the_dry_run_until_the_person_wants_it() {
    let installed = Answered::Installed {
        version: "1.0.0".into(),
        on: Vec::new(),
    };
    let installs = FakeInstalls::answering(true, vec![Answered::DryRun, installed]);
    let rig = rig_with(Some(installs.clone())).await;
    agent_plugin(&rig);
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "dry"}),
    )
    .await;
    assert!(!is_error, "{text}");
    let requests = installs.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        2,
        "the person asked for the dry run, then said yes"
    );
    assert_eq!(requests[0].1, None, "a kept plugin asks first");
    assert!(
        requests[1]
            .1
            .as_deref()
            .is_some_and(|t| t.contains("files.write"))
    );
    let told = installs.told.lock().unwrap().clone();
    assert_eq!(told.len(), 1);
    assert!(told[0].1.ends_with("with no switch turned on"), "{told:?}");
}

#[tokio::test]
async fn files_changed_after_the_dry_run_run_it_again() {
    let installed = Answered::Installed {
        version: "1.0.0".into(),
        on: Vec::new(),
    };
    let installs = FakeInstalls::answering(false, vec![Answered::Changed, installed]);
    let rig = rig_with(Some(installs.clone())).await;
    agent_plugin(&rig);
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "dry"}),
    )
    .await;
    assert!(!is_error, "{text}");
    let requests = installs.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "asked again with a new dry run");
    assert!(requests.iter().all(|(_, t)| t.is_some()));
    // Each trace names the files it ran on.
    let dir = agent_dir(rig.home.path()).join("dry");
    let now = probation::hash_of(&probation::read_files(&dir).unwrap());
    assert_eq!(*installs.hashes.lock().unwrap(), [now.clone(), now]);

    // Files that keep changing are an error, not a request with no trace.
    let installs = FakeInstalls::answering(false, vec![Answered::Changed; 5]);
    let rig = rig_with(Some(installs.clone())).await;
    agent_plugin(&rig);
    let s = rig.endpoint.open(&thread(), Reach::Asked).unwrap();
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "dry"}),
    )
    .await;
    assert!(is_error, "{text}");
    assert!(text.contains("kept changing"), "{text}");
    assert_eq!(installs.requests.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn a_refused_request_installs_nothing_and_notes_nothing() {
    let installs = FakeInstalls::answering(false, vec![Answered::Refused]);
    let rig = rig_with(Some(installs.clone())).await;
    agent_plugin(&rig);
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "dry"}),
    )
    .await;
    assert!(!is_error, "a no is an answer, not a failure: {text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(out["installed"], false, "{text}");
    assert!(installs.told.lock().unwrap().is_empty());

    // A plugin the agent did not make is no request.
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "ghost"}),
    )
    .await;
    assert!(is_error, "{text}");
    assert_eq!(installs.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn without_a_plugin_host_nothing_is_installed() {
    let rig = rig().await;
    agent_plugin(&rig);
    let s = rig.endpoint.open(&thread(), Reach::All).unwrap();
    let (text, is_error) = call(
        &rig,
        &s,
        "h7_plugin_request_install",
        json!({"name": "dry"}),
    )
    .await;
    assert!(is_error, "{text}");
    assert!(text.contains("h7/plugin_install"), "{text}");
}

#[test]
fn no_core_tool_answers_a_prompt() {
    // The request is answered in the person's window, through the prompt
    // desk; no tool the agent is given can answer it.
    for name in NAMES {
        assert!(
            !["reply", "answer", "approve", "confirm"]
                .iter()
                .any(|w| name.contains(w)),
            "{name}"
        );
    }
}
