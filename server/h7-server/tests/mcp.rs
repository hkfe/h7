//! Plugin tools reach the agent over MCP, end to end (design spec 10.1):
//! a real server launches fake-claude with `--mcp-config`, fake-claude
//! starts `h7-server mcp` from it as an MCP client, and the shim reaches
//! the hub over the local pipe with the launch's token, which runs the
//! plugin's handler in its VM.
//!
//! H7 0.5.0 still refuses `[tools]` in a manifest for users, so these run
//! in a testkit build with `H7_TEST_SERVE_TOOLS=1`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

#[cfg(feature = "testkit")]
mod support;

#[cfg(feature = "testkit")]
mod testkit {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use super::support::{Client, Server};

    const MANIFEST: &str = r#"schema = 3
name = "echoer"
version = "0.5.0"
description = "Echoes for the MCP tests"

[services]
tools = "^2.0"

[load]
on = ["tool:echo", "tool:fail"]

[tools.echo]
description = "Says hi to who"
input = { type = "object", properties = { who = { type = "string" } } }

[tools.fail]
description = "Always fails"
"#;

    const INIT: &str = r#"--!strict
local Tools = h7:GetService("Tools")
Tools:Register({ Name = "echo", Handler = function(input, cx)
    return { Text = "hi " .. tostring(input.who) .. " in " .. cx.Session.Id }
end })
Tools:Register({ Name = "fail", Handler = function(input, cx)
    return { Error = "it broke" }
end })
"#;

    const CONSENT: &str = "[plugins.echoer]\nversion = \"0.5.0\"\n\
                           items = [\"tools\", \"tools(tools=echo)\", \"tools(tools=fail)\"]\n";

