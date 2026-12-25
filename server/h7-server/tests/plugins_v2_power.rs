//! The services M3.1d wires to v2 plugins, through a running server, one
//! test plugin each (tests/fixtures/plugins-v2): `agentic` (Agents),
//! `provider` and `consumer` (Plugins), `reacher` (Presence, Clipboard),
//! `dataful` (Fs, Secrets, Net, Model, History), `decor` (Table, Decorate,
//! KeysFor, a segment per window, h7:About), `pruner` (Git:PruneWorktrees),
//! `execer` (Exec in a thread's environment), `onlooker` (Approvals Seen),
//! `motion` (the v1 motion bridge), `keeper` (Storage takes in a 0.4
//! home's v1 data), `netter` (Net's glue and the `h7` language helpers).

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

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

/// A server with the test plugins `names`, `consent` as `consent.toml`
/// and `prepare` run on its home.
fn server(names: &[&str], consent: &str, prepare: impl FnOnce(&Path)) -> Server {
    server_with(&[], names, consent, prepare)
}

/// [`server`], with `env` set for it.
fn server_with(
    env: &[(&str, &str)],
    names: &[&str],
    consent: &str,
    prepare: impl FnOnce(&Path),
) -> Server {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins-v2");
    Server::start_prepared(env, |home| {
        let scripts = home.join("scripts");
        for name in names {
            copy_dir(&fixtures.join(name), &scripts.join(name));
        }
        fs::write(home.join("consent.toml"), consent).unwrap();
        prepare(home);
    })
}

/// A window that draws segments and floats.
fn declaration() -> Value {
    json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
           "instance":"0123456789abcdef",
           "caps":["view","ui.keys","clipboard","approvals.seen"],
           "view":{"components":["Text","Row","Column","List","TextField","Table"],
                   "surfaces":["segment","float","decoration"]}})
}

/// How H7 keys a folder in `trusted.json`.
fn folder_key(dir: &Path) -> String {
    let resolved = fs::canonicalize(dir).unwrap();
    let text = resolved.to_string_lossy().into_owned();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_string();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn texts(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node["p"]["text"].as_str() {
        out.push(text.to_string());
    }
    for child in node["c"].as_array().into_iter().flatten() {
        texts(child, out);
    }
}

fn tree(message: &Value) -> Value {
    match message["type"].as_str() {
        Some("view.mount") => message["tree"].clone(),
        _ => message["ops"][0]["node"].clone(),
    }
}

/// Reads until view `view` draws a text containing `want`: that text.
async fn drawn(client: &mut Client, view: &str, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not draw {want:?} in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        if (kind == "view.mount" || kind == "view.patch") && message["view"] == view {
            let mut all = Vec::new();
            texts(&tree(&message), &mut all);
            if let Some(found) = all.into_iter().find(|t| t.contains(want)) {
                return found;
            }
        }
    }
}

/// Reads until a toast action whose text passes `done`: that text.
async fn toast(client: &mut Client, done: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message =
            (client.next_within(left).await).unwrap_or_else(|| panic!("no toast in time"));
        let piece = &message["piece"];
        if message["type"] == "ui" && piece["kind"] == "action" && piece["name"] == "toast" {
            let text = piece["arg"].as_str().unwrap_or_default();
            if done(text) {
                return text.to_string();
            }
        }
    }
}

