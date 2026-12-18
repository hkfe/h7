# H7 iteration 02 MVP Implementation Plan

> **Superseded.** The `h7` binary this describes (a Rust TUI on ratatui)
> was replaced by `h7-server` and the TypeScript TUI in `tui/`, and its
> crate is gone; see `2026-12-13-h7-architecture-v2-design.md`. Kept as a
> record.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build steps 1–6 of the iteration 02 design
(`docs/superpowers/specs/2026-12-13-h7-iteration-02-design.md`): one
binary, `h7`, that chats with one Claude Code agent in a good TUI, on top
of Claude Code's own files, with Luau scripts.

**Architecture:** Five crates in one workspace, plus a test-only fake
`claude`. `h7-claude` drives the real `claude` CLI over stream-json on
plain threads and channels (no async runtime). `h7-history` reads
`~/.claude` read-only. `h7-core` owns sessions and is the only API the TUI
and Luau use. `h7-lua` runs user scripts in Luau. `h7` is the CLI and the
ratatui TUI.

**Tech Stack:** Rust 2024 (toolchain 1.95), serde/serde_json, toml,
ratatui 0.30 + crossterm 0.29, clap 4, mlua 0.12 (feature `luau`,
`serde`), tempfile for tests.

## Global Constraints

- Crates and dependencies exactly as in the design's table:
  `h7-claude` (no H7 deps), `h7-history` (no H7 deps), `h7-core`
  (`h7-claude`, `h7-history`), `h7-lua` (`h7-core`), `h7` (all).
- The TUI and Luau only talk to the core API. They never run `claude` or
  read Claude's files.
- Tests never run the real `claude`. They use `fake-claude`, a test binary
  that replays recorded, sanitized output.
- `h7-history` is read only and never writes `~/.claude`. Its tests use
  fixture trees in temp dirs.
- H7's own data: `~/.h7/` or `$H7_HOME`: `config.toml`, `scripts/`,
  `chats.json`.
- Out of the MVP: Codex, several sessions at once, a background server,
  agent-to-agent messaging, dispatch, shared plugins and their sandbox,
  themes beyond one light and one dark.
- Windows first; portable to macOS and Linux. No platform-specific code
  unless needed.
