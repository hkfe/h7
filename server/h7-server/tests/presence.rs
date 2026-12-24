//! The `presence` permission through a real server, against a fake
//! Discord pipe or socket of the test's own. Never a real Discord.
#![cfg(feature = "discord")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::Server;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

type Log = Arc<Mutex<Vec<(u32, Value)>>>;

async fn frame<S: AsyncRead + Unpin>(s: &mut S) -> Option<(u32, Value)> {
    let mut header = [0u8; 8];
    s.read_exact(&mut header).await.ok()?;
    let op = u32::from_le_bytes(header[..4].try_into().unwrap());
    let len = u32::from_le_bytes(header[4..].try_into().unwrap());
    let mut body = vec![0u8; len as usize];
    s.read_exact(&mut body).await.ok()?;
    Some((op, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

async fn send<S: AsyncWrite + Unpin>(s: &mut S, op: u32, body: Value) {
    let body = serde_json::to_vec(&body).unwrap();
    let mut bytes = op.to_le_bytes().to_vec();
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&body);
    let _ = s.write_all(&bytes).await;
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, log: Log) {
    while let Some((op, body)) = frame(&mut s).await {
        log.lock().unwrap().push((op, body.clone()));
        match op {
            0 => send(&mut s, 1, json!({"cmd": "DISPATCH", "evt": "READY"})).await,
            1 => send(&mut s, 1, json!({"nonce": body["nonce"], "evt": null})).await,
            _ => return,
        }
    }
}

/// A fake Discord listening at a fresh name; what it received.
fn fake_discord(test: &str) -> (PathBuf, Log) {
    let name = format!("h7-test-server-discord-{test}-{}", std::process::id());
    let at = if cfg!(windows) {
        PathBuf::from(format!(r"\\.\pipe\{name}"))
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

/// Only the test's plugin. The old `[discord] client_id` is not read: the
/// app id is the plugin's.
const QUIET: &str = "[plugins]\ndisabled = [\"motion\", \"themes\", \"status\", \"agents\", \"thinking\", \"git\", \"chats\", \"models\", \"working\", \"saver\", \"autotitle\", \"approvals\", \"fork\", \"search\", \"groups\", \"notifications\"]\n\n[discord]\nclient_id = \"111\"\n";

async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn activities(log: &Log) -> Vec<Value> {
    (log.lock().unwrap().iter())
        .filter(|(op, body)| *op == 1 && body["cmd"] == "SET_ACTIVITY")
        .map(|(_, body)| body["args"]["activity"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_shows_an_activity_once_the_user_lets_it_and_it_clears_at_exit() {
    let (at, log) = fake_discord("shower");
    // Let the fake listen before the server looks for it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut server = Server::start_with(&[("H7_DISCORD_IPC", &at.to_string_lossy())]);
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}{QUIET}")).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("shower.luau"),
        r#"--! permissions: presence
           h7.command("show", "Show", function(args, ctx)
             h7.presence.set({ details = args, state = "Working", large_image = "h7", app_id = "999" })
           end)"#,
    )
    .unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    let run = json!({"type":"command.run","cwd":dir,"name":"show","args":"Fixing the build"});
    client.request(run).await.unwrap();
    let pick = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" {
            break message;
        }
    };
    assert_eq!(
        pick["piece"]["title"],
        "Let the shower plugin show what you do in H7 on your Discord profile?"
    );
    assert!(log.lock().unwrap().is_empty(), "nothing before the answer");
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    until("the activity", || activities(&log).len() == 1).await;
    let first = log.lock().unwrap()[0].clone();
    assert_eq!(first, (0, json!({"v": 1, "client_id": "999"})));
    assert_eq!(
        activities(&log)[0],
        json!({"details": "Fixing the build", "state": "Working", "assets": {"large_image": "h7"}})
    );
    let config = fs::read_to_string(&config).unwrap();
    assert!(
        config.contains("[plugins.allowed]\nshower = [\"presence\"]"),
        "{config}"
    );

    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    until("the clear", || activities(&log).len() == 2).await;
    assert_eq!(activities(&log)[1], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugins_hear_windows_come_and_go_and_the_card_follows() {
    let (at, log) = fake_discord("windows");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Four updates: at Discord's own pace (one in 5 s) that is 15 s of
    // waiting, which says nothing more about the windows.
    let server = Server::start_with(&[
        ("H7_DISCORD_IPC", &at.to_string_lossy()),
        ("H7_DISCORD_INTERVAL_MS", "200"),
    ]);
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    // Neither the old `[discord]` id (in QUIET) nor the discord plugin's
    // setting is read for a plugin that passes no app id.
    fs::write(
        &config,
        format!(
            "{text}{QUIET}\n[plugins.allowed]\nwatcher = [\"presence\"]\n\n[plugins.discord]\nclient_id = \"222\"\n"
        ),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    // A card while a window shows a thread, none without.
    fs::write(
        scripts.join("watcher.luau"),
        r#"--! permissions: presence
           local function draw(event)
             local windows, timed = 0, true
             for _, s in h7.sessions() do
               windows += s.attached_clients
               timed = timed and s.since_ms ~= nil
             end
             if windows > 0 then
               h7.presence.set({ details = event.kind, state = if timed then "timed" else "untimed" })
             else
               h7.presence.clear()
             end
           end
           h7.on("attached", draw)
           h7.on("detached", draw)"#,
    )
    .unwrap();
    let dir = server.folder("work", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    assert!(opened["session"]["since_ms"].is_u64(), "{opened}");
    until("the card", || activities(&log).len() == 1).await;
    // H7's own app: h7_discord::DEFAULT_CLIENT_ID.
    let first = log.lock().unwrap()[0].clone();
    assert_eq!(
        first,
        (0, json!({"v": 1, "client_id": "1582945260609474593"}))
    );
    assert_eq!(
        activities(&log)[0],
        json!({"details": "attached", "state": "timed"})
    );
    // Written in: it stays when its window leaves.
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;

    client
        .request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    until("the clear on detach", || activities(&log).len() == 2).await;
    assert_eq!(activities(&log)[1], Value::Null);

    client
        .request(json!({"type":"session.open","session_id":id,"cwd":""}))
        .await
        .unwrap();
    until("the card again", || activities(&log).len() == 3).await;
    assert_eq!(activities(&log)[2]["details"], "attached");

    // The window goes away without a word.
    drop(client);
    until("the clear on disconnect", || activities(&log).len() == 4).await;
    assert_eq!(activities(&log)[3], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_from_a_thread_no_window_shows_goes_to_every_window() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}{QUIET}")).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    // Its first card asks the user, from a thread no window shows now.
    fs::write(
        scripts.join("late.luau"),
        r#"--! permissions: presence
           h7.on("detached", function()
             h7.presence.set({ details = "Working", large_image = "h7" })
           end)"#,
    )
    .unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.detach","session_id":id}))
        .await
        .unwrap();
    let pick = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "pick" {
            break message;
        }
    };
    assert_eq!(
        pick["piece"]["title"],
        "Let the late plugin show what you do in H7 on your Discord profile?"
    );
    // About no session, so the window shows it whatever thread it shows.
    assert!(pick["session_id"].is_null(), "{pick}");
}
