//! The UI service of v2 plugins on a real host, through a running server,
//! with the test plugin `viewer` (tests/fixtures/plugins-v2): every member
//! apis/ui declares is there, a split with tabs and a form takes its
//! events, a float runs its keys and hands its plugin's own key back to
//! it, custom rows and notices land in a thread, and a decoration on a
//! tool row sees the call, `Live` and `Result` as the call runs.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

const CONSENT: &str =
    "[plugins.viewer]\nversion = \"0.5.0\"\nitems = [\"sessions\", \"sessions:read\"]\n";

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            copy_dir(&path, &to.join(entry.file_name()));
        } else {
            fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

/// A server with `viewer`, its `sessions:read` consented.
fn server() -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(&[], |home| {
        copy_dir(&fixtures.join("viewer"), &home.join("scripts/viewer"));
        fs::write(home.join("consent.toml"), CONSENT).unwrap();
    })
}

/// A window that draws every component and every surface.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys"],
           "view":{"components":["Text","Row","Column","Stack","Box","Spacer","Badge",
                                 "KeyHint","Time","Spinner","Progress","Markdown","Code",
                                 "Diff","List","Table","Tree","Tabs","Form","TextField",
                                 "NumberField","Toggle","Select"],
                   "surfaces":["segment","decoration","row","split","float","screen"]}})
}

fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

/// The tree a mount or a root patch draws.
fn tree(message: &Value) -> Value {
    match message["type"].as_str() {
        Some("view.mount") => message["tree"].clone(),
        _ => message["ops"][0]["node"].clone(),
    }
}

/// Reads until a mount or patch of a view starting with `view` passes
/// `done`: that message.
async fn view_until(client: &mut Client, view: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not come in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        let ours = message["view"]
            .as_str()
            .is_some_and(|v| v.starts_with(view));
        if (kind == "view.mount" || kind == "view.patch") && ours && done(&message) {
            return message;
        }
    }
}

/// Reads until a view starting with `view` draws a text that passes
/// `want`: that text.
async fn drawn(client: &mut Client, view: &str, want: impl Fn(&str) -> bool) -> String {
    let message = view_until(client, view, |m| {
        let mut all = Vec::new();
        texts(&tree(m), &mut all);
        all.iter().any(|t| want(t))
    })
    .await;
    let mut all = Vec::new();
    texts(&tree(&message), &mut all);
    all.into_iter().find(|t| want(t)).unwrap()
}

/// The members `declare extern type UI` lists: its functions and its
/// components.
fn declared_members() -> BTreeSet<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apis/ui/UI.d.luau");
    let text = fs::read_to_string(&path).unwrap();
    let body = text.split("declare extern type UI with").nth(1).unwrap();
    let mut out = BTreeSet::new();
    for line in body.lines() {
        let line = line.trim();
        if line == "end" {
            break;
        }
        if let Some(rest) = line.strip_prefix("function ") {
            out.insert(rest.split('(').next().unwrap().to_string());
        } else if let Some((name, kind)) = line.split_once(": (")
            && !name.starts_with("--")
            && !kind.is_empty()
        {
            out.insert(name.to_string());
        }
    }
    out
}

#[tokio::test]
async fn every_member_apis_ui_declares_is_there_on_a_real_host() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let window = client.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let text = drawn(&mut client, &format!("viewer/members#w{window}"), |t| {
        t.starts_with("members ")
    })
    .await;
    let has: BTreeSet<String> = (text["members ".len()..].split(','))
        .map(str::to_string)
        .collect();
    let want = declared_members();
    assert!(want.len() > 30, "{want:?}");
    // UI:Screen and UI:SetWorkingWords come with the working and saver
    // port (M8.8); every other member is here.
    let missing: Vec<&String> = (want.difference(&has))
        .filter(|m| !["Screen", "SetWorkingWords"].contains(&m.as_str()))
        .collect();
    assert!(missing.is_empty(), "UI on a real host lacks {missing:?}");
}

