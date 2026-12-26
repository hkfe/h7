//! A stand-in for `claude` in tests. Everything is in its working folder
//! (the chat's folder): it replays the stdout lines of `fake-claude.jsonl`,
//! appends its arguments and every stdin line to `fake-claude.log`, and
//! exits with the code in `fake-claude.exit` (default 0). Its `init` line
//! reports the `--permission-mode` it was launched with, as `claude` does.
//! On every launch, in every mode but `--help`, it first appends its pid and a newline
//! to `fake-claude.pid` (if it can). With `ENABLE_TOOL_SEARCH` in its
//! environment it writes the value to `fake-claude.tool-search`.
//!
//! `fake-claude.chaos.json` in the same folder can change the replay.
//! For example, `{"exit_after_lines":7,"code":137}` exits with 137 after
//! seven lines. All fields are optional integers. Bad JSON, unknown keys
//! and wrong types give an error on stderr and exit 2.
//!
//! Lines replayed from `fake-claude.jsonl` start at 1 (the `init` line
//! counts). Extra garbage and replies to H7 don't count. Actions on the
//! same line run in this order until one ends the process.
//!
//! - `line_delay_ms` sleeps that many milliseconds before each replayed line.
//! - `truncate_line` writes just the first half of that line's bytes, without
//!   a newline, then exits with `code` (0 to 255, default 1).
//! - `garbage_after_lines` adds one line of invalid UTF-8 and a lone `{`
//!   after that many lines.
//! - `pause_after_lines` creates `fake-claude.reached` after that many lines
//!   and checks every 10 ms for `fake-claude.go` before going on; then it
//!   removes both.
//! - `abort_after_lines` crashes without cleanup after that many lines.
//! - `exit_after_lines` flushes stdout and exits with `code` (default 1)
//!   after that many lines.
//!
//! With `fake-claude.exit` present it exits as soon as the script is done
//! (like a crash); otherwise it waits for stdin to close.
//!
//! When its input ends it logs `"exit"`; with `fake-claude.linger` present
//! (milliseconds) it waits that long first, like a CLI that takes a moment
//! to finish writing its chat.
//!
//! With `fake-claude.log-env` present (variable names, one a line) it logs
//! `{"env": {name: value or null}}` after its arguments: the environment
//! H7 launched it in.
//!
//! `--help` prints the flags it takes; with a `<its name>.help-exit` file
//! next to its executable (such as `later-claude.help-exit`) it then exits
//! with the code in that file, like a `claude` whose `--help` fails. With
//! a `<its name>.no-mcp` file there it leaves `--mcp-config` out, like an
//! older `claude`. With a `<its name>.help-delay` file (milliseconds) it
//! waits that long before it answers, like a slow `claude`.
//!
//! With `fake-claude.stall` present it never reads stdin (like a hung
//! `claude`), and exits after 30 seconds.
//!
//! It waits for input where the real CLI does: before the first line and
//! after each `result` line it reads one user message, and after each
//! `control_request` it reads until a `control_response`. Control requests
//! in a row (parallel tool calls) are all sent first, then one
//! `control_response` is read for each. A malformed response exits 2.
//! Control requests H7 sends (initialize, interrupt, set_model, ...)
//! are answered with success.
//!
//! Its `--help` also lists `--forward-subagent-text` when
//! `FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT=1`, and the names of the `CLAUDE*`
//! variables it was given (as `--env-<name>` options). Other launches write
//! those names, one per line, to `fake-claude.env`. With
//! `FAKE_CLAUDE_HELP_DELAY_MS=<n>` its `--help` waits that long before it
//! answers, and with `FAKE_CLAUDE_HELP_FAILS=1` it prints its help and
//! then exits with status 1. With `FAKE_CLAUDE_HELP_LOG=<file>` each
//! `--help` adds a line to that file once it has answered: the name it
//! runs as (`old-claude` for a copy by that name).
//!
//! With `fake-claude.steer` in the folder it takes messages in the middle
//! of a turn as Claude Code 2.1.358 does (recorded: h7-claude's `steer*`
//! fixtures): it says `msg_lifecycle_v1` in its `init` line, and tells what
//! becomes of each user line that has a `uuid` with `command_lifecycle`
//! lines. One read while a request waits for its answer is `queued`, then
//! `started` in the same turn once that is answered; an `interrupt` with
//! `cancel_queued` before that has it `cancelled`, a plain one leaves it
//! for a turn of its own, as does a turn that ends first. Without the file
//! the `init` line does not say so, whatever the script has.
//!
//! With `--mcp-config <file>` it reads the file as the real CLI does: one
//! that is missing, or not JSON with an `mcpServers` object, exits 1 with
//! the reason on stderr. A good one is copied, parsed, to
//! `fake-claude.mcp-config.json`. With `fake-claude.mcp-calls.json` there
//! too, it then talks to the config's servers as an MCP client (see
//! `mcp.rs`) and writes their answers to `fake-claude.mcp.jsonl`.
//!
//! With `--fork-session` its `init` line reports the `--resume` id plus
//! `-fork` as the chat's id. `--resume-session-at` is refused as an unknown
//! option unless `FAKE_CLAUDE_FORK_AT=1` or `fake-claude.fork-at` is in the
//! folder it runs in (a version manager that picks a `claude` by folder),
//! and always by a copy named `old-claude` (an older CLI a test switches
//! to). Asked `--help`, it appends its file name to the file
//! `FAKE_CLAUDE_HELP_LOG` names, if set.
//!
//! With `CLAUDE_CONFIG_DIR` set it keeps the chat as the real CLI does, in
//! `$CLAUDE_CONFIG_DIR/projects/<folder>/<chat id>.jsonl`: each user
//! message and each assistant line it replays, so H7's history (and
//! `Chat:Transcript`) reads it. Without the variable, or with
//! `fake-claude.no-store` in the folder (a CLI that has not written the
//! chat yet), it writes none.
//!
//! `fake-claude.control.json` changes more of what it does. All fields are
//! optional; it is read each time it is needed:
//!
//! - `models`, `refuse`: how control requests are answered (see
//!   `answer_control`).
//! - `chat_ids`: `true` gives each chat an id of its own. The `init` line
//!   reports the `--resume` id if there is one, else a new one:
//!   `fake-claude-chat` for the first launch in the folder without
//!   `--resume`, then `fake-claude-chat-2`, `-3` and so on
//!   (`fake-claude.chats` keeps the count). Without it, the id is the
//!   script's own, always the same. `--fork-session` works as above.
//! - `limit_turns`: how many turns from now on end as at a usage limit,
//!   in place of the script's turn, which waits for the next message. Each
//!   one takes 1 off the number in the file, so it holds over processes,
//!   and the file says how many are left. They also come after the end of
//!   the script. Their lines do not count for `fake-claude.chaos.json`.
//! - `limit_message`: the text of such a turn, in place of the default.
//! - `limit_info`: an object whose fields replace those of the turn's
//!   `rate_limit_info`, such as `resetsAt` (seconds; the default is the
//!   year 2100).
//! - `rate_limit`: a `rate_limit_info`, sent as a `rate_limit_event` in
//!   each of the script's turns, before the first line that is no `system`
//!   line. Like those of `limit_turns`, it does not count for
//!   `fake-claude.chaos.json`. The script's own `rate_limit_event`s say
//!   the same then.
//! - `complete`, `complete_error`, `complete_hang`: see below.
//!
//! **A usage limit is a guess.** No recording of a real one exists. The
//! fields are those the Agent SDK declares, and the default text is from a
//! screenshot; which lines come, and in what order, is assumed: `init` (if
//! this launch has not sent it yet), a `rate_limit_event` with status
//! `rejected`, an assistant message by the model `<synthetic>`, and a
//! `result` with `is_error: true`. The user's message and the assistant's
//! are kept in the chat's file as any other turn's. Do not take a test with
//! it as proof of what the real CLI does.
//!
//! What it was sent is in `fake-claude.log`, in order: each launch starts
//! with a line that is the array of its arguments (after `--resume`: the
//! chat it goes on in), then every stdin line as it came. In a line of type
//! `user`, `message.content` has the whole text, with H7's handoff.
//!
//! With `--output-format json` (a one-off headless call, as `h7.complete`
//! makes) it reads the prompt from stdin, logs it as
//! `{"prompt": ...}` (with `"system"`, the text of `--system-prompt-file`,
//! `"max_output_tokens"`, `CLAUDE_CODE_MAX_OUTPUT_TOKENS`, and
//! `"max_thinking_tokens"`, `MAX_THINKING_TOKENS`, when it has them), and
//! prints one result: `fake-claude.control.json`'s `complete` text (default `Fake answer`), its `complete_error` as an
//! error, or nothing for `complete_hang` seconds first. Without
//! `--settings {"disableAllHooks":true}` it answers with an error instead:
//! the user's hooks would run for a call they never see.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Lines, StdinLock, Write};

