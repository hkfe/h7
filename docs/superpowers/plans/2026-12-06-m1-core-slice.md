# H7 Milestone 1 — Core Slice Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `h7 run "prompt"` starts the server if needed, runs Claude Code as the backend and streams its output; `h7 attach` from a second terminal shows the same live session.

**Architecture:** One Cargo workspace and one binary. `h7-protocol` holds the wire types, framing and local-socket transport. `h7-server` is a library that owns clients, sessions, the event bus and backend adapters. `h7-client` finds or starts the server and speaks the protocol. The `h7` binary provides the commands and runs the server from the same executable.

**Tech Stack:** Rust (edition 2024, toolchain 1.95), tokio, serde/serde_json, interprocess 2.x (local sockets), clap 4 (derive), tracing + tracing-appender, thiserror, anyhow, async-trait, crossterm and chrono (existing screensaver).

Spec: `docs/superpowers/specs/2026-12-06-h7-architecture-design.md`

## Global Constraints

- Works on Windows, Linux and macOS. No platform-only code without a `cfg` twin for the others.
- Protocol: JSON-RPC 2.0, one JSON object per line, UTF-8, `\n` terminated. `PROTOCOL_VERSION = 1`.
- The first message on a connection must be `hello`; anything else is answered with error `-32000` and the connection is closed.
- All paths and the socket name derive from the H7 home directory: `H7_HOME` env var if set, otherwise `~/.h7`. Tests always set `H7_HOME` to a temp dir so they never touch a real server.
- No `unwrap()`/`expect()` outside tests, except on values proven infallible with a comment saying why.
- `thiserror` for library error types, `anyhow` only in the `h7` binary and in `h7-server`'s top-level `run`.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` must pass at the end of every task.
- TDD: write the failing test, watch it fail, implement, watch it pass, commit.
- One commit per task minimum, on branch `m1-core-slice`. End every commit message with the line `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
- Never start the real `claude` CLI from automated tests. Only Task 8's manual fixture-recording step and manual smoke check do.
- Do not push.

## File Structure

```
Cargo.toml                         workspace manifest, shared deps and lints
.github/workflows/ci.yml           fmt + clippy + test on windows/ubuntu/macos
crates/h7-protocol/src/
  lib.rs                           re-exports, PROTOCOL_VERSION
  rpc.rs                           JSON-RPC envelope types and error codes
  event.rs                         AgentEvent, SessionState
  methods.rs                       method names, params and result types
  codec.rs                         line framing: write_message, MessageReader
  paths.rs                         home dir, log/session dirs, socket naming
  transport.rs                     bind() / connect() over interprocess
crates/h7-server/src/
  lib.rs                           ServerConfig, run()
  state.rs                         shared ServerState (clients, sessions, shutdown)
  connection.rs                    per-client read/write loops, handshake gate
  handlers.rs                      method dispatch
  bus.rs                           Interceptor trait, EventBus
  session.rs                       Session, SessionManager, replay, log files
  backend/mod.rs                   Backend trait, SessionConfig, BackendHandle, registry
  backend/fake.rs                  in-process scripted backend for tests
  backend/process.rs               JSON-lines child-process driver
  backend/claude.rs                Claude Code adapter and parser