/// An event on a node, and what the tree it draws then shows.
type Step = (Value, &'static str, Value, fn(&Value) -> bool);

#[tokio::test]
async fn a_split_with_tabs_and_a_form_takes_its_events() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let window = client.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let said = format!("viewer/said#w{window}");
    drawn(&mut client, &said, |t| t == "said nothing").await;

    let run = json!({"type":"command.run","cwd":here,"name":"panel","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let split = format!("viewer/panel#w{window}#float");
    let mounted = view_until(&mut client, &split, |m| m["type"] == "view.mount").await;
    let surface = &mounted["surface"];
    assert_eq!(surface["kind"], "split", "{mounted}");
    assert_eq!(surface["side"], "right", "{mounted}");
    assert_eq!(surface["size"].as_f64(), Some(40.0), "{mounted}");
    assert_eq!(surface["min_columns"], 100, "{mounted}");
    assert_eq!(surface["title"], "Panel", "{mounted}");
    let tabs = &mounted["tree"];
    assert_eq!(tabs["t"], "Tabs", "{tabs}");
    assert_eq!(
        tabs["p"]["tabs"],
        json!([{"id":"a","title":"Form"},{"id":"b","title":"Tree"}])
    );
    assert_eq!(tabs["p"]["selected"], "a");
    let form = &tabs["c"][0];
    assert_eq!(form["t"], "Form", "{tabs}");
    assert_eq!(form["p"]["cancel"], true, "{form}");
    let kinds: Vec<&Value> = (form["c"].as_array().unwrap().iter())
        .map(|f| &f["t"])
        .collect();
    assert_eq!(
        kinds,
        [&json!("Toggle"), &json!("NumberField"), &json!("Select")]
    );
    assert_eq!(
        form["c"][2]["p"]["options"],
        json!([{"value":"x","label":"Ex"},{"value":"y","label":"Why"}])
    );
    let mut rev = mounted["rev"].as_u64().unwrap();

    // Each event sets the plugin's Value, and the split draws it.
    let steps: [Step; 4] = [
        (json!([]), "select", json!("b"), |t| {
            t["p"]["selected"] == "b"
        }),
        (json!([0, 0]), "toggle", json!(true), |t| {
            t["c"][0]["c"][0]["p"]["value"] == true
        }),
        (json!([0, 1]), "change", json!(5), |t| {
            t["c"][0]["c"][1]["p"]["value"].as_f64() == Some(5.0)
        }),
        (json!([0, 2]), "change", json!("y"), |t| {
            t["c"][0]["c"][2]["p"]["value"] == "y"
        }),
    ];
    for (node, event, value, done) in steps {
        let message = json!({"type":"view.event","view":split,"node":node,"event":event,
                             "value":value,"rev":rev});
        let answer = client.request(message).await.unwrap();
        assert_ne!(answer["stale"], true, "{event}: {answer}");
        let patched = view_until(&mut client, &split, |m| done(&tree(m))).await;
        rev = patched["rev"].as_u64().unwrap();
    }

    // The Form sends: OnSubmit sees every field; esc on it: OnCancel.
    let submit = json!({"type":"view.event","view":split,"node":[0],"event":"submit","rev":rev});
    client.request(submit).await.unwrap();
    drawn(&mut client, &said, |t| t == "said saved b true 5 y").await;
    let esc = json!({"type":"view.event","view":split,"node":[0],"event":"key",
                     "value":"esc","rev":rev});
    client.request(esc).await.unwrap();
    drawn(&mut client, &said, |t| t == "said cancelled").await;
}

// A key no node of a float takes comes as a key event with no node: one
// of the float's Keys runs, and one that is not, but that its plugin binds
// (the key that toggled it open), runs that binding and closes it.
#[tokio::test]
async fn a_float_runs_its_keys_and_its_plugins_own_binding_of_a_key_it_has_no_use_for() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let window = client.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let said = format!("viewer/said#w{window}");
    drawn(&mut client, &said, |t| t == "said nothing").await;

    let press = json!({"type":"ui.key","cwd":here,"key":"f8","columns":80,"rows":24});
    assert_eq!(
        client.request(press).await.unwrap(),
        json!({"handled": true})
    );
    let peek = format!("viewer/peek#w{window}");
    let mounted = view_until(&mut client, &peek, |m| m["type"] == "view.mount").await;
    assert_eq!(mounted["surface"]["kind"], "float", "{mounted}");
    // Its Keys go with it, for the client to send before any node.
    assert_eq!(mounted["surface"]["keys"], json!(["r"]), "{mounted}");
    let view = mounted["view"].as_str().unwrap().to_string();
    let rev = mounted["rev"].as_u64().unwrap();

    let key = |value: &str| json!({"type":"view.event","view":view,"node":[],"event":"key","value":value,"rev":rev});
    client.request(key("r")).await.unwrap();
    drawn(&mut client, &said, |t| t == "said peek r").await;
    // Not one of its Keys, and no binding of the plugin: nothing happens.
    client.request(key("z")).await.unwrap();
    client.request(key("f8")).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("f8 did not close the float in time"));
        if message["type"] == "view.unmount" && message["view"] == view.as_str() {
            break;
        }
    }
}