use serde_json::{Value, json};

// Line numbers start at 1, so 0 leaves a fault off.
#[derive(serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Chaos {
    line_delay_ms: u64,
    truncate_line: usize,
    garbage_after_lines: usize,
    pause_after_lines: usize,
    abort_after_lines: usize,
    exit_after_lines: usize,
    /// 0 to 255: what every system reports as it is.
    code: u8,
}

impl Default for Chaos {
    fn default() -> Self {
        Self {
            line_delay_ms: 0,
            truncate_line: 0,
            garbage_after_lines: 0,
            pause_after_lines: 0,
            abort_after_lines: 0,
            exit_after_lines: 0,
            code: 1,
        }
    }
}

impl Chaos {
    fn load() -> io::Result<Self> {
        let text = match std::fs::read_to_string("fake-claude.chaos.json") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result?,
        };
        // Serde also accepts an array of field values for a struct.
        if !text.trim_start().starts_with('{') {
            return Err(io::Error::other("expected a JSON object"));
        }
        Ok(serde_json::from_str(&text)?)
    }

    fn replay_line(&self, n: usize, line: &str) {
        if self.line_delay_ms != 0 {
            std::thread::sleep(std::time::Duration::from_millis(self.line_delay_ms));
        }
        if n == self.truncate_line {
            emit_bytes(&line.as_bytes()[..line.len() / 2]);
            std::process::exit(i32::from(self.code));
        }
        emit(line);
        if n == self.garbage_after_lines {
            emit_bytes(b"\xff\xfe{\n");
        }
        if n == self.pause_after_lines {
            std::fs::write("fake-claude.reached", "")
                .unwrap_or_else(|e| fail("fake-claude.reached", e));
            while !std::path::Path::new("fake-claude.go").exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            // Gone again: the next launch here pauses too, and a harness
            // never takes this pause's marker for the next one's.
            let _ = std::fs::remove_file("fake-claude.go");
            let _ = std::fs::remove_file("fake-claude.reached");
        }
        if n == self.abort_after_lines {
            std::process::abort();
        }
        if n == self.exit_after_lines {
            std::process::exit(i32::from(self.code));
        }
    }
}

