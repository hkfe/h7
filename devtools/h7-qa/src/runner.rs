//! Runs one scenario against a fresh server and says how it went.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use h7_client::{Client, HelloOpts, ServerError};
use h7_protocol::{ClientKind, transport};
use serde::Serialize;
use serde_json::{Value, json};

use crate::matcher;
use crate::scenario::{Scenario, Step};
use crate::spawn::{self, Bins, Sandbox};

/// How long a step waits when it does not say.
const WITHIN: Duration = Duration::from_secs(10);

/// How a scenario went.
#[derive(Debug, Serialize)]
pub struct Outcome {
    pub name: String,
    pub file: String,
    pub passed: bool,
    pub ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    /// The temp folder, kept for a look (`--keep`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Failure {
    /// 1-based; 0 is before the first step (setup) and after the last
    /// (`assert`).
    pub step: usize,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<Value>,
    /// The last messages the step's client got.
    pub got_last: Vec<Value>,
    /// The end of the server's log.
    pub log_last: Vec<String>,
}

pub struct Options {
    pub keep: bool,
}

/// One client: its connection and everything it got, with how far the
/// steps have matched.
struct Window {
    name: String,
    no_hello: bool,
    /// The only protocol its hello speaks; `None`: this build's range.
    protocol: Option<u32>,
    client: Option<Client>,
    seen: Vec<Value>,
    cursor: usize,
    /// The last id its requests used (from 1000, clear of the client's).
    next_id: u64,
}

struct Run<'a> {
    scenario: &'a Scenario,
    sandbox: Sandbox,
    windows: Vec<Window>,
    saved: BTreeMap<String, Value>,
}

/// Runs the scenario in `file`.
pub async fn run(file: &Path, bins: &Bins, options: &Options) -> Outcome {
    let begun = Instant::now();
    let display = file.display().to_string();
    let scenario = match Scenario::load(file) {
        Ok(scenario) => scenario,
        Err(why) => return failed(&display, &display, begun, 0, why),
    };
    let mut run = match Run::start(&scenario, file, bins).await {
        Ok(run) => run,
        Err(why) => return failed(&scenario.name, &display, begun, 0, why),
    };
    let failure = run.steps().await.err();
    let passed = failure.is_none();
    let kept = (options.keep && !passed).then(|| {
        run.sandbox.root.keep = true;
        run.sandbox.root.path.display().to_string()
    });
    Outcome {
        name: scenario.name.clone(),
        file: display,
        passed,
        ms: begun.elapsed().as_millis() as u64,
        failure,
        kept,
    }
}

fn failed(name: &str, file: &str, begun: Instant, step: usize, why: String) -> Outcome {
    Outcome {
        name: name.to_string(),
        file: file.to_string(),
        passed: false,
        ms: begun.elapsed().as_millis() as u64,
        failure: Some(Failure {
            step,
            why,
            expected: None,
            got_last: Vec::new(),
            log_last: Vec::new(),
        }),
        kept: None,
    }
}