#[tokio::test]
async fn a_v2_plugin_follows_subagents_and_starts_a_thread_only_in_its_workspace() {
    let elsewhere = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
    fs::copy(
        fixtures.join("text.jsonl"),
        elsewhere.path().join("fake-claude.jsonl"),
    )
    .unwrap();
    // A repository no one trusted, with a thread in it and a fresh linked
    // worktree beside it, as Git:AddWorktree makes them.
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("r");
    fs::create_dir(&repo).unwrap();
    fs::copy(fixtures.join("text.jsonl"), repo.join("fake-claude.jsonl")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let fix = temp.path().join("r.worktrees").join("fix-1");
    let fix_text = fix.to_string_lossy().into_owned();
    git(&repo, &["worktree", "add", "-q", "-b", "fix-1", &fix_text]);
    let server = server(
        &["agentic"],
        "[plugins.agentic]\nversion = \"0.5.0\"\n\
         items = [\"sessions\", \"sessions:read\", \"agents\", \"agents:start\"]\n",
        |_| {},
    );
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("agentic/agents#w{window}");
    drawn(&mut client, &view, "subagent none").await;

    // A thread whose turn starts a subagent: SubagentStarted fires, and
    // For, Get and Watch know it.
    let dir = server.folder("chat", "subagents.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"audit it"}))
        .await
        .unwrap();
    // Its subagent asks for an approval; SubagentStarted fired.
    let (mut approval, mut started) = (None, false);
    let deadline = Instant::now() + Duration::from_secs(20);
    while approval.is_none() || !started {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("no approval or SubagentStarted in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        if kind == "event" && message["event"]["kind"] == "approval_needed" {
            approval = Some(message["event"].clone());
        } else if (kind == "view.mount" || kind == "view.patch") && message["view"] == view {
            let mut all = Vec::new();
            texts(&tree(&message), &mut all);
            started |= (all.iter()).any(|t| t.contains("subagent audit the auth module in true"));
        }
    }
    let approval = approval.unwrap();
    let run = json!({"type":"command.run","cwd":dir,"name":"subs","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = toast(&mut client, |t| t.starts_with("subs ")).await;
    // It runs, or waits for the approval it asks for.
    let state = said
        .strip_prefix("subs 1 audit the auth module ")
        .and_then(|rest| rest.strip_suffix(" get true watch true"));
    assert!(matches!(state, Some("running" | "waiting")), "{said}");
    // Approved, it ends: the subagent the signal gave and the one Get
    // gave are live, so the segment bound to their State follows it.
    client
        .request(json!({"type":"session.approve","session_id":session,
                        "request_id":approval["request_id"],"decision":"allow"}))
        .await
        .unwrap();
    drawn(&mut client, &view, "live done/done").await;

    // Start: refused outside $workspace, even in a folder that exists.
    let start = |cwd: &Path| {
        json!({"type":"command.run","cwd":dir,"name":"start",
               "args":cwd.to_string_lossy()})
    };
    let reply = client.request(start(elsewhere.path())).await.unwrap();
    assert_eq!(reply, json!({"handled": true}));
    drawn(&mut client, &view, "started refused h7/agents_denied").await;
    // In a fresh linked worktree of a thread's repository, untrusted.
    client
        .request(json!({"type":"session.open","cwd":repo}))
        .await
        .unwrap();
    let reply = client.request(start(&fix)).await.unwrap();
    assert_eq!(reply, json!({"handled": true}));
    let shown = drawn(&mut client, &view, "started ok agentic ").await;
    let id = (shown
        .split(" | ")
        .find_map(|part| part.strip_prefix("started ok agentic ")))
    .unwrap_or_else(|| panic!("{shown}"))
    .to_string();
    // BackgroundEnded tells each turn with the whole TurnResult (it can
    // come in the same draw), then, once the thread closes, its end and
    // its drop.
    let turn = "[turn_ended true true 2 18079 23561 pong]";
    let shown = match shown.contains(turn) {
        true => shown,
        false => drawn(&mut client, &view, turn).await,
    };
    assert!(!shown.contains("[ended"), "{shown}");
    client
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    let shown = drawn(&mut client, &view, "[dropped closed]").await;
    let ends = shown.split(" | ends ").nth(1).unwrap_or_default();
    let (turns, rest) = ends
        .split_once("pong][ended")
        .unwrap_or_else(|| panic!("{shown}"));
    assert_eq!(turns, "[turn_ended true true 2 18079 23561 ", "{shown}");
    assert!(rest.ends_with("][dropped closed]"), "{shown}");

    // In an open thread's folder.
    assert_eq!(
        client.request(start(&dir)).await.unwrap(),
        json!({"handled": true})
    );
    // Drawn until it names the new thread (a patch of before can come first).
    let mut shown = drawn(&mut client, &view, "started ok agentic ").await;
    while shown.contains(&id) {
        shown = drawn(&mut client, &view, "started ok agentic ").await;
    }
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        panic!("DIAG end of test");
    }
}

#[tokio::test]
async fn a_v2_plugin_gets_a_lazy_dependency_s_exports_and_nil_for_a_missing_optional_one() {
    let server = server(&["provider", "consumer"], "", |_| {});
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("consumer/uses#w{window}");
    drawn(&mut client, &view, "count 1 absent nil added none").await;

    // A call runs in provider's VM; the mirrored Count follows it.
    let dir = server.folder("chat", "text.jsonl");
    let run = json!({"type":"command.run","cwd":dir,"name":"bump","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "count 2 absent nil added 2").await;
}

/// Reads until view `view` draws a text containing `want`, answering
/// each clipboard request as the window would: a read finds `clipboard`.
/// The texts copied, and the text drawn.
async fn drawn_answering(
    client: &mut Client,
    view: &str,
    want: &str,
    clipboard: &str,
) -> (Vec<String>, String) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut copies = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not draw {want:?} in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        let req = message["req"].clone();
        match kind {
            "clipboard.copy" => {
                copies.push(message["text"].as_str().unwrap_or_default().to_string());
                let reply = json!({"type":"clipboard.reply","req":req,"ok":true});
                client.request(reply).await.unwrap();
            }
            "clipboard.read" => {
                let reply = json!({"type":"clipboard.reply","req":req,"ok":true,"text":clipboard});
                client.request(reply).await.unwrap();
            }
            "view.mount" | "view.patch" if message["view"] == view => {
                let mut all = Vec::new();
                texts(&tree(&message), &mut all);
                if let Some(found) = all.into_iter().find(|t| t.contains(want)) {
                    return (copies, found);
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_v2_plugin_copies_through_its_window_and_reads_only_while_its_command_runs() {
    let consent = "[plugins.reacher]\nversion = \"0.5.0\"\n\
         items = [\"presence\", \"presence(providers=discord)\", \"clipboard:read\"]\n";
    let server = server(&["reacher"], consent, |_| {});
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("reacher/reach#w{window}");
    drawn(&mut client, &view, "presence none").await;
    let dir = server.folder("chat", "text.jsonl");

    let run = json!({"type":"command.run","cwd":dir,"name":"copy","args":"some text"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let (copies, _) = drawn_answering(&mut client, &view, "copied true", "").await;
    assert_eq!(copies, ["some text"]);

    let run = json!({"type":"command.run","cwd":dir,"name":"paste","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let want = "pasted on the clipboard late nil";
    drawn_answering(&mut client, &view, want, "on the clipboard").await;
}

/// What the fake Discord received, as (opcode, body).
#[cfg(feature = "discord")]
type Received = std::sync::Arc<std::sync::Mutex<Vec<(u32, Value)>>>;

/// A fake Discord at a fresh pipe or socket: what it received, as
/// (opcode, body). Never a real Discord.
#[cfg(feature = "discord")]
fn fake_discord(test: &str) -> (std::path::PathBuf, Received) {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    type Log = Arc<Mutex<Vec<(u32, Value)>>>;
    async fn send<S: AsyncWrite + Unpin>(s: &mut S, op: u32, body: Value) {
        let body = serde_json::to_vec(&body).unwrap();
        let mut bytes = op.to_le_bytes().to_vec();
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&body);
        let _ = s.write_all(&bytes).await;
    }
    async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, log: Log) {
        loop {
            let mut header = [0u8; 8];
            if s.read_exact(&mut header).await.is_err() {
                return;
            }
            let op = u32::from_le_bytes(header[..4].try_into().unwrap());
            let len = u32::from_le_bytes(header[4..].try_into().unwrap());
            let mut body = vec![0u8; len as usize];
            if s.read_exact(&mut body).await.is_err() {
                return;
            }
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            log.lock().unwrap().push((op, body.clone()));
            match op {
                0 => send(&mut s, 1, json!({"cmd": "DISPATCH", "evt": "READY"})).await,
                1 => send(&mut s, 1, json!({"nonce": body["nonce"], "evt": null})).await,
                _ => return,
            }
        }
    }
    let name = format!("h7-test-v2-discord-{test}-{}", std::process::id());
    let at = if cfg!(windows) {
        std::path::PathBuf::from(format!(r"\\.\pipe\{name}"))
    } else {
        std::env::temp_dir().join(name)
    };
    let log: Log = Arc::default();
    let (path, l) = (at.clone(), Arc::clone(&log));
    tokio::spawn(async move {
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;
            let mut server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&path)
                .unwrap();
            while server.connect().await.is_ok() {
                let connected = server;
                server = ServerOptions::new().create(&path).unwrap();
                tokio::spawn(serve(connected, Arc::clone(&l)));
            }
        }
        #[cfg(unix)]
        {
            let _ = fs::remove_file(&path);
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, Arc::clone(&l)));
            }
        }
    });
    (at, log)
}

#[cfg(feature = "discord")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_v2_plugin_shows_an_activity_on_discord() {
    let (at, log) = fake_discord("reacher");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let consent = "[plugins.reacher]\nversion = \"0.5.0\"\n\
         items = [\"presence\", \"presence(providers=discord)\", \"clipboard:read\"]\n";
    let at = at.to_string_lossy().into_owned();
    let server = server_with(&[("H7_DISCORD_IPC", &at)], &["reacher"], consent, |_| {});
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("reacher/reach#w{window}");
    drawn(&mut client, &view, "presence none").await;
    let dir = server.folder("chat", "text.jsonl");
    let run = json!({"type":"command.run","cwd":dir,"name":"show","args":"Fixing the build"});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "presence set").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let activity = loop {
        let found = (log.lock().unwrap().iter())
            .find(|(op, body)| *op == 1 && body["cmd"] == "SET_ACTIVITY")
            .map(|(_, body)| body["args"]["activity"].clone());
        if let Some(activity) = found {
            break activity;
        }
        assert!(
            Instant::now() < deadline,
            "no activity: {:?}",
            log.lock().unwrap()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        log.lock().unwrap()[0],
        (0, json!({"v": 1, "client_id": "999"}))
    );
    assert_eq!(activity["details"], "Fixing the build");
    assert_eq!(activity["state"], "Working");
}

/// A local HTTP server answering each request with `{"ok":true}`: the
/// heads it got, lowercase.
fn http_server() -> (u16, std::sync::mpsc::Receiver<String>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(&stream);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                head.push_str(&line.to_ascii_lowercase());
            }
            let _ = tx.send(head);
            let body = r#"{"ok":true}"#;
            let mut stream = &stream;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (port, rx)
}

#[tokio::test]
async fn a_v2_plugin_uses_its_files_secrets_hosts_model_and_usage() {
    let (port, heads) = http_server();
    let origin = format!("http://127.0.0.1:{port}");
    let consent = format!(
        "[plugins.dataful]\nversion = \"0.5.0\"\nitems = [\"fs\", \"fs(read=$data)\", \
         \"fs(write=$data)\", \"secrets\", \"net\", \"net(hosts={origin})\", \"model\", \
         \"history\", \"history:usage\"]\n"
    );
    let server = server(&["dataful"], &consent, |home| {
        let manifest = home.join("scripts/dataful/plugin.toml");
        let text = fs::read_to_string(&manifest)
            .unwrap()
            .replace("PORT", &port.to_string());
        fs::write(&manifest, text).unwrap();
        fs::write(
            home.join("secrets.toml"),
            "[plugins.dataful]\ntoken = \"s3cret\"\n",
        )
        .unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("dataful/data#w{window}");
    drawn(&mut client, &view, "data none").await;
    let dir = server.folder("chat", "text.jsonl");

    let run = json!({"type":"command.run","cwd":dir,"name":"files","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(
        &mut client,
        &view,
        "files true hello notes.txt outside false h7/fs_denied",
    )
    .await;

    let run = json!({"type":"command.run","cwd":dir,"name":"fetch","args":format!("{origin}/x")});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "fetch 200 true true").await;
    let head = heads.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(head.starts_with("get /x "), "{head}");
    assert!(head.contains("authorization: bearer s3cret"), "{head}");

    let run = json!({"type":"command.run","cwd":dir,"name":"ask","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    drawn(&mut client, &view, "ask Fake answer calls 1 models true").await;
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        panic!("DIAG end of test");
    }
}

/// A local HTTP server for `netter`: `/echo` answers with the request's
/// body (a HEAD with a length and no body), `/big` with 10 bytes and
/// `/moved` redirects to `/echo`.
fn echo_server() -> u16 {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(&stream);
            let (mut first, mut length) = (String::new(), 0);
            let _ = reader.read_line(&mut first);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(n) = lower.strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap_or(0);
                }
            }
            let mut sent = vec![0; length];
            let _ = reader.read_exact(&mut sent);
            let mut words = first.split_whitespace();
            let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
            let mut stream = &stream;
            let close = "connection: close\r\n";
            let _ = match path {
                "/moved" => write!(
                    stream,
                    "HTTP/1.1 302 Found\r\n{close}location: http://127.0.0.1:{port}/echo\r\ncontent-length: 0\r\n\r\n"
                ),
                "/big" => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\n{close}content-length: 10\r\n\r\n0123456789"
                ),
                _ if method == "HEAD" => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\n{close}content-length: 5\r\n\r\n"
                ),
                _ => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\n{close}content-length: {}\r\n\r\n{}",
                    sent.len(),
                    String::from_utf8_lossy(&sent)
                ),
            };
        }
    });
    port
}

