//! h7.run through a real server: a plugin runs a program from PATH (a
//! fake `gh`), with its arguments and input, and gets its output.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;

use serde_json::{Value, json};
use support::{Client, Server, fake_tools};

const RUNNER: &str = r#"--! permissions: run
--! run: gh
h7.command("gh", "Run gh", function(args, ctx)
  h7.run({ cmd = "gh", args = { "issue", "create", "--title", args }, input = "the body" },
    function(result, ctx)
      ctx.notify(result.error or (result.code .. "|" .. result.stdout .. "|" .. result.stderr))
    end)
end)"#;

async fn next_notice(client: &mut Client) -> String {
    loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "notice" {
            return message["piece"]["text"].as_str().unwrap().to_string();
        }
    }
}

async fn gh(client: &mut Client, dir: &std::path::Path, title: &str) {
    let request = json!({"type":"command.run","cwd":dir,"name":"gh","args":title});
    assert_eq!(
        client.request(request).await.unwrap()["handled"],
        Value::Bool(true)
    );
}

#[tokio::test]
async fn a_plugin_runs_an_allowed_program_with_no_shell() {
    let temp = tempfile::tempdir().unwrap();
    let bin = fake_tools(temp.path(), &["gh"]);
    let path = bin.to_string_lossy().into_owned();
    let server = Server::start_with(&[("PATH", &path)]);
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nrunner = [\"run:gh\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("runner.luau"), RUNNER).unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("fake-cli.json"),
        r#"{"gh issue create": {"stdout": "https://github.com/o/r/issues/7\n", "stderr": "note", "code": 0},
            "gh issue create --title fail": {"stderr": "HTTP 403", "code": 1}}"#,
    )
    .unwrap();
    let mut client = server.client().await;

    // Arguments are passed as they are: a shell would split or run these.
    gh(&mut client, &dir, "a & echo pwned; $(x)").await;
    assert_eq!(
        next_notice(&mut client).await,
        "0|https://github.com/o/r/issues/7\n|note"
    );
    let log = fs::read_to_string(dir.join("fake-cli.log")).unwrap();
    let line: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(line["cmd"], "gh");
    assert_eq!(
        line["args"],
        json!(["issue", "create", "--title", "a & echo pwned; $(x)"])
    );
    assert_eq!(line["input"], "the body");

    gh(&mut client, &dir, "fail").await;
    assert_eq!(next_notice(&mut client).await, "1||HTTP 403");
}

#[tokio::test]
async fn a_program_not_on_path_is_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let empty = temp.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let path = empty.to_string_lossy().into_owned();
    let server = Server::start_with(&[("PATH", &path)]);
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}[plugins.allowed]\nrunner = [\"run:gh\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("runner.luau"), RUNNER).unwrap();
    let mut client = server.client().await;
    gh(&mut client, server.temp.path(), "x").await;
    assert_eq!(
        next_notice(&mut client).await,
        "gh is not installed (not found on PATH)"
    );
}