impl<'a> Run<'a> {
    async fn start(scenario: &'a Scenario, file: &Path, bins: &Bins) -> Result<Run<'a>, String> {
        let mut sandbox = Sandbox::start(bins, |root| {
            spawn::setup(
                root,
                &bins.fake_claude,
                scenario.config.as_ref(),
                &scenario.env,
            )
        })?;
        let fixture = scenario.fake_claude.as_deref().unwrap_or("text.jsonl");
        let fixture = spawn::fixture(fixture, file)?;
        fs::copy(&fixture, sandbox.work.join("fake-claude.jsonl")).map_err(|e| e.to_string())?;
        for (id, name) in &scenario.chats {
            let path = spawn::fixture(name, file)?;
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            sandbox.store_chat(id, &text)?;
        }
        if !scenario.scripts.is_empty() {
            let dir = sandbox.home.join("scripts");
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            for (name, code) in &scenario.scripts {
                fs::write(dir.join(name), code).map_err(|e| e.to_string())?;
            }
        }
        // Started once its chats and scripts are there.
        sandbox.spawn()?;
        let mut saved = BTreeMap::new();
        saved.insert("WORK".into(), json!(sandbox.work.to_string_lossy()));
        saved.insert("HOME7".into(), json!(sandbox.home.to_string_lossy()));
        let windows = (scenario.clients.iter())
            .map(|name| {
                let spec = scenario.client.get(name).cloned().unwrap_or_default();
                Window {
                    name: name.clone(),
                    no_hello: spec.no_hello,
                    protocol: spec.protocol,
                    client: None,
                    seen: Vec::new(),
                    cursor: 0,
                    next_id: 1000,
                }
            })
            .collect();
        let mut run = Run {
            scenario,
            sandbox,
            windows,
            saved,
        };
        for i in 0..run.windows.len() {
            if let Err(why) = run.connect(i).await {
                let log = run.sandbox.log_tail(30).join("\n");
                return Err(format!("{why}\nthe server's log ends:\n{log}"));
            }
        }
        Ok(run)
    }

    /// Connects window `i` (again), with its hello.
    async fn connect(&mut self, i: usize) -> Result<(), String> {
        let endpoint = self.sandbox.endpoint.clone();
        let key = transport::server_key(&self.sandbox.home).map_err(|e| e.to_string())?;
        let window = &mut self.windows[i];
        window.client = None;
        window.cursor = window.seen.len();
        let mut client = Client::connect_within(&endpoint, WITHIN)
            .await
            .map_err(|e| format!("client {} cannot connect: {e}", window.name))?;
        client.set_wait(WITHIN);
        if !window.no_hello {
            let mut opts = HelloOpts::new("h7-qa", env!("CARGO_PKG_VERSION"))
                .kind(ClientKind::Qa)
                .label(&window.name);
            if let Some(protocol) = window.protocol {
                opts = opts.only(protocol);
            }
            opts.key = Some(key);
            client
                .hello(opts)
                .await
                .map_err(|e| format!("client {} hello: {e}", window.name))?;
        }
        window.client = Some(client);
        Ok(())
    }

    fn index(&self, name: &str) -> usize {
        (self.windows.iter())
            .position(|w| w.name == name)
            .unwrap_or_default()
    }

    async fn steps(&mut self) -> Result<(), Failure> {
        let scenario = self.scenario;
        for (i, step) in scenario.steps.iter().enumerate() {
            let n = i + 1;
            let at = self.index(scenario.client_of(step));
            if let Err((why, expected)) = self.step(step, at).await {
                return Err(self.fail(n, why, expected, at));
            }
        }
        // Whatever is still on its way counts for `never`.
        for at in 0..self.windows.len() {
            self.drain(at, Duration::from_millis(200)).await;
        }
        for never in &scenario.assert.never {
            let never =
                matcher::substitute(never, &self.saved).map_err(|e| self.fail(0, e, None, 0))?;
            for (at, window) in self.windows.iter().enumerate() {
                if let Some(bad) = window.seen.iter().find(|m| matcher::matches(&never, m)) {
                    let why = format!("client {} got what it never should: {bad}", window.name);
                    return Err(self.fail(0, why, Some(never.clone()), at));
                }
            }
        }
        Ok(())
    }

    async fn step(&mut self, step: &Step, at: usize) -> Result<(), (String, Option<Value>)> {
        let within = step.within_ms.map_or(WITHIN, Duration::from_millis);
        let plain = |why: String| -> (String, Option<Value>) { (why, None) };
        if let Some(ms) = step.sleep_ms {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        if step.restart_server {
            self.restart().await.map_err(plain)?;
        }
        if step.disconnect {
            self.windows[at].client = None;
        }
        if step.reconnect {
            self.connect(at).await.map_err(plain)?;
        }
        if let Some(line) = &step.send_raw {
            if let Ok(request) = serde_json::from_str::<Value>(line) {
                self.inside_work(&request).map_err(plain)?;
            }
            let line = format!("{}\n", line.trim_end_matches('\n'));
            let client = self.client(at).map_err(plain)?;
            client
                .send_line(&line)
                .await
                .map_err(|e| plain(e.to_string()))?;
        }
        let expect = match &step.expect {
            Some(expect) => Some(matcher::substitute(expect, &self.saved).map_err(plain)?),
            None => None,
        };
        let mut matched = None;
        if let Some(send) = &step.send {
            let send = matcher::substitute(send, &self.saved).map_err(plain)?;
            let reply = self.request(at, send, within).await.map_err(plain)?;
            let for_reply = expect.as_ref().is_some_and(is_reply_shape);
            match &expect {
                Some(want) if for_reply => {
                    if let Some(why) = matcher::mismatch(want, &reply) {
                        return Err((format!("the reply: {why}; got {reply}"), expect.clone()));
                    }
                }
                // Not waiting for an error: one is a failure, whatever
                // comes after it.
                _ if reply["type"] == "error" => {
                    return Err((format!("the request failed: {reply}"), None));
                }
                _ => {}
            }
            matched = Some(reply);
        }
        if let Some(want) = &expect
            && (step.send.is_none() || !is_reply_shape(want))
        {
            let found = self.expect(at, want, within).await;
            matched = Some(found.map_err(|why| (why, Some(want.clone())))?);
        }
        if step.expect_closed {
            self.expect_closed(at, within).await.map_err(plain)?;
        }
        if !step.expect_absent.is_empty() && matched.is_none() {
            return Err(plain("expect_absent: no message was matched".into()));
        }
        if let Some(message) = &matched {
            for path in &step.expect_absent {
                if let Some(there) = matcher::get(message, path) {
                    return Err((format!("{path} is there ({there}) and should not be"), None));
                }
            }
            for (name, path) in &step.save {
                let value = matcher::get(message, path)
                    .ok_or_else(|| plain(format!("nothing at {path} to save as {name}")))?;
                self.saved.insert(name.clone(), value.clone());
            }
        }
        Ok(())
    }

    fn client(&mut self, at: usize) -> Result<&mut Client, String> {
        let window = &mut self.windows[at];
        (window.client.as_mut()).ok_or_else(|| format!("client {} is not connected", window.name))
    }

    /// Sends a request with an id of its own and waits up to `within` for
    /// its reply (an error too), as the server sent it. Everything the
    /// client reads, the reply included, goes into what it has seen.
    async fn request(
        &mut self,
        at: usize,
        mut send: Value,
        within: Duration,
    ) -> Result<Value, String> {
        self.inside_work(&send)?;
        let window = &mut self.windows[at];
        window.next_id += 1;
        let id = window.next_id;
        send["id"] = json!(id);
        let Some(client) = window.client.as_mut() else {
            return Err(format!("client {} is not connected", window.name));
        };
        client.send(&send).await.map_err(|e| e.to_string())?;
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let message = match client.next_value_within(left).await {
                Ok(message) => message,
                Err(e) => return Err(format!("the request got no reply: {e}")),
            };
            window.seen.push(message.clone());
            let reply = match message["type"].as_str() {
                Some("ok" | "hello_ok") => message["id"] == json!(id),
                // One with no id answers a line the server could not read.
                Some("error") => message["id"] == json!(id) || message.get("id").is_none(),
                _ => false,
            };
            if reply {
                // What came before it stays for the steps after.
                return Ok(message);
            }
        }
    }

    /// Refuses a request whose `cwd` is outside `$WORK`: the server would
    /// open a thread there, and fake-claude writes its log in it.
    fn inside_work(&self, request: &Value) -> Result<(), String> {
        // An empty one (attaching by id) names no folder.
        if let Some(cwd) = request["cwd"].as_str()
            && !cwd.is_empty()
            && !Path::new(cwd).starts_with(&self.sandbox.work)
        {
            return Err(format!("cwd {cwd} is outside $WORK"));
        }
        Ok(())
    }

    /// Moves what the client has read, and what comes within `limit`,
    /// into what it has seen.
    async fn drain(&mut self, at: usize, limit: Duration) {
        let window = &mut self.windows[at];
        let Some(client) = window.client.as_mut() else {
            return;
        };
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() && client.queued().next().is_none() {
                return;
            }
            match client.next_value_within(left).await {
                Ok(message) => window.seen.push(message),
                Err(_) => return,
            }
        }
    }