#[tokio::test]
async fn a_v2_plugin_sends_each_kind_of_request_through_the_net_glue() {
    let port = echo_server();
    let origin = format!("http://127.0.0.1:{port}");
    let consent = format!(
        "[plugins.netter]\nversion = \"0.5.0\"\nitems = [\"net\", \"net(hosts={origin})\"]\n"
    );
    let server = server(&["netter"], &consent, |home| {
        let manifest = home.join("scripts/netter/plugin.toml");
        let text = fs::read_to_string(&manifest)
            .unwrap()
            .replace("PORT", &port.to_string());
        fs::write(&manifest, text).unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    let view = format!("netter/net#w{window}");
    drawn(&mut client, &view, "net none").await;
    let dir = server.folder("chat", "text.jsonl");

    let run = json!({"type":"command.run","cwd":dir,"name":"net","args":origin});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = drawn(&mut client, &view, "net arr").await;
    let want = [
        "net arr []",
        r#"obj {"a":null,"b":[1,2]}"#,
        "head 200 0",
        "small h7/net_too_large",
        "put 200 10",
        "moved /echo",
        "brew h7/bad_argument",
        "cap h7/bad_argument",
        "fn h7/bad_argument",
        "self netter 0.5.0 2.0.0",
        "err netter/gone: x is gone",
    ]
    .join(" | ");
    assert_eq!(said, want);
}

/// Reads until view `view` mounts or patches: its tree.
async fn view_of(client: &mut Client, view: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await)
            .unwrap_or_else(|| panic!("view {view} did not draw in time"));
        let kind = message["type"].as_str().unwrap_or_default();
        if (kind == "view.mount" || kind == "view.patch") && message["view"] == view {
            return tree(&message);
        }
    }
}