crates/h7-server/tests/fixtures/claude/*.jsonl   recorded real CLI output
crates/h7-client/src/
  lib.rs                           Client: connect, request, notifications
  autostart.rs                     lock-guarded detached spawn and back-off
crates/h7/src/
  main.rs                          clap command tree
  cmd/{run,attach,ls,send,close,server}.rs
  render.rs                        AgentEvent -> plain text
  screensaver/{mod.rs,logo.rs}     existing animated logo, moved
crates/h7/tests/e2e.rs             end-to-end tests against the fake backend
```

## Shared contracts

These are the names every task uses. Implement them exactly.

### `h7-protocol::rpc`

```rust
pub const JSONRPC: &str = "2.0";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Message {
    Request(Request),
    Response(Response),
    Notification(Notification),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Outcome {
    #[serde(rename = "result")]
    Ok(serde_json::Value),
    #[serde(rename = "error")]
    Err(RpcError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

pub mod code {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const NOT_INITIALIZED: i32 = -32000;
    pub const VERSION_MISMATCH: i32 = -32001;
    pub const SESSION_NOT_FOUND: i32 = -32002;
    pub const BACKEND_FAILED: i32 = -32003;
    pub const UNKNOWN_BACKEND: i32 = -32004;
}
```

Constructors: `Request::new(id, method, params)`, `Response::ok(id, value)`, `Response::err(id, RpcError)`, `Notification::new(method, params)`, `RpcError::new(code, message)`.

### `h7-protocol::event`

```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    SessionStarted { backend: String, model: Option<String>, backend_session_id: Option<String> },
    UserMessage { text: String },
    AssistantText { text: String, partial: bool },
    ToolCall { id: String, name: String, input: serde_json::Value },
    ToolResult { id: String, output: serde_json::Value, is_error: bool },
    ApprovalRequested { id: String, tool: String, input: serde_json::Value },
    ApprovalResolved { id: String, approved: bool },
    Usage { input_tokens: u64, output_tokens: u64, cost_usd: Option<f64> },
    TurnCompleted { is_error: bool, result: Option<String> },
    BackendError { message: String },
    SessionExited { code: Option<i32> },
    Raw { backend: String, data: serde_json::Value },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState { Starting, Running, Idle, Exited }
```

`UserMessage` is an addition to the spec's table: without it a client that attaches late cannot see what was asked.

### `h7-protocol::methods`

```rust
pub mod method {
    pub const HELLO: &str = "hello";
    pub const SERVER_STATUS: &str = "server.status";
    pub const SERVER_SHUTDOWN: &str = "server.shutdown";
    pub const SESSION_CREATE: &str = "session.create";
    pub const SESSION_LIST: &str = "session.list";
    pub const SESSION_SUBSCRIBE: &str = "session.subscribe";
    pub const SESSION_SEND: &str = "session.send";
    pub const SESSION_INTERRUPT: &str = "session.interrupt";
    pub const SESSION_CLOSE: &str = "session.close";
    // server -> client notifications
    pub const SESSION_EVENT: &str = "session.event";
    pub const SESSION_STATE: &str = "session.state";
}

pub enum ClientKind { Cli, Plugin, Remote, Other }            // serde snake_case
pub struct ClientInfo { pub name: String, pub version: String, pub kind: ClientKind, pub pid: u32, pub cwd: PathBuf }
pub struct HelloParams { pub protocol_version: u32, pub client: ClientInfo, pub capabilities: Vec<String> }
pub struct HelloResult { pub protocol_version: u32, pub server_version: String, pub client_id: u64, pub capabilities: Vec<String> }

pub struct ServerStatusResult { pub server_version: String, pub protocol_version: u32, pub pid: u32, pub uptime_ms: u64, pub clients: u32, pub sessions: u32 }

pub struct SessionCreateParams { pub backend: String, pub cwd: PathBuf, pub prompt: Option<String>, pub permission_mode: Option<String> }
pub struct SessionCreateResult { pub session_id: String }
pub struct SessionInfo { pub id: String, pub backend: String, pub cwd: PathBuf, pub state: SessionState, pub created_at_ms: u64, pub last_seq: u64 }
pub struct SessionListResult { pub sessions: Vec<SessionInfo> }
pub struct SessionSubscribeParams { pub session_id: String, pub from_seq: u64 }
pub struct SessionSubscribeResult { pub last_seq: u64 }
pub struct SessionSendParams { pub session_id: String, pub text: String }
pub struct SessionIdParams { pub session_id: String }
pub struct Empty {}                                            // result of send/interrupt/close/shutdown

pub struct SessionEventParams { pub session_id: String, pub seq: u64, pub event: AgentEvent }
pub struct SessionStateParams { pub session_id: String, pub state: SessionState }
```

All derive `Debug, Clone, PartialEq, Serialize, Deserialize`. Sequence numbers start at 1; `from_seq: 0` means "everything". `session.subscribe` replays every stored event with `seq > from_seq` as `session.event` notifications, in order, before any live event, with no gaps or duplicates.

### `h7-protocol::paths` and `transport`

```rust
pub fn home_dir() -> PathBuf;        // $H7_HOME, else <user home>/.h7
pub fn logs_dir() -> PathBuf;        // <home>/logs
pub fn sessions_dir() -> PathBuf;    // <home>/sessions
pub fn lock_file() -> PathBuf;       // <home>/server.lock

pub type Stream = interprocess::local_socket::tokio::Stream;
pub type Listener = interprocess::local_socket::tokio::Listener;
pub fn bind() -> std::io::Result<Listener>;        // fails with AddrInUse if a live server owns it
pub async fn connect() -> std::io::Result<Stream>;
```

Socket naming: on Unix, the file `<home>/h7.sock`. On Windows, the named pipe `h7-<username>` when `H7_HOME` is unset, and `h7-<username>-<16 hex digits of an FNV-1a hash of the H7_HOME path>` when it is set, so each test home gets its own pipe.

### `h7-protocol::codec`

```rust
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, msg: &Message) -> std::io::Result<()>;
pub struct MessageReader<R> { /* BufReader<R> + line buffer */ }
impl<R: AsyncRead + Unpin> MessageReader<R> {
    pub fn new(reader: R) -> Self;
    /// Ok(None) at clean end of stream.
    pub async fn next(&mut self) -> Result<Option<Message>, CodecError>;
}
pub enum CodecError { Io(std::io::Error), Parse(serde_json::Error), LineTooLong }
```

### `h7-server`

```rust
pub struct ServerConfig { pub enable_fake_backend: bool }
pub async fn run(config: ServerConfig) -> anyhow::Result<()>;   // returns after server.shutdown

// backend/mod.rs
pub struct SessionConfig { pub cwd: PathBuf, pub permission_mode: Option<String> }
pub enum BackendCommand { UserMessage(String), Interrupt, Shutdown }
pub struct BackendHandle {
    pub commands: tokio::sync::mpsc::Sender<BackendCommand>,
    pub events: tokio::sync::mpsc::Receiver<AgentEvent>,
}
#[async_trait::async_trait]
pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;
    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle>;
}