- Small, boring files. No speculative features.
- Local checks before every merge (no test CI on this branch):
  `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, with `CARGO_BUILD_JOBS=3`,
  `RUST_TEST_THREADS=3`, `CARGO_INCREMENTAL=0` and
  `CARGO_TARGET_DIR=C:\Users\heliosfr\Documents\workspaces\h7\target-lanes\it02`.
  One cargo build at a time.

## What the spike found (Task 1)

Two short runs of Claude Code 2.1.346 in a scratch folder holding only
`.claude/commands/h7probe.md` (body: `Reply with exactly this text and
nothing else: PROBE-OK $ARGUMENTS`), launched as
`claude -p --input-format stream-json --output-format stream-json --verbose
--include-partial-messages --permission-prompt-tool stdio --model haiku`,
default permission mode, prompts that use no tools:

- **Custom slash commands work in stream-json mode.** Sending the user
  message `/h7probe alpha` made the CLI expand the command (`$ARGUMENTS`
  included) and the reply was `PROBE-OK alpha`. The CLI shows the command
  to the model through its `Skill` tool, which it allows on its own. So
  H7 sends `/name args` as typed and does **not** expand commands itself.
- **`/compact` works in stream-json mode.** It emits `system/status`
  (`compacting`), a fresh `system/init`, a `system/compact_boundary` line
  (`compact_metadata.pre_tokens`, `post_tokens`), a replayed user line
  `<local-command-stdout>Compacted </local-command-stdout>` (`isReplay`),
  and a `result` with `num_turns: 0` and `local_command: "compact"`. The
  next turn still knew the earlier answer.
- The `init` line's `slash_commands` lists user and project commands,
  skills (plugin ones too, as `plugin:name`) and built-ins like `compact`.
- `result.modelUsage.<model>.contextWindow` gives the context window.
- Git Bash rewrites an argument that starts with `/` into a Windows path
  (`/h7probe` became `C:/Program Files/Git/h7probe`) unless
  `MSYS_NO_PATHCONV=1`. H7 itself is not affected (it writes messages to
  stdin), but manual probes from Git Bash must set it.
- In the session file, a command turn is a user line
  `<command-message>h7probe</command-message>\n<command-name>/h7probe</command-name>`
  (plus `<command-args>` when given) followed by an `isMeta` user line with
  the expanded body; a compact is a `system/compact_boundary` line, an
  `isCompactSummary` user line and `<local-command-*>` user lines.

Recorded and sanitized as `crates/h7-claude/tests/fixtures/slash_command.jsonl`
and `compact.jsonl` (paths, account data, signatures and the summary text
replaced; hook lines dropped; the init inventories cut to generic entries).

## File structure

```
Cargo.toml                       workspace, shared deps, lints
crates/fake-claude/src/main.rs   test-only fake `claude` (replays a fixture)
crates/h7-claude/src/lib.rs      re-exports
crates/h7-claude/src/event.rs    Event and its parts (the only output type)
crates/h7-claude/src/parse.rs    Parser: one stdout line -> Vec<Event>
crates/h7-claude/src/wire.rs     stdin lines: user message, control replies
crates/h7-claude/src/process.rs  Launch (args), Claude (spawn, write, reader thread)
crates/h7-claude/tests/          fixtures + replay tests against fake-claude
crates/h7-history/src/lib.rs     re-exports, project_key
crates/h7-history/src/chats.rs   list chats (title, time, cwd)
crates/h7-history/src/transcript.rs  jsonl -> Vec<Entry>
crates/h7-history/src/commands.rs    slash commands and skills
crates/h7-core/src/lib.rs        Core, Scope, Open, re-exports
crates/h7-core/src/home.rs       H7 home: config.toml, chats.json
crates/h7-core/src/session.rs    Session handle: state, pump thread, commands
crates/h7-lua/src/lib.rs         Scripts: load, reload, commands, hooks, status
crates/h7/src/main.rs            CLI (clap) and terminal setup
crates/h7/src/tui/mod.rs         run loop
crates/h7/src/tui/app.rs         App state and key handling
crates/h7/src/tui/transcript.rs  view model built from events
crates/h7/src/tui/render.rs      drawing (transcript, composer, cards, status)
crates/h7/src/tui/markdown.rs    small Markdown to styled lines
crates/h7/src/tui/composer.rs    multi-line input
crates/h7/src/tui/menu.rs        `/` menu entries and filtering
crates/h7/src/tui/picker.rs      chat picker
crates/h7/src/tui/theme.rs       dark and light
```

---

### Task 1: Workspace, spike fixtures, fake `claude`

**Files:**
- Create: `Cargo.toml`, `rustfmt.toml`, `crates/fake-claude/{Cargo.toml,src/main.rs}`,
  `crates/h7-claude/{Cargo.toml,src/lib.rs}`, `crates/h7-claude/tests/fixtures/*.jsonl`,
  `crates/h7-claude/tests/fixtures/README.md`, `crates/h7-claude/tests/fake_claude.rs`
- Modify: `README.md`, `.gitignore`

**Interfaces:**
- Produces: `fake-claude` binary. Env `FAKE_CLAUDE_SCRIPT` = fixture path;
  env `FAKE_CLAUDE_LOG` = file it appends its argv (first line, JSON
  array) and every stdin line to. Replay rule: before the first line and
  after every `result` line it reads one stdin line (EOF: exit 0); a stdin
  `control_request` there is answered with a `control_response` success
  and it reads again. After writing a `control_request` it reads stdin
  until a `control_response` arrives. At the end of the script it reads
  stdin until EOF, answering control requests, then exits 0. Env
  `FAKE_CLAUDE_EXIT` = exit code to use instead of 0.
- Test helper (copied into each crate's tests, five lines):
  `fn fake_claude() -> PathBuf` = `current_exe()`'s `deps/..` dir joined
  with `fake-claude` + `EXE_SUFFIX`. `cargo test --workspace` builds it.

- [ ] **Step 1:** workspace `Cargo.toml` (`members = ["crates/*"]`,
  resolver 3, edition 2024, workspace deps, `unwrap_used`/`expect_used`
  warn in non-test code via `[workspace.lints.clippy]`), `.gitignore`
  `/target`.
- [ ] **Step 2:** failing test `tests/fake_claude.rs` in `h7-claude`:
  spawn fake-claude with `text.jsonl`, write one user line, read stdout
  until a line with `"type":"result"`, close stdin, assert exit 0 and
  that the log holds the argv and the user line.
- [ ] **Step 3:** implement `fake-claude` (std only + serde_json).
- [ ] **Step 4:** run `cargo test --workspace`; pass.
- [ ] **Step 5:** fixtures README (where each came from, how sanitized);
  README "Build and check" section; commit; PR with this plan.

### Task 2: `h7-claude` events and parser

**Files:** `crates/h7-claude/src/{event.rs,parse.rs}`, tests inline.

**Interfaces (Produces):**

```rust
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Started { session_id: String, model: String, cwd: String, permission_mode: String,
              tools: Vec<String>, mcp_servers: Vec<String>, slash_commands: Vec<String> },
    UserMessage { text: String },
    TextDelta { text: String },
    ThinkingDelta { text: String },
    Text { text: String },
    ToolCall { id: String, name: String, input: Value },
    ToolResult { id: String, output: String, is_error: bool },
    ApprovalNeeded { request_id: String, tool: String, input: Value },
    Question { request_id: String, questions: Vec<Question>, input: Value },
    ApprovalCancelled { request_id: String },
    Compacted { pre_tokens: u64, post_tokens: u64 },
    ModelChanged { model: String },
    ModeChanged { mode: String },
    Notice { text: String },
    TurnEnded { context_tokens: u64, context_window: u64, cost_usd: f64,
                duration_ms: u64, is_error: bool },
    Ended { reason: String },
}
pub struct Question { pub question: String, pub header: String,
                      pub multi_select: bool, pub options: Vec<QuestionOption> }
pub struct QuestionOption { pub label: String, pub description: String }

pub struct Parser { /* last assistant usage */ }
impl Parser { pub fn new() -> Self; pub fn line(&mut self, line: &str) -> Vec<Event> }
```

Mapping (from the fixtures): `system/init` → `Started` (every turn
re-sends init; the parser emits `Started` only when the session id
changes); `stream_event` `content_block_delta` `text_delta` →
`TextDelta`, `thinking_delta` → `ThinkingDelta` (empty text kept, so the
TUI can show a thinking line); subagent stream lines
(`parent_tool_use_id` set) skipped; `assistant` blocks: `text` → `Text`,
`tool_use` → `ToolCall`, thinking → nothing; `assistant.message.usage`
remembered (`input + cache_creation + cache_read` = context tokens);
`user` `tool_result` blocks → `ToolResult` (string content, or the text
blocks joined); `control_request` `can_use_tool` → `ApprovalNeeded`, or
`Question` when `tool_name == "AskUserQuestion"`;
`control_cancel_request` → `ApprovalCancelled`; `control_response`
success with `response.model` → `ModelChanged`, with `response.mode` →
`ModeChanged`, error → `Notice`; `system/compact_boundary` →
`Compacted`; `result` → `TurnEnded` (cost `total_cost_usd`, duration
`duration_ms`, window from `modelUsage.*.contextWindow`, default 0); a
line that is not JSON → `Notice` ("skipped a malformed line"); any other
line → nothing.

- [ ] Tests first, one per mapping above, each feeding fixture lines
  (`include_str!("../tests/fixtures/…")`) through `Parser::line` and
  asserting the events; then implement; `cargo test -p h7-claude`; commit.

### Task 3: `h7-claude` process and commands

**Files:** `crates/h7-claude/src/{wire.rs,process.rs}`,
`crates/h7-claude/tests/process.rs`.

**Interfaces (Produces):**

```rust
pub struct Launch { pub program: PathBuf, pub cwd: PathBuf, pub resume: Option<String>,
                    pub model: Option<String>, pub permission_mode: Option<String> }
