//! Runs one scenario against a fresh server and says how it went.

use std::collections::{BTreeMap, BTreeSet};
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

/// How long a connect waits for a starting server: as long as the real
/// client does, since a loaded Windows runner can take more than
/// [`WITHIN`] to start a fresh home.
pub(crate) const CONNECT: Duration = h7_client::WAIT;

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
    /// How long, after the last step, messages still on their way count.
    pub settle: Duration,
    /// For a golden capture: before each step that sends, and after the
    /// last, read until the clients are quiet (see [`QUIET`]), and mark
    /// where each step began in what they got. `settle` is not used.
    pub checkpoints: bool,
    /// For a golden capture: `motion.reduced` is on unless the scenario
    /// says, as in the TUI's render of it (`clients/tui/snap/golden.ts`).
    pub reduced_motion: bool,
    /// For a golden capture: every client says hello as the TUI does
    /// (kind `tui`, the TUI's capabilities: [`TUI_CAPS`]), so the server
    /// treats it as the window the TUI's render has.
    pub as_tui: bool,
}

/// The capabilities the TUI declares (`CAPS` in
/// `clients/tui/src/connection/declare.ts`): no request lanes.
pub const TUI_CAPS: &[&str] = &[
    "ui.screen",
    "ui.keys",
    "ui.list",
    "images",
    "errors.v2",
    "ui.form",
    "output.delta",
    "commands.claude",
    "update",
    "chips",
    "clipboard",
    "approvals.seen",
    "window.state",
];

/// A client that has had nothing for this long is quiet.
const QUIET: Duration = Duration::from_millis(300);
/// The longest a wait for quiet clients takes.
const QUIET_MOST: Duration = Duration::from_secs(10);

/// One client: its connection and everything it got, with how far the
/// steps have matched.
struct Window {
    name: String,
    no_hello: bool,
    /// The only protocol its hello speaks; `None`: this build's range.
    protocol: Option<u32>,
    /// The kind its hello says (`qa` unless the scenario says).
    kind: ClientKind,
    /// The capabilities its hello says; `None`: every one this build knows.
    caps: Option<&'static [&'static str]>,
    client: Option<Client>,
    seen: Vec<Value>,
    /// With checkpoints: each step that sent, and how much the client had
    /// seen when it began.
    marks: Vec<(usize, usize)>,
    cursor: usize,
    /// The last id its requests used (from 1000, clear of the client's).
    next_id: u64,
    /// The `session.detach` requests it sent: id and thread.
    detaches: Vec<(u64, String)>,
}

impl Window {
    /// Where in what it has seen, from `from` on, the reply to request
    /// `id` is. A `send_raw` line may have used the same id before.
    fn reply_index(&self, id: u64, from: usize) -> Option<usize> {
        let found = (self.seen.get(from..).unwrap_or_default().iter()).position(|m| {
            matches!(m["type"].as_str(), Some("ok" | "error" | "hello_ok")) && m["id"] == json!(id)
        });
        found.map(|i| from + i)
    }
}

struct Run<'a> {
    scenario: &'a Scenario,
    sandbox: Sandbox,
    windows: Vec<Window>,
    saved: BTreeMap<String, Value>,
    /// Requests sent with `as`: name to request id, and how much the
    /// client had seen when it was sent (its reply comes after).
    named: BTreeMap<String, (u64, usize)>,
    settle: Duration,
    checkpoints: bool,
}