// bus.rs
pub trait Interceptor: Send + Sync {
    /// Return the events to forward: the same one, a changed one, none, or several.
    fn intercept(&self, session_id: &str, event: AgentEvent) -> Vec<AgentEvent>;
}
pub struct EventBus { /* Vec<Arc<dyn Interceptor>> */ }
impl EventBus {
    pub fn new() -> Self;
    pub fn add(&mut self, interceptor: Arc<dyn Interceptor>);
    pub fn process(&self, session_id: &str, event: AgentEvent) -> Vec<AgentEvent>;
}
```

A backend's event stream ends with `SessionExited`; the adapter closes the `events` channel after sending it. `prompt` from `session.create` is delivered by the session manager as the first `BackendCommand::UserMessage`.

### `h7-client`

```rust
pub struct ConnectOptions { pub autostart: bool, pub kind: ClientKind }
pub struct Client { /* writer half, pending-request map, notification receiver */ }
impl Client {
    pub async fn connect(options: ConnectOptions) -> Result<Client, ClientError>;
    pub fn hello(&self) -> &HelloResult;
    pub async fn request<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: P) -> Result<R, ClientError>;
    /// Next server-to-client notification; None when the connection closes.
    pub async fn next_notification(&mut self) -> Option<Notification>;
}
pub enum ClientError { NotRunning, StartFailed(String), Io(std::io::Error), Rpc(RpcError), Protocol(String), Closed }
```

Auto-start spawns `std::env::current_exe()` with arguments `server run`, unless the env var `H7_SERVER_EXE` names another executable (tests of the library use this).

### `h7` commands

```
h7 run [--backend claude] [--cwd DIR] [--permission-mode MODE] <PROMPT>
       create a session, print its events until TurnCompleted or SessionExited, exit 0
       (exit 1 if the turn ended in error). Prints "session <id>" to stderr first.
h7 attach [SESSION_ID] [--no-follow]
       replay then follow; default is the most recently created session.
       --no-follow exits after the replay. Otherwise exits on SessionExited or Ctrl+C.
h7 send <SESSION_ID> <TEXT>      send a follow-up message, print events until the turn completes
h7 ls                            table: id, backend, state, cwd
h7 close <SESSION_ID>
h7 server run                    run the server in the foreground (what auto-start spawns)
h7 server start|status|stop|restart
h7 screensaver [--print] [--rows N] [--aspect R] [--hour H] [--no-color]
```

The fake backend is registered only when the server process has `H7_ENABLE_FAKE_BACKEND=1`.

Plain-text rendering (`render.rs`): `AssistantText` non-partial prints its text and a newline; partial chunks are ignored in M1. `UserMessage` prints `> text`. `ToolCall` prints `[tool] name`. `ToolResult` with `is_error` prints `[tool error]`. `BackendError` prints `[error] message` to stderr. `SessionExited` prints `[exited code]`. Everything else prints nothing.

---

### Task 1: Workspace, screensaver move, CI

**Files:**
- Create: root `Cargo.toml` (workspace), `crates/h7/Cargo.toml`, `crates/h7/src/main.rs`, `crates/h7/src/screensaver/mod.rs`, `.github/workflows/ci.yml`, `rustfmt.toml` (empty is fine), `README.md`
- Move: `src/logo.rs` -> `crates/h7/src/screensaver/logo.rs`; `src/main.rs` logic -> `crates/h7/src/screensaver/mod.rs`
- Delete: `src/`, old root package section

**Interfaces:**
- Produces: `screensaver::run(args: ScreensaverArgs) -> anyhow::Result<()>`; a clap `Cli` with subcommand enum `Command` that later tasks extend; workspace `[workspace.dependencies]` and `[workspace.lints]` tables that later crates inherit.

- [ ] **Step 1:** Create branch `m1-core-slice`. Commit the existing uncommitted files (`.gitignore`, `Cargo.toml`, `Cargo.lock`, `src/`) unchanged as "Add animated H7 logo screensaver" so the move is reviewable.
- [ ] **Step 2:** Write a test in `crates/h7/src/screensaver/logo.rs` (`#[cfg(test)]`): `Scene::new(80, 30, 2.0)` painted at `t = 0.0` with `palette_at(12.0)` and `exit = None` yields exactly `80 * 30` cells; the centre row contains at least one non-space glyph; with `exit = Some(1.0)` every cell is a space. Add a second test that `palette_at(0.0)` equals `palette_at(24.0)`.
- [ ] **Step 3:** Convert to a workspace: root `Cargo.toml` with `members = ["crates/*"]`, `resolver = "3"`, `[workspace.package]` (version `0.1.0`, edition `2024`), `[workspace.dependencies]` listing every crate in the Tech Stack with a pinned minor version, and `[workspace.lints.clippy] unwrap_used = "warn"`. Move the files. Run `cargo test -p h7` — the two tests pass.
- [ ] **Step 4:** Replace the hand-rolled argument parsing with clap derive. `h7 screensaver` takes the existing flags (`--print`, `--rows`, `--aspect`, `--hour`, `--no-color`) with the existing validation ranges. Bare `h7` prints help. Add a `clap` debug-assert test: `Cli::command().debug_assert()`.
- [ ] **Step 5:** Add `.github/workflows/ci.yml`: on push and pull_request; matrix `os: [ubuntu-latest, windows-latest, macos-latest]`; steps: checkout, `dtolnay/rust-toolchain@stable` with `components: rustfmt, clippy`, `Swatinem/rust-cache@v2`, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- [ ] **Step 6:** Write a short `README.md`: what H7 is (two sentences from the spec), build command, `h7 screensaver`.
- [ ] **Step 7:** Run fmt, clippy and tests; run `cargo run -p h7 -- screensaver --print --rows 20 --no-color` and confirm it prints the disc. Commit: "Convert to workspace and move screensaver behind a subcommand".

### Task 2: Protocol types and framing

**Files:**
- Create: `crates/h7-protocol/Cargo.toml`, `src/lib.rs`, `src/rpc.rs`, `src/event.rs`, `src/methods.rs`, `src/codec.rs`

**Interfaces:**
- Produces: everything under "Shared contracts" for `rpc`, `event`, `methods`, `codec`, plus `pub const PROTOCOL_VERSION: u32 = 1;`.