#[tokio::test]
async fn a_v2_plugin_draws_a_table_and_decorates_transcript_rows() {
    let consent =
        "[plugins.decor]\nversion = \"0.5.0\"\nitems = [\"sessions\", \"sessions:read\"]\n";
    let server = server(&["decor"], consent, |_| {});
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();

    let grid = view_of(&mut client, &format!("decor/grid#w{window}")).await;
    assert_eq!(grid["t"], "Table", "{grid}");
    assert_eq!(
        grid["p"]["columns"],
        json!([{"key":"name","title":"Name"},{"key":"n","align":"right"}])
    );
    assert_eq!(
        grid["p"]["rows"],
        json!([{"id":"a","cells":{"name":"alpha","n":{"node":0}}}])
    );
    assert_eq!(grid["c"][0]["p"]["text"], "one", "{grid}");

    let dir = server.folder("chat", "text.jsonl");
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"hi"}))
        .await
        .unwrap();
    let view = format!("decor/mark#w{window}#d:user:1");
    drawn(
        &mut client,
        &view,
        "seen user user:1 live false thread true window true",
    )
    .await;
}

#[tokio::test]
async fn each_window_gets_its_own_segment_with_the_keys_bound() {
    let consent =
        "[plugins.decor]\nversion = \"0.5.0\"\nitems = [\"sessions\", \"sessions:read\"]\n";
    let server = server(&["decor"], consent, |_| {});
    let mut first = Client::connect(&server.endpoint).await;
    let one = first.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let mut second = Client::connect(&server.endpoint).await;
    let mut other = declaration();
    other["instance"] = json!("fedcba9876543210");
    let two = second.hello_v8(other).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    assert_ne!(one, two);
    drawn(
        &mut first,
        &format!("decor/who#w{one}"),
        &format!("window {one} keys f8"),
    )
    .await;
    drawn(
        &mut second,
        &format!("decor/who#w{two}"),
        &format!("window {two} keys f8"),
    )
    .await;
}