/// Reads `--mcp-config`'s file, or exits 1 as the real CLI does.
fn mcp_config(file: &str) {
    let config = std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()))
        .and_then(|config| match config.get("mcpServers") {
            Some(Value::Object(_)) => Ok(config),
            _ => Err("no mcpServers object".to_owned()),
        });
    match config {
        Ok(config) => {
            let _ = std::fs::write("fake-claude.mcp-config.json", config.to_string());
            mcp::run(&config);
        }
        Err(e) => {
            eprintln!("Error: invalid MCP configuration {file}: {e}");
            std::process::exit(1);
        }
    }
}

fn fail(file: &str, error: io::Error) -> ! {
    eprintln!("{file}: {error}");
    std::process::exit(2);
}

struct Fake {
    stdin: Lines<StdinLock<'static>>,
    log: Option<File>,
    /// The last line [`Fake::wait_for`] waited for.
    last: Value,
    /// The script's `init` line as this launch reports it, until it is
    /// sent; none if the script has none.
    init: Option<String>,
    /// The chat's id in that line; null if it has none.
    chat: Value,
    /// What the chat cost at the last `result` line sent: the CLI reports
    /// the total of its process.
    cost: f64,
    /// User lines read in the middle of a turn that the turn has not taken.
    steered: Vec<Value>,
    /// An `interrupt` came since the turn's last step.
    stopped: bool,
    store: Store,
}

/// The chat as the real CLI stores it (see the module doc).
struct Store {
    /// `$CLAUDE_CONFIG_DIR/projects/<folder>`; `None` without the variable.
    dir: Option<std::path::PathBuf>,
    cwd: String,
    /// The chat's id, from the `init` line.
    id: Option<String>,
    /// User messages that came before the `init` line.
    pending: Vec<Value>,
}