- [ ] **Step 1:** Write failing tests in `rpc.rs`:
  - a `Request`, an ok `Response`, an error `Response` and a `Notification` each round-trip through `serde_json` and come back as the same `Message` variant;
  - the exact JSON of `Response::ok(7, json!({"a":1}))` is `{"jsonrpc":"2.0","id":7,"result":{"a":1}}`;
  - `{"jsonrpc":"2.0","method":"x"}` parses as a `Notification` with `params == Value::Null`;
  - `{"jsonrpc":"2.0","id":1,"method":"x"}` parses as a `Request`.
- [ ] **Step 2:** Run `cargo test -p h7-protocol` — fails to compile. Implement `rpc.rs` exactly as in the contract, with the constructors. Tests pass.
- [ ] **Step 3:** Write failing tests in `event.rs`: every `AgentEvent` variant round-trips; `AssistantText { text: "hi", partial: false }` serialises to `{"type":"assistant_text","text":"hi","partial":false}`; `SessionState::Idle` serialises to `"idle"`. Implement. Pass.
- [ ] **Step 4:** Implement `methods.rs` as in the contract. Test: a `HelloParams` round-trips, and `ClientKind::Cli` serialises to `"cli"`.
- [ ] **Step 5:** Write failing tests in `codec.rs` using `tokio::io::duplex`:
  - write three messages, read three identical messages, then `Ok(None)` after the writer is dropped;
  - a line of invalid JSON yields `Err(CodecError::Parse(_))` and the next valid line still reads correctly;
  - blank lines are skipped;
  - a line longer than `MAX_LINE_BYTES` yields `Err(CodecError::LineTooLong)` (construct the reader with a small limit through a `with_limit` constructor so the test stays fast).
- [ ] **Step 6:** Implement `codec.rs`. `write_message` serialises to a `Vec<u8>`, appends `\n`, and makes one `write_all` call followed by `flush`. Pass.
- [ ] **Step 7:** fmt, clippy, test. Commit: "Add h7-protocol: JSON-RPC types, events, methods and line codec".

### Task 3: Paths and transport

**Files:**
- Create: `crates/h7-protocol/src/paths.rs`, `crates/h7-protocol/src/transport.rs`
- Modify: `crates/h7-protocol/src/lib.rs`, `crates/h7-protocol/Cargo.toml` (add `interprocess` with the `tokio` feature)

**Interfaces:**
- Consumes: `codec::{write_message, MessageReader}`, `rpc::Message`.
- Produces: `paths::{home_dir, logs_dir, sessions_dir, lock_file}`, `transport::{Stream, Listener, bind, connect}` as in the contract.

Read the `interprocess` 2.x documentation on docs.rs for `local_socket` (`ListenerOptions`, `GenericNamespaced`, `GenericFilePath`, the tokio `Listener`/`Stream` and their `split`) before writing code; do not guess the API.

Tests that set `H7_HOME` mutate process-wide state, so put them behind one shared `static ENV_LOCK: std::sync::Mutex<()>` and hold it for the whole test.

- [ ] **Step 1:** Failing tests in `paths.rs`: with `H7_HOME` set to a temp dir, `home_dir()` returns it, `logs_dir()` is `<home>/logs`, `sessions_dir()` is `<home>/sessions`, `lock_file()` is `<home>/server.lock`; with it unset, `home_dir()` ends with `.h7`. Implement (use `std::env::home_dir`). Pass.
- [ ] **Step 2:** Failing test in `transport.rs` (`#[tokio::test]`): set `H7_HOME` to a fresh temp dir, `bind()`, spawn a task that accepts one connection and echoes one `Message` back using the codec, `connect()`, send a `Request`, read the same `Request` back.
- [ ] **Step 3:** Implement socket naming and `bind`/`connect` per the contract. `bind` creates the home directory if missing. On Unix, if the socket file exists: try to connect; if that succeeds return `ErrorKind::AddrInUse`, otherwise delete the stale file and bind. On Unix set the socket file mode to `0600`. Pass.
- [ ] **Step 4:** Failing test: a second `bind()` under the same `H7_HOME` while the first listener is alive returns an error of kind `AddrInUse`. Make it pass on the current platform; state in the task report which platforms it was run on.
- [ ] **Step 5:** Failing test: `connect()` with no listener returns an error (any kind) within one second. Pass.
- [ ] **Step 6:** fmt, clippy, test. Commit: "Add home paths and local-socket transport".

### Task 4: Server skeleton

**Files:**
- Create: `crates/h7-server/Cargo.toml`, `src/lib.rs`, `src/state.rs`, `src/connection.rs`, `src/handlers.rs`
- Test: `crates/h7-server/tests/server.rs`

**Interfaces:**
- Consumes: all of `h7-protocol`.
- Produces: `ServerConfig`, `run(config)`; `state::ServerState` (cheaply cloneable, `Arc` inside) with `client_count()`, `request_shutdown()`, and a per-client outbound `mpsc::Sender<Message>`; `handlers::dispatch(state: &ServerState, client: &ClientHandle, request: Request) -> Response`, which Task 6 and 7 extend.

Design: `run` binds, then loops on `accept` and a shutdown signal with `tokio::select!`. Each connection gets a task: split the stream; a writer task drains an `mpsc::Receiver<Message>` into `write_message`; the reader loop feeds requests to `dispatch` and sends each `Response` through the same channel. Until `hello` succeeds, any other request gets `NOT_INITIALIZED` and the connection closes after the response is flushed. `hello` with a `protocol_version` other than `PROTOCOL_VERSION` gets `VERSION_MISMATCH` with a message naming both versions and telling the user to run `h7 server restart`. Client ids are a counter starting at 1. A codec parse error gets a `PARSE_ERROR` response with id 0 and the connection stays open. Logging: `tracing` to `<home>/logs/server.log` through `tracing-appender`; log connect, hello, disconnect and shutdown.

