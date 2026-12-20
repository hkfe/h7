//! Every process the server starts ends with it: the sessions' `claude`
//! and the headless calls of `h7.complete`, whether the server stops or is
//! killed. Counted from the system's process list.

#![cfg(windows)]
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// The running `fake-claude` processes whose parent is `parent`.
fn children(parent: u32) -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut count = 0;
    // SAFETY: a snapshot this function owns and closes, read with a
    // correctly sized entry.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if entry.th32ParentProcessID == parent && name.eq_ignore_ascii_case("fake-claude.exe") {
                count += 1;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    count
}

/// Waits until `parent` has `wanted` fake-claude children (at least, when
/// `at_least`), or fails.
fn wait_children(parent: u32, wanted: usize, at_least: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = children(parent);
        if now == wanted || (at_least && now > wanted) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{now} fake-claude processes of the server, wanted {wanted}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A server with a chat whose claude runs, and a plugin's model call that
/// hangs: two fake-claude processes of the server.
async fn busy_server() -> (Server, Client) {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!(
            "{text}[plugins]\ndisabled = [\"autotitle\"]\n[plugins.allowed]\nasker = [\"model\"]\n"
        ),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("asker.luau"),
        r#"--! permissions: model
           h7.command("ask", "Ask", function(args, ctx)
             h7.complete({ prompt = args }, function(answer, ctx) end)
           end)"#,
    )
    .unwrap();
    let dir = server.folder("chat", "text.jsonl");
    fs::write(
        dir.join("fake-claude.control.json"),
        r#"{"complete_hang":120}"#,
    )
    .unwrap();
    let mut client = server.client().await;
    let id = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap()["session"]["session_id"]
        .clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    let ask = json!({"type":"command.run","cwd":dir,"name":"ask","args":"name it"});
    assert_eq!(
        client.request(ask).await.unwrap()["handled"],
        Value::Bool(true)
    );
    wait_children(server.pid(), 2, true);
    (server, client)
}

#[tokio::test]
async fn a_killed_server_leaves_no_child_behind() {
    let (mut server, _client) = busy_server().await;
    let pid = server.pid();
    server.kill();
    wait_children(pid, 0, false);
}

#[tokio::test]
async fn a_stopped_server_leaves_no_child_behind() {
    let (mut server, mut client) = busy_server().await;
    let pid = server.pid();
    client.request(json!({"type":"server.stop"})).await.unwrap();
    assert!(server.wait_exit().success());
    wait_children(pid, 0, false);
}

#[tokio::test]
async fn closing_a_session_stops_its_claude() {
    let server = Server::start();
    let dir = server.folder("chat", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
        .await
        .unwrap();
    client.events_until("turn_ended").await;
    wait_children(server.pid(), 1, true);
    client
        .request(json!({"type":"session.close","session_id":id}))
        .await
        .unwrap();
    wait_children(server.pid(), 0, false);
}
