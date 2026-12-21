//! A plugin starts a thread on another coding agent
//! (`session:new_thread`) in the same folder, and lists the agents
//! (`h7.backends()`). The thread it starts from is left as it was.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

const SWITCHER: &str = r#"
h7.command("switch", "Switch backend", function(args, ctx)
  local result = ctx.session:new_thread({ backend = args, name = "app · " .. args })
  if result.error then
    ctx.notify("error: " .. result.error)
  else
    local made = h7.session(result.session_id)
    ctx.notify(result.session_id .. " " .. made:status().backend .. " " .. made:status().cwd)
  end
end)
h7.command("agents", "List backends", function(_, ctx)
  local ids = {}
  for _, b in h7.backends() do
    table.insert(ids, b.id .. "=" .. tostring(b.enabled))
  end
  ctx.notify(ctx.session:status().backend .. ": " .. table.concat(ids, " "))
end)
"#;

/// Claude Code by default; Codex turned on, run by fake-claude.
fn configure(server: &Server) {
    let path = server.home.join("config.toml");
    let existing = fs::read_to_string(&path).unwrap();
    let claude = (existing.lines())
        .find(|line| line.starts_with("claude ="))
        .unwrap();
    let program = claude.trim_start_matches("claude =").trim();
    fs::write(
        path,
        format!("{claude}\n[backends.codex]\nenabled = true\nprogram = {program}\n"),
    )
    .unwrap();
}

/// Runs `/name args` about `session`; the notice it shows.
async fn run(client: &mut Client, session: &Value, dir: &Path, name: &str, args: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let handled = client
            .request(
                json!({"type":"command.run","cwd":dir,"name":name,"args":args,
                            "session_id":session}),
            )
            .await
            .unwrap();
        if handled["handled"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "the script was not loaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.next_within(left).await.expect("a notice in time");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
}

async fn sessions(client: &mut Client) -> Vec<Value> {
    let listed = client
        .request(json!({"type":"sessions.list"}))
        .await
        .unwrap();
    listed["sessions"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_plugin_starts_a_thread_on_another_backend_in_the_same_folder() {
    let server = Server::start();
    configure(&server);
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("switcher.luau"), SWITCHER).unwrap();
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let source = opened["session"]["session_id"].clone();
    client
        .request(json!({"type":"session.set_mode","session_id":source,"mode":"plan"}))
        .await
        .unwrap();

    let listed = run(&mut client, &source, &dir, "agents", "").await;
    assert!(
        listed.starts_with("claude: claude=true") && listed.contains("codex=true"),
        "{listed}"
    );

    let made = run(&mut client, &source, &dir, "switch", "codex").await;
    let parts: Vec<&str> = made.splitn(3, ' ').collect();
    assert_eq!(parts.len(), 3, "{made}");
    let (id, backend, cwd) = (parts[0], parts[1], parts[2]);
    assert_eq!(backend, "codex");
    assert_eq!(Path::new(cwd), dir.as_path());
    assert_ne!(json!(id), source);

    // Both threads are held; the new one is named and keeps plan mode.
    let all = sessions(&mut client).await;
    let new = (all.iter()).find(|s| s["session_id"] == id).unwrap();
    assert_eq!(new["name"], "app · codex");
    assert_eq!(new["mode"], "plan");
    assert!(all.iter().any(|s| s["session_id"] == source), "{all:?}");

    // Unknown and turned-off backends come back as an error, and no thread.
    let unknown = run(&mut client, &source, &dir, "switch", "nope").await;
    assert_eq!(unknown, "error: Unknown backend 'nope'");
    let off = run(&mut client, &source, &dir, "switch", "gemini").await;
    assert!(
        off.starts_with("error: ") && off.contains("disabled"),
        "{off}"
    );
    assert_eq!(sessions(&mut client).await.len(), all.len());
}