#[tokio::test]
async fn a_v2_plugin_reads_about() {
    let server = server(&["decor"], "", |_| {});
    let mut client = Client::connect(&server.endpoint).await;
    let window = client.hello_v8(declaration()).await.unwrap()["conn"]
        .as_u64()
        .unwrap();
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    };
    // The server is built in the test's profile: a debug build is "dev".
    let channel = if cfg!(debug_assertions) {
        "dev"
    } else {
        "stable"
    };
    let want = format!("{} {channel} {os} true true", env!("CARGO_PKG_VERSION"));
    drawn(&mut client, &format!("decor/about#w{window}"), &want).await;
}

/// Runs git in `dir`; panics when it fails.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[tokio::test]
async fn a_v2_plugin_prunes_the_records_of_gone_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("r");
    fs::create_dir(&repo).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
    fs::copy(fixtures.join("text.jsonl"), repo.join("fake-claude.jsonl")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let gone = temp.path().join("r.worktrees").join("gone");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "gone",
            &gone.to_string_lossy(),
        ],
    );
    fs::remove_dir_all(&gone).unwrap();
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 2);

    let key = folder_key(&repo);
    let server = server(
        &["pruner"],
        "[plugins.pruner]\nversion = \"0.5.0\"\nitems = [\"git\", \"git:write\", \"sessions\", \"sessions:read\"]\n",
        |home| {
            let text = json!({"version": 1, "folders": [key]}).to_string();
            fs::write(home.join("trusted.json"), text).unwrap();
        },
    );
    let mut client = Client::connect(&server.endpoint).await;
    client.hello_v8(declaration()).await.unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":repo}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    let run = json!({"type":"command.run","cwd":repo,"name":"prune","args":"",
                     "session_id":session});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = toast(&mut client, |t| t.starts_with("pruned ")).await;
    assert_eq!(said, "pruned true -");
    assert_eq!(
        git(&repo, &["worktree", "list"]).lines().count(),
        1,
        "the record is gone"
    );
}