Integration tests start the server with `tokio::spawn(h7_server::run(..))` under a temp `H7_HOME` (hold the env lock) and talk to it with `transport::connect` plus the codec.

- [ ] **Step 1:** Failing test `hello_then_status`: connect, send `hello`, expect `HelloResult { protocol_version: 1, client_id: 1, .. }`; send `server.status`, expect `clients == 1`, `sessions == 0`, `pid == std::process::id()`. Implement until it passes.
- [ ] **Step 2:** Failing test `request_before_hello_is_rejected`: first message `server.status` gets error code `-32000`, then the stream ends. Pass.
- [ ] **Step 3:** Failing test `version_mismatch`: `hello` with `protocol_version: 999` gets code `-32001`. Pass.
- [ ] **Step 4:** Failing test `unknown_method`: after hello, `nope.nope` gets `-32601`. Pass.
- [ ] **Step 5:** Failing test `two_clients_get_distinct_ids`: ids 1 and 2, and `server.status` then reports `clients == 2`; after the first disconnects, a poll (up to one second) sees `clients == 1`. Pass.
- [ ] **Step 6:** Failing test `shutdown_stops_run`: `server.shutdown` returns an empty result and the `run` future completes within two seconds; afterwards `connect()` fails. Pass.
- [ ] **Step 7:** Failing test `second_server_refuses_to_start`: a second `run` under the same home returns an error whose message contains "already running". Pass.
- [ ] **Step 8:** fmt, clippy, test. Commit: "Add h7-server skeleton: handshake, status, shutdown".

### Task 5: Client library, auto-start, `h7 server` commands

**Files:**
- Create: `crates/h7-client/Cargo.toml`, `src/lib.rs`, `src/autostart.rs`, `crates/h7/src/cmd/mod.rs`, `crates/h7/src/cmd/server.rs`
- Modify: `crates/h7/src/main.rs`, `crates/h7/Cargo.toml`
- Test: `crates/h7-client/tests/client.rs`, `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: `h7-protocol`; `h7_server::{run, ServerConfig}` (binary only).
- Produces: `Client`, `ConnectOptions`, `ClientError` as in the contract; `h7 server run|start|status|stop|restart`; in `crates/h7/tests/e2e.rs` a helper `fn h7(home: &Path) -> std::process::Command` that returns the built binary (`env!("CARGO_BIN_EXE_h7")`) with `H7_HOME` set and `H7_ENABLE_FAKE_BACKEND=1`, and a guard type that runs `h7 server stop` on drop.

Design: `Client::connect` tries `transport::connect`. On failure with `autostart: false` it returns `NotRunning`. With `autostart: true` it calls `autostart::ensure_running()`: take an exclusive lock on `paths::lock_file()` (use the `fs4` crate), try to connect once more (another client may have won the race), otherwise spawn the server detached with stdin/stdout/stderr null and retry `connect` every 50 ms for up to 10 seconds, returning `StartFailed` with the log file path on timeout. Detached means: on Windows `creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)`; on Unix `process_group(0)`. After connecting, the client sends `hello` and stores the result. A background reader task routes `Response`s to waiting requests by id (`HashMap<u64, oneshot::Sender>`) and `Notification`s to an unbounded channel. `request` maps `Outcome::Err` to `ClientError::Rpc`.

`h7 server run` calls `h7_server::run` with `enable_fake_backend` taken from `H7_ENABLE_FAKE_BACKEND == "1"`. `start` connects with autostart and prints `server running (pid N)`. `status` connects without autostart: prints version, pid, uptime, client and session counts, or `server not running` with exit code 1. `stop` sends `server.shutdown` (prints `server not running` and exits 0 if there is none) and waits until `connect` fails, up to 3 seconds. `restart` is stop then start.

- [ ] **Step 1:** Failing library test `request_roundtrip`: start an in-process server (as in Task 4), `Client::connect` with `autostart: false`, `hello().client_id == 1`, `request::<_, ServerStatusResult>(SERVER_STATUS, Empty {})` succeeds. Implement. Pass.
- [ ] **Step 2:** Failing library tests: `not_running` (no server, `autostart: false` gives `ClientError::NotRunning`); `rpc_error_is_surfaced` (unknown method gives `ClientError::Rpc` with code `-32601`); `concurrent_requests` (ten `server.status` requests joined concurrently all succeed). Pass.
- [ ] **Step 3:** Add the `server` subcommands to the binary.
- [ ] **Step 4:** Failing e2e test `server_start_status_stop`: `h7 server status` exits 1 and prints "not running"; `h7 server start` exits 0; `status` exits 0 and prints "pid"; `stop` exits 0; `status` exits 1 again. Pass.
- [ ] **Step 5:** Failing e2e test `autostart_race`: spawn five `h7 server start` processes at once under one home; all exit 0; exactly one server pid is reported by all five. Pass.
- [ ] **Step 6:** Failing e2e test `server_outlives_client`: `h7 server start` returns; one second later `h7 server status` still succeeds. Pass.
- [ ] **Step 7:** fmt, clippy, test. Commit: "Add h7-client with auto-start and the server subcommands".

### Task 6: Event bus, sessions, fake backend

**Files:**
- Create: `crates/h7-server/src/bus.rs`, `src/session.rs`, `src/backend/mod.rs`, `src/backend/fake.rs`
- Modify: `crates/h7-server/src/lib.rs`, `src/state.rs`

**Interfaces:**
- Consumes: `AgentEvent`, `SessionState`, `SessionInfo`, `paths::sessions_dir`.
- Produces: the `Backend`, `BackendHandle`, `BackendCommand`, `SessionConfig`, `Interceptor`, `EventBus` contracts, plus:

```rust
pub struct BackendRegistry { /* HashMap<String, Arc<dyn Backend>> */ }
impl BackendRegistry { pub fn new() -> Self; pub fn register(&mut self, b: Arc<dyn Backend>); pub fn get(&self, name: &str) -> Option<Arc<dyn Backend>>; }