#[tokio::test]
async fn a_custom_row_and_a_notice_land_in_the_thread() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let window = client.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let dir = server.folder("chat", "text.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    let run = json!({"type":"command.run","cwd":dir,"name":"note","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let (mut row, mut notice) = (false, false);
    let deadline = Instant::now() + Duration::from_secs(20);
    let want = format!("row in window {window}");
    while !(row && notice) {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("no row ({row}) or notice ({notice}) in time"));
        if message["view"] == format!("viewer/mine#w{window}#r") {
            assert_eq!(message["surface"]["kind"], "row", "{message}");
            assert_eq!(message["surface"]["session_id"], session, "{message}");
            let mut all = Vec::new();
            texts(&tree(&message), &mut all);
            row |= all.contains(&want);
        }
        if message["type"] == "event"
            && message["event"]["kind"] == "notice"
            && message["event"]["text"] == "noted by viewer"
        {
            assert_eq!(message["event"]["level"], "warn", "{message}");
            notice = true;
        }
    }
}

#[tokio::test]
async fn a_tool_row_decoration_sees_the_call_go_live_then_its_result() {
    let server = server();
    let mut client = Client::connect(&server.endpoint).await;
    let window = client.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let dir = server.folder("chat", "approval_allow.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"go"}))
        .await
        .unwrap();
    // The call waits for its approval: it is live, with no result yet.
    let view = format!("viewer/run#w{window}#d:");
    let (mut request, mut live) = (None, false);
    let deadline = Instant::now() + Duration::from_secs(20);
    while request.is_none() || !live {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("no approval ({request:?}) or live row ({live}) in time"));
        if message["type"] == "event" && message["event"]["kind"] == "approval_needed" {
            request = Some(message["event"]["request_id"].clone());
        }
        let ours = message["view"]
            .as_str()
            .is_some_and(|v| v.starts_with(&view));
        if ours && matches!(message["type"].as_str(), Some("view.mount" | "view.patch")) {
            let mut all = Vec::new();
            texts(&tree(&message), &mut all);
            live |= all.iter().any(|t| t == "tool Write live true result none");
        }
    }
    client
        .request(json!({"type":"session.approve","session_id":session,
                        "request_id":request.unwrap(),"decision":"allow"}))
        .await
        .unwrap();
    // Done: Live goes false and the result comes, on the same row.
    let text = drawn(&mut client, &view, |t| {
        t.starts_with("tool Write live false result ") && !t.ends_with("none")
    })
    .await;
    assert_eq!(text, "tool Write live false result 1 line");
}