#[tokio::test]
async fn exec_runs_in_the_environment_the_thread_kept() {
    let server = server(
        &["execer"],
        "[plugins.execer]\nversion = \"0.5.0\"\n\
         items = [\"sessions\", \"sessions:read\", \"exec\", \"exec(programs=git)\"]\n",
        |_| {},
    );
    // A window is on one thread at a time: one window each.
    let mut windows = Vec::new();
    for _ in 0..2 {
        let mut client = Client::connect(&server.endpoint).await;
        client.hello_v8(declaration()).await.unwrap();
        windows.push(client);
    }
    let path = std::env::var("PATH").unwrap_or_default();
    // Both threads in one folder: the Session, not the folder, chooses
    // the environment.
    let dir = tempfile::tempdir().unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures");
    fs::copy(
        fixtures.join("text.jsonl"),
        dir.path().join("fake-claude.jsonl"),
    )
    .unwrap();
    // git reads config from GIT_CONFIG_* variables: the shell that opened
    // the thread names them in H7_ENV_ALLOW, so the thread keeps them.
    let kept = json!({
        "PATH": path,
        "H7_ENV_ALLOW": "GIT_CONFIG_COUNT,GIT_CONFIG_KEY_0,GIT_CONFIG_VALUE_0",
        "GIT_CONFIG_COUNT": "1",
        "GIT_CONFIG_KEY_0": "h7.probe",
        "GIT_CONFIG_VALUE_0": "from-thread",
    });
    let plain = json!({"PATH": path});
    let mut sessions = Vec::new();
    for (client, env) in windows.iter_mut().zip([kept, plain]) {
        let opened = client
            .request(json!({"type":"session.open","cwd":dir.path(),"env":env}))
            .await
            .unwrap();
        sessions.push(opened["session"]["session_id"].clone());
    }
    // Each asked twice, in turn: neither is the last one opened by chance.
    for (at, want) in [
        (0, "probe [from-thread]"),
        (1, "probe []"),
        (0, "probe [from-thread]"),
    ] {
        let (client, session) = (&mut windows[at], &sessions[at]);
        let run = json!({"type":"command.run","cwd":dir.path(),"name":"probe","args":"",
                         "session_id":session});
        assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
        let said = toast(client, |t| t.starts_with("probe [")).await;
        assert_eq!(said, want);
    }
    let run = json!({"type":"command.run","cwd":dir.path(),"name":"checks","args":"",
                     "session_id":sessions[0]});
    let client = &mut windows[0];
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let said = toast(client, |t| t.starts_with("checks ")).await;
    assert_eq!(
        said,
        "checks true/false h7/exec_denied ce01362 h7/exec_denied"
    );
}