impl Launch { pub fn args(&self) -> Vec<String> }
// -p --input-format stream-json --output-format stream-json --verbose
// --include-partial-messages --permission-prompt-tool stdio
// [--resume id] [--model m] [--permission-mode mode]

pub enum Approval { Allow, AllowEdited(Value), Deny(String) }

pub struct Claude { /* child, stdin, next request id */ }
impl Claude {
    pub fn spawn(launch: &Launch) -> io::Result<(Claude, mpsc::Receiver<Event>)>;
    pub fn send(&mut self, text: &str) -> io::Result<()>;
    pub fn approve(&mut self, request_id: &str, input: &Value, approval: Approval) -> io::Result<()>;
    pub fn answer(&mut self, request_id: &str, input: &Value,
                  answers: &BTreeMap<String, String>) -> io::Result<()>;
    pub fn interrupt(&mut self) -> io::Result<()>;
    pub fn set_model(&mut self, model: &str) -> io::Result<()>;
    pub fn set_mode(&mut self, mode: &str) -> io::Result<()>;
}
impl Drop for Claude // closes stdin, kills the child if still running
```

Wire lines: user `{"type":"user","message":{"role":"user","content":text}}`;
allow `{"type":"control_response","response":{"subtype":"success","request_id":id,"response":{"behavior":"allow","updatedInput":input}}}`;
deny `…{"behavior":"deny","message":reason}`; answer = allow with
`updatedInput = input + {"answers":{question: label}}`; control requests
`{"type":"control_request","request_id":"h7-<n>","request":{"subtype":"interrupt"|"set_model"|"set_permission_mode", "model"|"mode": …}}`.
A reader thread parses stdout into the channel; at EOF it waits for the
child and sends `Ended { reason }` (`exited with code N`). Stderr is
drained by a second thread; its last lines go into the reason. On
Windows the child gets `CREATE_NO_WINDOW`.

- [ ] Tests against fake-claude: `args()` order; a text turn yields
  `Started…Text…TurnEnded` and the log has the user line; approval allow
  and deny write the right lines (`approval_allow.jsonl`); answer writes
  `answers`; `set_model`/`interrupt` lines are logged; process exit gives
  `Ended`. Implement; test; commit; PR.

### Task 4: `h7-history`

**Files:** `crates/h7-history/src/{lib.rs,chats.rs,transcript.rs,commands.rs}`,
`crates/h7-history/tests/fixtures/claude-home/…`, `tests/history.rs`.

**Interfaces (Produces):**

```rust
pub fn project_key(dir: &Path) -> String; // non-alphanumeric -> '-'
pub struct ChatSummary { pub id: String, pub title: String, pub cwd: Option<PathBuf>,
                         pub modified: SystemTime, pub path: PathBuf, pub here: bool }
