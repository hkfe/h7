//! A stand-in for `claude` in tests. Everything is in its working folder
//! (the chat's folder): it replays the stdout lines of `fake-claude.jsonl`,
//! appends its arguments and every stdin line to `fake-claude.log`, and
//! exits with the code in `fake-claude.exit` (default 0). Its `init` line
//! reports the `--permission-mode` it was launched with, as `claude` does.
//! On every launch, in every mode but `--help`, it first appends its pid and a newline
//! to `fake-claude.pid` (if it can).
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
//! With `--fork-session` its `init` line reports the `--resume` id plus
//! `-fork` as the chat's id. `--resume-session-at` is refused as an unknown
//! option unless `FAKE_CLAUDE_FORK_AT=1`.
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
//!   script's own, always the same. `--fork-session` works as above. It
//!   never writes the chat's file, which a test that needs one must do.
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
//! this launch has not sent it yet), a `rate_limit_event` with status `rejected`, an assistant message by the
//! model `<synthetic>`, and a `result` with `is_error: true`. Do not take a
//! test with it as proof of what the real CLI does.
//!
//! What it was sent is in `fake-claude.log`, in order: each launch starts
//! with a line that is the array of its arguments (after `--resume`: the
//! chat it goes on in), then every stdin line as it came. In a line of type
//! `user`, `message.content` has the whole text, with H7's handoff.
//!
//! With `--output-format json` (a one-off headless call, as `h7.complete`
//! makes) it reads the prompt from stdin, logs it as
//! `{"prompt": ...}`, and prints one result: `fake-claude.control.json`'s
//! `complete` text (default `Fake answer`), its `complete_error` as an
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

fn fail(file: &str, error: io::Error) -> ! {
    eprintln!("{file}: {error}");
    std::process::exit(2);
}

struct Fake {
    stdin: Lines<StdinLock<'static>>,
    log: Option<File>,
    /// The script's `init` line as this launch reports it, until it is
    /// sent; none if the script has none.
    init: Option<String>,
    /// The chat's id in that line; null if it has none.
    chat: Value,
    /// What the chat cost at the last `result` line sent: the CLI reports
    /// the total of its process.
    cost: f64,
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
        while let Some(value) = self.read() {
            let kind = value["type"].as_str().unwrap_or_default();
            if kind == "control_request" {
                answer_control(&value);
            }
            if kind == wanted {
                return true;
            }
        }
        false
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
        // Only a chat that has not told its id yet: a second one would
        // undo a change of mode.
        if let Some(init) = self.init.take() {
            emit(&init);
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
            emit(&line.to_string());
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
/// `{"refuse": "why"}` answers with an error.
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
    if let Some(log) = &mut fake.log {
        let _ = folder::log_line(log, &json!({"prompt": prompt}).to_string());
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
        if self.mode.is_none() && self.chat.is_none() {
            return line.to_string();
        }
        match serde_json::from_str::<Value>(line) {
            Ok(mut value) if is_init(&value) => {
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

mod codex;
mod folder;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "app-server") {
        if let Err(error) = codex::run() {
            eprintln!("fake Codex: {error}");
            std::process::exit(1);
        }
        return;
    }
    // Asked what it can do: it answers, and writes nothing.
    if args == ["--help"] {
        let at = std::env::var_os("FAKE_CLAUDE_FORK_AT").is_some_and(|v| v == "1");
        println!("Usage: claude [options]\n  --resume <id>\n  --fork-session");
        if at {
            println!("  --resume-session-at <message id>");
        }
        return;
    }
    // A folder it cannot write in is not a reason to fail: only chaos
    // tests read the pids.
    let _ = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-claude.pid")
        .and_then(|mut file| file.write_all(format!("{}\n", std::process::id()).as_bytes()));
    let chaos = Chaos::load().unwrap_or_else(|e| fail("fake-claude.chaos.json", e));

    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open("fake-claude.log")
        .ok();
    let mut fake = Fake {
        stdin: io::stdin().lock().lines(),
        log,
        init: None,
        chat: Value::Null,
        cost: 0.0,
    };
    if let Some(log) = &mut fake.log {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let _ = folder::log_line(log, &json!(args).to_string());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args
        .windows(2)
        .any(|w| w[0] == "--output-format" && w[1] == "json")
    {
        return headless(&mut fake, &args);
    }
    // Only a CLI that knows it takes `--resume-session-at`.
    if args.iter().any(|a| a == "--resume-session-at")
        && std::env::var_os("FAKE_CLAUDE_FORK_AT").is_none_or(|v| v != "1")
    {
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
        if need_message && !fake.wait_for_turn() {
            finish(&mut fake, code);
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
        }
    }
    if std::path::Path::new("fake-claude.exit").exists() {
        finish(&mut fake, code);
    }
    // The script is over: only `limit_turns` still ends a turn.
    while fake.wait_for_turn() {}
    finish(&mut fake, code);
}