#[tokio::test]
async fn an_approval_is_seen_once_a_window_says_it_drew_it() {
    let server = server(
        &["onlooker"],
        "[plugins.onlooker]\nversion = \"0.5.0\"\nitems = [\"approvals\", \"approvals:observe\"]\n",
        |_| {},
    );
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let granted = hello["caps"].as_array().unwrap();
    assert!(granted.contains(&json!("approvals.seen")), "{hello}");
    let view = format!("onlooker/seen#w{}", hello["conn"].as_u64().unwrap());
    drawn(&mut client, &view, "waiting []").await;

    let dir = server.folder("ask", "tool.jsonl");
    let init = fs::read_to_string(dir.join("fake-claude.jsonl")).unwrap();
    let init = init.lines().next().unwrap().to_string();
    let ask = json!({"type":"control_request","request_id":"req-1","request":{
        "subtype":"can_use_tool","tool_name":"Bash","display_name":"Bash",
        "input":{"command":"ls"},"tool_use_id":"toolu_1"}});
    fs::write(dir.join("fake-claude.jsonl"), format!("{init}\n{ask}")).unwrap();
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let session = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":session,"text":"list"}))
        .await
        .unwrap();
    drawn(&mut client, &view, "waiting [req-1=false]").await;

    let other = json!({"type":"session.seen","session_id":"nope","request_id":"req-1"});
    assert!(client.request(other).await.is_err(), "no such thread");
    let seen = json!({"type":"session.seen","session_id":session,"request_id":"req-1"});
    assert_eq!(client.request(seen).await.unwrap(), json!({}));
    drawn(&mut client, &view, "waiting [req-1=true]").await;
}

#[tokio::test]
async fn a_v1_plugin_requires_motion_while_v2_runs_motion() {
    let server = server(&["motion"], "", |home| {
        let mover = r#"local motion = h7.require("motion")
            h7.command("mover", "x", function(_, ctx)
              local s = motion.span("x", "agent", "spinner")
              ctx.notify("mover " .. motion.ms("slow") .. " " .. s.anim.kind)
            end)"#;
        fs::write(home.join("scripts").join("mover.luau"), mover).unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    drawn(&mut client, &format!("motion/here#w{window}"), "v2 motion").await;
    let dir = server.folder("chat", "text.jsonl");
    let run = json!({"type":"command.run","cwd":dir,"name":"mover","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = (client.next_within(left).await).expect("the mover's notice");
        if message.to_string().contains("mover 480 spin") {
            break;
        }
    }
}

/// A 0.4 home kept a plugin's `h7.store` keys in
/// `plugin-data/<plugin>/store.json` and its per-chat meta under
/// `plugins.<plugin>` in `chats.json`. A v2 plugin of that name whose
/// stores migrate from version 0 takes both in, and neither file changes.
#[tokio::test]
async fn a_v2_plugin_takes_in_what_a_04_home_kept_for_it() {
    let store = r#"{"version":0,"data":{"tags/c1":["work"],"by":"tag"}}"#;
    let server = server(&["keeper"], "", |home| {
        let data = home.join("plugin-data/keeper");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("store.json"), store).unwrap();
        let chats = json!({"c1": {"name": "Fix login", "pinned": false,
                                  "plugins": {"keeper": {"tag": "work"}}}});
        fs::write(home.join("chats.json"), chats.to_string()).unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    let hello = client.hello_v8(declaration()).await.unwrap();
    let window = hello["conn"].as_u64().unwrap();
    drawn(
        &mut client,
        &format!("keeper/kept#w{window}"),
        "kept tag work work",
    )
    .await;
    let file = server.home.join("plugin-data/keeper/store.json");
    assert_eq!(fs::read_to_string(file).unwrap(), store);
}