pub fn list_chats(claude_dir: &Path, cwd: &Path) -> Vec<ChatSummary>; // here first, then newest
pub fn find_chat(claude_dir: &Path, id: &str) -> Option<ChatSummary>;
pub enum Entry { User(String), Text(String), ToolCall { id, name, input: Value },
                 ToolResult { id, output: String, is_error: bool }, Compacted }
pub fn load_transcript(path: &Path) -> io::Result<Vec<Entry>>;
pub enum Source { User, Project }
pub enum Kind { Command, Skill }
pub struct SlashCommand { pub name: String, pub description: String, pub source: Source, pub kind: Kind }
pub fn find_commands(claude_dir: &Path, repo: &Path) -> Vec<SlashCommand>;
```

Rules: title = `summary` line, else the first real user message (not
`isMeta`, not `isCompactSummary`, not tool results, `<command-name>`
turned into `/name args`, other `<…>` wrappers skipped), cut to one line;
files with no user message are skipped; only top-level `*.jsonl` in each
project dir; `isSidechain` lines skipped in transcripts. Commands:
`commands/**/*.md`, name = relative path without `.md`, subfolders joined
with `:`; description = frontmatter `description:` else the first body
line. Skills: `skills/<name>/SKILL.md`, frontmatter `name`/`description`.

- [ ] Fixture tree (hand-written in the real format, no real content):
  two projects, one summary-titled chat, one command chat, one compacted
  chat, one empty chat, one sidechain file in a subfolder; user and
  project commands (one nested); one skill.
- [ ] Tests first for each rule; implement; commit; PR.

### Task 5: `h7-core`

**Files:** `crates/h7-core/src/{lib.rs,home.rs,session.rs}`, `tests/core.rs`.

**Interfaces (Produces):**

```rust
pub use h7_claude::{Event, Question, QuestionOption, Approval};
pub use h7_history::{ChatSummary, SlashCommand, Source, Kind};
pub struct Config { pub claude: Option<PathBuf>, pub model: Option<String>,
                    pub permission_mode: Option<String>, pub theme: Option<String> }