pub struct SessionManager { /* sessions, registry, bus */ }
impl SessionManager {
    pub fn new(registry: BackendRegistry, bus: EventBus) -> Self;
    pub async fn create(&self, params: SessionCreateParams) -> Result<String, SessionError>;
    pub fn list(&self) -> Vec<SessionInfo>;                       // oldest first
    /// Stored events with seq > from_seq, plus a receiver for everything after them.
    pub fn subscribe(&self, id: &str, from_seq: u64) -> Result<Subscription, SessionError>;
    pub async fn send(&self, id: &str, text: String) -> Result<(), SessionError>;
    pub async fn interrupt(&self, id: &str) -> Result<(), SessionError>;
    pub async fn close(&self, id: &str) -> Result<(), SessionError>;
    pub async fn close_all(&self);
}
pub struct Subscription { pub replay: Vec<(u64, AgentEvent)>, pub live: tokio::sync::broadcast::Receiver<SessionUpdate> }
#[derive(Clone)] pub enum SessionUpdate { Event { seq: u64, event: AgentEvent }, State(SessionState) }
pub enum SessionError { NotFound(String), UnknownBackend(String), Backend(String), Exited(String) }
```

Design: session ids are 8 lowercase hex characters, unique in the manager. Each session has a pump task that reads the backend's `events` channel, passes every event through `EventBus::process`, and for each resulting event: assigns the next sequence number, appends to the in-memory log, appends one JSON line `{"seq":N,"event":{...}}` to `<sessions_dir>/<id>.jsonl`, and broadcasts it. Appending to the log and taking the replay snapshot in `subscribe` happen under the same lock that guards broadcasting, so a subscriber can never miss or double-receive an event. State transitions: `Starting` on create; `Running` when a `UserMessage` is sent to the backend; `Idle` on `TurnCompleted`; `Exited` on `SessionExited` (and the session stays listed). `send` records `AgentEvent::UserMessage` in the log (through the bus) before forwarding to the backend, and fails with `Exited` on an exited session. `close` sends `BackendCommand::Shutdown` and waits up to 5 seconds for `SessionExited`.

The fake backend emits `SessionStarted { backend: "fake", model: Some("fake-1"), backend_session_id: None }` on spawn. For each `UserMessage(text)` it emits `AssistantText { text: "echo: ", partial: true }`, `AssistantText { text: <text>, partial: true }`, `AssistantText { text: "echo: <text>", partial: false }`, `Usage { input_tokens: 1, output_tokens: 1, cost_usd: None }`, `TurnCompleted { is_error: false, result: Some("echo: <text>") }`. A message whose text is exactly `slow` waits 500 ms between the partials and the final text, and aborts with `TurnCompleted { is_error: true, result: None }` if `Interrupt` arrives during the wait. A message whose text is exactly `crash` emits `BackendError { message: "crashed" }` then `SessionExited { code: Some(1) }` and ends. `Shutdown` emits `SessionExited { code: Some(0) }` and ends.

- [ ] **Step 1:** Failing tests in `bus.rs`: an empty bus returns the event unchanged; an interceptor that drops `Raw` events drops them and passes others; an interceptor that doubles `AssistantText` yields two; two interceptors run in the order added. Implement. Pass.
- [ ] **Step 2:** Failing tests in `fake.rs` for the scripts above (normal, `slow` + interrupt, `crash`, `Shutdown`), asserting the exact event sequences. Implement. Pass.
- [ ] **Step 3:** Failing tests in `session.rs` (temp `H7_HOME`, env lock, fake backend):
  - `create_with_prompt_runs_a_turn`: events 1..=7 are `SessionStarted`, `UserMessage`, three `AssistantText`, `Usage`, `TurnCompleted`; state ends `Idle`; `list()[0].last_seq == 7`.
  - `late_subscribe_replays_everything`: subscribe with `from_seq: 0` after the turn gives 7 replayed events and nothing live.
  - `from_seq_skips`: `from_seq: 5` replays exactly seq 6 and 7.
  - `no_gap_between_replay_and_live`: subscribe while a `slow` turn is in flight; replay followed by live has every seq exactly once, in order.
  - `send_to_exited_session_fails`: after `crash`, state is `Exited` and `send` returns `SessionError::Exited`.
  - `unknown_backend` and `unknown_session` return their errors.
  - `events_are_written_to_disk`: the `.jsonl` file has one valid line per event with ascending seq.
  - `bus_can_drop_events`: with an interceptor that drops partial `AssistantText`, the log has 5 events with seq 1..=5.
- [ ] **Step 4:** Implement `session.rs` until all pass. Add the `SessionManager` to `ServerState`; `ServerConfig.enable_fake_backend` controls registering the fake backend. `server.status` now reports the real session count; `server.shutdown` calls `close_all` first.
- [ ] **Step 5:** fmt, clippy, test. Commit: "Add event bus, session manager and fake backend".

### Task 7: Session methods and commands

**Files:**
- Modify: `crates/h7-server/src/handlers.rs`, `src/connection.rs`; `crates/h7/src/main.rs`, `crates/h7/src/cmd/mod.rs`
- Create: `crates/h7/src/cmd/{run,attach,ls,send,close}.rs`, `crates/h7/src/render.rs`
- Test: `crates/h7-server/tests/server.rs`, `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: `SessionManager`, `Subscription`, `SessionUpdate`, `Client`, the method contracts.
- Produces: the six `session.*` methods, the `session.event` / `session.state` notifications, the `run`, `attach`, `send`, `ls`, `close` commands, and `render::render(event: &AgentEvent, out: &mut impl Write, err: &mut impl Write) -> io::Result<()>`.