    /// The next message of client `at` matching `want`, after what earlier
    /// steps matched.
    async fn expect(&mut self, at: usize, want: &Value, within: Duration) -> Result<Value, String> {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let window = &mut self.windows[at];
            let from = window.cursor;
            if let Some(offset) = window.seen[from..]
                .iter()
                .position(|m| matcher::matches(want, m))
            {
                window.cursor = from + offset + 1;
                return Ok(window.seen[from + offset].clone());
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(client) = window.client.as_mut() else {
                return Err(format!("client {} is not connected", window.name));
            };
            if left.is_zero() {
                return Err(format!("nothing matched within {} ms", within.as_millis()));
            }
            match client.next_value_within(left).await {
                Ok(message) => window.seen.push(message),
                Err(ServerError::TimedOut) => {
                    return Err(format!("nothing matched within {} ms", within.as_millis()));
                }
                Err(e) => return Err(format!("nothing matched: {e}")),
            }
        }
    }

    async fn expect_closed(&mut self, at: usize, within: Duration) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + within;
        let window = &mut self.windows[at];
        let Some(client) = window.client.as_mut() else {
            return Ok(());
        };
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match client.next_value_within(left).await {
                Ok(message) => window.seen.push(message),
                Err(ServerError::Closed | ServerError::Io(_)) => {
                    window.client = None;
                    return Ok(());
                }
                Err(e) => return Err(format!("the connection stayed open: {e}")),
            }
        }
    }

    /// Stops the server as `h7 stop` does, starts it again, and connects
    /// every client again.
    async fn restart(&mut self) -> Result<(), String> {
        for window in &mut self.windows {
            window.client = None;
        }
        let key = transport::server_key(&self.sandbox.home).map_err(|e| e.to_string())?;
        let mut stopper = Client::connect_within(&self.sandbox.endpoint, WITHIN)
            .await
            .map_err(|e| format!("cannot reach the server to stop it: {e}"))?;
        let mut opts = HelloOpts::new("h7-qa", env!("CARGO_PKG_VERSION")).kind(ClientKind::Qa);
        opts.key = Some(key);
        stopper.hello(opts).await.map_err(|e| e.to_string())?;
        let _ = stopper.request_value(json!({"type":"server.stop"})).await;
        drop(stopper);
        if !self.sandbox.wait_exit(WITHIN) {
            return Err("the server did not stop".into());
        }
        self.sandbox.spawn()?;
        for i in 0..self.windows.len() {
            self.connect(i).await?;
        }
        Ok(())
    }

    fn fail(&self, step: usize, why: String, expected: Option<Value>, at: usize) -> Failure {
        let seen = self
            .windows
            .get(at)
            .map(|w| w.seen.as_slice())
            .unwrap_or_default();
        let from = seen.len().saturating_sub(5);
        Failure {
            step,
            why,
            expected,
            got_last: seen[from..].to_vec(),
            log_last: self.sandbox.log_tail(30),
        }
    }
}

/// Whether an `expect` is about a reply: `ok`, `error`, `hello_ok`, or no
/// `type` at all.
fn is_reply_shape(expect: &Value) -> bool {
    match expect.get("type").and_then(Value::as_str) {
        None => true,
        Some(kind) => matches!(kind, "ok" | "error" | "hello_ok"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_ok_error_hello_ok_or_untyped() {
        assert!(is_reply_shape(&json!({"result":{}})));
        assert!(is_reply_shape(&json!({"type":"error"})));
        assert!(!is_reply_shape(&json!({"type":"event"})));
    }
}