/// What a scenario's clients got, for a golden capture.
pub struct Capture {
    pub outcome: Outcome,
    pub clients: Vec<Got>,
    /// `$WORK`, `$HOME7` and `$TEMP` (the sandbox), and the paths they
    /// stood for.
    pub paths: Vec<(&'static str, String)>,
    /// What H7 wrote to fake-claude (`fake-claude.log`) in `$WORK` and in
    /// each folder in it, by folder (`.`, `alpha`), sorted.
    pub claude_logs: Vec<(String, String)>,
    /// What fake-claude replays (`fake-claude.jsonl`) in the same folders.
    pub claude_fixtures: Vec<(String, String)>,
}

/// What one client got.
pub struct Got {
    pub name: String,
    /// Every message, in order.
    pub messages: Vec<Value>,
    /// Each step that sent (1-based) and the index in `messages` it
    /// began at (with `Options::checkpoints`).
    pub marks: Vec<(usize, usize)>,
}

/// Runs the scenario in `file`.
pub async fn run(file: &Path, bins: &Bins, options: &Options) -> Outcome {
    capture(file, bins, options).await.outcome
}

/// Runs the scenario in `file` and keeps what its clients got.
pub async fn capture(file: &Path, bins: &Bins, options: &Options) -> Capture {
    let begun = Instant::now();
    let display = file.display().to_string();
    let nothing = |outcome| Capture {
        outcome,
        clients: Vec::new(),
        paths: Vec::new(),
        claude_logs: Vec::new(),
        claude_fixtures: Vec::new(),
    };
    let scenario = match Scenario::load(file) {
        Ok(scenario) => scenario,
        Err(why) => return nothing(failed(&display, &display, begun, 0, why)),
    };
    let mut run = match Run::start(&scenario, file, bins, options).await {
        Ok(run) => run,
        Err(why) => return nothing(failed(&scenario.name, &display, begun, 0, why)),
    };
    let failure = run.steps().await.err();
    let passed = failure.is_none();
    let kept = (options.keep && !passed).then(|| {
        run.sandbox.root.keep = true;
        run.sandbox.root.path.display().to_string()
    });
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let paths = vec![
        ("$WORK", text(&run.sandbox.work)),
        ("$HOME7", text(&run.sandbox.home)),
        ("$TEMP", text(&run.sandbox.root.path)),
    ];
    let clients = (run.windows.iter_mut())
        .map(|w| Got {
            name: w.name.clone(),
            messages: std::mem::take(&mut w.seen),
            marks: std::mem::take(&mut w.marks),
        })
        .collect();
    let claude_logs = claude_files(&run.sandbox.work, "fake-claude.log");
    let claude_fixtures = claude_files(&run.sandbox.work, "fake-claude.jsonl");
    Capture {
        outcome: Outcome {
            name: scenario.name.clone(),
            file: display,
            passed,
            ms: begun.elapsed().as_millis() as u64,
            failure,
            kept,
        },
        clients,
        paths,
        claude_logs,
        claude_fixtures,
    }
}

/// Each file `name` (`fake-claude.log`) in `work` and in the folders in
/// it, by folder.
fn claude_files(work: &Path, name: &str) -> Vec<(String, String)> {
    let mut dirs = vec![(".".to_string(), work.to_path_buf())];
    for entry in fs::read_dir(work).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            dirs.push((
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            ));
        }
    }
    let mut out: Vec<(String, String)> = (dirs.into_iter())
        .filter_map(|(folder, dir)| Some((folder, fs::read_to_string(dir.join(name)).ok()?)))
        .collect();
    out.sort();
    out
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
    async fn start(
        scenario: &'a Scenario,
        file: &Path,
        bins: &Bins,
        options: &Options,
    ) -> Result<Run<'a>, String> {
        if let Some(key) = spawn::needs_testkit(&scenario.env)
            && !spawn::is_testkit(&bins.server)?
        {
            return Err(format!(
                "env sets {key}, which only a testkit server reads: build it with \
                 `cargo build -p h7-server --features testkit`"
            ));
        }
        let config = if options.reduced_motion {
            Some(with_reduced_motion(scenario.config.as_ref()))
        } else {
            scenario.config.clone()
        };
        let mut sandbox = Sandbox::start(bins, |root| {
            spawn::setup(root, &bins.fake_claude, config.as_ref(), &scenario.env)
        })?;
        if options.as_tui {
            as_tui(scenario)?;
        }
        let fixture = scenario.fake_claude.as_deref().unwrap_or("text.jsonl");
        let fixture = spawn::fixture(fixture, file)?;
        fs::copy(&fixture, sandbox.work.join("fake-claude.jsonl")).map_err(|e| e.to_string())?;
        for (name, repo) in &scenario.repos {
            let fixture = match &repo.fake_claude {
                Some(own) => spawn::fixture(own, file)?,
                None => fixture.clone(),
            };
            spawn::make_repo(&sandbox.work.join(name), &repo.branch, &fixture)?;
        }
        for (id, name) in &scenario.chats {
            let path = spawn::fixture(name, file)?;
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            sandbox.store_chat(id, &text)?;
        }
        if !scenario.scripts.is_empty() {
            let dir = sandbox.home.join("scripts");
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            for (name, code) in &scenario.scripts {
                let path = dir.join(name);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::write(path, code).map_err(|e| e.to_string())?;
            }
        }
        if scenario.trust_work {
            spawn::trust(&sandbox.home, &sandbox.work)?;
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
                    kind: (spec.kind).unwrap_or(if options.as_tui {
                        ClientKind::Tui
                    } else {
                        ClientKind::Qa
                    }),
                    caps: options.as_tui.then_some(TUI_CAPS),
                    client: None,
                    seen: Vec::new(),
                    marks: Vec::new(),
                    cursor: 0,
                    next_id: 1000,
                    detaches: Vec::new(),
                }
            })
            .collect();
        let mut run = Run {
            scenario,
            sandbox,
            windows,
            saved,
            named: BTreeMap::new(),
            settle: options.settle,
            checkpoints: options.checkpoints,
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
        let mut client = Client::connect_within(&endpoint, CONNECT)
            .await
            .map_err(|e| format!("client {} cannot connect: {e}", window.name))?;
        client.set_wait(WITHIN);
        if !window.no_hello {
            let mut opts = HelloOpts::new("h7-qa", env!("CARGO_PKG_VERSION"))
                .kind(window.kind)
                .label(&window.name);
            if let Some(protocol) = window.protocol {
                opts = opts.only(protocol);
            }
            if let (Some(caps), Some(declaration)) = (window.caps, &mut opts.declaration) {
                declaration.caps = caps.iter().map(|c| c.to_string()).collect();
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

    // `Failure` passes clippy's size limit only when serde_json maps are
    // B-trees: a workspace build has the `anthropic` SDK, which turns on
    // `preserve_order` (bigger maps). It is built once per failed run.
    #[allow(clippy::result_large_err)]
    async fn steps(&mut self) -> Result<(), Failure> {
        let scenario = self.scenario;
        for (i, step) in scenario.steps.iter().enumerate() {
            let n = i + 1;
            let at = self.index(scenario.client_of(step));
            let sends = step.send.is_some() || step.send_raw.is_some();
            if self.checkpoints && sends && !step.together {
                if let Err(why) = self.quiet().await {
                    return Err(self.fail(n, why, None, at));
                }
                for window in &mut self.windows {
                    window.marks.push((n, window.seen.len()));
                }
            }
            if let Err((why, expected)) = self.step(step, at).await {
                return Err(self.fail(n, why, expected, at));
            }
        }
        // Whatever is still on its way counts for `never`.
        if self.checkpoints {
            self.quiet()
                .await
                .map_err(|why| self.fail(0, why, None, 0))?;
        } else {
            for at in 0..self.windows.len() {
                self.drain(at, self.settle).await;
            }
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
                spawn::inside_work(&self.sandbox.work, &request).map_err(plain)?;
            }
            let line = format!("{}\n", line.trim_end_matches('\n'));
            let client = self.client(at).map_err(plain)?;
            client
                .send_line(&line)
                .await
                .map_err(|e| plain(e.to_string()))?;
        }
        let expect = match Scenario::expected(step) {
            Some(expect) => Some(matcher::substitute(&expect, &self.saved).map_err(plain)?),
            None => None,
        };
        let mut matched = None;
        if let (Some(send), Some(name)) = (&step.send, &step.send_as) {
            let send = matcher::substitute(send, &self.saved).map_err(plain)?;
            let from = self.windows[at].seen.len();
            let id = self.send_only(at, send).await.map_err(plain)?;
            self.named.insert(name.clone(), (id, from));
        } else if let Some(name) = &step.await_reply {
            let (id, from) = self.named[name];
            let (reply, index) = (self.reply_to(at, id, from, within).await).map_err(plain)?;
            match &expect {
                Some(want) => {
                    if let Some(why) = matcher::mismatch(want, &reply) {
                        return Err((format!("the reply: {why}; got {reply}"), expect.clone()));
                    }
                }
                None if reply["type"] == "error" => {
                    return Err((format!("the request failed: {reply}"), None));
                }
                None => {}
            }
            if let Some(other) = &step.before {
                let (other_id, other_from) = self.named[other];
                if let Some(first) = self.windows[at].reply_index(other_id, other_from)
                    && first < index
                {
                    return Err(plain(format!("the reply to {other} came first")));
                }
            }
            matched = Some(reply);
        } else if let Some(send) = &step.send {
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
            && step.await_reply.is_none()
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
        spawn::inside_work(&self.sandbox.work, &send)?;
        let window = &mut self.windows[at];
        window.next_id += 1;
        let id = window.next_id;
        send["id"] = json!(id);
        if send["type"] == "session.detach"
            && let Some(thread) = send["session_id"].as_str()
        {
            window.detaches.push((id, thread.into()));
        }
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

    /// Sends a request with an id of its own and returns the id, without
    /// waiting for its reply.
    async fn send_only(&mut self, at: usize, mut send: Value) -> Result<u64, String> {
        spawn::inside_work(&self.sandbox.work, &send)?;
        let window = &mut self.windows[at];
        window.next_id += 1;
        let id = window.next_id;
        send["id"] = json!(id);
        if send["type"] == "session.detach"
            && let Some(thread) = send["session_id"].as_str()
        {
            window.detaches.push((id, thread.into()));
        }
        let Some(client) = window.client.as_mut() else {
            return Err(format!("client {} is not connected", window.name));
        };
        client.send(&send).await.map_err(|e| e.to_string())?;
        Ok(id)
    }

    /// The reply to request `id` and where it is in what client `at` has
    /// seen: already read, or read within `within`.
    async fn reply_to(
        &mut self,
        at: usize,
        id: u64,
        from: usize,
        within: Duration,
    ) -> Result<(Value, usize), String> {
        let deadline = tokio::time::Instant::now() + within;
        let window = &mut self.windows[at];
        loop {
            if let Some(index) = window.reply_index(id, from) {
                return Ok((window.seen[index].clone(), index));
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let Some(client) = window.client.as_mut() else {
                return Err(format!("client {} is not connected", window.name));
            };
            match client.next_value_within(left).await {
                Ok(message) => window.seen.push(message),
                Err(e) => return Err(format!("the request got no reply: {e}")),
            }
        }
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

    /// Reads what every client gets until none has had a message for
    /// [`QUIET`] (see [`quiet`]).
    async fn quiet(&mut self) -> Result<(), String> {
        quiet(&mut self.windows, QUIET, QUIET_MOST).await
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

/// Refuses a client the TUI could not be: one with no hello, an older
/// protocol, or a kind other than `tui`. A golden capture's clients are the
/// TUI's windows: the server counts only windows among a thread's
/// `attached_clients`, and gives only a window its start-up warnings.
fn as_tui(scenario: &Scenario) -> Result<(), String> {
    for (name, spec) in &scenario.client {
        if spec.no_hello || spec.protocol.is_some() {
            return Err(format!(
                "client.{name}: a golden capture's client says hello as the TUI does"
            ));
        }
        if spec.kind.is_some_and(|kind| kind != ClientKind::Tui) {
            return Err(format!(
                "client.{name}: a golden capture's client is a TUI window (kind tui)"
            ));
        }
    }
    Ok(())
}

/// `config` with `motion.reduced = true` unless it sets `motion.reduced`.
fn with_reduced_motion(config: Option<&toml::Table>) -> toml::Table {
    let mut config = config.cloned().unwrap_or_default();
    let motion = (config.entry("motion")).or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(motion) = motion {
        motion
            .entry("reduced")
            .or_insert(toml::Value::Boolean(true));
    }
    config
}

/// Reads what every connected client gets until, for one window of
/// `quiet` they all share, none got anything and each client's thread
/// list has caught up (see [`behind`]); an error when they are not quiet
/// within `most`, or when a connection fails. Each window reads every
/// client to its end: what came to one while another was read is waiting
/// by then, and is read before the window counts as quiet.
async fn quiet(windows: &mut [Window], quiet: Duration, most: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + most;
    loop {
        let end = tokio::time::Instant::now() + quiet;
        let mut got = false;
        for window in windows.iter_mut() {
            let Some(client) = window.client.as_mut() else {
                continue;
            };
            loop {
                // At least a moment, to take a line already there.
                let left = (end.saturating_duration_since(tokio::time::Instant::now()))
                    .max(Duration::from_millis(5));
                match client.next_value_within(left).await {
                    Ok(message) => {
                        window.seen.push(message);
                        got = true;
                    }
                    Err(ServerError::TimedOut) => break,
                    Err(e) => return Err(format!("client {}: {e}", window.name)),
                }
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
        }
        // The thread list comes on its own, after the change (`COALESCE`
        // and a write of threads.json in the hub): it may come after a
        // quiet window, and would land in the next step.
        let lagging = (windows.iter())
            .filter(|w| w.client.is_some())
            .find_map(|w| {
                behind(&w.seen, &w.detaches).map(|why| format!("client {}: {why}", w.name))
            });
        if !got && lagging.is_none() {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(match lagging {
                Some(why) if !got => format!(
                    "the thread list did not catch up within {} ms: {why}",
                    most.as_millis()
                ),
                _ => format!(
                    "the clients were not quiet for {} ms within {} ms",
                    quiet.as_millis(),
                    most.as_millis()
                ),
            });
        }
    }
}

/// Why the thread list a client was told of (`sessions_changed`) is behind
/// the rest of what it got, or `None`: a thread record it got elsewhere (a
/// reply's `result.session`, a `session_updated`) is newer than the list's,
/// or a thread a message names (its `session_id`, an `open_session`
/// action's `arg`) is not in the list and was not removed. A window that
/// opens another thread leaves the one it was on, which raises that
/// thread's `rev` (or ends it) after the window stopped hearing of it: the
/// list must then show the old thread newer than anything the window knew
/// of it when the reply came, or removed. So must a thread the window
/// detached from (`detaches`: the `session.detach` requests it sent, id
/// and thread). A thread closed under the window (`ended`, as
/// `session.close` ends it) must be removed. Every change to a record
/// raises its `rev` and goes to every client in a `sessions_changed`
/// (`update` in the hub), so the list does catch up.
fn behind<'a>(seen: &'a [Value], detaches: &[(u64, String)]) -> Option<String> {
    let mut listed: BTreeMap<&str, u64> = BTreeMap::new();
    let mut removed: BTreeSet<&str> = BTreeSet::new();
    let mut newest: BTreeMap<&str, u64> = BTreeMap::new();
    let mut named: BTreeSet<&str> = BTreeSet::new();
    // The thread the last attach reply (`session.open`, `session.new`)
    // put the window on.
    let mut on: Option<&str> = None;
    // Threads closed under the window: only `removed` lists them.
    let mut closed: BTreeSet<&str> = BTreeSet::new();
    let rev = |record: &Value| record["rev"].as_u64().unwrap_or_default();
    for message in seen {
        if message["type"] == "sessions_changed" {
            for record in message["sessions"].as_array().into_iter().flatten() {
                if let Some(id) = record["session_id"].as_str() {
                    let have = listed.entry(id).or_default();
                    *have = (*have).max(rev(record));
                }
            }
            for id in message["removed"].as_array().into_iter().flatten() {
                removed.extend(id.as_str());
            }
            continue;
        }
        let result = &message["result"];
        let mut leave = |left: &'a str| {
            let known = (newest.get(left).copied().unwrap_or_default())
                .max(listed.get(left).copied().unwrap_or_default());
            newest.insert(left, known + 1);
        };
        // An attach reply carries the thread's `seq` with its record.
        if let Some(id) = result["session"]["session_id"].as_str()
            && result.get("seq").is_some()
        {
            if let Some(left) = on.filter(|&before| before != id) {
                leave(left);
            }
            on = Some(id);
        }
        // A detach reply: the window left the thread it was on.
        if message["type"] == "ok"
            && let Some(left) = on
            && (detaches.iter()).any(|(id, thread)| message["id"] == json!(id) && thread == left)
        {
            leave(left);
            on = None;
        }
        if message["event"]["kind"] == "ended"
            && message["event"]["reason"] == "the thread was closed"
            && let Some(id) = message["session_id"].as_str()
        {
            closed.insert(id);
        }
        let records = [&result["session"], &message["event"]["session"]];
        for record in records {
            if let Some(id) = record["session_id"].as_str() {
                let have = newest.entry(id).or_default();
                *have = (*have).max(rev(record));
            }
        }
        named.extend(message["session_id"].as_str());
        let piece = &message["piece"];
        if piece["kind"] == "action" && piece["name"] == "open_session" {
            named.extend(piece["arg"].as_str());
        }
    }
    named.extend(newest.keys());
    named.into_iter().find_map(|id| {
        if removed.contains(id) {
            return None;
        }
        if closed.contains(id) {
            return Some(format!(
                "thread {id} was closed and is not removed from its list"
            ));
        }
        let Some(&have) = listed.get(id) else {
            return Some(format!("thread {id} is not in its thread list"));
        };
        let want = newest.get(id).copied().unwrap_or_default();
        (have < want).then(|| format!("thread {id} is at rev {have} in its list, not {want}"))
    })
}

/// Whether an `expect` is about a reply: `ok`, `error`, `hello_ok`, or no
/// `type` at all.
pub(crate) fn is_reply_shape(expect: &Value) -> bool {
    match expect.get("type").and_then(Value::as_str) {
        None => true,
        Some(kind) => matches!(kind, "ok" | "error" | "hello_ok"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn window(name: &str) -> (Window, tokio::io::DuplexStream) {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let window = Window {
            name: name.into(),
            no_hello: true,
            protocol: None,
            kind: ClientKind::Qa,
            caps: None,
            client: Some(Client::over(Box::new(ours))),
            seen: Vec::new(),
            marks: Vec::new(),
            cursor: 0,
            next_id: 1000,
            detaches: Vec::new(),
        };
        (window, theirs)
    }

    async fn say(to: &mut tokio::io::DuplexStream, n: u64) {
        use tokio::io::AsyncWriteExt;
        let line = format!("{}\n", json!({"type":"event","seq":n}));
        to.write_all(line.as_bytes()).await.unwrap_or_default();
    }

    #[tokio::test]
    async fn quiet_clients_share_one_window() {
        let (a, mut to_a) = window("a");
        let (b, mut to_b) = window("b");
        let mut windows = vec![a, b];
        say(&mut to_b, 1).await;
        // `a` gets one while `b` is being read: it is read before the
        // clients count as quiet.
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(450)).await;
            say(&mut to_a, 2).await;
            to_a
        });
        let begun = std::time::Instant::now();
        quiet(
            &mut windows,
            Duration::from_millis(300),
            Duration::from_secs(5),
        )
        .await
        .unwrap_or_else(|e| panic!("{e}"));
        let took = begun.elapsed();
        assert_eq!(windows[1].seen.len(), 1);
        if took > Duration::from_millis(450) {
            assert_eq!(
                windows[0].seen.len(),
                1,
                "a's message came at 450 ms, quiet at {took:?}"
            );
        }
        drop((late.await, to_b));
    }

    #[tokio::test]
    async fn clients_never_quiet_and_a_closed_one_are_errors() {
        let (a, mut to_a) = window("a");
        let mut windows = vec![a];
        let chatty = tokio::spawn(async move {
            // Far more often than the quiet window, for longer than the
            // most it waits.
            for n in 0..400 {
                say(&mut to_a, n).await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let why = quiet(
            &mut windows,
            Duration::from_millis(100),
            Duration::from_millis(300),
        )
        .await
        .unwrap_err();
        assert!(why.contains("not quiet"), "{why}");
        chatty.abort();
        let (b, to_b) = window("b");
        drop(to_b);
        let mut windows = vec![b];
        let why = quiet(
            &mut windows,
            Duration::from_millis(100),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
        assert!(why.starts_with("client b:"), "{why}");
    }

    async fn send(to: &mut tokio::io::DuplexStream, message: Value) {
        use tokio::io::AsyncWriteExt;
        let line = format!("{message}\n");
        to.write_all(line.as_bytes()).await.unwrap_or_default();
    }

    fn changed(id: &str, rev: u64) -> Value {
        json!({"type":"sessions_changed","full":false,"removed":[],
            "sessions":[{"session_id":id,"rev":rev}]})
    }

    #[tokio::test]
    async fn quiet_waits_for_a_thread_list_that_comes_late() {
        let (a, mut to_a) = window("a");
        let mut windows = vec![a];
        // The reply to a `session.open` names the thread at rev 2; the
        // thread list says so only after a whole quiet window (the first
        // window reads the reply, the second has nothing).
        send(&mut to_a, changed("s1-1", 1)).await;
        send(
            &mut to_a,
            json!({"type":"ok","id":1,"result":{"session":{"session_id":"s1-1","rev":2}}}),
        )
        .await;
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            send(&mut to_a, changed("s1-1", 2)).await;
            // A forked thread, named by an action only.
            send(
                &mut to_a,
                json!({"type":"ui","session_id":"s1-1",
                    "piece":{"kind":"action","name":"open_session","arg":"s1-2"}}),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(700)).await;
            send(&mut to_a, changed("s1-2", 1)).await;
            to_a
        });
        quiet(
            &mut windows,
            Duration::from_millis(300),
            Duration::from_secs(5),
        )
        .await
        .unwrap_or_else(|e| panic!("{e}"));
        let lists = (windows[0].seen.iter())
            .filter(|m| m["type"] == "sessions_changed")
            .count();
        assert_eq!(lists, 3, "{:?}", windows[0].seen);
        assert_eq!(behind(&windows[0].seen, &[]), None);
        drop(late.await);
    }

    #[tokio::test]
    async fn a_thread_list_that_never_catches_up_is_an_error() {
        let (a, mut to_a) = window("a");
        let mut windows = vec![a];
        send(
            &mut to_a,
            json!({"type":"event","session_id":"s1-1","seq":1,
                "event":{"kind":"session_updated","session":{"session_id":"s1-1","rev":1}}}),
        )
        .await;
        let why = quiet(
            &mut windows,
            Duration::from_millis(100),
            Duration::from_millis(400),
        )
        .await
        .unwrap_err();
        assert!(why.contains("did not catch up"), "{why}");
        assert!(why.contains("s1-1 is not in"), "{why}");
        drop(to_a);
    }

    #[test]
    fn a_removed_or_newer_listed_thread_is_not_behind() {
        let mut seen = vec![
            json!({"type":"ok","result":{"session":{"session_id":"s1-1","rev":3}}}),
            changed("s1-1", 4),
            json!({"type":"event","session_id":"s1-2","seq":1}),
        ];
        assert!(behind(&seen, &[]).is_some_and(|why| why.contains("s1-2")));
        seen.push(json!({"type":"sessions_changed","full":false,"sessions":[],"removed":["s1-2"]}));
        assert_eq!(behind(&seen, &[]), None);
        seen.push(json!({"type":"event","session_id":"s1-1","seq":2,
            "event":{"kind":"session_updated","session":{"session_id":"s1-1","rev":5}}}));
        assert!(behind(&seen, &[]).is_some_and(|why| why.contains("rev 4")));
    }

    #[test]
    fn a_window_waits_for_the_thread_it_left() {
        let open = |id: &str, rev: u64| {
            json!({"type":"ok","result":{"session":{"session_id":id,"rev":rev},
                "transcript":[],"more":false,"seq":0}})
        };
        let mut seen = vec![
            open("s1-1", 2),
            changed("s1-1", 2),
            open("s1-2", 1),
            changed("s1-2", 1),
        ];
        assert!(
            behind(&seen, &[])
                .is_some_and(|why| why.contains("s1-1 is at rev 2") && why.contains("not 3"))
        );
        seen.push(changed("s1-1", 3));
        assert_eq!(behind(&seen, &[]), None);
        // An empty thread the window left ends: it is removed instead.
        seen.push(open("s1-3", 1));
        seen.push(changed("s1-3", 1));
        assert!(behind(&seen, &[]).is_some_and(|why| why.contains("s1-2")));
        seen.push(json!({"type":"sessions_changed","full":false,"sessions":[],"removed":["s1-2"]}));
        assert_eq!(behind(&seen, &[]), None);
        // Opening the same thread again leaves nothing.
        seen.push(open("s1-3", 2));
        seen.push(changed("s1-3", 2));
        assert_eq!(behind(&seen, &[]), None);
        // Detaching leaves the thread too; another request's reply does not.
        let detaches = [(1001, "s1-3".to_string())];
        seen.push(json!({"type":"ok","id":1000,"result":{}}));
        assert_eq!(behind(&seen, &detaches), None);
        seen.push(json!({"type":"ok","id":1001,"result":{}}));
        assert!(
            behind(&seen, &detaches)
                .is_some_and(|why| why.contains("s1-3 is at rev 2") && why.contains("not 3"))
        );
        seen.push(changed("s1-3", 3));
        assert_eq!(behind(&seen, &detaches), None);
        // A thread closed under the window must leave the list.
        seen.push(open("s1-4", 1));
        seen.push(changed("s1-4", 1));
        seen.push(changed("s1-3", 4));
        seen.push(json!({"type":"event","session_id":"s1-4","seq":1,
            "event":{"kind":"ended","reason":"the thread was closed"}}));
        assert!(behind(&seen, &detaches).is_some_and(|why| why.contains("s1-4 was closed")));
        seen.push(json!({"type":"sessions_changed","full":false,"sessions":[],"removed":["s1-4"]}));
        assert_eq!(behind(&seen, &detaches), None);
    }

    #[test]
    fn a_golden_client_is_a_tui_window_with_the_tuis_caps() {
        let scenario = |client: &str| {
            Scenario::parse(&format!("name = \"x\"\nclients = [\"a\"]\n{client}")).unwrap()
        };
        assert!(as_tui(&scenario("")).is_ok());
        assert!(as_tui(&scenario("[client.a]\nkind = \"tui\"\n")).is_ok());
        for refused in [
            "[client.a]\nkind = \"qa\"\n",
            "[client.a]\nno_hello = true\n",
            "[client.a]\nprotocol = 6\n",
        ] {
            assert!(as_tui(&scenario(refused)).is_err(), "{refused}");
        }
        // The same list as the TUI's `CAPS`.
        let declare = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../clients/tui/src/connection/declare.ts");
        let text = fs::read_to_string(declare).unwrap();
        let line = (text.lines())
            .find_map(|l| l.strip_prefix("export const CAPS = "))
            .unwrap();
        let caps: Vec<String> = serde_json::from_str(line).unwrap();
        assert_eq!(caps, TUI_CAPS);
    }

    #[test]
    fn a_golden_capture_reduces_motion_unless_the_scenario_says() {
        let table = |text: &str| text.parse::<toml::Table>().unwrap();
        assert_eq!(
            with_reduced_motion(None),
            table("[motion]\nreduced = true\n")
        );
        assert_eq!(
            with_reduced_motion(Some(&table(
                "[motion]\nfps = 30\n[plugins.status]\nx = 1\n"
            ))),
            table("[motion]\nfps = 30\nreduced = true\n[plugins.status]\nx = 1\n")
        );
        let theirs = table("[motion]\nreduced = false\n");
        assert_eq!(with_reduced_motion(Some(&theirs)), theirs);
    }

    #[test]
    fn replies_are_ok_error_hello_ok_or_untyped() {
        assert!(is_reply_shape(&json!({"result":{}})));
        assert!(is_reply_shape(&json!({"type":"error"})));
        assert!(!is_reply_shape(&json!({"type":"event"})));
    }
}
