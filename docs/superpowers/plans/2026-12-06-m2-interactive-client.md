# H7 Milestone 2 — Interactive Client Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Bare `h7` opens a terminal UI: transcript, input box, session switcher, approval prompts, status line, and the screensaver when the tab goes idle. Approval requests reach every attached client and the first answer wins.

**Architecture:** The server gains turn tracking (a per-session input queue and turn ids), approval routing and `session.unsubscribe`; the wire protocol grows only by additive fields and methods, so `PROTOCOL_VERSION` stays 1. The client library gets a cancel-safe writer task. The TUI lives in the `h7` binary under `src/tui/`, split into a pure state model (`App`, driven by `Action`s, no I/O), a `ratatui` view, and a thin async runtime that connects the two to the `Client` and the terminal. Everything testable is tested without a terminal: the model with plain unit tests, the view with `ratatui::backend::TestBackend`.

**Tech Stack:** as Milestone 1, plus `ratatui` (the release whose crossterm dependency matches the workspace's crossterm 0.29; bump the workspace crossterm only if no such release exists) and `futures` for the crossterm event stream (`crossterm` feature `event-stream`).

Spec: `docs/superpowers/specs/2026-12-06-h7-architecture-design.md` (§2.3–2.6, M2). Milestone 1 contracts: `docs/superpowers/plans/2026-12-06-m1-core-slice.md` ("Shared contracts") — still binding except where this plan changes them.

## Global Constraints

- Works on Windows, Linux and macOS. No platform-only code without a `cfg` twin for the others.
- `PROTOCOL_VERSION` stays 1. Every protocol change here is additive: new methods, new optional fields with `#[serde(default)]` (and `skip_serializing_if = "Option::is_none"`), new capability strings. A Milestone 1 client must still work against this server, and this client must degrade cleanly against a server lacking a capability.
- The server advertises capabilities in `HelloResult.capabilities`: `"turns"`, `"approvals"`, `"unsubscribe"`.
- All paths and the socket name derive from the H7 home directory (`H7_HOME`, else `~/.h7`). Tests always set `H7_HOME` to a temp dir.
- No `unwrap()`/`expect()` outside tests, except on values proven infallible with a comment saying why.
- `thiserror` for library error types, `anyhow` only in the `h7` binary and in `h7-server`'s top-level `run`.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` must pass at the end of every task, on Windows and on Linux (WSL).
- TDD: write the failing test, watch it fail, implement, watch it pass, commit.
- One commit per task minimum, on branch `m2-interactive-client`. Commit messages carry no co-author or tooling attribution lines.
- Never start the real `claude` CLI from automated tests. Only Task 5's manual fixture-recording step and manual smoke check do.
- The TUI never blocks its event loop: all I/O is async; a server that stops answering must leave the UI responsive and quittable.
- The terminal is always restored (raw mode off, alternate screen left, cursor shown, mouse capture off) on every exit path, including panics.
- Debug builds only during development; never touch `target\release\h7.exe`.
- Do not push.

## File Structure

```
crates/h7-protocol/src/
  event.rs                 + turn fields on UserMessage / TurnCompleted
  methods.rs               + session.approve, session.unsubscribe, SessionSendResult, capability names
crates/h7-server/src/
  session.rs               + input queue, turn ids, pending approvals, eviction of exited sessions
  handlers.rs              + approve, unsubscribe, idempotent subscribe, create rejected while closing
  connection.rs            long-running requests handled off the read loop
  backend/mod.rs           + BackendCommand::Approval
  backend/fake.rs          + "approve" script
  backend/claude.rs        + permission prompts over stdio
  backend/process.rs       + process-tree kill
  backend/tree.rs          job object (Windows) / process group (Unix)
crates/h7-client/src/
  lib.rs                   writer task; typed helpers
crates/h7/src/
  main.rs                  bare `h7` opens the TUI
  tui/mod.rs               run(): terminal setup/restore, event loop
  tui/app.rs               App state, Action, Effect, update()
  tui/transcript.rs        events -> transcript items -> wrapped lines
  tui/view.rs              draw(frame, &App, &Theme)
  tui/keys.rs              key event -> Action
  tui/theme.rs             colours (time-of-day palette shared with the screensaver)
  screensaver/mod.rs       + embeddable entry point used by the TUI
crates/h7/tests/e2e.rs     + turn and approval e2e tests
```

## Shared contracts

### Protocol additions (`h7-protocol`)

```rust
// event.rs — additive fields
UserMessage { text: String, #[serde(default, skip_serializing_if = "Option::is_none")] turn: Option<u64> },
TurnCompleted { is_error: bool, result: Option<String>,
                #[serde(default, skip_serializing_if = "Option::is_none")] turn: Option<u64> },

// methods.rs
pub mod method {
    pub const SESSION_APPROVE: &str = "session.approve";
    pub const SESSION_UNSUBSCRIBE: &str = "session.unsubscribe";
}
pub mod capability {
    pub const TURNS: &str = "turns";
    pub const APPROVALS: &str = "approvals";
    pub const UNSUBSCRIBE: &str = "unsubscribe";
}
pub struct SessionSendResult { #[serde(default)] pub turn: Option<u64> }   // replaces Empty as the result of session.send
pub struct SessionApproveParams { pub session_id: String, pub approval_id: String, pub approved: bool }
pub struct SessionInfo { /* existing fields */ #[serde(default)] pub queued: u32,
                         #[serde(default)] pub pending_approvals: u32,
                         #[serde(default)] pub model: Option<String> }

pub mod code {
    pub const APPROVAL_NOT_PENDING: i32 = -32005;   // unknown id or already answered
    pub const SHUTTING_DOWN: i32 = -32006;          // session.create while the server is closing
}
```

`session.create` with a `prompt` also returns the turn: `SessionCreateResult { session_id, #[serde(default)] turn: Option<u64> }`.

### Turn semantics (server)

- Each session has a turn counter starting at 1 and a FIFO input queue.
- `session.send` assigns the next turn id and returns it at once. If no turn is in flight the message is dispatched now; otherwise it waits in the queue.
- Dispatch means: pass `UserMessage { text, turn }` through the bus; record the result in the log; send the backend the text of the recorded `UserMessage`. If the interceptors drop the message, record `TurnCompleted { is_error: true, result: Some("message was dropped before reaching the backend"), turn }` instead and move to the next queued message.
- The turn in flight ends at the backend's next `TurnCompleted`, which the server stamps with that turn id before it enters the bus. A `TurnCompleted` arriving with no turn in flight keeps `turn: None`.
- State is `running` while a turn is in flight or the queue is non-empty; `idle` otherwise. `session.state` notifications follow.
- When the session exits, the turn in flight and every queued turn, in turn order, is completed with `TurnCompleted { is_error: true, result: Some("session exited"), turn }`, recorded before `SessionExited`. Queued messages are not recorded as `UserMessage` and never reach the backend. `session.send` to an exited session fails as in Milestone 1.
- `session.interrupt` interrupts the turn in flight only; the queue is kept.

### Approval semantics (server)

- A backend emits `AgentEvent::ApprovalRequested { id, tool, input }`. The session records it as pending and forwards it like any event.
- `session.approve` from any client: if `approval_id` is pending, remove it, send `BackendCommand::Approval { id, approved }` to the backend, record `ApprovalResolved { id, approved }`, return `Empty`. Otherwise error `APPROVAL_NOT_PENDING`. First answer wins; the check-and-remove is atomic.
- Pending approvals are cancelled (recorded as `ApprovalResolved { approved: false }`) when the turn is interrupted or the session exits.
- `SessionInfo.pending_approvals` counts them. A subscriber replaying the log sees both events and can work out what is still pending.

```rust
// backend/mod.rs
pub enum BackendCommand { UserMessage(String), Interrupt, Approval { id: String, approved: bool }, Shutdown }
```

Fake backend script: the prompt `approve` emits `ApprovalRequested { id: "a1", tool: "shell", input: {"command":"echo hi"} }`, waits for `Approval`, then emits `AssistantText "approved"` or `"denied"` and `TurnCompleted`.

### Subscriptions

- `session.subscribe` is idempotent per (client, session): a second call replaces the first forwarder (replaying from the new `from_seq`) rather than duplicating the stream.
- `session.unsubscribe { session_id }` stops that client's forwarder; returns `Empty` whether or not one existed. After the response, no further `session.event` for that session reaches the client.

### `h7-client`

```rust
impl Client {
    // unchanged: connect, hello, request, next_notification
    pub fn has_capability(&self, name: &str) -> bool;
    /// Splits the notification stream off so requests and notifications can be driven from different tasks.
    pub fn take_notifications(&mut self) -> Option<tokio::sync::mpsc::Receiver<Notification>>;
}
```

Writes go through one writer task fed by a queue, so dropping a `request` future never leaves half a line on the wire. `Client::request` takes `&self` and may be called concurrently.

### TUI model (`crates/h7/src/tui/app.rs`)

```rust
pub struct App { /* sessions, active session id, per-session transcript + scroll, input buffer + cursor + history,
                    mode, status message, last activity instant, capabilities */ }
pub enum Mode { Normal, Switcher { selected: usize }, Approval { approval_id: String }, Help, Screensaver }
pub enum Action {
    Key(crossterm::event::KeyEvent), Paste(String), Resize(u16, u16), Mouse(crossterm::event::MouseEvent), FocusGained, Tick(std::time::Instant),
    Sessions(Vec<SessionInfo>), Event { session_id: String, seq: u64, event: AgentEvent },
    State { session_id: String, state: SessionState }, Created { session_id: String },
    RequestFailed { effect: Effect, message: String }, Disconnected,
}
pub enum Effect {
    Send { session_id: String, text: String }, Create { text: Option<String> }, Interrupt { session_id: String },
    Approve { session_id: String, approval_id: String, approved: bool }, Subscribe { session_id: String, from_seq: u64 },
    Unsubscribe { session_id: String }, Close { session_id: String }, RefreshSessions, Quit,
}
impl App {
    pub fn new(cwd: PathBuf, capabilities: Vec<String>, idle_after: Option<Duration>, now: Instant) -> Self;
    pub fn update(&mut self, action: Action) -> Vec<Effect>;   // pure: no I/O, no clock reads
}
```

`update` is the only way state changes. The runtime turns `Effect`s into client requests and feeds results back as `Action`s: a successful `Create` comes back as `Created` with the id from `SessionCreateResult` (the model switches to it; it never guesses a new session from the list), and a failed request comes back as `RequestFailed` carrying the effect that failed, so the model undoes only that (a failed `Approve` restores that one prompt; a failed `Create` clears the pending-create state). Every mouse event counts as activity; wheel up/down scrolls the transcript by 3 wrapped lines with the same follow and clamp rules as paging. The runtime ticks at least 4 times a second.

The model owns layout arithmetic and the view takes every area from it: `transcript_width(columns)`, `transcript_height()`, and `input_layout(width) -> (rows, cursor_row, cursor_col)` which accounts for wrapping of long input lines (1–8 rows, then the input scrolls). The transcript has no side borders and no separator rows. The approval bar is one row; `v` opens the full pretty-printed input as an overlay above the bar, not inside it.

### Keys

| Key | Normal mode |
|---|---|
| Enter | send the input (creates a session first if there is none) |
| Shift+Enter, Alt+Enter, Ctrl+J | newline in the input |
| Esc | interrupt the running turn; if idle, clear the input |
| Ctrl+C | interrupt if a turn is running; otherwise quit when pressed twice within 2 s |
| Ctrl+D | quit when the input is empty |
| Ctrl+N | new session in the client's working directory |
| Ctrl+S | open the session switcher |
| Ctrl+W | close the active session (asks `y/n` in the status line) |
| PageUp / PageDown, mouse wheel | scroll the transcript; End jumps to the bottom and resumes following |
| Up / Down | input history when the input is one line |
| F1 | help overlay listing these keys |

Switcher: Up/Down or j/k move, Enter switches, n new, x closes the selected session, Esc returns. Approval: `y` or Enter approves, `n` or Esc denies, `v` toggles the full input. Screensaver: any key, mouse movement, paste or focus gain leaves it (the key is consumed).

### Layout

```
┌ transcript (fills) ────────────────────────────────┐
│ > user text                                        │
│ assistant text, wrapped to the width               │
│ ⏵ tool name  one-line summary of the input         │
│ ✗ tool error first line                            │
├ approval bar (only when one is pending) ───────────┤
│ Allow shell: echo hi ?  [y] allow  [n] deny  [v]   │
├ input (1–8 lines, grows with content) ─────────────┤
│ ›                                                  │
└ status line ───────────────────────────────────────┘
  ● a1b2c3  claude · opus  running  +2 queued  1.2k↑ 3.4k↓ $0.04   2/3 sessions   F1 help
```

Flat, no shadows or 3-D effects; borders are single thin lines or none. Colours come from the screensaver's time-of-day palette (`tui/theme.rs` re-uses that function) with `--no-color` and `NO_COLOR` honoured. Below 40 columns or 8 rows the view shows only `terminal too small`.

### `h7` command additions

```
h7 [--idle-secs N] [--no-color] [--session ID]
       open the TUI. --idle-secs: seconds without input before the screensaver (default 300; 0 disables).
       --session attaches to that session instead of the most recent one for this working directory.
h7 approve <SESSION_ID> <APPROVAL_ID> [--deny]     answer a pending approval from a script
```

`h7 send` drops its client-side busy check and follows its own turn id; against a server without `"turns"` it falls back to the Milestone 1 behaviour.

---

### Task 1: Turn tracking and send queue

**Files:**
- Modify: `crates/h7-protocol/src/{event.rs,methods.rs}`, `crates/h7-server/src/{session.rs,handlers.rs,lib.rs}`, `crates/h7-server/src/backend/fake.rs` (only if a script is missing), `crates/h7/src/cmd/{mod.rs,send.rs,run.rs}`, `crates/h7/src/render.rs`
- Test: unit tests in `session.rs`, `crates/h7-server/tests/server.rs`, `crates/h7/tests/e2e.rs`, golden tests in `h7-protocol`

**Interfaces:**
- Consumes: Milestone 1 `SessionManager`, `follow()` in `cmd/mod.rs`.
- Produces: the protocol additions for turns, `SessionManager::send(&self, id, text) -> Result<u64, SessionError>`, capability `"turns"`, `SessionInfo.queued` and `SessionInfo.model`.

- [ ] **Step 1:** Golden tests in `h7-protocol`: `UserMessage` and `TurnCompleted` without `turn` serialise byte-for-byte as in Milestone 1; with `turn` they carry `"turn":N`; Milestone 1 JSON (no `turn`, `SessionInfo` without the new fields, `session.send` result `{}`) still deserialises. Implement. Pass.
- [ ] **Step 2:** Failing unit tests in `session.rs` for each bullet of "Turn semantics": ids start at 1 and are returned at once; a send during a slow turn is queued, its `UserMessage` is recorded only after the first `TurnCompleted`, and each `TurnCompleted` carries its own turn; state stays `running` until the queue drains; an interceptor that drops `UserMessage` yields the error `TurnCompleted` and the backend receives nothing; an interceptor that rewrites the text makes the backend receive the rewritten text; exit with queued messages completes every outstanding turn with an error before `SessionExited`; an unsolicited `TurnCompleted` keeps `turn: None`. Implement. Pass.
- [ ] **Step 3:** `session.send` returns `SessionSendResult`; `session.create` returns the prompt's turn; `HelloResult.capabilities` contains `"turns"`; `SessionInfo` carries `queued` and `model` (from `SessionStarted`). Server integration test over a real connection.
- [ ] **Step 4:** `h7 send` and `h7 run` follow by turn id (`Stop::Turn(u64)`), remove the client-side busy check and the text-matching `Stop::TurnOf`; fallback to "next `TurnCompleted`" when the server lacks `"turns"`. e2e: start a slow turn, `h7 send` a second message at once — it prints only its own turn's output and exits 0; two concurrent `h7 send` with identical text each get their own answer.
- [ ] **Step 5:** Update the README limits (remove the busy-session note). Full run on Windows and Linux. Commit: "Track turns and queue sends on the server".

### Task 2: Connection and subscription hardening

**Files:**
- Modify: `crates/h7-server/src/{connection.rs,handlers.rs,state.rs,session.rs}`, `crates/h7-protocol/src/methods.rs`
- Test: `crates/h7-server/tests/server.rs`, unit tests beside the code

**Interfaces:**
- Consumes: Task 1.
- Produces: `session.unsubscribe`, idempotent subscribe, capability `"unsubscribe"`, error `SHUTTING_DOWN`, non-blocking request handling.

- [ ] **Step 1:** Failing test: a client subscribes twice to one session and receives each event once. Failing test: after `session.unsubscribe` returns, a further turn produces no `session.event` for that client while a second client still receives it. Implement per "Subscriptions". Pass.
- [ ] **Step 2:** Failing test: while `session.close` on a session whose backend ignores shutdown is still waiting, the same connection's `server.status` is answered within 500 ms and a `session.interrupt` for another session is delivered. Fix: requests that can wait (`session.close`, `server.shutdown`, `session.create`) run in tasks tracked by the connection and aborted when it ends; responses may arrive out of order (ids correlate them); every other request stays in order. Pass.
- [ ] **Step 3:** Failing test: `session.create` after `server.shutdown` has begun returns `SHUTTING_DOWN` and leaves no session behind. Implement. Pass.
- [ ] **Step 4:** `ClientHandle.outbound` becomes private with a test-only accessor; the slow-client timeout is a field set at registration (default 5 s) and `lagging_subscriber_gets_every_event_once_in_order` uses a long one. `send` races `reserve()` against the session reaching `exited`.
- [ ] **Step 5:** Exited sessions: keep at most 20 exited sessions in memory (oldest evicted first; their `.jsonl` stays on disk); `session.list` shows the rest. Test with a limit injected as 2.
- [ ] **Step 6:** `h7 server run` handles Ctrl+C (all platforms) and SIGTERM (Unix) by running the same path as `server.shutdown`. Test on Unix by signalling a spawned server; on Windows the test is `cfg`-skipped and that is stated in the report.
- [ ] **Step 7:** Full run. Commit: "Unsubscribe, concurrent long requests, shutdown guards".

### Task 3: Client library writer task

**Files:**
- Modify: `crates/h7-client/src/lib.rs`
- Test: unit tests in `h7-client`

**Interfaces:**
- Consumes: Milestone 1 `Client`.
- Produces: `Client::has_capability`, `Client::take_notifications`, `request(&self, …)` callable concurrently and cancel-safe.

- [ ] **Step 1:** Failing test: against a scripted listener that reads slowly, start a request with a 1 MiB parameter, drop its future after 10 ms, then make a second request; the listener must read two complete, valid JSON lines (or exactly one, the second) and never a torn one. Implement the writer task (bounded queue of serialised lines; the task ends when the client drops). Pass.
- [ ] **Step 2:** Failing test: 50 concurrent `request` calls through `&self` each get their own response. Failing test: when the connection drops, every pending request resolves to `ClientError::Closed` and `take_notifications`' receiver ends. Pass.
- [ ] **Step 3:** `has_capability`, `take_notifications` (after it, `next_notification` returns `None`), with tests. The client compares `HelloResult.server_version` with its own and exposes `pub fn server_is_older(&self) -> bool` (semver-less string inequality is enough; used by the TUI to hint `h7 server restart`).
- [ ] **Step 4:** Full run. Commit: "Client: writer task, concurrent requests, capability helpers".

### Task 4: Approval routing

**Files:**
- Modify: `crates/h7-protocol/src/methods.rs`, `crates/h7-server/src/{session.rs,handlers.rs}`, `crates/h7-server/src/backend/{mod.rs,fake.rs,process.rs,claude.rs}` (the last two only to accept and ignore the new command), `crates/h7/src/{main.rs,render.rs}`, `crates/h7/src/cmd/approve.rs`
- Test: unit tests in `session.rs`, `crates/h7-server/tests/server.rs`, `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces: `session.approve`, `BackendCommand::Approval`, capability `"approvals"`, `SessionInfo.pending_approvals`, `h7 approve`, the fake `approve` script.

- [ ] **Step 1:** Fake backend `approve` script as specified, with its own unit test.
- [ ] **Step 2:** Failing unit tests for each bullet of "Approval semantics": approve → backend gets `Approval { approved: true }`, log has `ApprovalResolved`; deny likewise; second answer → `APPROVAL_NOT_PENDING`; unknown id → same; 20 concurrent answers → exactly one succeeds; interrupt cancels pending approvals; session exit cancels them before `SessionExited`; `pending_approvals` counts. Implement. Pass.
- [ ] **Step 3:** Server integration test: two clients subscribed; both receive `ApprovalRequested`; client B approves; both receive `ApprovalResolved` then the turn's text; client A's late answer gets `APPROVAL_NOT_PENDING`.
- [ ] **Step 4:** `h7 approve <session> <id> [--deny]`; `render.rs` prints `[approval a1] shell {"command":"echo hi"}` and `[approved a1]` / `[denied a1]`. e2e: `h7 run approve` in the background, `h7 approve`, the run prints `approved` and exits 0.
- [ ] **Step 5:** README: approvals section. Full run. Commit: "Route approvals: first answer wins".

### Task 5: Claude Code permission prompts

**Files:**
- Modify: `crates/h7-server/src/backend/claude.rs`
- Create: `crates/h7-server/tests/fixtures/claude/approval_*.jsonl`
- Test: unit tests in `claude.rs`

**Interfaces:**
- Consumes: Task 4's `BackendCommand::Approval` and `ApprovalRequested`.
- Produces: the Claude adapter maps the CLI's permission requests to `ApprovalRequested` and answers them.

- [ ] **Step 1 (manual, real CLI):** Find how the installed `claude` CLI asks for permission in stream-json mode. Start from `claude --help` and the existing `claude_args`; the expected mechanism is `--permission-prompt-tool stdio`, which makes the CLI emit a `control_request` with `subtype: "can_use_tool"` on stdout and wait for a `control_response` on stdin. Confirm against the installed version; do not trust this description over what the CLI does. Record one run where a tool needs permission and is allowed, and one where it is denied, in a scratch directory with a harmless prompt (e.g. "create a file named probe.txt containing hi"). Save sanitised fixtures: no user name, home path, email, API key, account or organisation ids.
- [ ] **Step 2:** Failing parser tests against the fixtures: the permission request line becomes `ApprovalRequested { id: <request id>, tool, input }`; nothing else in the fixture changes meaning; unmapped lines still become `Raw`.
- [ ] **Step 3:** Failing tests for `approval_line(id, approved, …)`: the exact stdin line for allow and for deny, matching what the recorded runs needed. Implement; wire `BackendCommand::Approval` to it; add the flag to `claude_args` unless the session's `permission_mode` makes prompts impossible (e.g. `bypassPermissions`), in which case arguments are as in Milestone 1.
- [ ] **Step 4 (manual, real CLI):** Smoke check: `h7 run "create a file named probe.txt containing hi"` in a scratch directory shows `[approval …]`; `h7 approve` lets it finish and the file exists; a second run denied leaves no file. At most six real CLI runs in this task.
- [ ] **Step 5:** If the installed CLI offers no machine-readable permission prompt, stop and report BLOCKED with the evidence rather than inventing one.
- [ ] **Step 6:** README: note the default permission behaviour. Full run. Commit: "Claude adapter: route permission prompts".

### Task 6: Process-tree kill

**Files:**
- Create: `crates/h7-server/src/backend/tree.rs`
- Modify: `crates/h7-server/src/backend/process.rs`, `crates/h7-server/examples/echo_lines.rs`
- Test: unit tests in `process.rs`

**Interfaces:**
- Consumes: the Milestone 1 process driver.
- Produces: a hard kill that reaches the child's descendants.

- [ ] **Step 1:** `echo_lines` gains a `spawn-child` mode: it starts a second `echo_lines` that sleeps for 60 s, prints that child's pid as a JSON line, and keeps running.
- [ ] **Step 2:** Failing test: spawn it through the driver, read the grandchild pid, drop the handle; within 5 s the grandchild is gone (check liveness per platform: `OpenProcess` + exit code on Windows, `kill(pid, 0)` on Unix). Same for `Shutdown` after the grace period.
- [ ] **Step 3:** Implement `tree.rs`: Windows — a job object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, the child assigned right after spawn, `TerminateJobObject` on kill (use the `windows-sys` crate, Windows-only dependency); Unix — the child in its own process group (`process_group(0)`) and `killpg` with `SIGKILL` on kill. A failure to set either up is logged and falls back to the Milestone 1 direct kill. Every `unsafe` block has a safety comment. Pass on Windows and Linux.
- [ ] **Step 4:** Remove the "kill reaches only the direct child" comments. Full run. Commit: "Kill the whole backend process tree".

### Task 7: TUI model

**Files:**
- Create: `crates/h7/src/tui/{mod.rs,app.rs,transcript.rs,keys.rs}`
- Test: unit tests in each file

**Interfaces:**
- Consumes: protocol types.
- Produces: `App`, `Action`, `Effect`, `Mode` exactly as in "TUI model"; `transcript::Item` and `transcript::wrap(items, width) -> Vec<Line>`; `keys::map`.

No terminal and no network in this task: everything is pure and unit-tested.

- [ ] **Step 1:** `transcript.rs`: `Item` enum (`User`, `Assistant`, `Tool { id, name, summary, status }`, `Approval { id, tool, summary, outcome }`, `Error`, `Exited`, `Notice`); `apply(&mut Vec<Item>, seq, &AgentEvent)` — consecutive `AssistantText` chunks with `partial: true` extend one item and a following non-partial replaces it; `ToolResult` updates its `ToolCall` by id; `ApprovalResolved` updates its request; `Raw`, `Usage`, `Unknown` add nothing; a seq not greater than the last applied is ignored. Tests for each rule.
- [ ] **Step 2:** `wrap`: word-wrap to a width with Unicode width awareness (`unicode-width`), preserving blank lines and code-block indentation, never splitting inside a grapheme; a one-line tool summary is truncated with `…`. Tests include CJK and emoji widths and width 1.
- [ ] **Step 3:** `app.rs` input editing: insert, newline, backspace/delete, left/right/home/end, word-left/right (Ctrl+arrows), paste (multi-line), history up/down; the cursor never leaves a char boundary. Tests.
- [ ] **Step 4:** `app.rs` session handling: `Sessions` action sets the list and picks the active session (the `--session` id, else the most recent for this cwd, else none); `Event`/`State` actions update the matching session only; usage totals accumulate from `Usage`; pending approval tracked from the event stream and puts the app in `Mode::Approval` only when it belongs to the active session; switching emits `Unsubscribe` for the old and `Subscribe { from_seq: last applied }` for the new. Tests.
- [ ] **Step 5:** `keys.rs` and `update` for every row of "Keys": each key in each mode produces the stated state change and `Effect`s. Enter with no session emits `Create { text: Some(input) }`. Scrolling: PageUp stops following; new events do not move a scrolled view; End resumes. Tests table-driven per mode.
- [ ] **Step 6:** Idle: `Tick(now)` moves to `Mode::Screensaver` when `now - last_activity >= idle_after`, never while an approval is pending for the active session, never when `idle_after` is `None`; any `Key`, `Paste`, `Mouse` or `FocusGained` leaves it, resets the timer and is otherwise consumed. Events arriving during the screensaver are still applied. Tests.
- [ ] **Step 7:** `Disconnected` sets a sticky status "server connection closed — press any key to quit"; the next key emits `Quit`. `RequestFailed` shows the message in the status line for 5 s (cleared by `Tick`). Tests. Commit: "TUI: state model".

### Task 8: TUI view

**Files:**
- Create: `crates/h7/src/tui/{view.rs,theme.rs}`
- Modify: `crates/h7/Cargo.toml`, root `Cargo.toml` (ratatui, unicode-width), `crates/h7/src/screensaver/mod.rs` (expose the palette)
- Test: unit tests in `view.rs` using `ratatui::backend::TestBackend`

**Interfaces:**
- Consumes: Task 7's `App`.
- Produces: `view::draw(frame: &mut ratatui::Frame, app: &App, theme: &Theme)` (the runtime builds the theme, so the view reads neither the clock nor the environment), `theme::Theme::for_hour(hour, no_color)`.

- [ ] **Step 1:** `theme.rs`: build the palette from the screensaver's time-of-day function (move it to a shared place rather than copying it); `no_color` yields a theme with no colours at all. Test: `no_color` produces only default styles.
- [ ] **Step 2:** Failing `TestBackend` tests, one per region of "Layout", asserting on buffer text: transcript shows user / assistant / tool / error items with their markers and wraps to the width; the view follows the bottom and honours scroll offset; the input grows from 1 to 8 lines and then scrolls, with the cursor placed correctly (including after wide characters); the status line shows id, backend, model, state, queued count, tokens and cost, and `n/m sessions`; the approval bar appears only when pending. Implement `draw`. Pass.
- [ ] **Step 3:** Overlays: switcher (list with state and cwd, selection highlighted), help (the key table), and the too-small message. Tests at 80×24, 40×8 and 39×8.
- [ ] **Step 4:** Empty state: with no sessions the transcript area shows the H7 mark (a small static version from the screensaver's logo, at most 9 rows) and "Type a message and press Enter to start a session". Test.
- [ ] **Step 5:** A property-style test: for 200 pseudo-random sizes between 1×1 and 200×60 (fixed seed) and a fixture app state, `draw` never panics. Commit: "TUI: view".

### Task 9: TUI runtime and `h7` entry point

**Files:**
- Modify: `crates/h7/src/tui/mod.rs`, `crates/h7/src/main.rs`, `crates/h7/src/screensaver/mod.rs`
- Test: `crates/h7/src/tui/mod.rs` unit tests with a fake terminal and a real test server; `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: Tasks 3, 7, 8.
- Produces: `tui::run(args: TuiArgs) -> anyhow::Result<()>`; bare `h7` and its flags; `screensaver::Frame`-level entry the TUI can drive.

- [ ] **Step 1:** Split the loop from the terminal: `async fn drive<B: ratatui::backend::Backend>(terminal: &mut Terminal<B>, client: Client, input: impl Stream<Item = TermEvent>, args, clock) -> anyhow::Result<()>`. It owns the `App`; it selects over input, notifications, effect results and a 250 ms tick; every `Effect` runs as a spawned request whose failure comes back as `Action::RequestFailed`; it redraws only when something changed.
- [ ] **Step 2:** Failing integration tests using `TestBackend`, a scripted input stream and a real server with the fake backend: (a) typing `hello` + Enter with no sessions creates one and the transcript shows `> hello` and `echo: hello`; (b) a second driver attached to the same session shows the same transcript; (c) the `approve` script shows the approval bar, `y` resolves it and `approved` appears; (d) Ctrl+N then the switcher lists two sessions and switching shows the other transcript without duplicated lines; (e) stopping the server shows the disconnected status and the next key ends `drive` with `Ok`; (f) with a 1 s idle time and a controllable clock the screensaver shows and a key returns to the transcript. Implement. Pass.
- [ ] **Step 3:** Screensaver embedding: refactor `screensaver::run` so its frame rendering can be driven from `drive` (same animation, same exit animation, 60 fps only while it is showing; the TUI's own tick stays 250 ms otherwise). `h7 screensaver` keeps working exactly as before — its existing tests must pass unchanged.
- [ ] **Step 4:** `tui::run`: enter raw mode, alternate screen, bracketed paste, mouse capture and focus reporting; restore all of them through a guard that also runs from a panic hook; then `drive` with the real crossterm event stream. `main.rs`: no subcommand → `tui::run`; flags as in "`h7` command additions"; when stdout is not a terminal print a one-line hint to use `h7 run` and exit 2.
- [ ] **Step 5:** e2e: `h7` with stdout piped exits 2 with the hint; `h7 --help` lists the new flags. Manual check list in the report (the implementer cannot drive a real terminal): what to try by hand and what to expect.
- [ ] **Step 6:** Full run. Commit: "TUI: runtime, bare h7, idle screensaver".

### Task 10: Hardening and docs

**Files:**
- Modify: whichever files the tests below require; `README.md`; `crates/h7-protocol/src/transport.rs`
- Test: `crates/h7/tests/e2e.rs`, `crates/h7-server/tests/server.rs`, unit tests

**Interfaces:**
- Consumes: everything above. Produces no new public API.

- [ ] **Step 1:** Windows pipe ownership: create the pipe with a security descriptor that grants access to the current user only (check what `interprocess` 2.4 offers under `os::windows::security_descriptor` before reaching for raw FFI), and have the client verify the pipe server's owner where the API allows. Test on Windows that the listener binds and a same-user client connects; state plainly in the report what could not be tested (a second user).
- [ ] **Step 2:** Server bind lock: `h7 server run` takes `server.lock` around bind so two manual starts cannot race on Unix. Test: two `server run` processes started together → exactly one stays up, the other exits non-zero with "already running".
- [ ] **Step 3:** Codec golden tests left from Milestone 1: no trailing newline at end of stream, CRLF line, a message split across reads, `write_message` appends exactly one `\n`, `"result": null`.
- [ ] **Step 4:** Failing test: a turn producing 20 000 events is followed by a TUI driver without unbounded memory growth in the server's per-client queue (the queue bound holds) and the transcript keeps at most 10 000 items per session in the client (oldest dropped, a `Notice` item says so). Fix. Pass.
- [ ] **Step 5:** No-gap stress test: 8 subscribers attach at random points during a 2 000-event turn; every one ends with exactly seqs `1..=N` in order.
- [ ] **Step 6:** README: the TUI (keys table, flags, idle screensaver), approvals, queueing, what changed since Milestone 1, current limits. `h7 server logs [-f]` tails the server log (spec §4) with an e2e test.
- [ ] **Step 7:** Full run on Windows and Linux. Commit: "Harden M2; document the TUI".

## Done when

- Bare `h7` opens the TUI; a message typed there runs through the real Claude CLI and the answer appears (manual check by the user).
- Two TUIs on one session show the same transcript; an approval answered in one clears in both.
- `h7 send` during a running turn queues and prints only its own turn.
- Killing a session kills its whole process tree.
- The screensaver appears after the idle time and any activity returns to the transcript.
- All tests pass on Windows and Linux; CI covers macOS.