impl Store {
    fn new() -> Store {
        let cwd = std::env::current_dir()
            .map(|d| d.to_string_lossy().into_owned())
            .unwrap_or_default();
        let key: String = (cwd.chars())
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|d| !d.is_empty())
            .filter(|_| !std::path::Path::new("fake-claude.no-store").exists())
            .map(|d| std::path::PathBuf::from(d).join("projects").join(key));
        Store {
            dir,
            cwd,
            id: None,
            pending: Vec::new(),
        }
    }

    /// A user message from stdin.
    fn user(&mut self, value: &Value) {
        if self.id.is_none() {
            self.pending.push(value.clone());
            return;
        }
        self.write_user(value);
    }

    fn write_user(&self, value: &Value) {
        let line = json!({
            "type": "user",
            "message": value["message"],
            "cwd": self.cwd,
            "sessionId": self.id,
        });
        self.append(&line);
    }

    /// A line replayed to stdout: the `init` line names the chat, an
    /// assistant line is kept.
    fn replayed(&mut self, line: &str) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if value["type"] == "system" && value["subtype"] == "init" {
            if let Some(id) = value["session_id"].as_str() {
                self.id = Some(id.to_string());
                for pending in std::mem::take(&mut self.pending) {
                    self.write_user(&pending);
                }
            }
        } else if value["type"] == "assistant" && self.id.is_some() {
            self.append(&json!({ "type": "assistant", "message": value["message"] }));
        }
    }

    fn append(&self, line: &Value) {
        let (Some(dir), Some(id)) = (&self.dir, &self.id) else {
            return;
        };
        let name = format!("{id}.jsonl");
        // A resumed chat goes on in its file, wherever it is: this folder's
        // name may be spelled another way there (macOS's /var is
        // /private/var).
        let kept = (dir.parent())
            .and_then(|projects| std::fs::read_dir(projects).ok())
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path().join(&name)))
            .find(|path| path.is_file());
        let path = match kept {
            Some(path) => path,
            None => {
                if std::fs::create_dir_all(dir).is_err() {
                    return;
                }
                dir.join(&name)
            }
        };
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(format!("{line}\n").as_bytes());
        }
    }
}

/// Whether it takes messages in the middle of a turn.
fn steers() -> bool {
    std::path::Path::new("fake-claude.steer").exists()
}

/// Tells what became of user line `line`, if it has a `uuid`.
fn tell_state(line: &Value, state: &str) {
    if let Some(uuid) = line["uuid"].as_str() {
        let told = json!({"type": "command_lifecycle", "command_uuid": uuid, "state": state});
        emit(&told.to_string());
    }
}

impl Fake {
    /// Reads one stdin line, logging it. `None` at end of input.
    fn read(&mut self) -> Option<Value> {
        let line = self.stdin.next()?.ok()?;
        if let Some(log) = &mut self.log {
            let _ = folder::log_line(log, &line);
        }
        let value = serde_json::from_str(&line).unwrap_or(Value::Null);
        if value["type"] == "control_response" {
            let response = &value["response"];
            if !matches!(response["subtype"].as_str(), Some("success" | "error"))
                || response["request_id"].as_str().is_none_or(str::is_empty)
            {
                fail(
                    "control_response",
                    io::Error::other("expected response.subtype and response.request_id"),
                );
            }
        }
        Some(value)
    }

    /// Reads until a line of type `wanted` arrives, answering H7's control
    /// requests on the way. `false` at end of input.
    fn wait_for(&mut self, wanted: &str) -> bool {
        // Steered into a turn that was stopped or ended first: its own now.
        if wanted == "user" && !self.steered.is_empty() {
            self.last = self.steered.remove(0);
            tell_state(&self.last, "started");
            return true;
        }
        while let Some(value) = self.read() {
            let kind = value["type"].as_str().unwrap_or_default();
            if kind == "control_request" {
                answer_control(&value);
                if value["request"]["subtype"] == "interrupt" {
                    self.stopped = true;
                    if value["request"]["cancel_queued"] == true {
                        for line in self.steered.drain(..) {
                            tell_state(&line, "cancelled");
                        }
                    }
                }
            }
            if kind == "user" && steers() {
                tell_state(&value, "queued");
                if wanted == "user" {
                    tell_state(&value, "started");
                } else {
                    self.steered.push(value);
                    continue;
                }
            }
            if kind == wanted {
                self.last = value;
                return true;
            }
        }
        false
    }