pub struct Core { /* h7 home, claude dir, config */ }
pub enum Scope { Here(PathBuf), All }
pub enum Open { New(PathBuf), Chat(String) }
impl Core {
    pub fn new(h7_home: PathBuf, claude_dir: PathBuf) -> io::Result<Core>;
    pub fn from_env() -> io::Result<Core>; // $H7_HOME or ~/.h7; $CLAUDE_CONFIG_DIR or ~/.claude
    pub fn config(&self) -> &Config;
    pub fn h7_home(&self) -> &Path;
    pub fn list_chats(&self, scope: Scope) -> Vec<ChatSummary>; // names and pins from chats.json
    pub fn newest_chat_in(&self, dir: &Path) -> Option<ChatSummary>;
    pub fn open(&self, open: Open) -> io::Result<Session>;
    pub fn commands(&self, dir: &Path) -> Vec<SlashCommand>;
    pub fn rename_chat(&self, id: &str, name: &str) -> io::Result<()>;
}
#[derive(Clone)] pub struct Session { /* Arc<Mutex<State>> */ }
pub struct Status { pub cwd: PathBuf, pub session_id: Option<String>, pub model: Option<String>,
                    pub mode: String, pub context_tokens: u64, pub context_window: u64,
                    pub cost_usd: f64, pub busy: bool, pub running: bool }