/// Writes the plugin `name` with `code`, which reads threads.
fn rows_plugin(home: &Path, name: &str, more: &str, code: &str) {
    let dir = home.join("scripts").join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    let manifest = format!(
        "schema = 3\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"x\"\n\
         [h7]\nmin = \"0.5.0\"\n[services]\nui = \"^2.0\"\n\
         sessions = {{ version = \"^2.0\", scopes = [\"read\"], why = \"x\" }}\n[load]\neager = true\n{more}"
    );
    fs::write(dir.join("plugin.toml"), manifest).unwrap();
    fs::write(dir.join("src/init.luau"), code).unwrap();
    let consent = format!(
        "[plugins.{name}]\nversion = \"0.1.0\"\nitems = [\"sessions\", \"sessions:read\"]\n"
    );
    fs::write(home.join("consent.toml"), consent).unwrap();
}

/// Claude's file of a chat of `calls` writes of `size` bytes each: its id.
fn long_chat(server: &Server, dir: &Path, calls: usize, size: usize) -> &'static str {
    const CHAT: &str = "11111111-1111-1111-1111-111111111111";
    let project = server.claude_dir().join("projects");
    let project = project.join(support::project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let mut lines = vec![json!({"type":"user","uuid":"u","parentUuid":null,"cwd":dir,
        "sessionId":CHAT,"message":{"role":"user","content":"write them"}})];
    let content = "line of code\n".repeat(size / 13);
    let mut parent = "u".to_string();
    for n in 1..=calls {
        let input = json!({"file_path":format!("/x/{n}"),"content":content});
        lines.push(
            json!({"type":"assistant","uuid":format!("a{n}"),"parentUuid":parent,
            "message":{"role":"assistant","content":[
                {"type":"tool_use","id":format!("t{n}"),"name":"Write","input":input}]}}),
        );
        lines.push(
            json!({"type":"user","uuid":format!("r{n}"),"parentUuid":format!("a{n}"),
            "message":{"role":"user","content":[
                {"type":"tool_result","tool_use_id":format!("t{n}"),"content":"ok"}]}}),
        );
        parent = format!("r{n}");
    }
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(project.join(format!("{CHAT}.jsonl")), text).unwrap();
    CHAT
}

// A plugin that decorates every tool row of a long chat and keeps the rows,
// as a Render that closes over its row does, holds no call's input it never
// read: the approvals plugin ran out of memory on such a chat.
#[tokio::test]
async fn rows_nobody_reads_do_not_fill_the_plugins_memory() {
    let server = Server::start_prepared(&[], |home| {
        rows_plugin(
            home,
            "keeper",
            "memory = \"4MB\"\n",
            r#"
local UI = h7:GetService("UI")
local kept = {}
UI:Decorate({
	Id = "all",
	Rows = "tool",
	Place = "label",
	Render = function(_scope, row)
		table.insert(kept, row)
		return UI.Text({ Text = "row " .. #kept })
	end,
})
"#,
        );
    });
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let dir = server.folder("chat", "text.jsonl");
    // Each row's call takes some 12 KB in the plugin's heap once read.
    let chat = long_chat(&server, &dir, 600, 4_000);
    client
        .request(json!({"type":"session.open","chat_id":chat,"cwd":dir}))
        .await
        .unwrap();
    drawn(&mut client, "keeper/all#w", |t| t == "row 600").await;
    let log = fs::read_to_string(server.home.join("server.log")).unwrap();
    assert!(!log.contains("ran out of memory"), "{log}");
}

// What a plugin made for a window's rows goes once the window shows another
// thread, and is made again when it comes back.
#[tokio::test]
async fn a_decoration_lets_go_of_the_rows_a_window_left() {
    let server = Server::start_prepared(&[], |home| {
        rows_plugin(
            home,
            "counter",
            "",
            r#"
local UI = h7:GetService("UI")
local held = h7.Root:Value(0)
UI:Decorate({
	Id = "all",
	Rows = "tool",
	Place = "label",
	Render = function(scope, row)
		held:Set(held:Get() + 1)
		scope:Cleanup(function()
			held:Set(held:Get() - 1)
		end)
		return UI.Text({ Text = "on " .. row.Id })
	end,
})
UI:Segment({
	Id = "held",
	Bar = "status",
	Render = function(scope)
		return scope:Computed(function(use)
			return UI.Text({ Text = "held " .. use(held) })
		end)
	end,
})
"#,
        );
    });
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let dir = server.folder("chat", "text.jsonl");
    let chat = long_chat(&server, &dir, 3, 100);
    let open = json!({"type":"session.open","chat_id":chat,"cwd":dir});
    client.request(open.clone()).await.unwrap();
    drawn(&mut client, "counter/held#w", |t| t == "held 3").await;
    // Another thread, with a tool row of its own.
    let other = server.folder("other", "approval_allow.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":other}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"create a file"}))
        .await
        .unwrap();
    drawn(&mut client, "counter/held#w", |t| t == "held 1").await;
    // Back: its rows are drawn again.
    client.request(open).await.unwrap();
    drawn(&mut client, "counter/all#w", |t| t == "on t3").await;
    drawn(&mut client, "counter/held#w", |t| t == "held 3").await;
}