    /// The turn takes its next step: it reads what was steered into it,
    /// unless it was stopped.
    fn step(&mut self) {
        if !std::mem::take(&mut self.stopped) {
            for line in self.steered.drain(..) {
                self.store.user(&line);
                tell_state(&line, "started");
            }
        }
    }

    /// Reads until a message the script has to answer: the turns of
    /// `limit_turns` end here. `false` at end of input.
    fn wait_for_turn(&mut self) -> bool {
        while self.wait_for("user") {
            if !self.hit_limit() {
                return true;
            }
        }
        false
    }

    /// Ends the turn as at a usage limit, if `limit_turns` says so. The
    /// lines are a guess: see the module docs.
    fn hit_limit(&mut self) -> bool {
        let mut setup = control();
        let Some(left) = setup["limit_turns"].as_u64().filter(|left| *left > 0) else {
            return false;
        };
        setup["limit_turns"] = json!(left - 1);
        folder::replace(CONTROL, &setup.to_string()).unwrap_or_else(|e| fail(CONTROL, e));

        let resets_at: u64 = 4_102_444_800;
        let mut info = json!({
            "status": "rejected", "resetsAt": resets_at, "rateLimitType": "five_hour",
            "overageStatus": "rejected", "isUsingOverage": false,
            "unifiedWindows": {"five_hour": {
                "utilization": 1.0, "resetsAt": resets_at, "status": "rejected"
            }}
        });
        for (field, value) in setup["limit_info"].as_object().into_iter().flatten() {
            info[field] = value.clone();
        }
        let text = setup["limit_message"]
            .as_str()
            .unwrap_or("You've hit your limit \u{b7} resets Jan 29 at 1pm (Europe/Berlin)");
        self.store.user(&self.last);
        // Only a chat that has not told its id yet: a second one would
        // undo a change of mode.
        if let Some(init) = self.init.take() {
            emit(&init);
            self.store.replayed(&init);
        }
        let session = &self.chat;
        for line in [
            json!({"type": "rate_limit_event", "rate_limit_info": info, "session_id": session}),
            json!({"type": "assistant", "error": "rate_limit", "parent_tool_use_id": null,
                   "session_id": session, "message": {
                       "id": "fake-limit", "type": "message", "role": "assistant",
                       "model": "<synthetic>", "content": [{"type": "text", "text": text}],
                       "usage": {"input_tokens": 0, "output_tokens": 0,
                                 "cache_creation_input_tokens": 0,
                                 "cache_read_input_tokens": 0}}}),
            json!({"type": "result", "subtype": "success", "is_error": true, "result": text,
                   "duration_ms": 1, "num_turns": 1, "session_id": session,
                   "total_cost_usd": self.cost,
                   "usage": {"input_tokens": 0, "output_tokens": 0}}),
        ] {
            let line = line.to_string();
            emit(&line);
            self.store.replayed(&line);
        }
        true
    }
}

const CONTROL: &str = "fake-claude.control.json";

/// What `fake-claude.control.json` in the folder says; null without it.
fn control() -> Value {
    std::fs::read_to_string(CONTROL)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Answers a control request with success, and the model or mode, as the
/// real CLI does. `fake-claude.control.json` in the folder can change that:
/// `{"models": {"haiku": "claude-haiku-full-id"}}` resolves a name, and
/// `{"refuse": "why"}` answers with an error. `initialize` is answered with
/// the object under `initialize`, as in `{"initialize": {"models":
/// [{"value": "opus"}]}}` (`models` beside it is `set_model`'s, above);
/// `{"initialize": false}` leaves it unanswered.
fn answer_control(request: &Value) {
    let setup = control();
    let id = &request["request_id"];
    if let Some(why) = setup["refuse"].as_str() {
        let line = json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": id, "error": why}
        });
        return emit(&line.to_string());
    }
    let mut response = json!({});
    if request["request"]["subtype"] == "initialize" {
        match &setup["initialize"] {
            Value::Bool(false) => return,
            answer @ Value::Object(_) => response = answer.clone(),
            _ => {}
        }
    }
    if let Some(model) = request["request"]["model"].as_str() {
        let resolved = setup["models"][model].as_str().unwrap_or(model);
        response["model"] = json!(resolved);
    }
    if let Some(mode) = request["request"]["mode"].as_str() {
        response["mode"] = json!(mode);
    }
    let line = json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": id, "response": response}
    });
    emit(&line.to_string());
}

