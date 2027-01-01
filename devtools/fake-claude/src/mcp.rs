//! fake-claude as an MCP client: with `fake-claude.mcp-calls.json` in its
//! folder and a `--mcp-config`, it starts each stdio server of the config
//! at launch (as the real CLI does), says `initialize`, lists its tools,
//! makes the calls the file names, and writes one JSON line per answer to
//! `fake-claude.mcp.jsonl`: `{"server", "list": result}` and `{"server",
//! "call": name, "result": result}` (or `"error"` for a JSON-RPC error).
//!
//! The calls file is `[{"server": "h7", "name": "...", "arguments":
//! {...}}, ...]`; `"server"` defaults to `h7`. A server that cannot start
//! gives `{"server", "start_error"}`. Each server's stdin is closed once
//! its calls are done, so it exits; its stderr goes to
//! `fake-claude.mcp-<server>.stderr`. An HTTP server is not reached: it
//! gives `{"server", "start_error"}`.

use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// Runs the calls of `fake-claude.mcp-calls.json` against `config`'s
/// servers, if the file is there.
pub fn run(config: &Value) {
    let Ok(text) = std::fs::read_to_string("fake-claude.mcp-calls.json") else {
        return;
    };
    let calls: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
    let servers = config["mcpServers"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    for (name, server) in &servers {
        let mine: Vec<&Value> = (calls.iter())
            .filter(|c| c["server"].as_str().unwrap_or("h7") == name)
            .collect();
        serve(name, server, &mine);
    }
}

fn serve(name: &str, server: &Value, calls: &[&Value]) {
    // It speaks only stdio MCP: an HTTP server is named, not reached.
    if server["type"] == "http" {
        out(json!({"server": name, "start_error": "fake-claude speaks only stdio MCP"}));
        return;
    }
    let mut command = Command::new(server["command"].as_str().unwrap_or_default());
    for arg in server["args"].as_array().into_iter().flatten() {
        command.arg(arg.as_str().unwrap_or_default());
    }
    for (key, value) in server["env"].as_object().into_iter().flatten() {
        command.env(key, value.as_str().unwrap_or_default());
    }
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(
            std::fs::File::create(format!("fake-claude.mcp-{name}.stderr"))
                .map_or_else(|_| Stdio::null(), Stdio::from),
        )
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) => {
            out(json!({"server": name, "start_error": e.to_string()}));
            return;
        }
    };
    let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return;
    };
    let mut output = BufReader::new(output);
    let mut ask = move |id: u64, method: &str, params: Value| -> Value {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if writeln!(input, "{line}")
            .and_then(|()| input.flush())
            .is_err()
        {
            return json!({"error": "the server closed its input"});
        }
        let mut answer = String::new();
        loop {
            answer.clear();
            match output.read_line(&mut answer) {
                Ok(0) | Err(_) => return json!({"error": "the server closed its output"}),
                Ok(_) => {}
            }
            let Ok(answer) = serde_json::from_str::<Value>(&answer) else {
                continue;
            };
            if answer["id"] == id {
                return answer;
            }
        }
    };
    let init = ask(
        1,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "fake-claude", "version": "0"}}),
    );
    if init.get("result").is_none() {
        out(json!({"server": name, "initialize": init}));
    }
    let list = ask(2, "tools/list", json!({}));
    out(json!({"server": name, "list": list.get("result").or(list.get("error"))}));
    for (n, call) in calls.iter().enumerate() {
        let tool = call["name"].as_str().unwrap_or_default();
        let params =
            json!({"name": tool, "arguments": call.get("arguments").cloned().unwrap_or(json!({}))});
        let answer = ask(3 + n as u64, "tools/call", params);
        match answer.get("result") {
            Some(result) => out(json!({"server": name, "call": tool, "result": result})),
            None => out(json!({"server": name, "call": tool, "error": answer.get("error")})),
        }
    }
    // Its input closes: the server exits.
    drop(ask);
    let _ = child.wait();
}

fn out(line: Value) {
    let _ = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-claude.mcp.jsonl")
        .and_then(|mut file| writeln!(file, "{line}"));
}