impl Session {
    pub fn history(&self) -> Vec<Event>;     // the opened chat's transcript as events
    pub fn subscribe(&self) -> mpsc::Receiver<Event>;
    pub fn send(&self, text: &str) -> io::Result<()>; // starts claude on first use / after exit (--resume)
    pub fn approve(&self, request_id: &str, approval: Approval) -> io::Result<()>;
    pub fn answer(&self, request_id: &str, answers: BTreeMap<String, String>) -> io::Result<()>;
    pub fn interrupt(&self) -> io::Result<()>;
    pub fn set_model(&self, model: &str) -> io::Result<()>;
    pub fn set_mode(&self, mode: &str) -> io::Result<()>;
    pub fn status(&self) -> Status;
    pub fn slash_commands(&self) -> Vec<String>; // from the last Started
}
```

A pump thread per `claude` process folds each event into the state
(session id, model, mode, pending approvals with their input, usage,
busy) and forwards it to every subscriber (dropped receivers are
removed). `send` emits `UserMessage` to subscribers first. Before the
first message, `set_model`/`set_mode` just record the value for the
launch. `chats.json` is `{ "<session id>": { "name": "…", "pinned": false } }`.

- [ ] Tests (fake-claude, temp homes): open new + send emits
  `UserMessage, Started, …, TurnEnded` and status has session id/model;
  open an existing chat gives its history and the next send launches
  with `--resume <id>` in the chat's cwd; approval round trip uses the
  kept input; process exit then send restarts with `--resume`;
  `rename_chat` changes the listed title; config `claude` path honoured.
  Implement; commit; PR.

### Task 6: TUI, part 1: transcript, composer, status line

**Files:** `crates/h7/src/main.rs`, `crates/h7/src/tui/{mod.rs,app.rs,transcript.rs,render.rs,markdown.rs,composer.rs,theme.rs}`.

- `Transcript::apply(&Event)` builds items: `User`, `Assistant{text,
  streaming}`, `Thinking{done}`, `Tool{id,name,input,result,open}`,
  `Notice`. Done tools fold to one line (`✓ Bash  echo hi`), failures stay
  open with the first output lines, `Edit`/`MultiEdit`/`Write` show a
  short `-`/`+` diff. Ctrl+O toggles all tools open.
- `Composer`: text + cursor, Enter sends, Shift+Enter / Alt+Enter /
  Ctrl+J new line, arrows, Home/End, Backspace/Delete.
- Status line: folder, model, mode, `ctx 39k/1M`, `$0.01`, busy marker,
  script segments.
- `run()` loop: crossterm poll 50 ms, drain session events, redraw.
  Ctrl+C interrupts when busy, else clears input, else quits; Esc
  interrupts when busy.
- CLI: `h7`, `h7 --resume [id]`, `h7 --continue`.
- [ ] Tests: `Transcript` from fixture-like events; render to
  `TestBackend` and assert visible text (user message, assistant
  Markdown, folded tool, status segments); composer editing. Commit; PR.

### Task 7: TUI, part 2: approvals, questions, `/` menu, chat picker

**Files:** `crates/h7/src/tui/{menu.rs,picker.rs}`, `app.rs`, `render.rs`.

- Approval card above the input: `y` allow, `n` deny (composer text as
  the reason when given), `e` puts the input JSON into the composer;
  Enter then sends `AllowEdited`.
- Question picker: one question at a time, Up/Down, Space toggles for
  multi-select, Enter picks/advances, Esc denies.
- `/` menu: built-ins (`/clear`, `/model`, `/mode`, `/resume`,
  `/rename`, `/quit`), the user's Claude commands and skills
  (`Core::commands`), names from `Session::slash_commands`, and Luau
  commands; filtered by the typed prefix; Tab/Enter completes. Unknown
  `/x` goes to Claude as typed (the spike showed the CLI expands it).
- Chat picker: Ctrl+R or `/resume`; here first then all; typing
  filters; Enter opens (`Core::open(Open::Chat)`), Esc closes.
- [ ] Tests: key handling drives the fake-claude approval fixture end to
  end; menu filtering; picker filtering and open. Commit; PR. Then build
  the release binary to `target-lanes\bin\h7-it02.exe`.

### Task 8: `h7-lua`

**Files:** `crates/h7-lua/src/lib.rs` (+ `api.rs` if it grows),
`crates/h7-lua/tests/scripts.rs`; wire into `crates/h7/src/tui/app.rs`.

**Interfaces (Produces):**

```rust
pub struct Scripts { /* Lua, dirs, mtimes, commands, handlers, segments */ }
pub struct ScriptCommand { pub name: String, pub description: String }
pub enum Output { Notify(String), Error(String) }
impl Scripts {
    pub fn load(dirs: Vec<PathBuf>) -> Scripts;          // errors become Output::Error
    pub fn reload_if_changed(&mut self) -> bool;          // polls mtimes
    pub fn commands(&self) -> Vec<ScriptCommand>;
    pub fn run_command(&mut self, name: &str, args: &str, session: &Session) -> bool;
    pub fn dispatch(&mut self, event: &Event, session: &Session);
    pub fn status_segments(&self) -> Vec<String>;
    pub fn take_output(&mut self) -> Vec<Output>;
}
```

Lua API: `h7.command(name, description, fn(args, ctx))`,
`h7.on(event_type, fn(event, ctx))` (event = the `Event` as a table, its
`type` snake_case), `ctx.session:send(text)`, `ctx.notify(text)`,
`ctx.status(text)` (one segment per script file). Dirs:
`<h7 home>/scripts` and `<cwd>/.h7/scripts`, `*.luau`. A failing script
or callback becomes `Output::Error` and never panics.

- [ ] Tests: a command registers and runs; `h7.on("turn_ended")` fires;
  status segment set; syntax error reported, other scripts still load;
  edit file then `reload_if_changed` picks up the new command;
  `ctx.session:send` reaches fake-claude. Implement; wire into the TUI
  (menu, events, status, notifications); README; commit; PR.

## Self-review

- Spec coverage: every design section maps to a task (driving Claude: 2–3;
  history: 4; core API, `~/.h7`: 5; TUI: 6–7; scripts: 8; testing rules:
  all; spike: 1).
- Decided here: `-p` is passed (stream-json input needs print mode, as in
  iteration 01); custom commands are not expanded by H7 (the spike showed
  the CLI does it); `/compact` and other unknown `/x` go to Claude;
  history entries are mapped to `Event` in `h7-core` so `h7-history`
  keeps no H7 dependency; script reload polls mtimes instead of adding a
  file-watcher dependency.