Design: `session.subscribe` writes the replay as `session.event` notifications into the client's outbound channel, then spawns a forwarder task that turns each `SessionUpdate` into a notification; the task ends when the client disconnects or the broadcast closes. If the broadcast reports `Lagged`, the forwarder re-subscribes from the last seq it delivered, so the client still sees no gap. The response to `session.subscribe` is sent before the first replay notification. `SessionError` maps to RPC codes: `NotFound` -> `SESSION_NOT_FOUND`, `UnknownBackend` -> `UNKNOWN_BACKEND`, `Backend` and `Exited` -> `BACKEND_FAILED`. Bad params -> `INVALID_PARAMS`.

`h7 run`: connect (autostart), `session.create` with the prompt, print `session <id>` to stderr, `session.subscribe` from 0, render events until `TurnCompleted` or `SessionExited`. Ctrl+C sends `session.interrupt` once, and a second Ctrl+C exits. `--backend` defaults to `claude`; `--cwd` defaults to the current directory, made absolute.

- [ ] **Step 1:** Failing tests in `render.rs` for each rule in the rendering contract (exact output strings). Implement. Pass.
- [ ] **Step 2:** Failing server integration tests (raw protocol, fake backend):
  - `create_subscribe_receives_all_events`: 7 `session.event` notifications with seq 1..=7, and a `session.state` of `idle`.
  - `two_subscribers_see_identical_streams`: two connections subscribed to one session collect equal `(seq, event)` lists across two turns.
  - `subscribe_unknown_session`: code `-32002`. `create_unknown_backend`: code `-32004`. `create_with_bad_params`: code `-32602`.
  - `list_reports_sessions`: after two creates, `session.list` returns both in creation order.
  - `interrupt_slow_turn`: `session.send "slow"` then `session.interrupt` ends with `TurnCompleted { is_error: true, .. }`.
  - `close_exits_session`: `session.close` leads to a `SessionExited` event and state `exited`.
  - `disconnect_does_not_kill_session`: client A creates a session and drops; client B lists it and can `session.send` to it.
- [ ] **Step 3:** Implement the handlers and forwarder until all pass.
- [ ] **Step 4:** Failing e2e tests:
  - `run_prints_echo`: `h7 run --backend fake hello` exits 0, stdout is `> hello\necho: hello\n`, stderr contains `session `.
  - `run_autostarts_server`: with no server running, the same command succeeds and `h7 server status` then succeeds.
  - `attach_replays`: after a run, `h7 attach --no-follow` prints the same stdout as the run did.
  - `attach_follows_live`: start `h7 attach <id>` as a child, `h7 send <id> again`, then `h7 close <id>`; the attach process exits 0 and its stdout contains `echo: again` and `[exited 0]`.
  - `ls_lists`: output contains the session id, `fake` and `idle`.
  - `run_error_exit_code`: `h7 run --backend fake crash` exits 1 and stderr contains `[error] crashed`.
  - `unknown_backend_message`: `h7 run --backend nope hi` exits 1 with stderr naming the backend.
- [ ] **Step 5:** Implement the commands until all pass.
- [ ] **Step 6:** fmt, clippy, test. Commit: "Add session methods and run/attach/send/ls/close commands".

### Task 8: Claude Code adapter

**Files:**
- Create: `crates/h7-server/src/backend/process.rs`, `src/backend/claude.rs`, `crates/h7-server/tests/fixtures/claude/text.jsonl`, `.../tool.jsonl`
- Modify: `crates/h7-server/src/backend/mod.rs`, `src/lib.rs` (register `claude`), `crates/h7-server/Cargo.toml` (add `which`)

**Interfaces:**
- Consumes: `Backend`, `BackendHandle`, `BackendCommand`, `SessionConfig`, `AgentEvent`.
- Produces: `ClaudeBackend` (name `"claude"`), `claude::parse_line(line: &str) -> Vec<AgentEvent>`, `claude::user_message_line(text: &str) -> String`, and `process::spawn_json_lines(spec: ProcessSpec) -> anyhow::Result<BackendHandle>` where

```rust
pub struct ProcessSpec {
    pub backend: &'static str,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub parse: fn(&str) -> Vec<AgentEvent>,
    pub encode_user_message: fn(&str) -> String,   // one line, no trailing newline
    pub encode_interrupt: Option<fn() -> String>,  // None: kill the process instead
}
```

Verified on this machine (Claude Code 2.1.337): `-p/--print`, `--output-format stream-json`, `--input-format stream-json`, `--verbose`, `--permission-mode <mode>`, `--include-partial-messages` exist. The shapes of the JSON lines are NOT taken from memory: record them first.

