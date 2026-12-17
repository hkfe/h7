//! The `presence` permission through a real server, against a fake
//! Discord pipe or socket of the test's own. Never a real Discord.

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
fn fake_discord() -> (PathBuf, Log) {
    let name = format!("h7-test-server-discord-{}", std::process::id());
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
    let (at, log) = fake_discord();
    // Let the fake listen before the server looks for it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut server = Server::start_with(&[("H7_DISCORD_IPC", &at.to_string_lossy())]);
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins]\ndisabled = [\"motion\", \"themes\", \"status\", \"agents\", \"thinking\", \"git\", \"chats\", \"models\", \"working\", \"saver\", \"autotitle\"]\n\n[discord]\nclient_id = \"999\"\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("shower.luau"),
        r#"--! permissions: presence
           h7.command("show", "Show", function(args, ctx)
             h7.presence.set({ details = args, state = "Working", large_image = "h7" })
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