// A key in a plugin's view that fails says so in the window: in silence it
// looks like a dead key.
#[tokio::test]
async fn a_key_that_fails_in_a_float_is_told() {
    let server = Server::start_prepared(&[], |home| {
        rows_plugin(
            home,
            "broken",
            "[commands.broken]\ndescription = \"x\"\n",
            r#"
local UI = h7:GetService("UI")
local Input = h7:GetService("Input")
local float = UI:Float({
	Id = "it",
	Keys = {
		x = {
			Desc = "fail",
			Run = function(_win)
				error("no")
			end,
		},
	},
	Render = function()
		return UI.Text({ Text = "press x" })
	end,
})
Input:Command({
	Name = "broken",
	Description = "x",
	Run = function(inv)
		float:Open(inv.Window)
	end,
})
"#,
        );
        let manifest = home.join("scripts/broken/plugin.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        let text = text.replace("[services]\n", "[services]\ninput = \"^2.0\"\n");
        fs::write(manifest, text).unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let run = json!({"type":"command.run","cwd":here,"name":"broken","args":""});
    client.request(run).await.unwrap();
    let mounted = view_until(&mut client, "broken/it#w", |m| m["type"] == "view.mount").await;
    let press = json!({"type":"view.event","view":mounted["view"],"node":[],"event":"key",
                       "value":"x","rev":mounted["rev"]});
    client.request(press).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await).expect("a notice in time");
        if message["piece"]["kind"] == "notice" {
            let text = message["piece"]["text"].as_str().unwrap();
            assert_eq!(text, "broken hit an error (details in server.log)");
            break;
        }
    }
}

// The keys of the manager's list act on the selected row. A key reads the
// lists outside a Computed, where the values are the runtime's own and no
// tables.
// parity: P-MANAGER-02
#[tokio::test]
async fn the_manager_opens_and_turns_off_the_plugin_its_list_selects() {
    let server = Server::start();
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let here = server.temp.path().join("here");
    fs::create_dir_all(&here).unwrap();
    let run =
        json!({"type":"command.run","cwd":here,"name":"plugins","args":"installed worktrees"});
    client.request(run).await.unwrap();

    let state = |state: &'static str| {
        move |m: &Value| {
            let tree = tree(m).to_string();
            tree.contains("worktrees") && tree.contains(state)
        }
    };
    let mut list = view_until(&mut client, "manager/plugins#w", state("official")).await;
    let view = list["view"].clone();
    // Again when the list was drawn anew under the key.
    for (key, opens) in [("enter", "manager/plugin#w"), ("d", "manager/plugins#w")] {
        loop {
            let press = json!({"type":"view.event","view":view,"node":[],"event":"key",
                               "value":key,"rev":list["rev"]});
            if client.request(press).await.unwrap()["stale"] != true {
                break;
            }
            list = view_until(&mut client, "manager/plugins#w", |_| true).await;
        }
        let want = if key == "enter" {
            "worktrees"
        } else {
            "disabled"
        };
        view_until(&mut client, opens, state(want)).await;
    }
}