- [ ] **Step 1: Record fixtures (manual, uses the real CLI twice).** In a scratch directory containing only a file `note.txt` with the text `h7 fixture`, run:
  - `claude -p "Reply with exactly: pong" --output-format stream-json --verbose > text.jsonl`
  - `claude -p "Read note.txt and reply with its contents only." --output-format stream-json --verbose > tool.jsonl`
  Then confirm multi-turn input works and record what the input line must look like: start `claude -p --output-format stream-json --input-format stream-json --verbose`, write one user-message line to stdin, and observe a `result` line arrive while the process stays alive; close stdin and observe it exit. Copy both files into `tests/fixtures/claude/`. Replace any absolute path containing the user's home directory, and any email address, with `REDACTED`. Write the observed line types and the working stdin line format into a module doc comment at the top of `claude.rs`. If the stream-json input mode does not behave as described, stop and report it: do not invent a workaround.
- [ ] **Step 2:** Failing parser tests driven by the fixtures:
  - `text.jsonl` parsed line by line yields, in order and ignoring `Raw`: one `SessionStarted` with `backend == "claude"` and a non-empty `backend_session_id`; at least one non-partial `AssistantText` whose text contains `pong`; one `Usage`; one `TurnCompleted { is_error: false, .. }`.
  - `tool.jsonl` additionally yields a `ToolCall` and a `ToolResult` with the same id, the call before the result.
  - a line that is not JSON yields one `BackendError`; a JSON line of an unknown type yields exactly one `Raw { backend: "claude", data }` carrying the whole line.
  - `user_message_line("hi\nthere")` is a single line of valid JSON containing the text.
- [ ] **Step 3:** Implement `parse_line` and `user_message_line` against the fixtures. Pass.
- [ ] **Step 4:** Failing tests for `process.rs` that use this test binary's own toolchain rather than `claude`: build a `ProcessSpec` that runs a tiny helper program. Create the helper as an example target `crates/h7-server/examples/echo_lines.rs` that prints `{"ready":true}`, then echoes each stdin line back, and exits with code 3 when it reads the line `quit`. Locate the built example through `env!("CARGO_MANIFEST_DIR")` and `cargo build --example echo_lines` run once from the test. Tests: stdout lines reach `parse` and come out as events; `UserMessage` is encoded and written to stdin; `Shutdown` closes stdin and, if the process has not exited within 2 seconds, kills it; the stream always ends with `SessionExited` carrying the real exit code (3 after `quit`); stderr output is forwarded as `BackendError` only when the process exits non-zero.
- [ ] **Step 5:** Implement `process.rs`. Use `tokio::process::Command` with piped stdin/stdout/stderr and `kill_on_drop(true)`. Pass.
- [ ] **Step 6:** Implement `ClaudeBackend::spawn`: resolve `claude` with the `which` crate (error message "claude CLI not found on PATH" if missing; on Windows a `.cmd` shim must be run through `cmd /C`); args `-p --output-format stream-json --input-format stream-json --verbose` plus `--permission-mode <mode>` when set; cwd from the config. Register it in the server unconditionally. Unit-test the argument list through a pure function `claude_args(config: &SessionConfig) -> Vec<String>`.
- [ ] **Step 7: Manual smoke check (uses the real CLI once).** `cargo run -p h7 -- run "Reply with exactly: pong"` prints `> Reply with exactly: pong` then a line containing `pong` and exits 0; `cargo run -p h7 -- attach --no-follow` prints the same; `cargo run -p h7 -- server stop`. Paste the output into the task report.
- [ ] **Step 8:** fmt, clippy, test. Commit: "Add Claude Code backend adapter".

### Task 9: Hardening and docs

**Files:**
- Modify: whichever of `transport.rs`, `autostart.rs`, `session.rs`, `connection.rs`, `cmd/*.rs` the tests below require; `README.md`
- Test: `crates/h7/tests/e2e.rs`, `crates/h7-server/tests/server.rs`

**Interfaces:**
- Consumes: everything above. Produces no new public API.

- [ ] **Step 1:** Failing e2e test `stale_lock_and_socket`: create `<home>/server.lock` and, on Unix, a regular file at `<home>/h7.sock` before any server exists; `h7 server start` still succeeds. Fix. Pass.
- [ ] **Step 2:** Failing e2e test `client_survives_server_death_message`: start `h7 attach <id>` on an idle session, then `h7 server stop`; the attach process exits with code 1 and stderr contains `server connection closed`. Fix. Pass.
- [ ] **Step 3:** Failing server test `backend_crash_mid_turn`: `session.send "crash"` yields `BackendError`, `SessionExited { code: Some(1) }`, state `exited`; the server keeps answering `server.status`; a new session can be created. Fix if needed. Pass.
- [ ] **Step 4:** Failing server test `slow_client_does_not_block_others`: client A subscribes and then stops reading; client B subscribes to the same session and still receives two full turns within 5 seconds. Fix (per-client outbound queue must be bounded; a client whose queue stays full for 5 seconds is disconnected). Pass.
- [ ] **Step 5:** Failing e2e test `version_flag`: `h7 --version` prints `h7 0.1.0`. Pass.
- [ ] **Step 6:** Rewrite `README.md`: what H7 is; install/build; the command list from this plan with one-line descriptions; where the server keeps its files; how to run the tests; current limits (one backend, no approvals routing, no interactive UI yet).
- [ ] **Step 7:** Full run: fmt, clippy, `cargo test --workspace`. Commit: "Harden server and client failure paths; document M1".

## Done when

- All tests pass locally on Windows; CI definition covers Linux and macOS.
- `h7 run "..."` works against the real Claude CLI and `h7 attach --no-follow` replays it (Task 8 Step 7).
- Two clients subscribed to one session receive identical streams (Task 7).
- A session survives its creating client (Task 7) and a late attach replays from the start (Task 7).