/// A one-off `-p --output-format json` call.
fn headless(fake: &mut Fake, args: &[String]) {
    let prompt: Vec<String> = fake.stdin.by_ref().map_while(Result::ok).collect();
    let prompt = prompt.join("\n");
    let mut logged = json!({"prompt": prompt});
    if let Some(file) = args.windows(2).find(|w| w[0] == "--system-prompt-file") {
        logged["system"] = json!(std::fs::read_to_string(&file[1]).unwrap_or_default());
    }
    if let Ok(most) = std::env::var("CLAUDE_CODE_MAX_OUTPUT_TOKENS") {
        logged["max_output_tokens"] = json!(most);
    }
    if let Ok(most) = std::env::var("MAX_THINKING_TOKENS") {
        logged["max_thinking_tokens"] = json!(most);
    }
    if let Some(log) = &mut fake.log {
        let _ = folder::log_line(log, &logged.to_string());
    }
    let setup = control();
    if let Some(secs) = setup["complete_hang"].as_u64() {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
    let hooks_off = args
        .windows(2)
        .any(|w| w[0] == "--settings" && w[1] == r#"{"disableAllHooks":true}"#);
    let error = if hooks_off {
        setup["complete_error"].as_str()
    } else {
        Some("hooks are not disabled")
    };
    let result = match error {
        Some(error) => json!({"type": "result", "subtype": "error_during_execution",
                              "is_error": true, "result": error, "total_cost_usd": 0.0}),
        None => json!({"type": "result", "subtype": "success", "is_error": false,
                       "result": setup["complete"].as_str().unwrap_or("Fake answer"),
                       "total_cost_usd": 0.0001}),
    };
    emit(&result.to_string());
}

/// Logs `"exit"` (after `fake-claude.linger` milliseconds, if present) and
/// exits with `code`.
fn finish(fake: &mut Fake, code: i32) -> ! {
    let linger = std::fs::read_to_string("fake-claude.linger")
        .ok()
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(0);
    std::thread::sleep(std::time::Duration::from_millis(linger));
    if let Some(log) = &mut fake.log {
        let _ = folder::log_line(log, "\"exit\"");
    }
    std::process::exit(code);
}

/// What a launch reports in its `init` line in place of the script's.
struct Launched {
    mode: Option<String>,
    chat: Option<String>,
}

impl Launched {
    /// The `--permission-mode`, as the real CLI's says. The chat's id only
    /// for a fork, or with `chat_ids`.
    fn with(args: &[String]) -> io::Result<Self> {
        let flag = |name: &str| args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone());
        let resumed = flag("--resume");
        let chat = match resumed {
            // A fork is the resumed chat under a new id.
            Some(id) if args.iter().any(|a| a == "--fork-session") => Some(format!("{id}-fork")),
            _ if control()["chat_ids"] != true => None,
            Some(id) => Some(id),
            None => {
                let n = folder::next_number("fake-claude.chats")?;
                Some(folder::numbered("fake-claude-chat", n))
            }
        };
        Ok(Self {
            mode: flag("--permission-mode"),
            chat,
        })
    }

    /// `line`, changed if it is an `init` line.
    fn report(&self, line: &str) -> String {
        const TELLS: &str = "msg_lifecycle_v1";
        let as_is = self.mode.is_none() && self.chat.is_none() && !steers();
        if as_is && !line.contains(TELLS) {
            return line.to_string();
        }
        match serde_json::from_str::<Value>(line) {
            Ok(mut value) if is_init(&value) => {
                if let Some(can) = value.get_mut("capabilities").and_then(Value::as_array_mut) {
                    can.retain(|c| c != TELLS);
                }
                if steers() {
                    value["capabilities"] = json!([TELLS, "interrupt_cancel_queued_v1"]);
                }
                if let Some(mode) = &self.mode {
                    value["permissionMode"] = json!(mode);
                }
                if let Some(chat) = &self.chat {
                    value["session_id"] = json!(chat);
                }
                value.to_string()
            }
            _ => line.to_string(),
        }
    }
}

fn is_init(line: &Value) -> bool {
    line["type"] == "system" && line["subtype"] == "init"
}

/// The `type` of a script line; empty if it has none.
fn line_type(line: &str) -> String {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v["type"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn emit(line: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn emit_bytes(bytes: &[u8]) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(bytes);
    let _ = out.flush();
}

/// The names of the `CLAUDE*` variables this process was given.
fn claude_vars() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .filter(|name| name.to_ascii_uppercase().starts_with("CLAUDE"))
        .collect();
    names.sort();
    names
}

/// Whether it takes `--resume-session-at`: with `FAKE_CLAUDE_FORK_AT=1` or
/// `fake-claude.fork-at` in the folder it runs in, unless this copy is
/// named `old-claude`.
fn forks_at() -> bool {
    let old = (std::env::current_exe().ok())
        .is_some_and(|exe| exe.file_stem().is_some_and(|s| s == "old-claude"));
    !old && (std::env::var_os("FAKE_CLAUDE_FORK_AT").is_some_and(|v| v == "1")
        || std::path::Path::new("fake-claude.fork-at").exists())
}
mod codex;
mod folder;
mod mcp;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "app-server") {
        if let Err(error) = codex::run() {
            eprintln!("fake Codex: {error}");
            std::process::exit(1);
        }
        return;
    }
    // Asked what it can do: it answers, and writes only who was asked.
    if args == ["--help"] {
        let delay = std::env::var("FAKE_CLAUDE_HELP_DELAY_MS").ok();
        if let Some(ms) = delay.and_then(|ms| ms.parse().ok()) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        let at = forks_at();
        let exe = std::env::current_exe().ok();
        let no_mcp = exe
            .as_ref()
            .is_some_and(|exe| exe.with_extension("no-mcp").exists());
        let delay = exe
            .as_ref()
            .and_then(|exe| std::fs::read_to_string(exe.with_extension("help-delay")).ok())
            .and_then(|ms| ms.trim().parse().ok());
        if let Some(ms) = delay {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        println!("Usage: claude [options]\n  --resume <id>\n  --fork-session");
        if !no_mcp {
            println!("  --mcp-config <configs...>");
        }
        if at {
            println!("  --resume-session-at <message id>");
        }
        if std::env::var_os("FAKE_CLAUDE_FORWARD_SUBAGENT_TEXT").is_some_and(|v| v == "1") {
            println!("  --forward-subagent-text");
        }
        for name in claude_vars() {
            println!("  --env-{name}");
        }
        let _ = std::io::stdout().flush();
        // One line per answer: the name this copy runs as.
        if let Some(file) = std::env::var_os("FAKE_CLAUDE_HELP_LOG") {
            let name = (exe.as_ref())
                .and_then(|exe| exe.file_stem())
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let _ = OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
                .and_then(|mut file| writeln!(file, "{name}"));
        }
        if std::env::var_os("FAKE_CLAUDE_HELP_FAILS").is_some_and(|v| v == "1") {
            std::process::exit(1);
        }
        let code = exe
            .and_then(|exe| std::fs::read_to_string(exe.with_extension("help-exit")).ok())
            .and_then(|code| code.trim().parse().ok());
        if let Some(code) = code {
            let _ = io::stdout().flush();
            std::process::exit(code);
        }
        return;
    }
    // Whole or not at all: a test reads it while this runs.
    if std::fs::write("fake-claude.env.new", claude_vars().join("\n")).is_ok() {
        let _ = std::fs::rename("fake-claude.env.new", "fake-claude.env");
    }
    // A folder it cannot write in is not a reason to fail: only chaos
    // tests read the pids.
    let _ = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-claude.pid")
        .and_then(|mut file| file.write_all(format!("{}\n", std::process::id()).as_bytes()));
    if let Some(value) = std::env::var_os("ENABLE_TOOL_SEARCH") {
        let _ = std::fs::write("fake-claude.tool-search", value.as_encoded_bytes());
    }
    if let Some(file) = std::env::args()
        .skip(1)
        .collect::<Vec<_>>()
        .windows(2)
        .find(|w| w[0] == "--mcp-config")
        .map(|w| w[1].clone())
    {
        mcp_config(&file);
    }
    let chaos = Chaos::load().unwrap_or_else(|e| fail("fake-claude.chaos.json", e));

    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-claude.log")
        .ok();
    let mut fake = Fake {
        stdin: io::stdin().lock().lines(),
        log,
        last: Value::Null,
        init: None,
        chat: Value::Null,
        cost: 0.0,
        steered: Vec::new(),
        stopped: false,
        store: Store::new(),
    };
    if let Some(log) = &mut fake.log {
        let args: Vec<String> = std::env::args().skip(1).collect();
        // The arguments and the environment in one record, so another
        // launch's lines never come between them.
        let mut launch = json!(args).to_string();
        if let Ok(names) = std::fs::read_to_string("fake-claude.log-env") {
            let env: serde_json::Map<String, serde_json::Value> = (names.lines())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(|n| (n.to_string(), json!(std::env::var(n).ok())))
                .collect();
            launch = format!("{launch}\n{}", json!({ "env": env }));
        }
        let _ = folder::log_line(log, &launch);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .windows(2)
        .any(|w| w[0] == "--output-format" && w[1] == "json")
    {
        return headless(&mut fake, &args);
    }
    // Only a CLI that knows it takes `--resume-session-at`.
    if args.iter().any(|a| a == "--resume-session-at") && !forks_at() {
        eprintln!("error: unknown option '--resume-session-at'");
        std::process::exit(1);
    }
    if std::path::Path::new("fake-claude.stall").exists() {
        std::thread::sleep(std::time::Duration::from_secs(30));
        std::process::exit(0);
    }
    let code = std::fs::read_to_string("fake-claude.exit")
        .ok()
        .and_then(|c| c.trim().parse().ok())
        .unwrap_or(0);

    let lines: Vec<String> = File::open("fake-claude.jsonl")
        .map(|f| BufReader::new(f).lines().map_while(Result::ok).collect())
        .unwrap_or_default();
    let lines: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    let launched = Launched::with(&args).unwrap_or_else(|e| fail("fake-claude.chats", e));
    let init = (lines.iter())
        .map(|line| serde_json::from_str(&launched.report(line)).unwrap_or_default())
        .find(is_init);
    if let Some(init) = init {
        fake.chat = init["session_id"].clone();
        fake.init = Some(init.to_string());
    }
    let mut need_message = true;
    let mut tell_limit = false;
    let mut asked = 0;
    for (at, line) in lines.iter().enumerate() {
        if need_message {
            if !fake.wait_for_turn() {
                finish(&mut fake, code);
            }
            fake.store.user(&fake.last);
        }
        tell_limit |= need_message;
        need_message = false;
        let kind = line_type(line);
        let mut line = launched.report(line);
        let limit_line = kind == "rate_limit_event";
        if limit_line || (tell_limit && kind != "system") {
            let info = &control()["rate_limit"];
            if info.is_object() {
                let own = json!({"type": "rate_limit_event", "rate_limit_info": info,
                                 "session_id": fake.chat})
                .to_string();
                if tell_limit {
                    emit(&own);
                }
                if limit_line {
                    line = own;
                }
            }
            tell_limit = false;
        }
        chaos.replay_line(at + 1, &line);
        fake.store.replayed(&line);
        if kind == "system" && serde_json::from_str(&line).is_ok_and(|line| is_init(&line)) {
            fake.init = None;
        }
        if kind == "result" {
            need_message = true;
            let result: Value = serde_json::from_str(&line).unwrap_or_default();
            fake.cost = result["total_cost_usd"].as_f64().unwrap_or(fake.cost);
        } else if kind == "control_request" {
            // Requests in a row are asked together, as for parallel tool
            // calls: all of them are answered after the last.
            asked += 1;
            if lines
                .get(at + 1)
                .is_some_and(|l| line_type(l) == "control_request")
            {
                continue;
            }
            for _ in 0..asked {
                if !fake.wait_for("control_response") {
                    finish(&mut fake, code);
                }
            }
            asked = 0;
            fake.step();
        }
    }
    if std::path::Path::new("fake-claude.exit").exists() {
        finish(&mut fake, code);
    }
    // The script is over: only `limit_turns` still ends a turn.
    while fake.wait_for_turn() {}
    finish(&mut fake, code);
}