    fn server() -> Server {
        Server::start_prepared(&[("H7_TEST_SERVE_TOOLS", "1")], |home| {
            let dir = home.join("scripts").join("echoer");
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("plugin.toml"), MANIFEST).unwrap();
            fs::write(dir.join("src").join("init.luau"), INIT).unwrap();
            fs::write(home.join("consent.toml"), CONSENT).unwrap();
        })
    }

    /// A chat folder whose fake-claude makes `calls` once it starts.
    fn folder(server: &Server, name: &str, calls: Value) -> PathBuf {
        let dir = server.folder(name, "text.jsonl");
        fs::write(dir.join("fake-claude.mcp-calls.json"), calls.to_string()).unwrap();
        dir
    }

    /// Opens a thread in `dir` and sends a message, so its CLI starts: the
    /// thread's id.
    async fn start(client: &mut Client, dir: &Path) -> String {
        let opened = client
            .request(json!({"type":"session.open","cwd":dir}))
            .await
            .unwrap();
        let id = opened["session"]["session_id"].as_str().unwrap().to_owned();
        client
            .request(json!({"type":"session.send","session_id":id,"text":"hi"}))
            .await
            .unwrap();
        id
    }

    /// What the shim and the server said, for a failure.
    fn said(server: &Server, dir: &Path) -> String {
        let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
        let shim = fs::read_to_string(dir.join("fake-claude.mcp-h7.stderr")).unwrap_or_default();
        format!("shim: {shim}\nserver.log:\n{log}")
    }

    /// The first `n` lines fake-claude wrote of its MCP answers.
    fn answers(server: &Server, dir: &Path, n: usize) -> Vec<Value> {
        let file = dir.join("fake-claude.mcp.jsonl");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let lines: Vec<Value> = (fs::read_to_string(&file).unwrap_or_default().lines())
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            if lines.len() >= n {
                return lines;
            }
            assert!(
                Instant::now() < deadline,
                "fake-claude wrote {lines:?}, not {n} answers\n{}",
                said(server, dir)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The arguments fake-claude was launched with. It logs them only after
    /// its MCP calls, so this waits for the line.
    fn launch_args(dir: &Path) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let log = fs::read_to_string(dir.join("fake-claude.log")).unwrap_or_default();
            let first = log
                .lines()
                .next()
                .and_then(|l| serde_json::from_str(l).ok());
            match first {
                Some(args) => return args,
                None if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                None => panic!("fake-claude logged no launch"),
            }
        }
    }

    fn configs_left(server: &Server) -> Vec<PathBuf> {
        let dir = server.home.join("run").join("mcp");
        (fs::read_dir(dir).into_iter().flatten())
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect()
    }

    #[tokio::test]
    async fn testkit_the_agent_lists_and_calls_a_plugins_tools() {
        let server = server();
        let dir = folder(
            &server,
            "chat",
            json!([
                {"name": "echoer_echo", "arguments": {"who": "bo"}},
                {"name": "echoer_fail"},
                {"name": "nobody_here"},
            ]),
        );
        let mut client = server.client().await;
        let id = start(&mut client, &dir).await;
        let lines = answers(&server, &dir, 4);
        assert!(
            (lines[0]["list"]["tools"].as_array()).is_some_and(|t| !t.is_empty()),
            "{}",
            said(&server, &dir)
        );

        // Listed before the plugin loaded, with the manifest's schema.
        let tools = lines[0]["list"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["echoer_echo", "echoer_fail"]);
        assert_eq!(tools[0]["description"], "Says hi to who");
        assert_eq!(
            tools[0]["inputSchema"],
            json!({"type": "object", "properties": {"who": {"type": "string"}}})
        );
        assert_eq!(tools[1]["inputSchema"], json!({"type": "object"}));

        // The first call loads the plugin; its handler sees the thread
        // the token is for.
        assert_eq!(lines[1]["call"], "echoer_echo");
        assert_eq!(lines[1]["result"]["isError"], false);
        assert_eq!(
            lines[1]["result"]["content"][0]["text"],
            format!("hi bo in {id}")
        );
        assert_eq!(lines[2]["result"]["isError"], true);
        assert_eq!(lines[2]["result"]["content"][0]["text"], "it broke");
        // No such tool: a protocol error, not a result.
        assert_eq!(lines[3]["error"]["code"], -32602);

        // The launch had the config, Claude's tool search was off, and
        // the token never reached the CLI's command line.
        let args = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || launch_args(&dir))
                .await
                .unwrap()
        };
        let at = args.iter().position(|a| a == "--mcp-config").unwrap();
        assert!(args[at + 1].contains("run"));
        let config: Value = serde_json::from_str(
            &fs::read_to_string(dir.join("fake-claude.mcp-config.json")).unwrap(),
        )
        .unwrap();
        let token = config["mcpServers"]["h7"]["env"]["H7_MCP_TOKEN"]
            .as_str()
            .unwrap();
        assert_eq!(token.len(), 64);
        assert!(!args.iter().any(|a| a.contains(token)));
        assert_eq!(
            fs::read_to_string(dir.join("fake-claude.tool-search")).unwrap(),
            "false"
        );
        let log = fs::read_to_string(server.home.join("server.log")).unwrap_or_default();
        assert!(!log.contains(token), "the server log shows the token");

        // Closing the thread ends the launch: its config file goes.
        client
            .request(json!({"type":"session.close","session_id":id}))
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !configs_left(&server).is_empty() {
            assert!(Instant::now() < deadline, "{:?}", configs_left(&server));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn testkit_a_folder_that_turns_the_plugin_off_gets_no_h7_server() {
        let server = server();
        let dir = folder(&server, "off", json!([{"name": "echoer_echo"}]));
        fs::create_dir_all(dir.join(".h7")).unwrap();
        fs::write(
            dir.join(".h7").join("config.toml"),
            "[plugins]\ndisabled = [\"echoer\"]\n",
        )
        .unwrap();
        let mut client = server.client().await;
        start(&mut client, &dir).await;
        let args = tokio::task::spawn_blocking(move || (launch_args(&dir), dir));
        let (args, dir) = args.await.unwrap();
        assert!(!args.contains(&"--mcp-config".to_owned()));
        assert!(!dir.join("fake-claude.mcp.jsonl").exists());
        assert!(configs_left(&server).is_empty());
    }

    #[tokio::test]
    async fn testkit_a_made_up_token_is_refused_on_the_pipe() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let server = server();
        // A window says hello first: the server listens by then.
        drop(server.client().await);
        #[cfg(windows)]
        let pipe = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&server.endpoint)
            .unwrap();
        #[cfg(unix)]
        let pipe = tokio::net::UnixStream::connect(&server.endpoint)
            .await
            .unwrap();
        let (read, mut write) = tokio::io::split(pipe);
        write
            .write_all(b"{\"h7_mcp\":1,\"thread\":\"s1-1\",\"token\":\"0000\"}\n")
            .await
            .unwrap();
        let mut lines = BufReader::new(read).lines();
        let answer = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer, json!({"h7_mcp": 1, "ok": false}));
        // Then the server closes it.
        let next = tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await;
        assert!(matches!(next, Ok(Ok(None)) | Ok(Err(_))), "{next:?}");
    }
}
