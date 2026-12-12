# M5 — Core Primitives Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The core gains the mechanisms every ambitious plugin needs (permissions with user approval, a shared memory store, context injection, a sessions API with cross-agent delivery and a hop limit, files and programs under grants, timers, settings in `config.toml`, model and mode switching, declared command arguments with completion, key bindings), all exposed through `h7.*` and checked against each plugin's `plugin.toml`; the user-facing commands `/model` and `/mode` are built into the core; H7 ships no plugin, and every API is proven by test-only plugins against the fake backend.

**Architecture:** Mechanism, storage, delivery and security live in Rust; behaviour and policy in plugins (spec §9). `h7-server` grows the stores and mechanisms (`memory.rs`, `config.rs`, `exec.rs`, `project.rs`, `args.rs`, `commands.rs`, server topics in `bus.rs`, relay/attach/wait/history/model/mode in `session.rs`) and exposes them to the plugin host through the M4 `SessionActions` trait, extended with default methods so M4's test stubs keep compiling. `h7-plugin` reads `plugin.toml`, holds a plugin's `Grants`, refuses calls outside them, and adds the new `h7.*` functions; the `PluginManager` keeps a plugin unloaded (`needs_approval`) until the user approves its permission list through `plugin.approve` (TUI prompt, or `h7 plugin approve <name>`). The server's command table holds the built-in commands next to the plugins' commands; plugins cannot take a built-in name.

**Tech Stack:** Rust 2024, tokio, serde/serde_json, async-trait, `mlua ~0.12.3` (`luau`, `async`, `serde`), `futures-util`, `which`, ratatui/crossterm; one new dependency, `toml = "0.9"`.

Spec: `docs/superpowers/specs/2026-12-12-h7-simple-architecture.md` §2 (the four rules, binding), §9 and §9.1. The M1/M2 contracts, M3's plan (`docs/superpowers/plans/2026-12-12-m3-shared-language.md` on `m3-agent-model`) and M4's plan (`docs/superpowers/plans/2026-12-12-m4-plugins.md` on `m4-plugins-plan`) stay binding except where this plan changes them.

**Owner decisions applied on top of §9.1 (2026-12-12):** H7 ships **no** plugins. The `memory`, `ask` and `git-status` plugins of §9.1 are not shipped: their behaviour is written as test-only plugins under `crates/h7-plugin/tests/plugins/`, never installed, copied into a home or embedded in the binary. The model and mode switches §9.1 gave to plugins as commands, `/model` and `/mode`, are **built-in core commands** in the server's command table; a plugin cannot register, shadow or rebind their names. The `memory` plugin's `/remember` and `/recall` are **not** built in: memory, ask and git-status are rejected as shipped functionality, so that behaviour exists only inside the test-only `notes-memory` plugin.

## Global Constraints

- Rust edition 2024. `thiserror` for library errors; `anyhow` only in the `h7` binary and in `h7-server`'s top-level `run`.
- `mlua = { version = "~0.12.3", features = ["luau", "async", "serde"] }`, a dependency of `h7-plugin` only. Never `send`, `luau-jit` or `vendored`. `h7-server` never links `mlua` or `h7-plugin`.
- Minimise new dependencies. Exactly one is added: **`toml = "0.9"`** under `[workspace.dependencies]`, used by `h7-server` (`config.toml`) and `h7-plugin` (`plugin.toml`). Why: the spec names TOML for both files; `toml` is serde-based, already reviewed in the `plugin-host-t3` sandbox crate (M4 removed it only because M4 had no manifest), and both parses and writes. Consequence, documented in the README: `h7 config set` rewrites `config.toml` and does not keep comments. No hashing, glob or MCP crate: project-memory file names use a hand-written FNV-1a; path grants are prefixes, not globs.
- No `unwrap()`/`expect()` outside tests, except on values proven infallible with a comment saying why.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass at the end of every task. CI: ubuntu-latest, windows-latest, macos-latest (`.github/workflows/ci.yml`). No platform-only code without a `cfg` twin.
- `PROTOCOL_VERSION` stays 1. Every protocol change is additive: new methods, new notifications, new capability strings, new optional fields (`#[serde(default)]`), new enum variants placed before a `#[serde(other)]` fallback. An M2/M3/M4 client works unchanged against this server.
- Tests never run the real `claude` CLI. Only Task 16 Step 6 does, by hand, at most five runs. No new recorded fixture; if one is ever added it is sanitised: absolute paths → `REDACTED_PATH`, ids and keys → `REDACTED`, emails → `REDACTED_EMAIL`; fake keys use the prefix `sk-test-`.
- Tests always set `H7_HOME` to a temp dir (`h7_protocol::test_support::TempHome` in-process, the `h7(home)` helper in `crates/h7/tests/e2e.rs`).
- Every Luau state is made by `h7_plugin::sandbox::build`; plugin Luau runs only on plugin threads; host functions only via `api::host_fn` / `api::host_async_fn` / `api::host_async_reply`; plugin functions only via `prelude::invoke`. No Rust closure in a state captures a strong `Lua`; no `RefCell` borrow is held across a call into Luau; the host holds `mlua::Function`, never `RegistryKey` (M4's `tests/source_rules.rs` enforces this and must stay green).
- Rule 2: nothing outside `crates/h7-server/src/backend/` knows which agent runs. Model and mode names come only from `BackendInfo`; the core validates against them without knowing what they mean.
- Rule 3: plugin-made records (`Notice`, `Context`, `Relay`) bypass the bus, as M4's notices do, so no plugin loops on another's record.
- Rule 4: every new `h7.*` call is checked against the calling plugin's grants in Rust before it does anything; a call outside the grant raises `{ code = "permission_denied" }`.
- TDD: failing test, see it fail, implement, see it pass, commit. One commit per task minimum, on branch `m5-core-primitives`. Commit messages are plain: no `Co-Authored-By`, no tool or assistant attribution lines. Do not push.
- Debug builds only. A C++17 compiler is needed for Luau.

## Interfaces consumed

M5 starts from `main` with M3 and M4 merged (origin/main at `19bba12`). This section was checked against the merged code; the names below are the merged ones. Where a later step still differs from the merged code in a name or path, adjust the `use` lines and call sites, not the design.

**Merged-code facts that shape this plan** (checked 2026-12-12):

- `h7_protocol::plugin::BUILTIN_COMMANDS: [&str; 1] = ["help"]` is the reserved-name list (there is no `RESERVED_COMMANDS`). `api/register.rs` refuses those names in `h7.command`, and the TUI uses the same constant both to filter `command.list` and, in `App::command_input`, to handle a built-in locally (it opens Help). M5 extends `BUILTIN_COMMANDS` to `["help", "model", "mode"]` and adds `CLIENT_COMMANDS: [&str; 1] = ["help"]` for what a client handles itself; the TUI switches to `CLIENT_COMMANDS` so `/model` and `/mode` go to the server (Task 1).
- There are three backends: `claude`, `codex` and `fake`. Codex (`backend/codex.rs`, `CodexBackend`, `CodexCodec`) runs through the same `process.rs` driver. Process backends are driven through `ProcessSpec { backend, program, args, cwd, codec: Box<dyn LineCodec>, shutdown_grace }` and the `LineCodec` trait (`start`, `on_stdout`, `user_message`, `interrupt`, `approval`); `StatelessCodec { parse, encode_user_message, encode_interrupt, encode_approval }` is the simple codec. There are no `encode_*` fields on `ProcessSpec`.
- `AgentCommand` is matched in `process.rs` (driver loop), `fake.rs` (`script`, `wait_slow`, `wait_answer`) and in `session.rs` tests; `codex.rs` reaches commands only through `LineCodec`.
- `Session` already has a method `info()`; its `BackendInfo` field is added as `backend_info`. `SessionManager::notice` appends inline (there is no `Session::notice`). `SessionManager::create` picks the id with `unique_id(&sessions.all, &dir, random_id)` after the spawn.
- `session.rs` tests: `manager()`, `manager_with(bus)`, `gated`, `create(&sessions, params) -> String`, `params(prompt)`, `events_until(sessions, id, stop)` (replays from seq 0 at every call), `is_turn_end`, `is_exit`, `seqs`, `text`, `ToolSpy`. Tests use `tokio::time::Instant`. M5 adds `follow(sub, stop)` for a subscription kept across calls (Task 2).
- `process.rs` tests: `echo_lines()` (through `crate::backend::testing::example("echo_lines")`), `codec()`, `spec_with(codec, program, args)`, `spec(program, args)`, `spawn_with(spec)`, `spawn_echo()` (already consumes `SessionStarted`), `next`, `rest`, `send`, `message`, the `Grandchild` watcher (`watch(pid)`, `probe`, `kill`, `alive`) and `async fn assert_gone(&Grandchild)`. `fake.rs` tests: `spawn()` already consumes `SessionStarted`; `spawn_with(tools)`, `next`, `next_n`, `send`.
- `handlers.rs`: `session_error` is private; `push(client, method, params)` is an async helper; `command_run` passes `&params.args`; `tool_call` calls `host.call_tool(&params.name, params.input)`.
- `ServerState::clients()` returns the `MutexGuard<HashMap<u64, (ClientHandle, watch::Sender<bool>)>>`; `ClientHandle::send(&self, Message) -> bool` is async (it evicts a slow client). There is no non-blocking `push`.
- `crates/h7-server/tests/plugin_host.rs`: `StubHost { record, actions }` (`Default`), helpers `start(host: Option<Arc<StubHost>>) -> ServerTask`, `Conn` (`open`, `request`, `hello(caps)`, `create`, `subscribe`, `notification`, `try_notification`, `methods_until_status`, `events_until`), `ok`, `err`, `shutdown(c, server)`. The test `hello_advertises_commands_and_plugins_only_with_a_host` expects `["turns", "approvals", "unsubscribe"]` without a host.
- `h7.command(spec, fn)` takes two arguments: `spec` is a name string or a `{ name, description }` table. Task 14 adds the `(name, opts, fn)` form and `args`; before Task 14 test plugins use `h7.command({ name = …, description = … }, fn)`.
- M4's example plugins already live under `crates/h7-plugin/tests/plugins/{auto-read,notes,redact}` (used by `tests/examples.rs` and the `FIXTURES` constant in `crates/h7/tests/e2e.rs`); `examples/plugins/` does not exist. The prelude is embedded once, in `crates/h7-plugin/src/prelude.rs` (`include_str!("prelude.luau")`).
- `h7-plugin` tests: `tests/manager.rs` has `place(home, name, source)`, `serve() -> Harness` (client capabilities `[COMMANDS]`, one created and subscribed session) and `Harness::{until, settle, events, ends, send, turn, approve, list, info, reload, named, last_text, finish}`; `tests/examples.rs` has `install(home, names)`, `run_command`, `has_notice`, `pending`.

### From M3 (`2026-12-12-m3-shared-language.md`)

- `h7_protocol::event::ToolKind { Read, Edit, Shell, Search, Web, Plugin, Other }`, `ToolKind::as_str`.
- `h7_protocol::event::NoticeLevel { Error, Warn, Info }`; `AgentEvent::Notice { level, text }` (the variant before `Unknown`).
- `AgentEvent::ToolCall { id, name, kind, input }`, `AgentEvent::ApprovalRequested { id, tool, kind, input }`.
- `h7_protocol::command::AgentCommand { UserMessage(String), Interrupt, Approval { id, approved }, Shutdown }` (no serde; not on the wire). `h7_server::backend::AgentCommand` re-exports it.
- `h7_server::backend::BackendInfo { name: &'static str, tool_injection: bool }` (`Debug, Clone, Copy, PartialEq, Eq`); `Backend::describe(&self) -> BackendInfo` with a default; Claude and fake return `tool_injection: true`.
- `backend::conform::{Conform, Violation}`; `Session::ingest` runs every backend event through `Conform` before the turn stamp and the bus.
- `backend::claude::tool_kind(name) -> ToolKind`; `backend::kit` (test-only) runs every backend's fixtures and scripts through `Conform`.

### From M4 (`2026-12-12-m4-plugins.md`)

- Protocol: `h7_protocol::event::{EVENT_TYPES, AgentEvent::type_name}`; `h7_protocol::plugin::{PluginState, PluginInfo, PluginListResult, PluginNameParams, PluginReloadParams, CommandInfo, CommandListResult, CommandRunParams, StatusSegment, StatusUpdatedParams, ToolInfo, ToolListResult, ToolCallParams, ToolCallResult, is_plugin_name, is_command_name, is_tool_name, BUILTIN_COMMANDS}`; `methods::method::{COMMAND_LIST, COMMAND_RUN, STATUS_UPDATED, PLUGIN_LIST, PLUGIN_RELOAD, PLUGIN_ENABLE, PLUGIN_DISABLE, TOOL_LIST, TOOL_CALL}`; `methods::capability::{COMMANDS, PLUGINS}`; `rpc::code::{UNKNOWN_COMMAND, PLUGIN_NOT_FOUND, PLUGIN_FAILED}`; `paths::{plugins_dir, plugins_file}`.
- Bus: `bus::{AfterRecord, Processed, Interceptor, EventBus}` (async); `session::{BUS_BACKSTOP, READY_TIMEOUT, SessionOptions { ready, plugins, bridge }}`; `SessionManager::{with_options, notice}`; `Session::{through_bus, apply_after, set_status, status_cx}`; `SessionUpdate::Status`; `Subscription.status`; `status::{STATUS_INTERVAL, drive}`.
- Extension point `h7_server::plugins::{PluginHost, SessionActions, PluginError, StatusCx, ServerActions}`; `ServerConfig { enable_fake_backend, handle_signals, take_start_lock, plugins, bridge_exe }` (`Default`); `ServerState::{with_plugins, plugins, downgrade}`, `state::WeakState`; `ClientHandle::{set_capabilities, has_capability}`.
- Tools: `backend::{McpLaunch { command, args, env }, McpLaunch::{bridge, config_json}, PluginTools { launch, host }}`; `SessionConfig { cwd, permission_mode, tools }`; fake scripts `call <tool> [<json>]`, `ask <kind>`; `fake::{CALL_ID, ASK_ID}`; `h7 mcp-bridge` with `relay` and the `Tools` trait; `ConnectOptions.capabilities`.
- `h7-plugin`: `api::{ApiContext, host_fn, host_async_fn, host_async_reply, install}`, `api::register`, `api::ctx::{hook_ctx, command_ctx, status_ctx}`, `registry::{Registry, Hook, CommandEntry, ToolEntry, mask_of, ALL_HOOKS}`, `link::{SessionLink { runtime, actions }, AbortOnDrop}`, `check::{refuse_change, may_drop}`, `instance::{Budgets, InstanceConfig, Loaded, Health, HookResult, PluginHandle, Job, Fault}`, `config::{PluginsFile, discover}`, `manager::{ManagerOptions, PluginManager}`, `limits::*` as trimmed by M4 Task 9, `error::{ErrorCode, HostError, HandlerError}` (`ErrorCode::PermissionDenied` exists in the sandbox), `prelude::{Prelude { h7, invoke, wrap }, invoke}`, `test_util::{on_plugin_thread, TestState}`.
- CLI and TUI: `crates/h7/src/cmd/plugin.rs` (`PluginCommand`, `list_text`), `cmd::connect`, `cmd::connect_with(autostart, capabilities)`; TUI `Action::{Commands, Status}`, `Effect::{ListCommands, RunCommand}`, `App::commands`, `parse_command`, `keys::Command::Complete`, help section "Commands".

### Assumed, checked against the merged code

1. **`ApiContext` fields** are `{ name, version, dir, log, registry, link }` (confirmed). M5 adds fields beside them.
2. **Fault counting in `PluginHandle`** is `faults: AtomicU32` updated by the caller side through `note_fault` (confirmed). M5 needs the plugin thread (timers, topics) to count faults too: Task 12 moves it into an `Arc<FaultCounter>` shared by both sides.
3. **`Job` and `Fault`** are `pub(crate) enum Job { Hook, Command { session_id, name, args: String, .. }, Tool { name, input, deadline, reply }, Status, Stop }` and `pub(crate) enum Fault { Timeout, Raised { message, traceback }, Invalid, Memory, QueueFull, Stopped }`; the thread runs one `spawn_local` task per job on its `LocalSet` (confirmed). M5 adds variants.
4. **M4's test stubs** implementing `SessionActions` (`RecordingActions` in `api/ctx.rs`, `StubHost` in `backend/mod.rs` tests and in `tests/plugin_host.rs`) implement only `send` and `notice` (confirmed). Every method M5 adds to `SessionActions` therefore has a default body, and every method M5 adds to `PluginHost` has a default body too. The two `PluginHost` signature changes (`call_tool`, `run_command`) do touch every stub: `backend/mod.rs` tests, `tests/plugin_host.rs`, `h7-plugin`'s `manager.rs`, and the TUI tests' stub if any.
5. **`ServerState` keeps the connected clients** in `clients()`, a `MutexGuard<HashMap<u64, (ClientHandle, watch::Sender<bool>)>>` (confirmed). Task 8 adds `async fn notify(capability, method, params)`: it clones the matching handles under the lock, drops the lock, then awaits `ClientHandle::send` on each.
6. **The bridge's tool list** comes from `tool.list` at every `tools/list` (confirmed: `ServerTools` in `cmd/mcp_bridge.rs`). M5 only adds the session id to `tool.call`.
7. **Claude Code's control requests `set_model` and `set_permission_mode`** (`{"type":"control_request","request_id":…,"request":{"subtype":"set_model","model":…}}` and `{"subtype":"set_permission_mode","mode":…}`) are those the Claude Agent SDK sends; no fixture records them. Tests pin the line shape; Task 16 Step 6 checks them by hand and records what the CLI answered in `claude.rs`'s module docs.

## File Structure

```
Cargo.toml                                   + toml under [workspace.dependencies]
crates/h7-protocol/src/
  event.rs                                   + Context, Relay variants; EVENT_TYPES (15), NOT_HOOKABLE
  command.rs                                 + AgentCommand::{SetModel, SetMode}
  methods.rs                                 + SessionInfo.mode; method/capability names
  plugin.rs                                  + permissions, approval, args, keys, completion, settings, config types; normalize_key
  rpc.rs                                     + INVALID_SETTING, APPROVAL_STALE
  paths.rs                                   + config_file, memory_dir, plugin_data_dir
crates/h7-server/
  Cargo.toml                                 + toml
  src/tree.rs                  (moved)       from backend/tree.rs, pub(crate)
  src/exec.rs                  (new)         run a granted program, tree-killed, capped
  src/project.rs               (new)         project_root(cwd)
  src/memory.rs                (new)         MemoryStore: scopes, versions, limits, durable files
  src/config.rs                (new)         ConfigStore: config.toml, plugin settings
  src/args.rs                  (new)         declared argument parsing, usage, completion
  src/commands.rs              (new)         built-in commands: model, mode
  src/bus.rs                                 + ServerTopic, Topics
  src/session.rs                             model/mode, attach, relay + hops, wait, history, reserved ids
  src/plugins.rs                             SessionActions + PluginHost extended; CoreError; ServerActions
  src/state.rs                               config store, notify(capability, …)
  src/handlers.rs                            command.* with built-ins, command.complete, plugin.approve,
                                             config.*, notifications command.changed / plugin.approval_needed
  src/lib.rs                                 wiring
  src/backend/{mod,claude,codex,fake,process}.rs  BackendInfo models/modes, LineCodec set_model/set_mode, SessionConfig.session_id
  src/backend/mod.rs `testing`                     + echo_lines, Grandchild, assert_gone shared by process.rs and exec.rs tests
crates/h7-plugin/src/
  permissions.rs               (new)         plugin.toml, Grants
  api/sessions.rs              (new)         h7.sessions.*
  api/memory.rs                (new)         h7.memory.* (update in the prelude)
  api/system.rs                (new)         h7.fs.*, h7.exec, h7.after/every, h7.status_changed
  api/settings.rs              (new)         h7.setting, h7.settings.get
  api/register.rs, api/ctx.rs                command args/complete, h7.key, topics; ctx attach/model/mode/backend/cwd
  registry.rs, instance.rs, manager.rs, config.rs, limits.rs, prelude.luau, prelude.rs
crates/h7-plugin/tests/
  plugins/<name>/{init.luau,plugin.toml}     (new) test-only plugins, never installed by H7
  primitives.rs                (new)         every API against the fake backend
  not_shipped.rs               (new)         guard: H7 embeds and installs no plugin
crates/h7/src/
  cmd/plugin.rs                              + approve, deny; needs_approval in list
  cmd/config.rs                (new)         h7 config get|set|unset
  main.rs, cmd/mod.rs                        + Config subcommand
  cmd/mcp_bridge.rs                          H7_SESSION -> ToolCallParams.session_id
  tui/{app,keys,mod,view}.rs                 CLIENT_COMMANDS; argument completion, plugin keys, plugin approval bar, command.changed
README.md                                    "What changed in milestone 5"
```

## Shared contracts

### Protocol (`h7-protocol`)

```rust
// event.rs — two variants, after Notice and before Unknown
/// Context a plugin (or H7) attached; recorded right before the user message it was prepended to.
Context { text: String, from: String },               // wire: {"type":"context","text":"…","from":"memory"}
/// A message delivered from one session to another. Recorded in both logs.
Relay { from: String, to: String, hop: u32, text: String },
pub const EVENT_TYPES: [&str; 15] = [ /* M4's 13 */ …, "context", "relay" ];
/// Event types recorded by the server itself: never passed through plugins, refused by h7.on.
pub const NOT_HOOKABLE: [&str; 3] = ["notice", "context", "relay"];

// command.rs
AgentCommand::SetModel(String), AgentCommand::SetMode(String)

// methods.rs
SessionInfo { …, #[serde(default, skip_serializing_if = "Option::is_none")] mode: Option<String> }
method::{COMMAND_COMPLETE = "command.complete", COMMAND_CHANGED = "command.changed",
         PLUGIN_APPROVE = "plugin.approve", PLUGIN_APPROVAL_NEEDED = "plugin.approval_needed",
         CONFIG_LIST = "config.list", CONFIG_GET = "config.get", CONFIG_SET = "config.set"}
capability::{COMPLETION = "completion", PLUGIN_APPROVALS = "plugin_approvals", CONFIG = "config"}

// rpc.rs
code::INVALID_SETTING = -32010;   // config.get/set of an unknown key or a value of the wrong type
code::APPROVAL_STALE  = -32011;   // plugin.approve whose permissions differ from plugin.toml now

// paths.rs
pub fn config_file() -> PathBuf;                 // <home>/config.toml
pub fn memory_dir() -> PathBuf;                  // <home>/memory
pub fn plugin_data_dir(name: &str) -> PathBuf;   // <home>/plugin-data/<name>

// plugin.rs (all Debug, Clone, PartialEq, Serialize, Deserialize)
#[serde(rename_all = "snake_case")] #[derive(Default, Eq, PartialOrd, Ord, Copy)]
pub enum SessionAccess { #[default] None, Read, Drive }
#[serde(rename_all = "snake_case")] #[derive(Eq, PartialOrd, Ord, Copy, Hash)]
pub enum MemoryScope { Global, Project, Session }
#[derive(Default, Eq)]
pub struct PermissionSet {
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub fs_read: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub fs_write: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub exec: Vec<String>,
    #[serde(default)] pub sessions: SessionAccess,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub memory: Vec<MemoryScope>,
}
impl PermissionSet {
    pub fn is_empty(&self) -> bool;
    /// Sorted and deduplicated: two sets asking for the same are equal.
    pub fn normalized(self) -> Self;
    /// One line per grant, for prompts: "read files in {project}", "run git", …
    pub fn describe(&self) -> Vec<String>;
}
PluginState::NeedsApproval            // new variant before Unknown; wire "needs_approval"
PluginInfo { …, #[serde(default, skip_serializing_if = "Option::is_none")] permissions: Option<PermissionSet> }
pub struct PluginApproveParams { pub name: String, pub permissions: PermissionSet, pub approved: bool }
pub struct PluginApprovalNeededParams { pub plugin: PluginInfo }

#[serde(rename_all = "snake_case")] #[derive(Copy, Eq)]
pub enum ArgKind { Enum, Session, Path, Rest, #[serde(other)] String }
pub struct ArgSpec {
    pub name: String, pub kind: ArgKind,
    #[serde(default)] pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub values: Vec<String>,
    #[serde(default)] pub optional: bool,
}
CommandInfo { …, #[serde(default, skip_serializing_if = "Vec::is_empty")] args: Vec<ArgSpec> }
pub struct KeyBinding { pub key: String, pub command: String, #[serde(default)] pub args: String, pub plugin: String }
CommandListResult { …, #[serde(default, skip_serializing_if = "Vec::is_empty")] keys: Vec<KeyBinding> }
pub struct CommandCompleteParams { pub session_id: String, pub name: String, #[serde(default)] pub args: String }
pub struct CommandCompleteResult { pub candidates: Vec<String> }   // each replaces the last word of `args`
ToolCallParams { …, #[serde(default, skip_serializing_if = "Option::is_none")] session_id: Option<String> }

#[serde(rename_all = "snake_case")] #[derive(Copy, Eq)]
pub enum SettingKind { Boolean, Number, Enum, #[serde(other)] String }
pub struct SettingInfo { pub plugin: String, pub key: String, pub kind: SettingKind, pub default: Value,
                         #[serde(default)] pub description: String, #[serde(default)] pub values: Vec<String> }
pub struct ConfigEntry { pub key: String /* plugins.<plugin>.<key> */, pub value: Value, pub is_set: bool, pub setting: SettingInfo }
pub struct ConfigListResult { pub entries: Vec<ConfigEntry> }
pub struct ConfigGetParams { pub key: String }
pub struct ConfigSetParams { pub key: String, #[serde(default)] pub value: Option<String> } // None: back to the default

/// `CommandInfo.plugin` of the built-in commands.
pub const BUILTIN_PLUGIN: &str = "h7";
/// Names no plugin may register: clients' own `help`, and the built-in commands. (M4's constant, extended.)
pub const BUILTIN_COMMANDS: [&str; 3] = ["help", "model", "mode"];
/// The built-ins a client handles itself (M4's TUI opens its help for `/help`); the rest go to `command.run`.
pub const CLIENT_COMMANDS: [&str; 1] = ["help"];
/// `ctrl+r`, `alt+shift+x`, `f5`… normalised (lower case, modifiers in the order ctrl, alt, shift); None if invalid.
pub fn normalize_key(key: &str) -> Option<String>;
/// `^[a-z][a-z0-9_]{0,31}$`: setting keys.
pub fn is_setting_key(key: &str) -> bool;
```

Capability rules (replacing M4's): the server always lists `commands` and `completion` (the built-in commands exist without plugins); it lists `plugins`, `plugin_approvals` and `config` only with a plugin host. `command.changed` (no params) is pushed to clients whose hello listed `completion`, whenever `PluginHost::changes()` moves. `plugin.approval_needed` is pushed to clients whose hello listed `plugin_approvals`, once per (plugin, permission set) that enters `needs_approval`.

### Core (`h7-server`)

```rust
// backend/mod.rs
pub struct BackendInfo { pub name: &'static str, pub tool_injection: bool,
                         pub models: &'static [&'static str], pub modes: &'static [&'static str] }
pub struct SessionConfig { pub session_id: String, pub cwd: PathBuf, pub permission_mode: Option<String>, pub tools: Option<PluginTools> }

// session.rs
pub const MAX_HOPS: u32 = 4;
pub const ATTACH_BYTES: usize = 64 * 1024;         // one attached text
pub const ATTACHED_BYTES: usize = 256 * 1024;      // all pending for one session
pub const HISTORY_LIMIT: usize = 500;              // events per history call
SessionError::{Unsupported(String), HopLimit { from: String, to: String, hop: u32 }, TooLarge(String), Timeout}
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum WaitFor { Idle, Exited, Turn(u64) }
#[derive(Debug, Clone, PartialEq, Serialize)] pub struct TurnEnd { pub turn: u64, pub is_error: bool, pub result: Option<String> }
#[derive(Debug, Clone, PartialEq, Serialize)] pub struct WaitOutcome { pub state: SessionState, pub turn: Option<TurnEnd> }
impl SessionManager {
    pub fn backend_info(&self, id: &str) -> Result<BackendInfo, SessionError>;
    pub async fn set_model(&self, id: &str, model: String) -> Result<(), SessionError>;
    pub async fn set_mode(&self, id: &str, mode: String) -> Result<(), SessionError>;
    pub fn attach(&self, id: &str, from: &str, text: String) -> Result<(), SessionError>;
    pub async fn relay(&self, from: &str, to: &str, text: String) -> Result<u64, SessionError>;
    pub fn history(&self, id: &str, from_seq: u64, limit: usize) -> Result<Vec<(u64, AgentEvent)>, SessionError>;
    pub async fn wait(&self, id: &str, until: WaitFor, timeout: Duration) -> Result<WaitOutcome, SessionError>;
    pub fn memory(&self) -> &Arc<MemoryStore>;
    pub fn topics(&self) -> &Topics;
    pub fn project_root(&self, id: &str) -> Result<PathBuf, SessionError>;
}

// bus.rs
#[derive(Debug, Clone, PartialEq, Serialize)] #[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerTopic { MemoryChanged(MemoryChange) }
pub const TOPIC_NAMES: [&str; 1] = ["memory_changed"];
#[derive(Clone)] pub struct Topics(broadcast::Sender<ServerTopic>);
impl Topics { pub fn new() -> Self; pub fn publish(&self, topic: ServerTopic); pub fn subscribe(&self) -> broadcast::Receiver<ServerTopic>; }

// memory.rs
pub enum Scope { Global, Project(PathBuf), Session(String) }
pub struct Entry { pub value: Value, pub version: u64 }
pub struct MemoryChange { pub scope: MemoryScope, pub project: Option<PathBuf>, pub session: Option<String>,
                          pub key: String, pub deleted: bool, pub by: Option<String> }
pub enum MemoryError { KeyInvalid(String), ValueTooLarge(usize), ScopeFull(usize), Conflict, Io(String) }
impl MemoryStore {
    pub fn new(dir: PathBuf, topics: Topics) -> Self;
    pub fn get(&self, scope: &Scope, key: &str) -> Result<Option<Entry>, MemoryError>;
    pub fn set(&self, scope: &Scope, key: &str, value: Value, by: Option<&str>) -> Result<u64, MemoryError>;
    /// `expected` is the version read (0: absent). `None` deletes. Conflict if the version moved.
    pub fn compare_and_set(&self, scope: &Scope, key: &str, expected: u64, value: Option<Value>, by: Option<&str>) -> Result<u64, MemoryError>;
    pub fn delete(&self, scope: &Scope, key: &str, by: Option<&str>) -> Result<bool, MemoryError>;
    pub fn list(&self, scope: &Scope, prefix: &str) -> Result<Vec<String>, MemoryError>;
    pub fn drop_session(&self, id: &str);
}

// exec.rs
pub struct ExecRequest { pub program: PathBuf, pub args: Vec<String>, pub cwd: PathBuf, pub stdin: Option<String>,
                         pub timeout: Duration, pub output_limit: usize }
pub struct ExecOutput { pub code: Option<i32>, pub stdout: String, pub stderr: String, pub truncated: bool, pub timed_out: bool }
pub fn resolve_program(program: &str) -> Option<PathBuf>;
pub async fn run(request: ExecRequest) -> std::io::Result<ExecOutput>;

// config.rs
pub struct ConfigStore;  impl ConfigStore {
    pub fn new(path: PathBuf) -> Self;
    pub fn plugin_value(&self, plugin: &str, key: &str) -> Option<Value>;
    pub fn set_plugin_value(&self, plugin: &str, key: &str, value: Option<Value>) -> Result<(), ConfigError>;
}
pub fn parse_setting(setting: &SettingInfo, text: &str) -> Result<Value, String>;

// args.rs
pub fn split_words(input: &str) -> Vec<String>;
pub fn usage(name: &str, args: &[ArgSpec]) -> String;
pub struct ArgCx<'a> { pub cwd: &'a Path, pub sessions: &'a [String], pub enum_values: &'a dyn Fn(&ArgSpec) -> Vec<String> }
pub fn parse_args(name: &str, specs: &[ArgSpec], input: &str, cx: &ArgCx) -> Result<serde_json::Map<String, Value>, String>;
pub enum Completion { Done(Vec<String>), Ask { arg: String, prefix: String } }
pub fn complete(specs: &[ArgSpec], input: &str, cx: &ArgCx) -> Completion;

// commands.rs
pub fn builtin_commands() -> Vec<CommandInfo>;
pub fn is_builtin(name: &str) -> bool;
pub(crate) async fn run_builtin(sessions: &SessionManager, session_id: &str, name: &str, args: &str) -> Result<(), RpcError>;

// plugins.rs
pub enum CoreError { Session(SessionError), Memory(MemoryError), Invalid(String), Unavailable }
pub enum CommandArgs { Text(String), Declared(serde_json::Map<String, Value>) }
PluginError::Stale(String)                       // new variant -> APPROVAL_STALE
StatusCx { …, pub cwd: PathBuf }                 // new field
```

`SessionActions` (M4) gains, each with a default body returning `Err(CoreError::Unavailable)` / `None` / empty:

```rust
async fn create(&self, params: SessionCreateParams) -> Result<String, CoreError>;
fn list(&self) -> Vec<SessionInfo>;
fn backend_info(&self, id: &str) -> Result<BackendInfo, CoreError>;
async fn relay(&self, from: &str, to: &str, text: String) -> Result<u64, CoreError>;
async fn interrupt(&self, id: &str) -> Result<(), CoreError>;
async fn close(&self, id: &str) -> Result<(), CoreError>;
fn history(&self, id: &str, from_seq: u64, limit: usize) -> Result<Vec<(u64, AgentEvent)>, CoreError>;
async fn wait(&self, id: &str, until: WaitFor, timeout: Duration) -> Result<WaitOutcome, CoreError>;
fn attach(&self, id: &str, from: &str, text: String) -> Result<(), CoreError>;
async fn set_model(&self, id: &str, model: String) -> Result<(), CoreError>;
async fn set_mode(&self, id: &str, mode: String) -> Result<(), CoreError>;
fn project_root(&self, id: &str) -> Result<PathBuf, CoreError>;
fn memory(&self) -> Option<Arc<MemoryStore>>;
fn topics(&self) -> Option<broadcast::Receiver<ServerTopic>>;
fn setting(&self, plugin: &str, key: &str) -> Option<Value>;
```

`PluginHost` (M4) changes: `call_tool(&self, session_id: Option<&str>, name: &str, input: Value) -> ToolCallResult` (one new argument); `run_command(&self, session_id: &str, name: &str, args: CommandArgs)` (was `&str`); and new methods with defaults: `fn keys(&self) -> Vec<KeyBinding>` (empty), `fn settings(&self) -> Vec<SettingInfo>` (empty), `async fn complete(&self, session_id: &str, command: &str, arg: &str, prefix: &str) -> Vec<String>` (empty), `async fn approve(&self, name: &str, permissions: &PermissionSet, approved: bool) -> Result<PluginInfo, PluginError>` (`NotFound`), `fn status_dirty(&self) -> watch::Receiver<u64>` (a receiver that never changes).

### Plugin API (Luau), additions

| Call | Grant | Meaning |
|---|---|---|
| `ctx.attach(text)` | none (own session) | Queues `text` for the session's next user message (hook, command and tool ctx). |
| `ctx.set_model(name)`, `ctx.set_mode(name)` | none (own session) | Validated against the backend's `models` / `modes`. |
| `ctx.backend`, `ctx.model`, `ctx.mode`, `ctx.cwd` | none | `{ name, models, modes }`, current model and mode, the session's cwd (command and tool ctx). |
| `h7.sessions.list() / get(id) / history(id, from_seq?, limit?) / wait(id, { until = "idle"\|"exited", turn = n, timeout = ms })` | `sessions = "read"` | |
| `h7.sessions.create({ backend, cwd, prompt?, permission_mode? }) / send(to, text, { from = id }?) / interrupt(id) / close(id)` | `sessions = "drive"` | `send` with `from` is a relay (hops, at most 4). |
| `h7.memory.get / set / delete / list(prefix) / update(key, fn)` — `(scope, key…, { session = id }?)`; `ctx.memory.*` (same, bound to the ctx's session) | `memory = [scopes]` | `project` and `session` scopes need a session: `opts.session`, or use `ctx.memory`. |
| `h7.on("memory_changed", fn(change))` | `memory` (any scope) | Server topic; return value ignored. |
| `h7.fs.read(path) / write(path, text) / list(path) / exists(path)` | `fs.read` / `fs.write` | Absolute paths or `~/…`; prefixes `~`, `{plugin}`, `{data}`, `{project}` in grants. |
| `h7.exec(program, args, { cwd, timeout, stdin })` | `exec = [programs]` | `{ code, stdout, stderr, truncated, timed_out }`; tree-killed on timeout, budget or stop. |
| `h7.after(ms, fn)`, `h7.every(ms, fn)` | none | A handle with `:cancel()`; all cancelled on stop. |
| `h7.status_changed()` | none | Asks for the status segments to be recomputed (throttled as in M4). |
| `h7.setting(key, { type, default, description, values })`, `h7.settings.get(key)` | none | Declared at load; values from `config.toml` `[plugins.<name>]`. |
| `h7.command(name, { description, args = { … } }, fn)` | none | Declared arguments: `fn(args_table, ctx)`; per-argument `complete = fn(prefix, ctx)`. |
| `h7.key(key, command, args?)` | none | Binds a key in clients to a command (load time only). |
| `h7.tool({ …, timeout_ms }, fn(input, ctx))` | none | `timeout_ms` up to 600 000 (default 60 000); ctx as a command's when the session is known. |

### Files

- `<home>/plugins/<name>/plugin.toml` (optional):

```toml
[plugin]
description = "Shows the git branch in the status line"   # optional

[permissions]
fs = { read = ["{project}"], write = ["{data}"] }          # absolute, ~/…, {plugin}, {data}, {project}
exec = ["git"]                                            # program names (PATH) or absolute paths
sessions = "read"                                         # "none" (default) | "read" | "drive"
memory = ["project"]                                      # "global" | "project" | "session"
network = false                                           # reserved: true fails the load
```

  Unknown keys fail the load (a typo must not silently drop a grant). No file, or no `[permissions]`, or an empty one: no grants, loaded without asking (M4 behaviour).
- `<home>/plugins.json`: M4's `{"disabled":[…]}` plus `"approved": { "<name>": <PermissionSet> }`.
- `<home>/config.toml`: `[plugins.<name>]` tables of setting values.
- `<home>/memory/global.json`, `memory/project/<fnv64 hex>[-n].json` (holding its `root`), `memory/session/<id>.json` (deleted when the session exits). Each `{"root": …, "next_version": n, "entries": {"<key>": {"value": …, "version": n}}}`, written temp file + rename on every change.
- `<home>/plugin-data/<name>/`: the `{data}` directory, created on first use.

---

### Task 1: Protocol additions

**Files:**
- Modify: `crates/h7-protocol/src/{event.rs,command.rs,methods.rs,plugin.rs,rpc.rs,paths.rs}`, `crates/h7/src/tui/app.rs` (`BUILTIN_COMMANDS` → `CLIENT_COMMANDS`), `crates/h7-plugin/src/{registry.rs,api/register.rs}` (unhookable names, built-in names test)
- Modify (compile fixes only): every exhaustive `match` on `AgentEvent` / `AgentCommand` / `PluginState` in `crates/h7-server`, `crates/h7-plugin`, `crates/h7`; every `SessionInfo { … }`, `CommandInfo { … }`, `CommandListResult { … }`, `PluginInfo { … }`, `ToolCallParams { … }` literal
- Test: unit tests in those protocol files

**Interfaces:**
- Consumes: M3 `AgentEvent`, `NoticeLevel`, `AgentCommand`; M4 `plugin.rs`, `methods.rs`, `EVENT_TYPES`, `type_name`.
- Produces: everything under "Protocol (`h7-protocol`)" in Shared contracts. After this task the server compiles and behaves as before: it never emits `Context`/`Relay`, ignores `SetModel`/`SetMode` (Task 2 handles them), and fills `mode: None`, `args: vec![]`, `keys: vec![]`, `permissions: None`, `session_id: None`.

- [ ] **Step 1: Failing tests in `event.rs`**

Add to `every_variant_round_trips` (after the `Notice` entry):

```rust
            AgentEvent::Context {
                text: "remember: tabs".into(),
                from: "memory".into(),
            },
            AgentEvent::Relay {
                from: "s1".into(),
                to: "s2".into(),
                hop: 1,
                text: "what is 2+2?".into(),
            },
```

and at the end of `mod tests`:

```rust
    #[test]
    fn context_and_relay_on_the_wire() {
        let context = AgentEvent::Context { text: "t".into(), from: "h7".into() };
        assert_eq!(serde_json::to_value(&context).unwrap(), json!({"type": "context", "text": "t", "from": "h7"}));
        let relay = AgentEvent::Relay { from: "a".into(), to: "b".into(), hop: 2, text: "x".into() };
        assert_eq!(
            serde_json::to_value(&relay).unwrap(),
            json!({"type": "relay", "from": "a", "to": "b", "hop": 2, "text": "x"})
        );
    }

    #[test]
    fn every_variant_has_its_type_name_in_event_types() {
        let names: Vec<&str> = [
            AgentEvent::Context { text: String::new(), from: String::new() },
            AgentEvent::Relay { from: String::new(), to: String::new(), hop: 0, text: String::new() },
        ]
        .iter()
        .map(AgentEvent::type_name)
        .collect();
        assert_eq!(names, ["context", "relay"]);
        assert_eq!(&EVENT_TYPES[13..], ["context", "relay"]);
        for name in NOT_HOOKABLE {
            assert!(EVENT_TYPES.contains(&name), "{name}");
        }
    }

    /// An M4 client reads the new variants as `Unknown` and keeps going.
    #[test]
    fn older_readers_skip_the_new_variants() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum M4Event {
            Notice { text: String },
            #[serde(other)]
            Unknown,
        }
        let line = serde_json::to_string(&AgentEvent::Relay { from: "a".into(), to: "b".into(), hop: 1, text: "x".into() }).unwrap();
        assert!(matches!(serde_json::from_str::<M4Event>(&line).unwrap(), M4Event::Unknown));
    }
```

- [ ] **Step 2: Failing tests in `plugin.rs`, `methods.rs`, `paths.rs`**

`plugin.rs` `mod tests`:

```rust
    #[test]
    fn a_permission_set_is_normalized_and_described() {
        let set = PermissionSet {
            fs_read: vec!["~/b".into(), "{project}".into(), "~/b".into()],
            fs_write: vec!["{data}".into()],
            exec: vec!["git".into()],
            sessions: SessionAccess::Drive,
            memory: vec![MemoryScope::Session, MemoryScope::Project],
        }
        .normalized();
        assert_eq!(set.fs_read, ["{project}", "~/b"]);
        assert_eq!(set.memory, [MemoryScope::Project, MemoryScope::Session]);
        assert_eq!(
            set.describe(),
            [
                "read files in {project}",
                "read files in ~/b",
                "read and write files in {data}",
                "run git",
                "create, drive and read sessions",
                "use project memory",
                "use session memory",
            ]
        );
        assert!(PermissionSet::default().is_empty());
        assert!(!set.is_empty());
        assert_eq!(
            serde_json::to_value(&PermissionSet { exec: vec!["git".into()], ..Default::default() }).unwrap(),
            json!({"exec": ["git"], "sessions": "none"})
        );
    }

    #[test]
    fn needs_approval_is_a_state_older_clients_read_as_unknown() {
        assert_eq!(serde_json::to_value(PluginState::NeedsApproval).unwrap(), json!("needs_approval"));
        let newer: PluginState = serde_json::from_value(json!("quarantined")).unwrap();
        assert_eq!(newer, PluginState::Unknown);
    }

    #[test]
    fn m4_shapes_still_read() {
        let info: CommandInfo = serde_json::from_value(json!({"name": "notes", "description": "", "plugin": "p"})).unwrap();
        assert!(info.args.is_empty());
        let list: CommandListResult = serde_json::from_value(json!({"commands": []})).unwrap();
        assert!(list.keys.is_empty());
        let call: ToolCallParams = serde_json::from_value(json!({"name": "t"})).unwrap();
        assert_eq!(call.session_id, None);
        let plugin: PluginInfo = serde_json::from_value(json!({"name": "p", "state": "loaded"})).unwrap();
        assert_eq!(plugin.permissions, None);
    }

    #[test]
    fn an_unknown_arg_kind_reads_as_string() {
        let spec: ArgSpec = serde_json::from_value(json!({"name": "x", "kind": "color"})).unwrap();
        assert_eq!(spec.kind, ArgKind::String);
        let spec: ArgSpec = serde_json::from_value(json!({"name": "m", "kind": "enum", "values": ["a"], "optional": true})).unwrap();
        assert_eq!((spec.kind, spec.optional, spec.values.len()), (ArgKind::Enum, true, 1));
    }

    #[test]
    fn keys_are_normalized() {
        assert_eq!(normalize_key("Ctrl+R").as_deref(), Some("ctrl+r"));
        assert_eq!(normalize_key("shift+alt+x").as_deref(), Some("alt+shift+x"));
        assert_eq!(normalize_key("ctrl+alt+shift+9").as_deref(), Some("ctrl+alt+shift+9"));
        assert_eq!(normalize_key("f5").as_deref(), Some("f5"));
        assert_eq!(normalize_key("ctrl+f12").as_deref(), Some("ctrl+f12"));
        for bad in ["r", "ctrl+", "ctrl+ctrl+r", "meta+r", "ctrl+rr", "f13", "f0", "ctrl+é", ""] {
            assert_eq!(normalize_key(bad), None, "{bad}");
        }
    }

    #[test]
    fn builtin_names_are_reserved() {
        assert_eq!(BUILTIN_COMMANDS, ["help", "model", "mode"]);
        assert_eq!(CLIENT_COMMANDS, ["help"]);
        assert!(CLIENT_COMMANDS.iter().all(|c| BUILTIN_COMMANDS.contains(c)));
        assert!(is_setting_key("interval_ms"));
        assert!(!is_setting_key("Interval") && !is_setting_key("1x") && !is_setting_key(""));
    }
```

`methods.rs` `mod tests`:

```rust
    #[test]
    fn session_info_mode_is_optional() {
        let info: SessionInfo = serde_json::from_value(json!({
            "id": "s", "backend": "fake", "cwd": "/", "state": "idle", "created_at_ms": 0, "last_seq": 0
        })).unwrap();
        assert_eq!(info.mode, None);
        let with = SessionInfo { mode: Some("plan".into()), ..info };
        assert_eq!(serde_json::to_value(&with).unwrap()["mode"], "plan");
    }

    #[test]
    fn m5_method_and_capability_names() {
        assert_eq!(method::COMMAND_COMPLETE, "command.complete");
        assert_eq!(method::COMMAND_CHANGED, "command.changed");
        assert_eq!(method::PLUGIN_APPROVE, "plugin.approve");
        assert_eq!(method::PLUGIN_APPROVAL_NEEDED, "plugin.approval_needed");
        assert_eq!((method::CONFIG_LIST, method::CONFIG_GET, method::CONFIG_SET), ("config.list", "config.get", "config.set"));
        assert_eq!((capability::COMPLETION, capability::PLUGIN_APPROVALS, capability::CONFIG), ("completion", "plugin_approvals", "config"));
    }
```

`paths.rs`, in `derived_from_h7_home`:

```rust
        assert_eq!(config_file(), home.path().join("config.toml"));
        assert_eq!(memory_dir(), home.path().join("memory"));
        assert_eq!(plugin_data_dir("git-status"), home.path().join("plugin-data").join("git-status"));
```

`command.rs` gets its first test module:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_and_mode_commands_carry_their_name() {
        assert_ne!(AgentCommand::SetModel("a".into()), AgentCommand::SetMode("a".into()));
    }
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-protocol`
Expected: FAIL to compile (`no variant named Context`, `cannot find type PermissionSet`, `no field mode`, …).

- [ ] **Step 4: Implement**

`event.rs`: the two variants (doc comments as in Shared contracts) between `Notice` and `Unknown`; `type_name` returns `"context"` and `"relay"` for them; `EVENT_TYPES` gains `"context", "relay"` at the end (length 15); add `NOT_HOOKABLE`.

`command.rs`:

```rust
    /// Switches the agent's model; the name is one of the backend's `BackendInfo::models`.
    SetModel(String),
    /// Switches the agent's mode; the name is one of the backend's `BackendInfo::modes`.
    SetMode(String),
```

`methods.rs`: `SessionInfo.mode`, the seven method names, three capability names (doc comments: what each carries and who gets it, as in Shared contracts).

`rpc.rs`: `INVALID_SETTING = -32010`, `APPROVAL_STALE = -32011` with one-line docs.

`paths.rs`:

```rust
pub fn config_file() -> PathBuf {
    home_dir().join("config.toml")
}

pub fn memory_dir() -> PathBuf {
    home_dir().join("memory")
}

pub fn plugin_data_dir(name: &str) -> PathBuf {
    home_dir().join("plugin-data").join(name)
}
```

`plugin.rs`: the types of Shared contracts; `BUILTIN_COMMANDS` becomes `[&str; 3] = ["help", "model", "mode"]` (doc: "Commands built into H7: `help` is each client's own, `model` and `mode` run in the server (`command.run`). A plugin can never register one of these names, so a built-in command is never shadowed."), plus `CLIENT_COMMANDS` as in Shared contracts; M4's `name_rules` test keeps asserting `BUILTIN_COMMANDS.iter().all(|c| is_command_name(c))`. And:

```rust
impl PermissionSet {
    pub fn is_empty(&self) -> bool {
        self.fs_read.is_empty() && self.fs_write.is_empty() && self.exec.is_empty()
            && self.sessions == SessionAccess::None && self.memory.is_empty()
    }

    pub fn normalized(mut self) -> Self {
        for list in [&mut self.fs_read, &mut self.fs_write, &mut self.exec] {
            list.sort();
            list.dedup();
        }
        self.memory.sort();
        self.memory.dedup();
        self
    }

    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.extend(self.fs_read.iter().map(|p| format!("read files in {p}")));
        lines.extend(self.fs_write.iter().map(|p| format!("read and write files in {p}")));
        lines.extend(self.exec.iter().map(|p| format!("run {p}")));
        match self.sessions {
            SessionAccess::None => {}
            SessionAccess::Read => lines.push("read sessions and their history".into()),
            SessionAccess::Drive => lines.push("create, drive and read sessions".into()),
        }
        lines.extend(self.memory.iter().map(|s| format!("use {} memory", s.as_str())));
        lines
    }
}

impl MemoryScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Session => "session",
        }
    }
}

pub fn normalize_key(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('+').collect();
    let last = parts.pop()?;
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    for part in parts {
        let flag = match part {
            "ctrl" => &mut ctrl,
            "alt" => &mut alt,
            "shift" => &mut shift,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
    }
    let function_key = last
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n));
    let plain = last.len() == 1 && last.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !(function_key || (plain && (ctrl || alt))) {
        return None;
    }
    let mut out = String::new();
    for (on, name) in [(ctrl, "ctrl+"), (alt, "alt+"), (shift, "shift+")] {
        if on {
            out.push_str(name);
        }
    }
    out.push_str(last);
    Some(out)
}

pub fn is_setting_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some('a'..='z'))
        && key.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}
```

(`shift` alone with a letter is refused: `plain && (ctrl || alt)`; the test's `"f13"`, `"f0"` fail the range; `"ctrl+rr"` fails `len() == 1`.)

- [ ] **Step 5: Run the protocol tests**

Run: `cargo test -p h7-protocol`
Expected: PASS.

- [ ] **Step 6: Make the workspace compile**

Run: `cargo check --workspace --all-targets`. Fix each error mechanically:
- Exhaustive matches on `AgentEvent`: add `AgentEvent::Context { .. } | AgentEvent::Relay { .. }` to the arm that handles `Notice` silently or the `_` arm (Task 15 renders them in the TUI and `render.rs`; until then they print nothing). In `h7-plugin/src/registry.rs` change `mask_of` so every name in `NOT_HOOKABLE` gives 0 (it gave 0 only for `"notice"`), and `ALL_HOOKS` excludes all three.
- `AgentCommand` matches in `backend/process.rs` (the driver loop), `backend/fake.rs` (`script`, `wait_slow`, `wait_answer`) and the exhaustive matches in `session.rs` tests: `Some(AgentCommand::SetModel(_) | AgentCommand::SetMode(_)) => {}` (or the unwrapped form where the match is on `AgentCommand`) with the comment `// Task 2 of M5.` (`codex.rs` sees commands only through `LineCodec` and needs nothing.)
- `registry.rs`: replace the `const fn is_notice(name: &[u8])` used by `mask_of` and `ALL_HOOKS` with `const fn is_unhookable(name: &[u8])` that compares against every entry of `NOT_HOOKABLE` (a `while` loop over the array with a byte-wise compare, as `is_notice` does now), so `mask_of` gives 0 for `"notice"`, `"context"` and `"relay"` and `ALL_HOOKS` excludes all three; the existing registry test that checks `ALL_HOOKS` bit by bit then checks `NOT_HOOKABLE.contains(name)` instead of `name == "notice"`. `api/register.rs`'s `h7.on` refuses every `NOT_HOOKABLE` name (it checks `kind == "notice"` today) with the merged message's shape: `h7.on: <name> events do not pass through plugins`, so the existing `notice` assertion still holds; add `h7.on("relay", f)` and `h7.on("context", f)` to its refusal test.
- `register.rs` already refuses `BUILTIN_COMMANDS` names in `h7.command` ("h7.command: /<name> is a built-in command and cannot be replaced"), so `model` and `mode` are refused from this task on; extend its built-in-name test (it tries `help` as a string and as a table) with `h7.command("model", f)` and `h7.command({ name = "mode" }, f)`, same message.
- `crates/h7/src/tui/app.rs`: the TUI uses `BUILTIN_COMMANDS` at three places; all three switch to `CLIENT_COMMANDS` so `/model` and `/mode` go to the server: the `Action::Commands` filter (keeps `model` and `mode` in `self.commands`, drops only `help`), `command_input` (only `/help` opens the help overlay; `/model x` becomes `Effect::RunCommand { name: "model", args: "x", .. }`), and `complete` (chains `CLIENT_COMMANDS` before the listed commands). Add an `app.rs` test: with commands `[model (plugin "h7"), notes]` listed, `/model sonnet` + Enter gives `[Effect::RunCommand { session_id: "s1", name: "model", args: "sonnet" }]` and `/help` + Enter still opens Help with `[Effect::ListCommands]`.
- `PluginState` matches (`cmd/plugin.rs` `list_text`): `PluginState::NeedsApproval => "needs_approval"`.
- Struct literals: add `mode: None`, `args: vec![]`, `keys: vec![]`, `permissions: None`, `session_id: None` as the compiler asks.

Then: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: all pass.

- [ ] **Step 7: Commit**

```bash
git add -A crates
git commit -m "Protocol: context and relay events, model and mode commands, permissions, arguments, keys, settings"
```

---

### Task 2: Model and mode

**Files:**
- Modify: `crates/h7-server/src/backend/{mod.rs,claude.rs,codex.rs,fake.rs,process.rs}`, `crates/h7-server/src/session.rs`, `crates/h7-server/src/handlers.rs` (error mapping)
- Test: unit tests in those files

**Interfaces:**
- Consumes: Task 1 (`AgentCommand::{SetModel, SetMode}`, `SessionInfo.mode`); M3 `BackendInfo`, `describe`.
- Produces: `BackendInfo { name, tool_injection, models, modes }`; `claude::{MODELS, MODES, set_model_line, set_mode_line}`; `fake::{MODELS, MODES}`; `LineCodec::{set_model, set_mode}` (default: dropped, logged); `StatelessCodec::{encode_set_model, encode_set_mode}`; codex declares no models or modes (`&[]`: switching is refused for codex in M5); `SessionError::Unsupported`; test helper `follow(sub, stop)` in `session.rs` tests; `SessionManager::{backend_info, set_model, set_mode}`; `SessionInfo.model`/`.mode` follow the switches; each switch is recorded as `Notice { Info, "model: <name>" }` / `"mode: <name>"`.

Claude model aliases and permission modes (data in `claude.rs`, nowhere else):

```rust
pub const MODELS: &[&str] = &["sonnet", "opus", "haiku"];
pub const MODES: &[&str] = &["default", "acceptEdits", "plan", "bypassPermissions"];
```

The fake: `MODELS = &["fake-1", "fake-2"]`, `MODES = &["default", "plan"]`. On `SetModel(m)` it emits `Raw { backend: "fake", data: {"set_model": m} }`, on `SetMode(m)` `Raw { backend: "fake", data: {"set_mode": m} }`, at once, also during a turn.

- [ ] **Step 1: Failing backend tests**

`backend/mod.rs` — `backends_describe_themselves` (M3) becomes:

```rust
    #[test]
    fn backends_describe_themselves() {
        assert_eq!(
            claude::ClaudeBackend.describe(),
            BackendInfo { name: "claude", tool_injection: true, models: claude::MODELS, modes: claude::MODES }
        );
        assert_eq!(
            codex::CodexBackend::new().describe(),
            BackendInfo { name: "codex", tool_injection: true, models: &[], modes: &[] }
        );
        assert_eq!(codex::CodexBackend::new().shutdown_grace(), Duration::from_secs(10));
        assert_eq!(
            fake::FakeBackend.describe(),
            BackendInfo { name: "fake", tool_injection: true, models: &["fake-1", "fake-2"], modes: &["default", "plan"] }
        );
        assert_eq!(
            Plain.describe(),
            BackendInfo { name: "plain", tool_injection: false, models: &[], modes: &[] }
        );
        for grace in [
            claude::ClaudeBackend.shutdown_grace(),
            fake::FakeBackend.shutdown_grace(),
            Plain.shutdown_grace(),
        ] {
            assert_eq!(grace, process::DEFAULT_SHUTDOWN_GRACE);
        }
    }
```

`claude.rs` tests:

```rust
    #[test]
    fn set_model_and_mode_are_control_requests() {
        let model: Value = serde_json::from_str(&set_model_line("opus")).unwrap();
        assert_eq!(model["type"], "control_request");
        assert_eq!(model["request"], json!({"subtype": "set_model", "model": "opus"}));
        assert!(model["request_id"].as_str().unwrap().starts_with("h7-set-model-"));
        let mode: Value = serde_json::from_str(&set_mode_line("plan")).unwrap();
        assert_eq!(mode["request"], json!({"subtype": "set_permission_mode", "mode": "plan"}));
        assert!(mode["request_id"].as_str().unwrap().starts_with("h7-set-mode-"));
        assert_ne!(
            serde_json::from_str::<Value>(&set_mode_line("plan")).unwrap()["request_id"],
            mode["request_id"]
        );
        // The codec writes them.
        let mut codec = ClaudeCodec::default();
        let line = codec.set_model("haiku").unwrap().lines.remove(0);
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["request"]["model"], "haiku");
        let line = codec.set_mode("plan").unwrap().lines.remove(0);
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["request"]["mode"], "plan");
    }

    /// A session may switch from a mode that never prompts to one that does, so
    /// prompts always come over stdio.
    #[test]
    fn args_route_prompts_over_stdio_in_every_mode() {
        for mode in [None, Some("default"), Some("bypassPermissions"), Some("dontAsk")] {
            let args = claude_args(&config(mode));
            let at = args.iter().position(|a| a == "--permission-prompt-tool").unwrap();
            assert_eq!(args[at + 1], "stdio", "{mode:?}");
        }
    }
```

(`config(permission_mode)` is the existing test helper, line ~753.) Delete M2's `args_with_a_mode_that_never_prompts` (its expectation is what changes) and remove `NEVER_PROMPTING_MODES`; update the "Permission prompts" section of the module docs: the flag is always passed since M5, because a session may switch modes; the CLI simply never asks in `bypassPermissions` or `dontAsk`. Add a section "Model and mode" describing `set_model_line` / `set_mode_line` and that their `control_response` is recorded as `Raw` (unchanged parse path).

`fake.rs` tests:

```rust
    #[tokio::test]
    async fn set_model_and_mode_are_echoed_as_raw() {
        // `spawn()` has already taken the `SessionStarted`.
        let mut h = spawn().await;
        send(&h, AgentCommand::SetModel("fake-2".into())).await;
        send(&h, AgentCommand::SetMode("plan".into())).await;
        assert_eq!(
            next_n(&mut h, 2).await,
            vec![
                AgentEvent::Raw { backend: "fake".into(), data: json!({"set_model": "fake-2"}) },
                AgentEvent::Raw { backend: "fake".into(), data: json!({"set_mode": "plan"}) },
            ]
        );
    }
```

`process.rs` tests (the existing helpers: `codec()`, `spec_with`, `spawn_with`, `echo_lines()`, `next`, `send`, `message`, `text`, `started`; `echo_lines` echoes each stdin line, which the test `parse` turns into `text(line)`):

```rust
    #[tokio::test]
    async fn set_model_and_mode_write_their_lines() {
        let mut h = spawn_with(spec_with(
            StatelessCodec {
                encode_set_model: Some(|m| format!("model {m}")),
                encode_set_mode: Some(|m| format!("mode {m}")),
                ..codec()
            },
            echo_lines(),
            &[],
        ));
        assert_eq!(next(&mut h).await, Some(started()));
        send(&h, AgentCommand::SetModel("x".into())).await;
        send(&h, AgentCommand::SetMode("y".into())).await;
        assert_eq!(next(&mut h).await, Some(text("model x")));
        assert_eq!(next(&mut h).await, Some(text("mode y")));
        send(&h, AgentCommand::Shutdown).await;
    }

    #[tokio::test]
    async fn without_encoders_the_switches_are_dropped() {
        // `codec()` has no switch encoders.
        let mut h = spawn_echo().await;
        send(&h, AgentCommand::SetModel("x".into())).await;
        send(&h, message("after")).await;
        assert_eq!(next(&mut h).await, Some(text("msg after")));
        send(&h, AgentCommand::Shutdown).await;
    }
```

`a_stateless_codec_calls_its_functions` gains `assert_eq!(c.set_model("m"), None);` (the helper `codec()` sets both encoders to `None`), and a third unit test checks that `StatelessCodec { encode_set_model: Some(|m| format!("model {m}")), ..codec() }` returns `Some(CodecOutput::line("model m".into()))` from `set_model("m")` and `None` from `set_mode("x")`.

- [ ] **Step 2: Failing session tests** (`session.rs` `mod tests`, the fake backend)

```rust
    #[tokio::test]
    async fn the_model_switches_and_is_recorded() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        sessions.set_model(&id, "fake-2".into()).await.unwrap();
        let events = follow(&mut sub, |e| matches!(e, AgentEvent::Raw { .. })).await;
        assert!(events.iter().any(|(_, e)| *e == AgentEvent::Notice { level: NoticeLevel::Info, text: "model: fake-2".into() }));
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.model.as_deref(), Some("fake-2"));
    }

    #[tokio::test]
    async fn the_mode_switches_and_is_listed() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.set_mode(&id, "plan".into()).await.unwrap();
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.mode.as_deref(), Some("plan"));
    }

    #[tokio::test]
    async fn an_unknown_model_or_mode_is_refused_and_nothing_is_sent() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let error = sessions.set_model(&id, "gpt".into()).await.unwrap_err();
        assert_eq!(error.to_string(), "fake has no model 'gpt' (models: fake-1, fake-2)");
        let error = sessions.set_mode(&id, "yolo".into()).await.unwrap_err();
        assert_eq!(error.to_string(), "fake has no mode 'yolo' (modes: default, plan)");
        assert!(!sessions.history(&id, 0, HISTORY_LIMIT).unwrap().iter().any(|(_, e)| matches!(e, AgentEvent::Raw { .. } | AgentEvent::Notice { .. })));
    }

    #[tokio::test]
    async fn the_mode_starts_as_the_permission_mode() {
        let _home = TempHome::new();
        let sessions = manager();
        let mut p = params(None);
        p.permission_mode = Some("plan".into());
        let id = create(&sessions, p).await;
        assert_eq!(sessions.list()[0].mode.as_deref(), Some("plan"));
        assert_eq!(sessions.backend_info(&id).unwrap().name, "fake");
    }
```

`history` is added in Task 4; until then write the third test's last assertion with `sessions.subscribe(&id, 0).unwrap().replay`. (Task 4 may switch it to `history`.)

New test helper beside `events_until` (which subscribes afresh and replays from seq 0 at every call), for tests that keep one subscription across several waits:

```rust
    /// The events of `sub` (its replay first, then live ones), up to and including the first one
    /// matching `stop`. `sub` keeps its place, so the next call continues after that event.
    async fn follow(sub: &mut Subscription, stop: fn(&AgentEvent) -> bool) -> Vec<(u64, AgentEvent)> {
        let mut events = Vec::new();
        while !sub.replay.is_empty() {
            let (seq, event) = sub.replay.remove(0);
            let done = stop(&event);
            events.push((seq, event));
            if done {
                return events;
            }
        }
        loop {
            let update = tokio::time::timeout(WAIT, sub.live.recv())
                .await
                .expect("timed out waiting for an event")
                .unwrap();
            if let SessionUpdate::Event { seq, event } = update {
                let done = stop(&event);
                events.push((seq, event));
                if done {
                    return events;
                }
            }
        }
    }
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-server backend:: session::`
Expected: FAIL to compile.

- [ ] **Step 4: Implement**

`backend/mod.rs`: the two fields, the default `describe` returns `models: &[], modes: &[]`. Claude's and the fake's `describe` return their constants; codex's returns `models: &[], modes: &[]` (its app-server protocol is not switched in M5, so `/model` and `/mode` on a codex session are refused with `codex cannot switch models` / `codex cannot switch modes`). Every other `BackendInfo { … }` literal gains the two fields (`session.rs` tests' `ToolSpy::describe`: `models: &[], modes: &[]`).

`claude.rs`:

```rust
static NEXT_CONTROL: AtomicU64 = AtomicU64::new(1);

fn control_request(prefix: &str, request: Value) -> String {
    let id = NEXT_CONTROL.fetch_add(1, Ordering::Relaxed);
    json!({"type": "control_request", "request_id": format!("h7-{prefix}-{id}"), "request": request}).to_string()
}

/// One stdin line (no trailing newline) that switches the model.
pub fn set_model_line(model: &str) -> String {
    control_request("set-model", json!({"subtype": "set_model", "model": model}))
}

/// One stdin line (no trailing newline) that switches the permission mode.
pub fn set_mode_line(mode: &str) -> String {
    control_request("set-mode", json!({"subtype": "set_permission_mode", "mode": mode}))
}
```

`claude_args` always extends `["--permission-prompt-tool", "stdio"]` (drop the `NEVER_PROMPTING_MODES` check). `ClaudeCodec`'s `LineCodec` impl gains:

```rust
    fn set_model(&mut self, model: &str) -> Option<CodecOutput> {
        Some(CodecOutput::line(set_model_line(model)))
    }

    fn set_mode(&mut self, mode: &str) -> Option<CodecOutput> {
        Some(CodecOutput::line(set_mode_line(mode)))
    }
```

(`interrupt_line` keeps its own counter and its `h7-interrupt-<n>` ids; `control_request` may serve it too, with the prefix `interrupt`.)

`process.rs`: `LineCodec` gains two methods with defaults, and `StatelessCodec` two fields:

```rust
    /// Switches the model. `None`: this CLI cannot; the driver drops the switch (logged).
    fn set_model(&mut self, _model: &str) -> Option<CodecOutput> {
        None
    }
    /// Switches the permission mode. `None`: this CLI cannot; the driver drops the switch (logged).
    fn set_mode(&mut self, _mode: &str) -> Option<CodecOutput> {
        None
    }
```

```rust
    /// One stdin line that switches the model. `None`: switches are dropped.
    pub encode_set_model: Option<fn(&str) -> String>,
    /// One stdin line that switches the mode. `None`: switches are dropped.
    pub encode_set_mode: Option<fn(&str) -> String>,
```

```rust
// impl LineCodec for StatelessCodec
    fn set_model(&mut self, model: &str) -> Option<CodecOutput> {
        self.encode_set_model.map(|encode| CodecOutput::line(encode(model)))
    }

    fn set_mode(&mut self, mode: &str) -> Option<CodecOutput> {
        self.encode_set_mode.map(|encode| CodecOutput::line(encode(mode)))
    }
```

and the driver's command loop (beside the `Approval` arm; `lock` and `apply` are the driver's existing helpers):

```rust
                    Some(AgentCommand::SetModel(model)) => {
                        let out = lock(&self.codec).set_model(&model);
                        match out {
                            Some(out) => self.apply(out, "model switch"),
                            None => tracing::debug!(%model, "this backend cannot switch models; dropped"),
                        }
                    }
                    Some(AgentCommand::SetMode(mode)) => {
                        let out = lock(&self.codec).set_mode(&mode);
                        match out {
                            Some(out) => self.apply(out, "mode switch"),
                            None => tracing::debug!(%mode, "this backend cannot switch modes; dropped"),
                        }
                    }
```

(Add the backend-name field the driver's other `tracing` calls carry.) Every other `StatelessCodec { … }` literal gains `encode_set_model: None, encode_set_mode: None` (the test helper `codec()` included; literals written `..codec()` need nothing). `CodexCodec` keeps the defaults.

`fake.rs`: the script's command match handles the two commands by sending the `Raw` events above and continuing. `wait_slow` and `wait_answer` take the events sender too (`wait_slow(&mut commands, &events)`, `wait_answer(&mut commands, &events, id)`; update their callers in `script` and the `call` and `ask` paths) and handle a switch the same way, so it never ends a wait. (The `burst`/`drip` loops do not read commands; a switch sent during them is handled when the script next reads one.) One helper keeps the three places the same:

```rust
/// The fake's answer to a model or mode switch.
async fn echo_switch(events: &mpsc::Sender<AgentEvent>, key: &str, name: String) {
    let mut data = serde_json::Map::new();
    data.insert(key.to_owned(), Value::String(name));
    let _ = events.send(AgentEvent::Raw { backend: "fake".into(), data: Value::Object(data) }).await;
}
```

`session.rs`:

```rust
SessionError::Unsupported(String)   // #[error("{0}")]
```

`Session` gains `backend_info: BackendInfo` (from `backend.describe()` in `create`, passed to `Session::start` as a new argument; the name `info` is taken by the existing `Session::info()` method); `Log` gains `mode: Option<String>`, initialised from `params.permission_mode` (cloned before it moves into `SessionConfig`, and passed to `Session::start`); `Session::info()` fills `mode: log.mode.clone()`.

```rust
#[derive(Clone, Copy)]
enum Switch { Model, Mode }

impl Session {
    async fn switch(&self, what: Switch, name: String) -> Result<(), SessionError> {
        let (allowed, noun) = match what {
            Switch::Model => (self.backend_info.models, "model"),
            Switch::Mode => (self.backend_info.modes, "mode"),
        };
        if allowed.is_empty() {
            return Err(SessionError::Unsupported(format!("{} cannot switch {noun}s", self.backend_info.name)));
        }
        if !allowed.contains(&name.as_str()) {
            return Err(SessionError::Unsupported(format!(
                "{} has no {noun} '{name}' ({noun}s: {})", self.backend_info.name, allowed.join(", ")
            )));
        }
        let Some(permit) = self.reserve().await else { return Err(SessionError::Exited(self.id.clone())) };
        let permit = permit?;
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        permit.send(match what {
            Switch::Model => AgentCommand::SetModel(name.clone()),
            Switch::Mode => AgentCommand::SetMode(name.clone()),
        });
        match what {
            Switch::Model => log.model = Some(name.clone()),
            Switch::Mode => log.mode = Some(name.clone()),
        }
        log.append(AgentEvent::Notice { level: NoticeLevel::Info, text: format!("{noun}: {name}") });
        Ok(())
    }
}
```

`SessionManager::{set_model, set_mode}` call `self.get(id)?.switch(…)`; `backend_info(id)` returns `self.get(id)?.backend_info`. The notice bypasses the bus (rule 3, as M4's notices). Note in the module docs (section "Model and mode"): the switch is recorded when it is handed to the backend; a later `SessionStarted` (a backend that reports its model again) overrides `model`, which is the truth.

`handlers.rs`: the private `fn session_error(SessionError) -> RpcError` gains `Unsupported(_) => code::INVALID_PARAMS`.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-server`
Expected: PASS, including M3's `backend::kit` (the fake's scripts still conform; `Raw` needs no tool call).

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-server
git commit -m "Backends declare models and modes; sessions switch them"
```

---

### Task 3: Context attach, relays and the hop limit

**Files:**
- Modify: `crates/h7-server/src/session.rs`, `crates/h7-server/src/handlers.rs` (error mapping)
- Test: `session.rs` unit tests

**Interfaces:**
- Consumes: Task 1 (`AgentEvent::{Context, Relay}`), Task 2 (`SessionError::Unsupported`).
- Produces: `MAX_HOPS`, `ATTACH_BYTES`, `ATTACHED_BYTES`; `SessionError::{HopLimit, TooLarge}`; `SessionManager::{attach, relay}`; the queue carries each message's hop; `Log.hop` is the hop of the turn in flight (0 for a message from a user or a plugin without `from`).

Rules (module docs, new section "Context and relays"):
- `attach(id, from, text)` queues `(from, text)` on the session. At the delivery of the next message (under the lock, where `UserMessage` is recorded), the queue is drained: one `Context { text, from }` is recorded per item, in order, right before the recorded `UserMessage`, and the backend is sent `"<text 1>\n\n<text 2>\n\n<message>"`. The `UserMessage` in the log keeps the user's own text. Contexts bypass the bus. An attach during a `user_message` hook therefore joins the message being dispatched. A message dropped by the bus keeps the queue for the next one. An exited session refuses `attach` (`Exited`). Limits: one text ≤ `ATTACH_BYTES`; all pending ≤ `ATTACHED_BYTES`; else `TooLarge`.
- `relay(from, to, text)`: `hop = from.hop + 1` where `from.hop` is the hop of `from`'s turn in flight, or of its last delivered turn when idle. `hop > MAX_HOPS` → nothing is delivered; `from`'s log records `Notice { Warn, "relay to <to> refused: more than 4 hops" }`; `Err(HopLimit)`. Otherwise `from`'s log records `Relay { from, to, hop, text }`, then `to` queues the message with that hop and records the same `Relay` in its own log under the same lock as the queueing (so it precedes the `UserMessage`), and the turn is returned. `from == to` is allowed (it is a loop, and the hops stop it). An unknown or exited `from` or `to` is `NotFound` / `Exited`.

- [ ] **Step 1: Failing tests**

(`session.rs` `mod tests`; `follow` is Task 2's helper.)

```rust
    fn backend_text(events: &[(u64, AgentEvent)]) -> Vec<String> {
        // The fake echoes the text it was sent: "echo: <text>".
        events.iter().filter_map(|(_, e)| match e {
            AgentEvent::AssistantText { text, partial: false } => text.strip_prefix("echo: ").map(str::to_string),
            _ => None,
        }).collect()
    }

    #[tokio::test]
    async fn attached_context_is_prepended_to_the_next_message_once() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.attach(&id, "memory", "fact one".into()).unwrap();
        sessions.attach(&id, "h7", "fact two".into()).unwrap();
        let mut sub = sessions.subscribe(&id, 0).unwrap();
        sessions.send(&id, "hi".into()).await.unwrap();
        let events = follow(&mut sub, is_turn_end).await;
        let at = events.iter().position(|(_, e)| matches!(e, AgentEvent::UserMessage { .. })).unwrap();
        assert_eq!(events[at - 2].1, AgentEvent::Context { text: "fact one".into(), from: "memory".into() });
        assert_eq!(events[at - 1].1, AgentEvent::Context { text: "fact two".into(), from: "h7".into() });
        assert!(matches!(&events[at].1, AgentEvent::UserMessage { text, .. } if text == "hi"));
        assert_eq!(backend_text(&events).last().unwrap(), "fact one\n\nfact two\n\nhi");
        sessions.send(&id, "again".into()).await.unwrap();
        let events = follow(&mut sub, is_turn_end).await;
        assert!(!events.iter().any(|(_, e)| matches!(e, AgentEvent::Context { .. })));
        assert_eq!(backend_text(&events).last().unwrap(), "again");
    }

    #[tokio::test]
    async fn attach_limits_and_exited_sessions() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        assert!(matches!(sessions.attach(&id, "p", "x".repeat(ATTACH_BYTES + 1)), Err(SessionError::TooLarge(_))));
        for _ in 0..(ATTACHED_BYTES / ATTACH_BYTES) {
            sessions.attach(&id, "p", "x".repeat(ATTACH_BYTES)).unwrap();
        }
        assert!(matches!(sessions.attach(&id, "p", "y".into()), Err(SessionError::TooLarge(_))));
        sessions.close(&id).await.unwrap();
        assert!(matches!(sessions.attach(&id, "p", "z".into()), Err(SessionError::Exited(_))));
    }

    #[tokio::test]
    async fn a_relay_is_recorded_in_both_logs_and_delivered() {
        let _home = TempHome::new();
        let sessions = manager();
        let a = create(&sessions, params(None)).await;
        let b = create(&sessions, params(None)).await;
        let mut sub_a = sessions.subscribe(&a, 0).unwrap();
        let mut sub_b = sessions.subscribe(&b, 0).unwrap();
        let turn = sessions.relay(&a, &b, "ping".into()).await.unwrap();
        let relay = AgentEvent::Relay { from: a.clone(), to: b.clone(), hop: 1, text: "ping".into() };
        let in_a = follow(&mut sub_a, |e| matches!(e, AgentEvent::Relay { .. })).await;
        assert_eq!(in_a.last().unwrap().1, relay);
        let in_b = follow(&mut sub_b, is_turn_end).await;
        let at = in_b.iter().position(|(_, e)| *e == relay).unwrap();
        assert!(matches!(&in_b[at + 1].1, AgentEvent::UserMessage { text, turn: Some(t) } if text == "ping" && *t == turn));
    }

    /// a -> b -> a -> b -> a is four hops; the fifth is refused, whatever the plugin wants.
    #[tokio::test]
    async fn hops_are_counted_and_the_fifth_is_refused() {
        let _home = TempHome::new();
        let sessions = manager();
        let a = create(&sessions, params(None)).await;
        let b = create(&sessions, params(None)).await;
        let mut subs = [sessions.subscribe(&a, 0).unwrap(), sessions.subscribe(&b, 0).unwrap()];
        let ids = [a.clone(), b.clone()];
        for hop in 1..=MAX_HOPS {
            let (from, to) = ((hop as usize + 1) % 2, hop as usize % 2);
            sessions.relay(&ids[from], &ids[to], format!("hop {hop}")).await.unwrap();
            // The relayed turn must be in flight or done before the next relay reads its hop.
            follow(&mut subs[to], is_turn_end).await;
        }
        // Hops 1 and 3 went to b, hops 2 and 4 to a: a's last delivered turn is hop 4.
        let error = sessions.relay(&a, &b, "hop 5".into()).await.unwrap_err();
        assert!(matches!(error, SessionError::HopLimit { hop: 5, .. }), "{error}");
        let notice = follow(&mut subs[0], |e| matches!(e, AgentEvent::Notice { .. })).await;
        assert_eq!(
            notice.last().unwrap().1,
            AgentEvent::Notice { level: NoticeLevel::Warn, text: format!("relay to {b} refused: more than 4 hops") }
        );
        // A user message resets the count: a may relay again after its own user turn.
        sessions.send(&a, "user".into()).await.unwrap();
        follow(&mut subs[0], is_turn_end).await;
        sessions.relay(&a, &b, "fresh".into()).await.unwrap();
    }

    #[tokio::test]
    async fn relays_to_unknown_or_exited_sessions_fail() {
        let _home = TempHome::new();
        let sessions = manager();
        let a = create(&sessions, params(None)).await;
        assert!(matches!(sessions.relay(&a, "nope", "x".into()).await, Err(SessionError::NotFound(_))));
        assert!(matches!(sessions.relay("nope", &a, "x".into()).await, Err(SessionError::NotFound(_))));
        let b = create(&sessions, params(None)).await;
        sessions.close(&b).await.unwrap();
        assert!(matches!(sessions.relay(&a, &b, "x".into()).await, Err(SessionError::Exited(_))));
    }
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p h7-server session::`
Expected: FAIL to compile (`no method attach`, `relay`, …).

- [ ] **Step 3: Implement**

`Log`:

```rust
    /// Messages waiting for `current` to end, oldest first.
    queue: VecDeque<Queued>,
    /// The hop of the turn in flight, or of the last delivered one.
    hop: u32,
    /// Attached context for the next delivered message: (from, text).
    context: Vec<(String, String)>,
    context_bytes: usize,
```

```rust
/// A message waiting for its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Queued {
    turn: u64,
    text: String,
    /// 0 for a user's (or a plugin's own) message; n for the n-th relay in a chain.
    hop: u32,
}
```

Every use of `queue` (push in `send`, pop in `dispatch`, `fail_all_turns`, the `queue.len()` in `info()`, and the test that pushes `(2, "queued".into())` directly, ~line 2954) moves to `Queued`. `Session::send(self: &Arc<Self>, text)` becomes `send_with(self: &Arc<Self>, text, hop: u32, relay: Option<AgentEvent>)`: under the lock it checks exited, records `relay` if any (`log.append`), assigns the turn and pushes `Queued { turn, text, hop }`, then dispatches as `send` does now; `send(text)` is `send_with(text, 0, None)`.

`dispatch`: the popped `Queued` gives `(turn, text, hop)` (`let Some(Queued { turn, text, hop }) = log.queue.pop_front() else { return; };`). The `(Some(text), Some(permit))` branch becomes:

```rust
                (Some(text), Some(permit)) => {
                    let contexts = std::mem::take(&mut log.context);
                    log.context_bytes = 0;
                    let mut delivered = String::new();
                    for (from, context) in contexts {
                        delivered.push_str(&context);
                        delivered.push_str("\n\n");
                        log.append(AgentEvent::Context { text: context, from });
                    }
                    delivered.push_str(&text);
                    for event in events {
                        log.append(event);
                    }
                    self.apply_after(after);
                    permit.send(AgentCommand::UserMessage(delivered));
                    log.hop = hop;
                    log.current = Some(Current {
                        turn,
                        delivered: true,
                    });
                    return;
                }
```

(The drop branch `(None, _)` and the undeliverable branch `(Some(_), None)` leave `log.context` as it is.)

```rust
impl Session {
    fn attach(&self, from: &str, text: String) -> Result<(), SessionError> {
        if text.len() > ATTACH_BYTES {
            return Err(SessionError::TooLarge(format!("attached text is {} bytes; at most {ATTACH_BYTES}", text.len())));
        }
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        if log.context_bytes + text.len() > ATTACHED_BYTES {
            return Err(SessionError::TooLarge(format!("at most {ATTACHED_BYTES} bytes of context may wait for one message")));
        }
        log.context_bytes += text.len();
        log.context.push((from.to_string(), text));
        Ok(())
    }

    fn hop(&self) -> u32 {
        self.lock().hop
    }

    /// Records a notice unless the session has exited.
    fn notice(&self, level: NoticeLevel, text: String) -> Result<(), SessionError> {
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        log.append(AgentEvent::Notice { level, text });
        Ok(())
    }
}

impl SessionManager {
    pub fn attach(&self, id: &str, from: &str, text: String) -> Result<(), SessionError> {
        self.get(id)?.attach(from, text)
    }

    pub async fn relay(&self, from: &str, to: &str, text: String) -> Result<u64, SessionError> {
        let source = self.get(from)?;
        let target = self.get(to)?;
        if source.is_exited() {
            return Err(SessionError::Exited(from.to_string()));
        }
        if target.is_exited() {
            return Err(SessionError::Exited(to.to_string()));
        }
        let hop = source.hop() + 1;
        if hop > MAX_HOPS {
            let _ = source.notice(NoticeLevel::Warn, format!("relay to {to} refused: more than {MAX_HOPS} hops"));
            return Err(SessionError::HopLimit { from: from.to_string(), to: to.to_string(), hop });
        }
        let relay = AgentEvent::Relay { from: from.to_string(), to: to.to_string(), hop, text: text.clone() };
        source.lock().append(relay.clone());
        target.send_with(text, hop, Some(relay)).await
    }
}
```

(M4's `SessionManager::notice` appends inline; it becomes `self.get(id)?.notice(level, text)`, same behaviour.) Errors: `TooLarge(String)` `#[error("{0}")]`; `HopLimit` `#[error("relay from {from} to {to} refused: hop {hop} is more than {MAX_HOPS}")]`. `handlers.rs`'s `session_error` maps both to `INVALID_PARAMS`.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p h7-server`
Expected: PASS (all M2-M4 session tests unchanged).

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-server
git commit -m "Sessions: attached context, relays between sessions, hop limit 4"
```

---

### Task 4: Waiting, history, reserved session ids, project roots

**Files:**
- Create: `crates/h7-server/src/project.rs`
- Modify: `crates/h7-server/src/{lib.rs,session.rs,handlers.rs}`, `crates/h7-server/src/backend/{mod.rs,claude.rs,codex.rs,fake.rs,kit.rs}`; every `SessionConfig { … }` literal gains `session_id` (`session.rs` `create`; tests: `claude.rs` `config()`, `codex.rs` `config()`, `fake.rs` `spawn_with`, `kit.rs` three literals)
- Test: unit tests in `project.rs`, `session.rs`, `backend/mod.rs`

**Interfaces:**
- Consumes: Task 3 (`Queued`, `Log.hop`).
- Produces: `HISTORY_LIMIT`; `WaitFor`, `TurnEnd`, `WaitOutcome`; `SessionError::Timeout`; `SessionManager::{history, wait, project_root}`; `project::project_root(cwd: &Path) -> PathBuf`; `SessionConfig.session_id` (the session's id is chosen before the backend is spawned); `McpLaunch::for_session(&self, session_id: &str) -> McpLaunch` (adds `H7_SESSION=<id>` to `env`); `create` gives `PluginTools.launch = options.bridge.map(|b| b.for_session(&id))`.

- [ ] **Step 1: Failing tests**

`project.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_is_the_nearest_git_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let deep = repo.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        assert_eq!(project_root(&deep), std::fs::canonicalize(&repo).unwrap());
        assert_eq!(project_root(&repo), std::fs::canonicalize(&repo).unwrap());
    }

    #[test]
    fn a_git_file_counts_too() {
        // Worktrees and submodules have a `.git` file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: elsewhere").unwrap();
        let sub = dir.path().join("a");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(project_root(&sub), std::fs::canonicalize(dir.path()).unwrap());
    }

    #[test]
    fn without_git_the_root_is_the_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("plain");
        std::fs::create_dir(&cwd).unwrap();
        // The temp dir itself is not inside a repository on CI runners; if it
        // were, the nearest repository would win, which is also right.
        let root = project_root(&cwd);
        assert!(root == std::fs::canonicalize(&cwd).unwrap() || cwd.starts_with(&root) || std::fs::canonicalize(&cwd).unwrap().starts_with(&root));
    }

    #[test]
    fn a_missing_cwd_is_its_own_root() {
        let missing = PathBuf::from("/no/such/dir/h7-test");
        assert_eq!(project_root(&missing), missing);
    }
}
```

`session.rs`:

```rust
    #[tokio::test]
    async fn history_pages_through_the_log() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(Some("burst 30"))).await;
        sessions.wait(&id, WaitFor::Idle, Duration::from_secs(5)).await.unwrap();
        let all = sessions.history(&id, 0, HISTORY_LIMIT).unwrap();
        assert_eq!(seqs(&all), (1..=all.len() as u64).collect::<Vec<_>>());
        let page = sessions.history(&id, 5, 10).unwrap();
        assert_eq!(seqs(&page), (6..=15).collect::<Vec<_>>());
        // The limit is capped.
        assert!(sessions.history(&id, 0, usize::MAX).unwrap().len() <= HISTORY_LIMIT);
        assert!(matches!(sessions.history("nope", 0, 1), Err(SessionError::NotFound(_))));
    }

    #[tokio::test]
    async fn wait_for_a_turn_returns_its_end() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let turn = sessions.send(&id, "hi".into()).await.unwrap();
        let outcome = sessions.wait(&id, WaitFor::Turn(turn), Duration::from_secs(5)).await.unwrap();
        assert_eq!(outcome.turn, Some(TurnEnd { turn, is_error: false, result: Some("echo: hi".into()) }));
        // Waiting for a turn that already ended answers from the log at once.
        let again = sessions.wait(&id, WaitFor::Turn(turn), Duration::from_millis(50)).await.unwrap();
        assert_eq!(again.turn, outcome.turn);
    }

    #[tokio::test]
    async fn wait_idle_covers_queued_turns() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "slow".into()).await.unwrap();
        sessions.send(&id, "after".into()).await.unwrap();
        let outcome = sessions.wait(&id, WaitFor::Idle, Duration::from_secs(5)).await.unwrap();
        assert_eq!(outcome.state, SessionState::Idle);
        let info = sessions.list().into_iter().find(|s| s.id == id).unwrap();
        assert_eq!(info.queued, 0);
        // Already idle: at once.
        let started = tokio::time::Instant::now();
        sessions.wait(&id, WaitFor::Idle, Duration::from_secs(5)).await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn wait_times_out_and_sees_exits() {
        let _home = TempHome::new();
        let sessions = Arc::new(manager());
        let id = create(&sessions, params(None)).await;
        sessions.send(&id, "slow".into()).await.unwrap();
        assert!(matches!(sessions.wait(&id, WaitFor::Turn(99), Duration::from_millis(100)).await, Err(SessionError::Timeout)));
        let waiter = {
            let (sessions, id) = (sessions.clone(), id.clone());
            tokio::spawn(async move { sessions.wait(&id, WaitFor::Exited, Duration::from_secs(5)).await })
        };
        sessions.close(&id).await.unwrap();
        assert_eq!(waiter.await.unwrap().unwrap().state, SessionState::Exited);
        // A turn that can no longer end: the exit answers the wait.
        let outcome = sessions.wait(&id, WaitFor::Turn(99), Duration::from_secs(1)).await.unwrap();
        assert_eq!((outcome.state, outcome.turn), (SessionState::Exited, None));
    }

    #[tokio::test]
    async fn the_backend_is_spawned_with_the_session_id() {
        // A test backend that records SessionConfig.session_id.
        let _home = TempHome::new();
        let seen = Arc::new(Mutex::new(None));
        let sessions = manager_with_backend(Arc::new(RecordConfig(seen.clone())));
        // `manager_with_backend(b)`: like `manager_with(EventBus::new())`, with `b` registered beside the fake.
        let id = create(&sessions, SessionCreateParams { backend: "record".into(), ..params(None) }).await;
        assert_eq!(seen.lock().unwrap().as_deref(), Some(id.as_str()));
    }

    #[tokio::test]
    async fn the_project_root_follows_the_cwd() {
        let _home = TempHome::new();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let sessions = manager();
        let id = create(&sessions, SessionCreateParams { cwd: dir.path().join("."), ..params(None) }).await;
        assert_eq!(sessions.project_root(&id).unwrap(), std::fs::canonicalize(dir.path()).unwrap());
    }
```

(`RecordConfig` is a test `Backend` named `"record"` whose `spawn` stores `config.session_id` and then delegates to `FakeBackend.spawn(config)`; `manager_with_backend` registers it next to the fake. Put both beside the existing test helpers.)

`backend/mod.rs`:

```rust
    #[test]
    fn a_session_launch_names_its_session() {
        let _home = TempHome::new();
        let launch = McpLaunch::bridge(PathBuf::from("/bin/h7")).for_session("s1");
        assert!(launch.env.contains(&("H7_SESSION".to_string(), "s1".to_string())));
        let config: Value = serde_json::from_str(&launch.config_json()).unwrap();
        assert_eq!(config["mcpServers"]["h7"]["env"]["H7_SESSION"], "s1");
    }
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p h7-server project:: session:: backend::`
Expected: FAIL to compile.

- [ ] **Step 3: Implement**

`project.rs`:

```rust
//! A session's project: the nearest ancestor of its cwd holding `.git` (a
//! directory, or the file of a worktree or submodule), else the cwd itself.
//! Project-scoped memory and the `{project}` path grant are keyed by it.

use std::path::{Path, PathBuf};

pub fn project_root(cwd: &Path) -> PathBuf {
    let Ok(cwd) = std::fs::canonicalize(cwd) else {
        return cwd.to_path_buf();
    };
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map_or_else(|| cwd.clone(), Path::to_path_buf)
}
```

`lib.rs`: `pub mod project;`.

`session.rs`:

```rust
pub const HISTORY_LIMIT: usize = 500;
SessionError::Timeout   // #[error("timed out")]

impl SessionManager {
    pub fn history(&self, id: &str, from_seq: u64, limit: usize) -> Result<Vec<(u64, AgentEvent)>, SessionError> {
        let session = self.get(id)?;
        let log = session.lock();
        let start = log.events.partition_point(|(seq, _)| *seq <= from_seq);
        Ok(log.events[start..].iter().take(limit.min(HISTORY_LIMIT)).cloned().collect())
    }

    pub fn project_root(&self, id: &str) -> Result<PathBuf, SessionError> {
        Ok(crate::project::project_root(&self.get(id)?.cwd))
    }

    /// Returns once `until` holds: the session is idle with nothing queued, it
    /// has exited, or turn `n` has ended (an exit also answers a turn wait, with
    /// `turn: None`).
    pub async fn wait(&self, id: &str, until: WaitFor, timeout: Duration) -> Result<WaitOutcome, SessionError> {
        let session = self.get(id)?;
        tokio::time::timeout(timeout, session.wait(until)).await.map_err(|_| SessionError::Timeout)
    }
}

impl Session {
    async fn wait(&self, until: WaitFor) -> WaitOutcome {
        let mut from_seq = 0;
        loop {
            let Subscription { state, replay, mut live, .. } = self.subscribe(from_seq);
            // Facts true at the moment of subscribing.
            let ended = |events: &[(u64, AgentEvent)]| match until {
                WaitFor::Turn(n) => events.iter().find_map(|(_, e)| turn_end(e, n)),
                _ => None,
            };
            if let Some(end) = ended(&replay) {
                return WaitOutcome { state, turn: Some(end) };
            }
            if let Some(last) = replay.last() {
                from_seq = last.0;
            }
            if self.satisfied(until, state) {
                return WaitOutcome { state, turn: None };
            }
            loop {
                match live.recv().await {
                    Ok(SessionUpdate::Event { seq, event }) => {
                        from_seq = seq;
                        if let WaitFor::Turn(n) = until && let Some(end) = turn_end(&event, n) {
                            return WaitOutcome { state: self.lock().state, turn: Some(end) };
                        }
                    }
                    Ok(SessionUpdate::State(state)) => {
                        if self.satisfied(until, state) {
                            return WaitOutcome { state, turn: None };
                        }
                    }
                    Ok(_) => {}
                    // Fell behind: subscribe again from the last seen seq.
                    Err(broadcast::error::RecvError::Lagged(_)) => break,
                    Err(broadcast::error::RecvError::Closed) => {
                        return WaitOutcome { state: SessionState::Exited, turn: None };
                    }
                }
            }
        }
    }

    fn satisfied(&self, until: WaitFor, state: SessionState) -> bool {
        match until {
            WaitFor::Exited | WaitFor::Turn(_) => state == SessionState::Exited,
            WaitFor::Idle => {
                state == SessionState::Exited
                    || (state == SessionState::Idle && self.lock().queue.is_empty())
            }
        }
    }
}

fn turn_end(event: &AgentEvent, n: u64) -> Option<TurnEnd> {
    match event {
        AgentEvent::TurnCompleted { is_error, result, turn: Some(t) } if *t == n => {
            Some(TurnEnd { turn: n, is_error: *is_error, result: result.clone() })
        }
        _ => None,
    }
}
```

(`Session::subscribe` takes `from_seq` and returns the replay after it, as in M2; the session already holds `Idle` only when the queue is empty, so the extra check is a guard, not a change.)

Reserved ids in `create`: `Registry` gains `reserved: Vec<String>`. Before `backend.spawn`, under the list lock: refuse if `closing`, choose `let id = unique_id(&sessions.all, &sessions.reserved, &dir, random_id)` (the merged `unique_id(sessions: &[Arc<Session>], dir, candidates)` gains `reserved: &[String]` as its second parameter and also skips ids in it), and push it to `reserved`. `let dir = paths::sessions_dir();` moves up before the spawn. Build `SessionConfig { session_id: id.clone(), … }`. After the spawn (success or failure) remove it from `reserved` under the lock (on the `closing` path too, before `abandon`); on success the session is pushed with that id instead of calling `unique_id` again. The unit test `ids_with_an_existing_log_file_are_skipped` calls `unique_id(&[], &[], &dir, …)`; a new case: with `reserved = ["aaaaaaaa".into()]` and no log file, candidates `aaaaaaaa`, `bbbbbbbb` give `bbbbbbbb`.

`SessionConfig.session_id: String` (doc: "The id H7 gave the session; chosen before the spawn."), first field; every literal in tests gains `session_id: "test".into()`. `McpLaunch::for_session`:

```rust
    /// The launch for one session: the bridge tells the server which session its calls come from.
    pub fn for_session(&self, session_id: &str) -> McpLaunch {
        let mut launch = self.clone();
        launch.env.push(("H7_SESSION".into(), session_id.into()));
        launch
    }
```

and `create` builds `PluginTools { launch: self.options.bridge.as_ref().map(|b| b.for_session(&id)), host: Arc::clone(host) }` (the merged code clones `self.options.bridge`); this needs the id, so the `tools` computation moves after the id is reserved.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p h7-server`
Expected: PASS. If Task 2's third session test still reads `subscribe(..).replay`, switch it to `history(&id, 0, HISTORY_LIMIT)` now.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-server
git commit -m "Sessions: wait, history, ids chosen before spawn, project roots"
```

---

### Task 5: The memory store and server topics

**Files:**
- Create: `crates/h7-server/src/memory.rs`
- Modify: `crates/h7-server/src/{lib.rs,bus.rs,session.rs}`
- Test: unit tests in `memory.rs`, `bus.rs`, `session.rs`

**Interfaces:**
- Consumes: Task 1 (`MemoryScope`, `paths::memory_dir`), Task 4 (`project_root`).
- Produces: `bus::{ServerTopic, TOPIC_NAMES, Topics}`; `memory::{MemoryStore, Scope, Entry, MemoryChange, MemoryError, KEY_BYTES, VALUE_BYTES, GLOBAL_BYTES, PROJECT_BYTES, SESSION_BYTES, LIST_LIMIT}`; `SessionManager::{memory, topics}` (the manager owns one `Topics` and one `MemoryStore` over `paths::memory_dir()`, made in `with_options`); a session's `session` scope is dropped when it exits.

Limits (`memory.rs`):

```rust
/// A key: 1 to 256 bytes, no control characters.
pub const KEY_BYTES: usize = 256;
/// One value, as JSON.
pub const VALUE_BYTES: usize = 64 * 1024;
/// Everything in one scope instance, as JSON (keys and values).
pub const GLOBAL_BYTES: usize = 4 * 1024 * 1024;
pub const PROJECT_BYTES: usize = 4 * 1024 * 1024;
pub const SESSION_BYTES: usize = 1024 * 1024;
/// Keys returned by one `list`.
pub const LIST_LIMIT: usize = 1000;
```

Atomicity: one `std::sync::Mutex` per scope instance (an `Arc<Mutex<ScopeFile>>` in a map keyed by the scope), held for the whole operation including the file write; versions are per scope instance and grow by one per change, so `compare_and_set` is a correct compare-and-swap. The topic is published after the lock is released. Persistence: every change rewrites the scope's file (temp file in the same directory, then rename); a file that does not parse is renamed `<file>.corrupt-<ms>` and the scope starts empty (logged at `warn`), as `plugins.json` does in M4.

- [ ] **Step 1: Failing tests in `bus.rs`**

(`bus.rs`'s `mod tests` adds `use std::path::PathBuf; use h7_protocol::plugin::MemoryScope; use crate::memory::MemoryChange;` as needed.)

```rust
    #[tokio::test]
    async fn topics_reach_every_subscriber() {
        let topics = Topics::new();
        let mut a = topics.subscribe();
        let mut b = topics.subscribe();
        let change = MemoryChange {
            scope: MemoryScope::Global, project: None, session: None,
            key: "k".into(), deleted: false, by: Some("p".into()),
        };
        topics.publish(ServerTopic::MemoryChanged(change.clone()));
        assert_eq!(a.recv().await.unwrap(), ServerTopic::MemoryChanged(change.clone()));
        assert_eq!(b.recv().await.unwrap(), ServerTopic::MemoryChanged(change));
        // Publishing with nobody listening is fine.
        drop((a, b));
        topics.publish(ServerTopic::MemoryChanged(MemoryChange {
            scope: MemoryScope::Session, project: None, session: Some("s".into()),
            key: "k".into(), deleted: true, by: None,
        }));
    }

    #[test]
    fn a_topic_serialises_with_its_name() {
        let topic = ServerTopic::MemoryChanged(MemoryChange {
            scope: MemoryScope::Project, project: Some(PathBuf::from("/r")), session: None,
            key: "k".into(), deleted: false, by: None,
        });
        let value = serde_json::to_value(&topic).unwrap();
        assert_eq!(value["type"], TOPIC_NAMES[0]);
        assert_eq!(value["scope"], "project");
        assert_eq!(value["key"], "k");
    }
```

- [ ] **Step 2: Failing tests in `memory.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store() -> (tempfile::TempDir, MemoryStore, Topics) {
        let dir = tempfile::tempdir().unwrap();
        let topics = Topics::new();
        let store = MemoryStore::new(dir.path().join("memory"), topics.clone());
        (dir, store, topics)
    }

    #[test]
    fn set_get_delete_list() {
        let (_dir, store, _) = store();
        let g = Scope::Global;
        assert_eq!(store.get(&g, "a").unwrap(), None);
        let v1 = store.set(&g, "notes/1", json!("x"), Some("p")).unwrap();
        let v2 = store.set(&g, "notes/2", json!({"n": 2}), None).unwrap();
        assert!(v2 > v1);
        store.set(&g, "other", json!(true), None).unwrap();
        assert_eq!(store.get(&g, "notes/2").unwrap().unwrap().value, json!({"n": 2}));
        assert_eq!(store.list(&g, "notes/").unwrap(), ["notes/1", "notes/2"]);
        assert!(store.delete(&g, "notes/1", None).unwrap());
        assert!(!store.delete(&g, "notes/1", None).unwrap());
        assert_eq!(store.list(&g, "").unwrap(), ["notes/2", "other"]);
    }

    #[test]
    fn scopes_are_separate() {
        let (_dir, store, _) = store();
        let p1 = Scope::Project(PathBuf::from("/repo/one"));
        let p2 = Scope::Project(PathBuf::from("/repo/two"));
        let s = Scope::Session("s1".into());
        for (scope, value) in [(&Scope::Global, 1), (&p1, 2), (&p2, 3), (&s, 4)] {
            store.set(scope, "k", json!(value), None).unwrap();
        }
        for (scope, value) in [(&Scope::Global, 1), (&p1, 2), (&p2, 3), (&s, 4)] {
            assert_eq!(store.get(scope, "k").unwrap().unwrap().value, json!(value));
        }
    }

    #[test]
    fn values_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = Scope::Project(PathBuf::from("/repo/one"));
        {
            let store = MemoryStore::new(dir.path().to_path_buf(), Topics::new());
            store.set(&p, "k", json!("kept"), None).unwrap();
        }
        let store = MemoryStore::new(dir.path().to_path_buf(), Topics::new());
        assert_eq!(store.get(&p, "k").unwrap().unwrap().value, json!("kept"));
        // No temp file is left behind.
        let leftovers: Vec<_> = walk(dir.path()).into_iter().filter(|p| p.to_string_lossy().contains(".tmp")).collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn compare_and_set_is_a_cas() {
        let (_dir, store, _) = store();
        let g = Scope::Global;
        let v = store.compare_and_set(&g, "n", 0, Some(json!(1)), None).unwrap();
        assert!(matches!(store.compare_and_set(&g, "n", 0, Some(json!(9)), None), Err(MemoryError::Conflict)));
        let v2 = store.compare_and_set(&g, "n", v, Some(json!(2)), None).unwrap();
        assert!(matches!(store.compare_and_set(&g, "n", v, None, None), Err(MemoryError::Conflict)));
        store.compare_and_set(&g, "n", v2, None, None).unwrap();
        assert_eq!(store.get(&g, "n").unwrap(), None);
    }

    /// Eight threads add one to the same counter 50 times each through CAS loops.
    #[test]
    fn concurrent_updates_lose_nothing() {
        let (_dir, store, _) = store();
        let store = Arc::new(store);
        let threads: Vec<_> = (0..8).map(|_| {
            let store = store.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    loop {
                        let current = store.get(&Scope::Global, "n").unwrap();
                        let (version, n) = current.map_or((0, 0), |e| (e.version, e.value.as_u64().unwrap()));
                        if store.compare_and_set(&Scope::Global, "n", version, Some(json!(n + 1)), None).is_ok() {
                            break;
                        }
                    }
                }
            })
        }).collect();
        for t in threads { t.join().unwrap(); }
        assert_eq!(store.get(&Scope::Global, "n").unwrap().unwrap().value, json!(400));
    }

    #[test]
    fn limits() {
        let (_dir, store, _) = store();
        let g = Scope::Global;
        assert!(matches!(store.set(&g, "", json!(1), None), Err(MemoryError::KeyInvalid(_))));
        assert!(matches!(store.set(&g, &"k".repeat(KEY_BYTES + 1), json!(1), None), Err(MemoryError::KeyInvalid(_))));
        assert!(matches!(store.set(&g, "a\nb", json!(1), None), Err(MemoryError::KeyInvalid(_))));
        assert!(matches!(store.set(&g, "big", json!("x".repeat(VALUE_BYTES)), None), Err(MemoryError::ValueTooLarge(_))));
        let s = Scope::Session("s".into());
        let chunk = json!("x".repeat(VALUE_BYTES - 100));
        let mut wrote = 0;
        let error = loop {
            match store.set(&s, &format!("k{wrote}"), chunk.clone(), None) {
                Ok(_) => wrote += 1,
                Err(error) => break error,
            }
        };
        assert!(matches!(error, MemoryError::ScopeFull(SESSION_BYTES)), "{error}");
        assert!(wrote >= 14 && wrote <= 16, "{wrote}");
        // Replacing a value with a smaller one is always allowed.
        store.set(&s, "k0", json!(1), None).unwrap();
    }

    #[test]
    fn every_change_is_published() {
        let (_dir, store, topics) = store();
        let mut rx = topics.subscribe();
        let p = Scope::Project(PathBuf::from("/r"));
        store.set(&p, "k", json!(1), Some("plug")).unwrap();
        store.delete(&p, "k", None).unwrap();
        store.delete(&p, "k", None).unwrap(); // nothing deleted: nothing published
        let first = rx.try_recv().unwrap();
        assert_eq!(first, ServerTopic::MemoryChanged(MemoryChange {
            scope: MemoryScope::Project, project: Some(PathBuf::from("/r")), session: None,
            key: "k".into(), deleted: false, by: Some("plug".into()),
        }));
        let ServerTopic::MemoryChanged(second) = rx.try_recv().unwrap();
        assert!(second.deleted);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_corrupt_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("global.json"), "not json").unwrap();
        let store = MemoryStore::new(dir.path().to_path_buf(), Topics::new());
        assert_eq!(store.get(&Scope::Global, "k").unwrap(), None);
        let names: Vec<String> = std::fs::read_dir(dir.path()).unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().any(|n| n.starts_with("global.json.corrupt-")), "{names:?}");
    }

    #[test]
    fn dropping_a_session_scope_deletes_its_file() {
        let (dir, store, _) = store();
        let s = Scope::Session("s1".into());
        store.set(&s, "k", json!(1), None).unwrap();
        store.drop_session("s1");
        assert_eq!(store.get(&s, "k").unwrap(), None);
        assert!(!dir.path().join("memory").join("session").join("s1.json").exists());
    }

    #[test]
    fn project_files_hold_their_root() {
        let (dir, store, _) = store();
        store.set(&Scope::Project(PathBuf::from("/repo/one")), "k", json!(1), None).unwrap();
        let files: Vec<_> = std::fs::read_dir(dir.path().join("memory").join("project")).unwrap()
            .map(|e| e.unwrap().path()).collect();
        assert_eq!(files.len(), 1);
        let text = std::fs::read_to_string(&files[0]).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["root"], PathBuf::from("/repo/one").display().to_string());
    }

    fn walk(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { out.extend(walk(&path)); } else { out.push(path); }
        }
        out
    }
}
```

`session.rs` (its `mod tests` adds `use crate::memory::Scope;` and `use serde_json::json;`; the module uses `serde_json::json!` by full path elsewhere):

```rust
    #[tokio::test]
    async fn the_session_scope_ends_with_the_session() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let scope = Scope::Session(id.clone());
        sessions.memory().set(&scope, "k", json!(1), None).unwrap();
        sessions.close(&id).await.unwrap();
        // The exit watcher drops it; give it a moment.
        tokio::time::timeout(Duration::from_secs(1), async {
            while sessions.memory().get(&scope, "k").unwrap().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
    }
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-server memory:: bus:: session::the_session_scope`
Expected: FAIL to compile.

- [ ] **Step 4: Implement**

`bus.rs` (new imports: `serde::Serialize`, `tokio::sync::broadcast`, `crate::memory::MemoryChange`):

```rust
/// Server-wide news for plugins, beside the per-session events. Never recorded
/// in a session log and never changed by plugins.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerTopic {
    MemoryChanged(MemoryChange),
}

/// The names a plugin can pass to `h7.on` for server topics.
pub const TOPIC_NAMES: [&str; 1] = ["memory_changed"];

const TOPIC_CAPACITY: usize = 256;

#[derive(Clone)]
pub struct Topics(broadcast::Sender<ServerTopic>);

impl Topics {
    pub fn new() -> Self {
        Self(broadcast::channel(TOPIC_CAPACITY).0)
    }
    /// Nobody listening is fine.
    pub fn publish(&self, topic: ServerTopic) {
        let _ = self.0.send(topic);
    }
    pub fn subscribe(&self) -> broadcast::Receiver<ServerTopic> {
        self.0.subscribe()
    }
}

impl Default for Topics {
    fn default() -> Self {
        Self::new()
    }
}
```

`memory.rs` (module doc: the scopes, keys, limits, versions, files and the corrupt-file rule from this task's header; imports: `std::collections::{BTreeMap, HashMap}`, `std::path::{Path, PathBuf}`, `std::sync::{Arc, Mutex, PoisonError}`, `h7_protocol::plugin::MemoryScope`, `serde::{Deserialize, Serialize}`, `serde_json::Value`, `crate::bus::{ServerTopic, Topics}`; its tests use them through `use super::*`):

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Scope { Global, Project(PathBuf), Session(String) }

#[derive(Debug, Clone, PartialEq)]
pub struct Entry { pub value: Value, pub version: u64 }

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryChange {
    pub scope: MemoryScope,
    #[serde(skip_serializing_if = "Option::is_none")] pub project: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")] pub session: Option<String>,
    pub key: String,
    pub deleted: bool,
    /// The plugin that made the change; `None` for H7 itself.
    #[serde(skip_serializing_if = "Option::is_none")] pub by: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("invalid key: {0}")] KeyInvalid(String),
    #[error("value is {0} bytes as JSON; at most {VALUE_BYTES}")] ValueTooLarge(usize),
    #[error("memory scope is full: at most {0} bytes")] ScopeFull(usize),
    #[error("the value changed meanwhile")] Conflict,
    #[error("memory store: {0}")] Io(String),
}

#[derive(Default, Serialize, Deserialize)]
struct FileData {
    #[serde(default, skip_serializing_if = "Option::is_none")] root: Option<String>,
    #[serde(default)] next_version: u64,
    #[serde(default)] entries: BTreeMap<String, StoredEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredEntry { value: Value, version: u64 }

struct ScopeFile { path: PathBuf, limit: usize, data: FileData, bytes: usize }

pub struct MemoryStore {
    dir: PathBuf,
    topics: Topics,
    open: Mutex<HashMap<Scope, Arc<Mutex<ScopeFile>>>>,
}
```

Key functions:

```rust
fn check_key(key: &str) -> Result<(), MemoryError> {
    if key.is_empty() || key.len() > KEY_BYTES || key.chars().any(char::is_control) {
        return Err(MemoryError::KeyInvalid(format!("1 to {KEY_BYTES} bytes, no control characters")));
    }
    Ok(())
}

/// FNV-1a, 64 bits: a stable file name for a project root (std's hashers are not stable across builds).
fn fnv64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl MemoryStore {
    /// The file of a scope, opened (and read) on first use. A project file whose
    /// `root` names another project (a hash collision) moves on to `-1`, `-2`, …
    fn scope(&self, scope: &Scope) -> Result<Arc<Mutex<ScopeFile>>, MemoryError>;

    fn change(&self, scope: &Scope, key: &str, apply: impl FnOnce(&mut ScopeFile) -> Result<Option<(u64, bool)>, MemoryError>, by: Option<&str>) -> Result<Option<u64>, MemoryError> {
        let file = self.scope(scope)?;
        let outcome = {
            let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let outcome = apply(&mut file)?;
            if outcome.is_some() {
                file.save()?;   // temp file + rename; on failure the in-memory data is reloaded from disk
            }
            outcome
        };
        Ok(outcome.map(|(version, deleted)| {
            self.topics.publish(ServerTopic::MemoryChanged(MemoryChange::new(scope, key, deleted, by)));
            version
        }))
    }
}
```

`set` = `compare_and_set` without the version check; both compute the scope's size after the change (`bytes` = sum of `key.len() + serde_json::to_vec(value).len()`), refuse a value over `VALUE_BYTES` and a total over the scope's limit (a change that does not grow the total is always allowed), set `version = next_version + 1` and store `next_version`. `delete` returns `false` and publishes nothing when the key is absent. `list` returns sorted keys with the prefix, at most `LIST_LIMIT`. `drop_session(id)` removes the scope from `open` and deletes `session/<id>.json` (errors logged). Session ids are generated by the server (`random_id`, hex), so they are safe file names.

`session.rs`: `SessionManager` gains `topics: Topics` and `memory: Arc<MemoryStore>` (made in `with_options` with `paths::memory_dir()` and a clone of `topics`); accessors `memory()` and `topics()`. `watch_exit` (it spawns a task that waits for `Exited`, then notes the exit in the registry) also calls `memory.drop_session(&id)` once the session has exited: capture `let memory = Arc::clone(&self.memory);` next to its `registry` and `id`. `SessionManager::build` (called by `new` and `with_options`) is where the fields are set. `lib.rs`: `pub mod memory;`.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-server`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-server
git commit -m "Server: durable memory store with scopes and atomic updates; server topics"
```

---

### Task 6: Running programs, tree-killed

**Files:**
- Move: `crates/h7-server/src/backend/tree.rs` → `crates/h7-server/src/tree.rs`
- Create: `crates/h7-server/src/exec.rs`
- Modify: `crates/h7-server/src/{lib.rs,backend/mod.rs,backend/process.rs,backend/testing.rs}`
- Test: unit tests in `exec.rs`; `process.rs` tests unchanged (they move their helpers)

**Interfaces:**
- Consumes: M1/M2 `ProcessTree` (`prepare`, `attach`, `kill`, `child_reaped`), the `echo_lines` example and the `Grandchild` watcher in `process.rs`'s tests.
- Produces: `crate::tree::ProcessTree` (`pub(crate)`; `attach(child, label: &'static str)`); `exec::{ExecRequest, ExecOutput, resolve_program, run, EXEC_DEFAULT_TIMEOUT, EXEC_MAX_TIMEOUT, EXEC_OUTPUT_BYTES, EXEC_STDIN_BYTES}`; `crate::backend::testing::{echo_lines, Grandchild, assert_gone}` (`pub(crate)`, test builds) for tests in any module; `Grandchild::try_watch(pid) -> Option<Grandchild>`.

```rust
pub const EXEC_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const EXEC_MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// Kept per stream; the rest is read and dropped, and `truncated` is set.
pub const EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
pub const EXEC_STDIN_BYTES: usize = 1024 * 1024;
```

Behaviour: the program runs with `cwd`, piped stdio, `kill_on_drop(true)`, in a `ProcessTree` (`prepare` before spawn, `attach` after). `stdin` (if any) is written then closed; without it stdin is closed at once (`Stdio::null()`). Both pipes are read concurrently, each keeping at most `output_limit` bytes (lossy UTF-8 at the end). On timeout the tree is killed, the child awaited, `timed_out: true`, `code: None`. On normal exit `child_reaped()` is called right after the reap (which kills what the program left running, as for backends). If the `run` future is dropped (the plugin's budget, the plugin stopping), the tree goes with it: `ProcessTree`'s drop kills the group or closes the job.

- [ ] **Step 1: Move the tree and the test helpers**

`git mv crates/h7-server/src/backend/tree.rs crates/h7-server/src/tree.rs`; change the `ProcessTree` items (`struct`, `prepare`, `attach`, `kill`, `child_reaped`) from `pub(super)` to `pub(crate)` (the inner `imp` module's `pub(super)` items stay as they are: `super` is now the `tree` module, which is what uses them); rename the `backend` field and parameter to `label` (log field `label`; the messages say "the process" instead of "the backend's process"/"the backend process", e.g. "cannot group the process tree; a kill reaches only the process itself"); `lib.rs` gains `mod tree;`; `backend/mod.rs` loses `mod tree;`; `process.rs` replaces `use super::tree::ProcessTree;` with `use crate::tree::ProcessTree;`.

Move the test helpers `echo_lines()`, the `Grandchild` watcher (struct, both platform `impl`s, `alive`, `Drop`) and `async fn assert_gone(&Grandchild)` from `process.rs`'s `mod tests` into the existing `crates/h7-server/src/backend/testing.rs` (already `#[cfg(test)] pub(crate) mod testing` in `backend/mod.rs`), each made `pub(crate)` (the struct's `pid` field too, since `assert_gone` and callers print it). `testing.rs` gains the imports they need (`std::path::{Path, PathBuf}` already partly there, `std::sync::OnceLock`, `std::time::Duration`, `tokio::time::Instant`); `echo_lines()` calls `example("echo_lines")` directly. `process.rs`'s tests import them with `use crate::backend::testing::{Grandchild, assert_gone, echo_lines};`.

Add `try_watch`, for a process that may already be gone (Windows cannot open a process that has exited and been released), and make the Windows `watch` use it:

```rust
    #[cfg(windows)]
    impl Grandchild {
        pub(crate) fn watch(pid: u32) -> Self {
            Self::try_watch(pid).unwrap_or_else(|| panic!("cannot open the grandchild {pid}"))
        }

        /// `None` if the process cannot be opened: it has exited and been released.
        pub(crate) fn try_watch(pid: u32) -> Option<Self> {
            use std::os::windows::io::FromRawHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            };
            // SAFETY: OpenProcess takes no pointers; it returns a new handle
            // or null.
            let raw = unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                    0,
                    pid,
                )
            };
            if raw.is_null() {
                return None;
            }
            // SAFETY: `raw` is a valid process handle owned by nothing else.
            let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) };
            Some(Self {
                pid,
                handle,
                gone: std::cell::Cell::new(false),
            })
        }
        // `probe` and `kill` unchanged.
    }

    #[cfg(unix)]
    impl Grandchild {
        // `watch`, `probe` and `kill` unchanged.

        /// `None` if the process is already gone.
        pub(crate) fn try_watch(pid: u32) -> Option<Self> {
            let grandchild = Self::watch(pid);
            grandchild.alive().then_some(grandchild)
        }
    }
```

Run: `cargo test -p h7-server backend::`
Expected: PASS (a move, plus `try_watch`).

- [ ] **Step 2: Failing tests in `exec.rs`**

```rust
#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::Value;

    use super::*;
    use crate::backend::testing::{Grandchild, assert_gone, echo_lines};

    fn request(args: &[&str], stdin: Option<&str>) -> ExecRequest {
        ExecRequest {
            program: echo_lines().to_path_buf(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: std::env::temp_dir(),
            stdin: stdin.map(str::to_string),
            timeout: Duration::from_secs(10),
            output_limit: EXEC_OUTPUT_BYTES,
        }
    }

    #[tokio::test]
    async fn output_and_exit_code() {
        let _serial = test_hooks::SERIAL.lock().await;
        let out = run(request(&[], Some("hello\nstderr oops\nquit\n"))).await.unwrap();
        assert_eq!(out.code, Some(3));
        assert!(out.stdout.contains("hello"), "{}", out.stdout);
        assert!(out.stderr.contains("oops"), "{}", out.stderr);
        assert!(!out.truncated && !out.timed_out);
    }

    #[tokio::test]
    async fn output_is_capped() {
        let _serial = test_hooks::SERIAL.lock().await;
        let out = run(ExecRequest { output_limit: 100, ..request(&[], Some("burst 1000\n")) }).await.unwrap();
        assert_eq!(out.stdout.len(), 100);
        assert!(out.truncated);
        assert_eq!(out.code, Some(0));
    }

    #[tokio::test]
    async fn a_timeout_kills_the_whole_tree() {
        let _serial = test_hooks::SERIAL.lock().await;
        let started = Instant::now();
        let out = run(ExecRequest {
            timeout: Duration::from_millis(500),
            ..request(&[], Some("spawn-child\n"))
        }).await.unwrap();
        assert!(out.timed_out);
        assert_eq!(out.code, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid = out.stdout.lines()
            .find_map(|l| serde_json::from_str::<Value>(l).ok()?.get("child_pid")?.as_u64())
            .unwrap();
        // Already gone and released is the expected outcome; otherwise it must go soon.
        if let Some(grandchild) = Grandchild::try_watch(u32::try_from(pid).unwrap()) {
            assert_gone(&grandchild).await;
        }
    }

    /// The plugin's budget or its stop drops the `run` future: the program goes with it.
    #[tokio::test]
    async fn dropping_the_future_kills_the_program() {
        let _serial = test_hooks::SERIAL.lock().await;
        let task = tokio::spawn(run(request(&[], Some("spawn-child\n"))));
        tokio::time::sleep(Duration::from_millis(500)).await;
        // `run` records the pid of the child it spawned (test builds only). Watched
        // before the abort, so the handle is open while the process still runs.
        let child = Grandchild::watch(test_hooks::last_child_pid().unwrap());
        task.abort();
        let _ = task.await;
        assert_gone(&child).await;
    }

    #[tokio::test]
    async fn a_missing_program_or_cwd_is_an_error() {
        let _serial = test_hooks::SERIAL.lock().await;
        assert!(run(ExecRequest { program: "/no/such/program".into(), ..request(&[], None) }).await.is_err());
        assert!(run(ExecRequest { cwd: "/no/such/dir".into(), ..request(&[], None) }).await.is_err());
    }

    #[test]
    fn programs_resolve_on_path_or_by_absolute_path() {
        assert!(resolve_program("git").is_some(), "git is on PATH on every CI runner");
        assert_eq!(resolve_program(&echo_lines().display().to_string()).as_deref(), Some(echo_lines()));
        assert_eq!(resolve_program("no-such-program-h7"), None);
        assert_eq!(resolve_program("/no/such/program"), None);
    }
}
```

(`assert_gone` waits up to 5 s, as the backend tests do.)

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-server exec::`
Expected: FAIL to compile.

- [ ] **Step 4: Implement `exec.rs`**

```rust
//! Runs a program for a plugin (`h7.exec`): its whole process tree is killed on
//! timeout and when the caller stops waiting; output is capped per stream.
//! The permission check happens in the plugin host before this is called.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::tree::ProcessTree;

pub const EXEC_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const EXEC_MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// Kept per stream; the rest is read and dropped, and `truncated` is set.
pub const EXEC_OUTPUT_BYTES: usize = 1024 * 1024;
pub const EXEC_STDIN_BYTES: usize = 1024 * 1024;

/// One program run. `program` is already resolved and allowed.
#[derive(Debug, Clone)]
pub struct ExecRequest {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub stdin: Option<String>,
    pub timeout: Duration,
    /// Bytes kept per stream.
    pub output_limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    /// `None` when it was killed (timeout) or ended by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    /// Some output was dropped (over `output_limit`).
    pub truncated: bool,
    pub timed_out: bool,
}

/// An absolute path to an existing file, or a name found on `PATH`.
pub fn resolve_program(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    which::which(program).ok()
}

pub async fn run(request: ExecRequest) -> std::io::Result<ExecOutput> {
    let mut command = Command::new(&request.program);
    command
        .args(&request.args)
        .current_dir(&request.cwd)
        .stdin(if request.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    ProcessTree::prepare(&mut command);
    let mut child = command.spawn()?;
    let mut tree = ProcessTree::attach(&child, "exec");
    #[cfg(test)]
    test_hooks::set_last_child_pid(child.id());
    if let (Some(text), Some(mut stdin)) = (request.stdin, child.stdin.take()) {
        // Written in the background so a program that does not read cannot block us.
        tokio::spawn(async move {
            let _ = stdin.write_all(text.as_bytes()).await;
        });
    }
    let limit = request.output_limit;
    let stdout = tokio::spawn(read_capped(child.stdout.take(), limit));
    let stderr = tokio::spawn(read_capped(child.stderr.take(), limit));
    let (code, timed_out) = match tokio::time::timeout(request.timeout, child.wait()).await {
        Ok(status) => {
            let status = status?;
            tree.child_reaped();
            (status.code(), false)
        }
        Err(_) => {
            tree.kill();
            let _ = child.kill().await;
            (None, true)
        }
    };
    let (out, out_cut) = stdout.await.unwrap_or_default();
    let (err, err_cut) = stderr.await.unwrap_or_default();
    Ok(ExecOutput {
        code,
        stdout: String::from_utf8_lossy(&out).into_owned(),
        stderr: String::from_utf8_lossy(&err).into_owned(),
        truncated: out_cut || err_cut,
        timed_out,
    })
}

/// Reads a pipe to its end, keeping at most `limit` bytes.
async fn read_capped<R: AsyncRead + Unpin>(pipe: Option<R>, limit: usize) -> (Vec<u8>, bool) {
    let Some(mut pipe) = pipe else { return (Vec::new(), false) };
    let mut kept = Vec::new();
    let mut cut = false;
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => return (kept, cut),
            Ok(n) => {
                let room = limit.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                cut |= n > room;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::Mutex;
    static LAST: Mutex<Option<u32>> = Mutex::new(None);
    pub(crate) fn set_last_child_pid(pid: Option<u32>) {
        *LAST.lock().unwrap() = pid;
    }
    pub(crate) fn last_child_pid() -> Option<u32> {
        *LAST.lock().unwrap()
    }
}
```

`test_hooks` also holds `pub(crate) static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());`; every test in `exec::tests` that calls `run` takes it for its whole body (as written above), so no other test overwrites the recorded pid meanwhile. (`h7-server` already depends on `which`.) (A grandchild that holds a pipe open after a timeout: the kill took the whole tree, so the readers end. On the normal path `child_reaped` kills leftovers too, so the readers end.) `lib.rs`: `pub mod exec;`.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-server`
Expected: PASS on the three platforms (CI).

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-server
git commit -m "Server: run programs in a killable process tree, output capped"
```

---

### Task 7: Built-in commands and declared arguments in the core

**Files:**
- Create: `crates/h7-server/src/args.rs`, `crates/h7-server/src/commands.rs`
- Modify: `crates/h7-server/src/{lib.rs,handlers.rs,plugins.rs,session.rs,status.rs,backend/mod.rs}`, `crates/h7-server/tests/{plugin_host.rs,server.rs}`, `crates/h7-plugin/src/manager.rs` and `crates/h7/src/tui/tests.rs` (the `run_command` signature)
- Test: unit tests in `args.rs`, `commands.rs`; `crates/h7-server/tests/server.rs` (built-ins without a plugin host); `tests/plugin_host.rs` (built-ins beside a host)

**Interfaces:**
- Consumes: Task 1 (`ArgSpec`, `ArgKind`, `CommandInfo.args`, `CommandComplete*`, `BUILTIN_PLUGIN`, capabilities), Task 2 (`set_model`, `set_mode`, `backend_info`); M4 handlers `command.list` / `command.run`.
- Produces: `args::{split_words, usage, ArgCx, parse_args, Completion, complete}`; `commands::{builtin_commands, is_builtin, run_builtin, complete_builtin}`; `plugins::CommandArgs`; `PluginHost::run_command(&self, session_id, name, args: CommandArgs)`; `PluginHost::{keys, complete}` with default bodies (moved here from Task 8, which adds the rest); `handlers::session_error` made `pub(crate)`; `session::test_sessions` (test helpers shared by `session.rs` and `commands.rs` tests); handlers: `command.list` = built-ins then plugins' commands; `command.run` runs a built-in, or parses declared arguments then calls the host; `command.complete`; `commands` and `completion` advertised always.

Built-in commands (spec §9.1 gave them to plugins; owner decision: core; there are exactly two):

| Command | Arguments | Effect |
|---|---|---|
| `/model [model]` | `model`: enum, optional; values = the session backend's `models` | No argument: a notice `model: <current or "default"> (models: a, b, c)`. Else `set_model`. |
| `/mode [mode]` | `mode`: enum, optional; values = `modes` | As `/model` with modes. |

Argument rules (`args.rs`): words are split on whitespace; `"double quoted"` groups a word, `\"` is a quote inside. Arguments bind in order. `rest` takes the remaining text verbatim (trimmed) and must be last. `enum` must be one of its values (`ArgCx::enum_values` gives the values when `ArgSpec.values` is empty: the built-ins use it for models and modes). `session` must name a listed session. `path` is resolved against the session's cwd into an absolute path (it need not exist). A missing required argument, an extra word, or a bad value fails with `usage: /<name> <arg> [optional] <rest…>` plus a reason. Completion: the last word of the input is completed for the argument it falls in: `enum` values, `session` ids, `path` entries (directories end in `/`, relative to the cwd, hidden entries only when the prefix starts with `.`), all filtered by prefix and sorted; `string` and `rest` arguments answer `Completion::Ask { arg, prefix }`, which the handler sends to the plugin host (Task 14); a built-in never asks.

- [ ] **Step 1: Failing tests in `args.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, kind: ArgKind, optional: bool, values: &[&str]) -> ArgSpec {
        ArgSpec { name: name.into(), kind, description: String::new(), values: values.iter().map(|v| v.to_string()).collect(), optional }
    }

    fn cx<'a>(cwd: &'a Path, sessions: &'a [String]) -> ArgCx<'a> {
        ArgCx { cwd, sessions, enum_values: &|_| vec![] }
    }

    #[test]
    fn words_split_on_spaces_and_quotes() {
        assert_eq!(split_words(r#"a  "b c" d\"e "#), ["a", "b c", "d\"e"]);
        assert_eq!(split_words(""), Vec::<String>::new());
        assert_eq!(split_words(r#""unterminated text"#), ["unterminated text"]);
    }

    #[test]
    fn usage_lines() {
        let args = [spec("model", ArgKind::Enum, true, &[]), spec("to", ArgKind::Session, false, &[]), spec("text", ArgKind::Rest, false, &[])];
        assert_eq!(usage("x", &args), "usage: /x [model] <to> <text…>");
    }

    #[test]
    fn arguments_bind_in_order() {
        let dir = Path::new("/work");
        let sessions = ["s1".to_string()];
        let args = [spec("color", ArgKind::Enum, false, &["red", "blue"]), spec("to", ArgKind::Session, false, &[]),
                    spec("file", ArgKind::Path, false, &[]), spec("note", ArgKind::Rest, true, &[])];
        let parsed = parse_args("x", &args, r#"red s1 src/a.rs  keep  "this" text "#, &cx(dir, &sessions)).unwrap();
        assert_eq!(parsed["color"], "red");
        assert_eq!(parsed["to"], "s1");
        assert_eq!(parsed["file"], Path::new("/work").join("src/a.rs").display().to_string());
        assert_eq!(parsed["note"], r#"keep  "this" text"#);
        let none = parse_args("x", &args, "blue s1 f", &cx(dir, &sessions)).unwrap();
        assert!(!none.contains_key("note"));
    }

    #[test]
    fn bad_input_gives_the_usage() {
        let sessions = ["s1".to_string()];
        let args = [spec("color", ArgKind::Enum, false, &["red"]), spec("to", ArgKind::Session, true, &[])];
        let c = cx(Path::new("/"), &sessions);
        assert_eq!(parse_args("x", &args, "", &c).unwrap_err(), "usage: /x <color> [to] (missing color)");
        assert_eq!(parse_args("x", &args, "green", &c).unwrap_err(), "usage: /x <color> [to] (color must be one of: red)");
        assert_eq!(parse_args("x", &args, "red s9", &c).unwrap_err(), "usage: /x <color> [to] (no session s9)");
        assert_eq!(parse_args("x", &args, "red s1 extra", &c).unwrap_err(), "usage: /x <color> [to] (unexpected: extra)");
    }

    #[test]
    fn enum_values_may_come_from_the_context() {
        let args = [spec("model", ArgKind::Enum, false, &[])];
        let c = ArgCx { cwd: Path::new("/"), sessions: &[], enum_values: &|_| vec!["opus".into(), "haiku".into()] };
        assert_eq!(parse_args("model", &args, "opus", &c).unwrap()["model"], "opus");
        assert!(parse_args("model", &args, "gpt", &c).is_err());
        assert_eq!(complete(&args, "h", &c), Completion::Done(vec!["haiku".into()]));
    }

    #[test]
    fn completion_by_kind() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("setup.py"), "").unwrap();
        std::fs::write(dir.path().join(".hidden"), "").unwrap();
        let sessions = ["ab12".to_string(), "cd34".to_string()];
        let c = cx(dir.path(), &sessions);
        let args = [spec("color", ArgKind::Enum, false, &["red", "rose", "blue"]), spec("to", ArgKind::Session, false, &[]),
                    spec("file", ArgKind::Path, false, &[]), spec("note", ArgKind::Rest, false, &[])];
        assert_eq!(complete(&args, "r", &c), Completion::Done(vec!["red".into(), "rose".into()]));
        assert_eq!(complete(&args, "red ", &c), Completion::Done(vec!["ab12".into(), "cd34".into()]));
        assert_eq!(complete(&args, "red a", &c), Completion::Done(vec!["ab12".into()]));
        assert_eq!(complete(&args, "red ab12 s", &c), Completion::Done(vec!["setup.py".into(), "src/".into()]));
        assert_eq!(complete(&args, "red ab12 .", &c), Completion::Done(vec![".hidden".into()]));
        assert_eq!(complete(&args, "red ab12 src/ wh", &c), Completion::Ask { arg: "note".into(), prefix: "wh".into() });
        assert_eq!(complete(&args, "red ab12 src/ a b c", &c), Completion::Ask { arg: "note".into(), prefix: "c".into() });
        assert_eq!(complete(&[], "x", &c), Completion::Done(vec![]));
    }
}
```

- [ ] **Step 2: Failing tests in `commands.rs`** (an in-process `SessionManager` with the fake, `TempHome`)

```rust
    #[test]
    fn the_builtins_are_listed_with_their_arguments() {
        let names: Vec<_> = builtin_commands().into_iter().map(|c| (c.name, c.plugin, c.args.len())).collect();
        assert_eq!(names, [
            ("model".to_string(), "h7".to_string(), 1),
            ("mode".to_string(), "h7".to_string(), 1),
        ]);
        assert!(is_builtin("model") && is_builtin("mode"));
        assert!(!is_builtin("help") && !is_builtin("remember") && !is_builtin("recall"));
    }

    #[tokio::test]
    async fn model_and_mode() {
        // `use crate::session::test_sessions::{create, manager, params}; use h7_protocol::test_support::TempHome;`
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        run_builtin(&sessions, &id, "model", "").await.unwrap();
        assert_eq!(last_notice(&sessions, &id), "model: fake-1 (models: fake-1, fake-2)");
        run_builtin(&sessions, &id, "model", "fake-2").await.unwrap();
        assert_eq!(last_notice(&sessions, &id), "model: fake-2");
        let error = run_builtin(&sessions, &id, "model", "gpt").await.unwrap_err();
        assert_eq!(error.message, "usage: /model [model] (model must be one of: fake-1, fake-2)");
        run_builtin(&sessions, &id, "mode", "plan").await.unwrap();
        assert_eq!(sessions.list()[0].mode.as_deref(), Some("plan"));
        assert_eq!(complete_builtin(&sessions, &id, "model", "fake-").unwrap(), ["fake-1", "fake-2"]);
    }

```

(`last_notice` reads `sessions.history(id, 0, HISTORY_LIMIT)` and returns the text of the last `Notice`. Move `WAIT`, `manager_with`, `manager`, `create`, `params`, `events_until`, `follow` and `is_turn_end` out of `session.rs`'s `mod tests` into a new `#[cfg(test)] pub(crate) mod test_sessions` in `session.rs` (each `pub(crate)`; it imports `super::*`, `crate::backend::fake::FakeBackend` and `crate::bus::EventBus`), and have `mod tests` `use super::test_sessions::*;` — move them rather than duplicating.)

`tests/server.rs`:

```rust
#[tokio::test]
async fn builtin_commands_work_without_plugins() {
    // `start_fake()` (fake backend, no plugin host), `Conn::open()`, `hello(&["commands", "completion"])`, `create`.
    // hello lists "commands" and "completion" but not "plugins", "plugin_approvals", "config".
    // command.list -> the two built-ins, model and mode (plugin "h7"), keys empty.
    // command.run { name: "model", args: "fake-2" } -> {}; session.list shows model fake-2.
    // command.complete { name: "mode", args: "p" } -> { candidates: ["plan"] }.
    // command.run { name: "nope" } -> UNKNOWN_COMMAND "unknown command: /nope".
    // command.run { name: "model", args: "x y" } -> INVALID_PARAMS "usage: /model [model] (unexpected: y)".
}
```

Write it in full with `tests/server.rs`'s `Conn` helper (`open`, `hello`, `request`, `create`, `shutdown`) and `start_fake()`. In `tests/plugin_host.rs` (M4), update `hello_advertises_commands_and_plugins_only_with_a_host` (it uses `start(None)`, `Conn::open`, `c.hello(&[])`, `err`, `shutdown(c, server)`): without a host the capabilities are exactly `["turns", "approvals", "unsubscribe", "commands", "completion"]` and `command.list` answers the built-ins (no longer `METHOD_NOT_FOUND`); `plugin.list` and `tool.list` still answer `METHOD_NOT_FOUND`. `command_run_reaches_the_host_and_its_notice_the_session` now gets three commands: `model`, `mode` (plugin `h7`), then the stub's `hello`. Add: with the `StubHost`, a stub command named `model` (make the stub's `commands()` also return one) is not listed twice and `command.run model` runs the built-in. The stub's `run_command` takes `args: CommandArgs` and formats `hello {text}` from `CommandArgs::Text(text)`.

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-server args:: commands:: && cargo test -p h7-server --test server --test plugin_host`
Expected: FAIL.

- [ ] **Step 4: Implement `args.rs`**

```rust
pub struct ArgCx<'a> {
    pub cwd: &'a Path,
    pub sessions: &'a [String],
    /// Values of an `enum` argument whose spec lists none (the built-ins' models and modes).
    pub enum_values: &'a dyn Fn(&ArgSpec) -> Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion {
    Done(Vec<String>),
    /// A `string` or `rest` argument: only its command's owner can complete it.
    Ask { arg: String, prefix: String },
}

pub fn split_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started) = (false, false);
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'"') => { word.push('"'); chars.next(); started = true; }
            '"' => { quoted = !quoted; started = true; }
            c if c.is_whitespace() && !quoted => {
                if started { words.push(std::mem::take(&mut word)); started = false; }
            }
            c => { word.push(c); started = true; }
        }
    }
    if started { words.push(word); }
    words
}

pub fn usage(name: &str, args: &[ArgSpec]) -> String {
    let mut line = format!("usage: /{name}");
    for arg in args {
        let shown = if arg.kind == ArgKind::Rest { format!("{}…", arg.name) } else { arg.name.clone() };
        line.push(' ');
        line.push_str(&if arg.optional { format!("[{shown}]") } else { format!("<{shown}>") });
    }
    line
}
```

`parse_args` walks the specs with an index into the words; for `rest` it takes the remainder of the original input after the words consumed so far (find the byte offset by re-scanning: skip leading whitespace and the consumed words; simplest correct way: split the input with a tokenizer that also records each word's start offset, `split_words_at`, used by both `split_words` and `parse_args`), trimmed; an empty remainder counts as missing. Errors are `format!("{} ({reason})", usage(name, specs))` with the reasons the tests show. Values go into a `serde_json::Map` as strings. `complete`: if the input ends with whitespace (or is empty) the prefix is empty and the argument index is the number of words; otherwise the last word is the prefix and the index is `words.len() - 1`; an index at or past a `rest` argument completes that `rest`. Path completion lists `cwd.join(dir_part)` with `std::fs::read_dir`, keeps entries starting with the file part of the prefix, and returns `dir_part + name (+ "/")`.

- [ ] **Step 5: Implement `commands.rs` and the handlers**

```rust
//! The commands built into H7. They live in the server's command table next to
//! the plugins' commands, come first in `command.list`, and no plugin can take
//! their names (`BUILTIN_COMMANDS`).

pub fn builtin_commands() -> Vec<CommandInfo> {
    let arg = |name: &str, kind, optional, description: &str| ArgSpec {
        name: name.into(), kind, description: description.into(), values: vec![], optional,
    };
    let info = |name: &str, description: &str, args| CommandInfo {
        name: name.into(), description: description.into(), plugin: BUILTIN_PLUGIN.into(), args,
    };
    vec![
        info("model", "Show or switch the agent's model", vec![arg("model", ArgKind::Enum, true, "a model of this agent")]),
        info("mode", "Show or switch the agent's mode", vec![arg("mode", ArgKind::Enum, true, "a mode of this agent")]),
    ]
}

pub fn is_builtin(name: &str) -> bool {
    matches!(name, "model" | "mode")
}

pub(crate) async fn run_builtin(sessions: &SessionManager, session_id: &str, name: &str, input: &str) -> Result<(), RpcError> {
    let info = sessions.backend_info(session_id).map_err(session_error)?;
    let ids: Vec<String> = sessions.list().into_iter().map(|s| s.id).collect();
    let cwd = sessions.list().into_iter().find(|s| s.id == session_id).map(|s| s.cwd).unwrap_or_default();
    let values = |spec: &ArgSpec| -> Vec<String> {
        let list = if spec.name == "model" { info.models } else { info.modes };
        list.iter().map(|s| s.to_string()).collect()
    };
    let spec = builtin_commands().into_iter().find(|c| c.name == name)
        .ok_or_else(|| RpcError::new(code::UNKNOWN_COMMAND, format!("unknown command: /{name}")))?;
    let args = parse_args(name, &spec.args, input, &ArgCx { cwd: &cwd, sessions: &ids, enum_values: &values })
        .map_err(|usage| RpcError::new(code::INVALID_PARAMS, usage))?;
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
    let notice = |text: String| sessions.notice(session_id, NoticeLevel::Info, text).map_err(session_error);
    match name {
        "model" | "mode" => match text(name) {
            Some(value) if name == "model" => sessions.set_model(session_id, value).await.map_err(session_error),
            Some(value) => sessions.set_mode(session_id, value).await.map_err(session_error),
            None => {
                let current = sessions.list().into_iter().find(|s| s.id == session_id)
                    .and_then(|s| if name == "model" { s.model } else { s.mode })
                    .unwrap_or_else(|| "default".into());
                notice(format!("{name}: {current} ({name}s: {})", values(&spec.args[0]).join(", ")))
            }
        },
        _ => unreachable!("checked by builtin_commands"),
    }
}
```

(Replace the final `unreachable!` with an `Err(RpcError::new(code::UNKNOWN_COMMAND, …))` to keep the no-panic rule. `session_error` is the existing handler mapping, made `pub(crate)`.) `complete_builtin(sessions, id, name, input) -> Result<Vec<String>, RpcError>` runs `args::complete` with the same `ArgCx` and returns `Done` lists (built-ins never `Ask`).

`plugins.rs`:

```rust
/// The arguments of a plugin command: the raw text for M4's plain commands,
/// the parsed table for commands with declared arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandArgs {
    Text(String),
    Declared(serde_json::Map<String, Value>),
}
```

and `PluginHost::run_command(&self, session_id: &str, name: &str, args: CommandArgs)`; update every implementer: `backend/mod.rs` tests' `StubHost` (`stub_host()`, `stub_host_with`), `status.rs` tests' `CountingHost`, `tests/plugin_host.rs`'s `StubHost`, `crates/h7/src/tui/tests.rs`'s `HelloHost`, and `h7-plugin`'s `PluginManager` (`CommandArgs::Text(t)` is what M4's code received as `&str`; the manager passes `Declared` through in Task 14, and until then answers `PluginError::Failed("declared arguments arrive in a later task")` — it cannot occur yet because no plugin declares arguments before Task 14). `PluginHost` also gains, with default bodies, `fn keys(&self) -> Vec<KeyBinding> { Vec::new() }` and `async fn complete(&self, _session_id: &str, _command: &str, _arg: &str, _prefix: &str) -> Vec<String> { Vec::new() }`, which the handlers below use (Task 14 implements them in the manager).

`handlers.rs` (`fn session_error` becomes `pub(crate)` for `commands.rs`):
- `hello`: always append `capability::COMMANDS` and `capability::COMPLETION`; `PLUGINS` (and, from Tasks 9 and 13, `PLUGIN_APPROVALS`, `CONFIG`) only with a host.
- `command.list`: no longer goes through `plugins(state)?` (which answers `METHOD_NOT_FOUND` without a host): `builtin_commands()` then, with a host (`state.plugins()`), `host.commands()` filtered to drop any `is_builtin` name (a defence: `h7.command` already refuses `BUILTIN_COMMANDS`); `keys` from `host.keys()`.
- `command.run`: unknown session → `SESSION_NOT_FOUND` (the existing `state.sessions().list()` check, moved before the host lookup); `is_builtin(name)` → `run_builtin`; else with a host: find the `CommandInfo` in `host.commands()`; if its `args` is empty → `CommandArgs::Text(args)`; else `parse_args` (enum values from the spec; `ArgCx` from the session's cwd and the session list) → `CommandArgs::Declared` or `INVALID_PARAMS` with the usage; then `host.run_command`. Without a host and not built-in → `UNKNOWN_COMMAND`.
- `command.complete` (short; `dispatch`): unknown session → `SESSION_NOT_FOUND`; built-in → `complete_builtin`; plugin command → `args::complete` over its `args`; `Done(list)` → the list; `Ask { arg, prefix }` → `host.complete(session, name, &arg, &prefix).await` (Task 14 implements it in the manager; the default returns empty); an unknown command → empty list.

- [ ] **Step 6: Run the tests**

Run: `cargo test -p h7-server`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-server
git commit -m "Server: built-in /model and /mode; declared arguments and completion"
```

---

### Task 8: Core actions for plugins, tool calls with their session, change notifications

**Files:**
- Modify: `crates/h7-server/src/{plugins.rs,state.rs,handlers.rs,status.rs,lib.rs,session.rs}`, `crates/h7-server/src/backend/{mod.rs,fake.rs}`, `crates/h7/src/cmd/mcp_bridge.rs`, `crates/h7-plugin/src/manager.rs` (signature only), `crates/h7-server/tests/plugin_host.rs`
- Test: `tests/plugin_host.rs`; unit tests in `mcp_bridge.rs`, `fake.rs`

**Interfaces:**
- Consumes: Tasks 2-7 (`SessionManager` methods, `MemoryStore`, `Topics`, `CommandArgs`); M4 `SessionActions`, `ServerActions`, `PluginHost`, `StatusCx`, `status::drive`, `relay`/`Tools` in the bridge.
- Produces: `plugins::CoreError`; the `SessionActions` methods of Shared contracts (defaults + `ServerActions` implementation); `PluginHost::call_tool(session_id, …)`; `PluginHost::{settings, approve, status_dirty}` (defaults; `keys` and `complete` came in Task 7); `PluginError::Stale`; `StatusCx.cwd`; `async ServerState::notify(capability, method, params)`; the server pushes `command.changed` to `completion` clients when `PluginHost::changes()` moves; `status::drive` also recomputes when `status_dirty()` moves; `tool.call` and the fake's `call` script pass the session id; `h7 mcp-bridge` sends `H7_SESSION` as `ToolCallParams.session_id`.

`CoreError`:

```rust
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)] Session(#[from] SessionError),
    #[error(transparent)] Memory(#[from] MemoryError),
    #[error("{0}")] Invalid(String),
    #[error("not available in this server")] Unavailable,
}
```

- [ ] **Step 1: Failing integration tests in `tests/plugin_host.rs`**

The M4 `StubHost` in this file (`record: Mutex<Vec<String>>`, `actions: Mutex<Option<Arc<dyn SessionActions>>>`, set by `start` after a 300 ms sleep, then `note("started")`) gains:
- `async fn actions(&self) -> Arc<dyn SessionActions>`: polls (10 ms steps, at most `WAIT`) until `start` has stored them, and returns a clone;
- `changes: watch::Sender<u64>` and `status_dirty: watch::Sender<u64>` fields (built in a hand-written `Default`, or `#[derive(Default)]` works since `watch::Sender<u64>: Default`), `bump_changes()` / `bump_status_dirty()` that `send_modify(|n| *n += 1)`, and `changes()` / `status_dirty()` that `subscribe()` to them (M4's `changes()` returned a dead receiver);
- a status counter `calls: AtomicU32`: `status()` returns `"<state>"` as before for the first call and `"<state> #<n>"` from the second (so M4's status tests, which look at the first segment of a session, still hold);
- `call_tool(session_id, name, input)` notes `call {session_id:?} {name}` before answering as before.

Its imports gain `h7_server::session::{WaitFor, WaitOutcome, SessionError}`, `h7_server::memory::{Scope, MemoryChange}`, `h7_server::bus::ServerTopic`, `h7_server::plugins::CoreError`, `h7_protocol::methods::SessionCreateParams`, `h7_protocol::event::SessionState`, `tokio::sync::watch` (`project` and `memory` are `pub mod` in `lib.rs`).

```rust
#[tokio::test]
async fn core_actions_reach_the_sessions() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let actions = stub.actions().await;
    let cwd = std::env::temp_dir();
    let a = actions.create(SessionCreateParams { backend: "fake".into(), cwd: cwd.clone(), prompt: None, permission_mode: None }).await.unwrap();
    let b = actions.create(SessionCreateParams { backend: "fake".into(), cwd, prompt: None, permission_mode: None }).await.unwrap();
    assert_eq!(actions.list().len(), 2);
    assert_eq!(actions.backend_info(&a).unwrap().models, ["fake-1", "fake-2"]);
    actions.attach(&b, "stub", "ctx".into()).unwrap();
    let turn = actions.relay(&a, &b, "ping".into()).await.unwrap();
    let outcome = actions.wait(&b, WaitFor::Turn(turn), Duration::from_secs(5)).await.unwrap();
    // The fake's turn result is its echo of what it was sent: the attached context, then the message.
    assert_eq!(outcome.turn.unwrap().result.as_deref(), Some("echo: ctx\n\nping"));
    let history = actions.history(&b, 0, 100).unwrap();
    assert!(history.iter().any(|(_, e)| matches!(e, AgentEvent::Relay { hop: 1, .. })));
    actions.set_mode(&a, "plan".into()).await.unwrap();
    assert!(matches!(actions.set_model(&a, "nope".into()).await, Err(CoreError::Session(SessionError::Unsupported(_)))));
    let memory = actions.memory().unwrap();
    let mut topics = actions.topics().unwrap();
    memory.set(&Scope::Global, "k", json!(1), Some("stub")).unwrap();
    assert!(matches!(topics.recv().await.unwrap(), ServerTopic::MemoryChanged(MemoryChange { by: Some(_), .. })));
    assert_eq!(actions.project_root(&a).unwrap(), h7_server::project::project_root(&std::env::temp_dir()));
    actions.interrupt(&a).await.unwrap();
    actions.close(&a).await.unwrap();
    assert!(matches!(actions.wait(&a, WaitFor::Exited, Duration::from_secs(1)).await, Ok(WaitOutcome { state: SessionState::Exited, .. })));
    assert_eq!(actions.setting("stub", "nothing"), None);
    shutdown(c, server).await;
}

#[tokio::test]
async fn tool_calls_carry_their_session() {
    // tool.call { name: "echo", input: {"text":"hi"}, session_id: "s1" } -> the stub recorded `call Some("s1") echo`;
    // without session_id -> `call None echo`.
    // A fake session (the stub has tools) running "call echo {\"text\":\"x\"}" + a client approve ->
    // the stub recorded `call Some("<that session's id>") echo`.
}

#[tokio::test]
async fn command_changed_reaches_completion_clients() {
    // Client A hello with ["completion"], client B with []; stub.bump_changes();
    // A receives a `command.changed` notification within 1 s (`c.notification()`); B receives nothing
    // within 300 ms (`c.try_notification()`).
}

#[tokio::test]
async fn status_dirty_recomputes_the_segments() {
    // A client with ["commands"] creates and subscribes to an idle fake session and receives
    // status.updated "idle" (`c.methods_until_status`); stub.bump_status_dirty() -> a status.updated
    // whose text starts with "idle #" follows within 1 s.
}
```

Write the three described tests in full with this file's helpers: `start(Some(stub.clone()))`, `Conn::open`, `hello(caps)`, `create`, `subscribe`, `request`, `notification`, `try_notification`, `methods_until_status`, `ok`, `err`, `shutdown(c, server)`; `TempHome` first in each test.

`mcp_bridge.rs` test: with `H7_SESSION=s9` in the bridge's environment (pass it into `relay` as a parameter `session: Option<String>` rather than reading the env inside, so the test needs no env lock), a `tools/call` reaches the `Tools` stub as `call(Some("s9"), name, input)`. The test module's `StubTools` records the session it was called with; `exchange(lines)` gains the session argument (existing callers pass `None`).

`fake.rs` test: the `backend/mod.rs` test `StubHost` gains a tool `whoami` (in `stub_host()`'s list) whose `call_tool` answers the session id it was given (`session_id.unwrap_or("none")`); a new test `call_passes_the_session_id` runs `call whoami` through `spawn_with(tools())`, approves `CALL_ID`, and sees `ToolResult { output: json!("test"), .. }` (the `session_id: "test".into()` of the test helper's `SessionConfig`).

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p h7-server --test plugin_host && cargo test -p h7 mcp_bridge`
Expected: FAIL to compile.

- [ ] **Step 3: Implement**

`plugins.rs`: `CoreError`; the new `SessionActions` methods with defaults (`Err(CoreError::Unavailable)`, `Vec::new()`, `None`); `ServerActions` implements each by upgrading the `WeakState` (as its M4 `send`/`notice` do; `ShuttingDown` when gone) and calling the `SessionManager` method of Tasks 2-5 (`create` returns `result.session_id`; `memory()` = `Some(Arc::clone(state.sessions().memory()))`; `topics()` = `Some(state.sessions().topics().subscribe())`; `setting` returns `None` until Task 13). `PluginHost` changes as in Shared contracts; new defaults (beside Task 7's `keys` and `complete`):

```rust
    fn settings(&self) -> Vec<SettingInfo> { Vec::new() }
    async fn approve(&self, name: &str, _permissions: &PermissionSet, _approved: bool) -> Result<PluginInfo, PluginError> {
        Err(PluginError::NotFound(name.to_string()))
    }
    /// Moves when a plugin asks for its status segments to be recomputed.
    fn status_dirty(&self) -> watch::Receiver<u64> {
        // A sender dropped at once: `changed()` fails, which the status driver treats as "never".
        watch::channel(0).1
    }
```

`PluginError::Stale(String)` (`#[error("{0}")]`) maps to `APPROVAL_STALE` in `plugin_error`. `StatusCx` gains `cwd: PathBuf` (filled by `Session::status_cx` from the session's cwd).

`status.rs` `drive`: beside `let mut changes = plugins.changes();` and `changes_open`, add `let mut status_dirty = plugins.status_dirty();` and `let mut status_dirty_open = true;`, and a third `select!` branch in the same shape as the `changes` one:

```rust
            changed = status_dirty.changed(), if status_dirty_open => {
                status_dirty_open = changed.is_ok();
                dirty = status_dirty_open;
            }
```

`state.rs`:

```rust
    /// Sends a notification to every client whose hello listed `capability`. The
    /// handles are cloned under the clients lock and sent to after it is released;
    /// `ClientHandle::send` evicts a client that stays full (as for session events).
    pub(crate) async fn notify(&self, capability: &str, method: &str, params: Value) {
        let clients: Vec<ClientHandle> = self
            .clients()
            .values()
            .filter(|(client, _)| client.has_capability(capability))
            .map(|(client, _)| client.clone())
            .collect();
        for client in clients {
            client.send(Message::Notification(Notification::new(method, params.clone()))).await;
        }
    }
```

`lib.rs` `serve`: with a host, spawn a watcher over `host.changes()` (with `.with_current_subscriber()`, as the `start` task): on each change, `state.notify(capability::COMPLETION, method::COMMAND_CHANGED, json!({})).await`. It ends when the host's sender is dropped or the server shuts down (`select!` with `state.wait_shutdown()`).

`handlers.rs` `tool.call`: `host.call_tool(params.session_id.as_deref(), &params.name, params.input)`. `fake.rs`: `spawn` passes `config.session_id` into `script(command_rx, event_tx, config.tools, config.session_id)`, which hands it to its `call_tool(spec, tools, events, commands, session_id)` helper; that helper calls `tools.host.call_tool(Some(session_id), name, input)`. `mcp_bridge.rs`: `run` reads `std::env::var("H7_SESSION").ok()` and passes it to `relay(tools, session, input, output)`, which passes it to every `Tools::call`; `Tools::call` gains the `session: Option<&str>` parameter, and `ServerTools::call` puts it in `ToolCallParams.session_id`. Every `PluginHost` implementer changes `call_tool` (and, in Task 7, `run_command`): `backend/mod.rs` tests' `StubHost`, `status.rs` tests' `CountingHost`, `tests/plugin_host.rs`'s `StubHost`, `crates/h7/src/tui/tests.rs`'s `HelloHost`, and `PluginManager::call_tool`, which takes the new argument and ignores it until Task 10.

- [ ] **Step 4: Run the tests**

Run: `cargo test --workspace`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates
git commit -m "Server: core actions for plugins, tool calls with their session, change notifications"
```

---

### Task 9: Permissions: `plugin.toml`, grants and approval

**Files:**
- Create: `crates/h7-plugin/src/permissions.rs`
- Modify: `Cargo.toml` (`toml`), `crates/h7-plugin/Cargo.toml`, `crates/h7-plugin/src/{lib.rs,config.rs,manager.rs,instance.rs,api/mod.rs}`, `crates/h7-server/src/{handlers.rs,lib.rs}`, `crates/h7/src/cmd/plugin.rs`
- Test: unit tests in `permissions.rs`, `config.rs`; `crates/h7-plugin/tests/manager.rs`; `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: Task 1 (`PermissionSet`, `SessionAccess`, `MemoryScope`, `PluginState::NeedsApproval`, `PluginInfo.permissions`, `PluginApproveParams`, `PluginApprovalNeededParams`, `paths::plugin_data_dir`), Task 8 (`PluginHost::approve`, `PluginError::Stale`, `ServerState::notify`); Task 6 (`exec::resolve_program`).
- Produces: `permissions::{Manifest, read_manifest, Grants, Access}`; `PluginsFile.approved: BTreeMap<String, PermissionSet>`; `InstanceConfig.grants: Grants`; `ApiContext.grants: Rc<Grants>`; the manager's approval flow; handler `plugin.approve`; notification `plugin.approval_needed`; capability `plugin_approvals` advertised with a host; `h7 plugin approve <name> [--yes]`, `h7 plugin deny <name>`; `h7 plugin list` shows `needs_approval` and the requested grants.

`Grants`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access { Read, Write }

#[derive(Debug, Clone)]
pub struct Grants { plugin: String, dir: PathBuf, set: PermissionSet }

impl Grants {
    pub fn new(plugin: &str, dir: &Path, set: PermissionSet) -> Self;
    pub fn none(plugin: &str, dir: &Path) -> Self;
    pub fn set(&self) -> &PermissionSet;
    /// `Read` is satisfied by `read` or `drive`.
    pub fn sessions(&self, need: SessionAccess) -> Result<(), HostError>;
    pub fn memory(&self, scope: MemoryScope) -> Result<(), HostError>;
    pub fn any_memory(&self) -> bool;
    /// The program, if granted (exact name as listed, or the same absolute path), resolved on PATH.
    pub fn exec(&self, program: &str) -> Result<PathBuf, HostError>;
    /// The canonical path, if it lies inside a granted root. `projects`: the project roots of the open sessions.
    pub fn fs(&self, path: &str, access: Access, projects: &[PathBuf]) -> Result<PathBuf, HostError>;
}
```

Approval rules (module docs of `manager.rs`, section "Permissions"):
- At `start`, `reload` and `enable`, the manager reads `plugin.toml` with `read_manifest(dir)`. A parse error fails the plugin (`failed`, the error in `detail`). An empty or absent permission list loads the plugin with `Grants::none`. Otherwise the plugin loads only if `plugins.json`'s `approved[name]` equals the requested set (after `normalized()`); if not, it is `needs_approval` with `permissions: Some(requested)`, and nothing of it runs.
- `approve(name, permissions, true)`: the plugin must exist (`NotFound`); `permissions` must equal what `plugin.toml` asks for now (`Stale("plugin.toml changed since you were asked; look again")`); the set is stored, the file saved, the plugin started; returns its info. `approve(name, _, false)`: the plugin is disabled (as `plugin.disable`), its approval removed.
- A changed `plugin.toml` asks again at the next load (`reload` or server start), even for a narrower set.
- `plugin.approval_needed { plugin }` is pushed to `plugin_approvals` clients once per (name, requested set) entering `needs_approval` (the server's watcher on `changes()` keeps the set it announced).

- [ ] **Step 1: Add the dependency**

Root `Cargo.toml` `[workspace.dependencies]`: `toml = "0.9"`. `crates/h7-plugin/Cargo.toml`: `toml.workspace = true`. Run: `cargo check -p h7-plugin` (adds the lock entries).

- [ ] **Step 2: Failing tests in `permissions.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(text: &str) -> Result<Option<Manifest>, String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.toml"), text).unwrap();
        read_manifest(dir.path())
    }

    #[test]
    fn a_full_manifest() {
        let m = manifest(r#"
            [plugin]
            description = "git in the status line"
            [permissions]
            fs = { read = ["{project}", "~/notes"], write = ["{data}"] }
            exec = ["git", "git"]
            sessions = "read"
            memory = ["project", "global"]
            network = false
        "#).unwrap().unwrap();
        assert_eq!(m.description.as_deref(), Some("git in the status line"));
        assert_eq!(m.permissions, PermissionSet {
            fs_read: vec!["{project}".into(), "~/notes".into()],
            fs_write: vec!["{data}".into()],
            exec: vec!["git".into()],
            sessions: SessionAccess::Read,
            memory: vec![MemoryScope::Global, MemoryScope::Project],
        });
    }

    #[test]
    fn no_file_and_empty_files_grant_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_manifest(dir.path()).unwrap(), None);
        assert!(manifest("").unwrap().unwrap().permissions.is_empty());
        assert!(manifest("[permissions]\n").unwrap().unwrap().permissions.is_empty());
    }

    #[test]
    fn mistakes_fail_the_load() {
        assert!(manifest("[permissions]\nexecs = [\"git\"]").unwrap_err().contains("execs"));
        assert!(manifest("[permissions]\nsessions = \"write\"").unwrap_err().contains("sessions"));
        assert!(manifest("[permissions]\nnetwork = true").unwrap_err().contains("network access is reserved"));
        assert!(manifest("[permissions]\nfs = { read = [\"relative/path\"] }").unwrap_err().contains("relative/path"));
        assert!(manifest("[permissions]\nexec = [\"\"]").unwrap_err().contains("exec"));
        assert!(manifest("not toml =").unwrap_err().contains("plugin.toml"));
    }

    #[test]
    fn session_and_memory_grants() {
        let g = Grants::new("p", Path::new("/p"), PermissionSet { sessions: SessionAccess::Read, memory: vec![MemoryScope::Project], ..Default::default() });
        assert!(g.sessions(SessionAccess::Read).is_ok());
        let e = g.sessions(SessionAccess::Drive).unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        assert_eq!(e.message, "plugin p may not drive sessions (plugin.toml grants: sessions = \"read\")");
        assert!(g.memory(MemoryScope::Project).is_ok());
        assert_eq!(g.memory(MemoryScope::Global).unwrap_err().message, "plugin p may not use global memory (plugin.toml grants: memory = [\"project\"])");
        assert!(Grants::none("q", Path::new("/q")).sessions(SessionAccess::Read).is_err());
    }

    #[test]
    fn exec_grants_name_programs() {
        let g = Grants::new("p", Path::new("/p"), PermissionSet { exec: vec!["git".into()], ..Default::default() });
        assert!(g.exec("git").is_ok());
        assert_eq!(g.exec("curl").unwrap_err().code, ErrorCode::PermissionDenied);
        assert_eq!(g.exec("/usr/bin/git").unwrap_err().code, ErrorCode::PermissionDenied); // grant by name only
        let missing = Grants::new("p", Path::new("/p"), PermissionSet { exec: vec!["no-such-program-h7".into()], ..Default::default() });
        assert_eq!(missing.exec("no-such-program-h7").unwrap_err().code, ErrorCode::NotFound);
    }

    #[test]
    fn fs_grants_are_canonical_prefixes() {
        let _home = h7_protocol::test_support::TempHome::new();
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("proj");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(project.join("src").join("a.txt"), "a").unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        let plugin_dir = root.path().join("plugin");
        std::fs::create_dir(&plugin_dir).unwrap();
        let g = Grants::new("p", &plugin_dir, PermissionSet {
            fs_read: vec!["{project}".into()], fs_write: vec!["{data}".into()], ..Default::default()
        });
        let projects = [std::fs::canonicalize(&project).unwrap()];
        let a = project.join("src").join("a.txt");
        assert!(g.fs(&a.display().to_string(), Access::Read, &projects).is_ok());
        assert_eq!(g.fs(&a.display().to_string(), Access::Write, &projects).unwrap_err().code, ErrorCode::PermissionDenied);
        // `..` cannot climb out.
        let climb = project.join("src").join("..").join("..").join("outside").join("secret");
        assert_eq!(g.fs(&climb.display().to_string(), Access::Read, &projects).unwrap_err().code, ErrorCode::PermissionDenied);
        // {data} is created on demand and writable, also for a file that does not exist yet.
        let data = h7_protocol::paths::plugin_data_dir("p");
        let new_file = data.join("state.json");
        assert!(g.fs(&new_file.display().to_string(), Access::Write, &projects).is_ok());
        assert!(data.is_dir());
        // Relative paths are refused.
        assert_eq!(g.fs("src/a.txt", Access::Read, &projects).unwrap_err().code, ErrorCode::InvalidArgument);
        // Without open sessions, {project} grants nothing.
        assert!(g.fs(&a.display().to_string(), Access::Read, &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_a_root_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let granted = root.path().join("granted");
        std::fs::create_dir(&granted).unwrap();
        std::fs::write(root.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(root.path().join("secret"), granted.join("link")).unwrap();
        let g = Grants::new("p", root.path(), PermissionSet { fs_read: vec![granted.display().to_string()], ..Default::default() });
        assert_eq!(g.fs(&granted.join("link").display().to_string(), Access::Read, &[]).unwrap_err().code, ErrorCode::PermissionDenied);
    }
}
```

`config.rs` (M4) test: `{"disabled":["a"],"approved":{"g":{"exec":["git"],"sessions":"none"}}}` round-trips; an M4 file without `approved` reads with an empty map and is saved without the key.

- [ ] **Step 3: Failing manager tests in `tests/manager.rs`**

```rust
// a_plugin_with_permissions_waits_for_approval:
//   plugin `g` with plugin.toml `[permissions]\nexec = ["git"]` and init.luau registering /g;
//   a client hello with ["plugin_approvals"] receives plugin.approval_needed { plugin: { name: "g",
//   state: "needs_approval", permissions: { exec: ["git"] } } }; command.list has no /g;
//   plugin.approve { name: "g", permissions: { exec: ["git"] }, approved: true } -> state loaded; /g is listed;
//   plugins.json holds approved.g; a second server on the same home loads g without asking.
// a_changed_manifest_asks_again:
//   after approval, plugin.toml becomes exec = ["git", "make"]; plugin.reload g -> needs_approval with both;
//   a new plugin.approval_needed is pushed; the old grant is not used (nothing of g runs: its hook stops).
// a_stale_approval_is_refused:
//   plugin.approve with permissions { exec: ["git"] } while plugin.toml asks for ["git","make"] -> APPROVAL_STALE.
// denying_disables:
//   plugin.approve { approved: false } -> state disabled, plugins.json lists it under disabled and not under approved;
//   plugin.enable g -> needs_approval again (asked again).
// plugins_without_a_manifest_load_as_in_m4: M4's tests keep passing unchanged (run the whole file).
// a_broken_manifest_fails_the_plugin: network = true -> failed, detail contains "network access is reserved".
```

Write them in full with M4's helpers in `tests/manager.rs` (`place(home, name, source)`, `serve() -> Harness`, `Harness::{until, settle, turn, list, info, reload, named, finish}`, `rpc_code`). New helpers there: `place_with_manifest(home, name, manifest, source)` writes `plugin.toml` too; `serve_with(capabilities: &[&str]) -> Harness` is `serve()` with the client's capabilities as given (`serve()` becomes `serve_with(&[capability::COMMANDS])`); `Harness` gains `others: Vec<Notification>`, where `take` keeps every notification that is neither `session.event` nor `status.updated`, and `approve_plugin(name, permissions, approved) -> Result<PluginInfo, ClientError>` sends `plugin.approve` (the existing `Harness::approve(id, approved)` answers tool approvals and keeps its name). The approval tests use `serve_with(&[capability::COMMANDS, capability::PLUGIN_APPROVALS])` and wait with `h.until("approval needed", |h| h.others.iter().any(|n| n.method == method::PLUGIN_APPROVAL_NEEDED))`.

e2e (`crates/h7/tests/e2e.rs`): with plugin `g` placed (manifest `exec = ["git"]`), `h7 plugin list` shows `g  needs_approval` and a line `  asks to: run git`; `h7 plugin approve g --yes` prints `approved g (loaded)`; `h7 plugin approve g` without `--yes` and with stdin `n\n` prints the grant lines and `not approved`, exit 1 (run it before the `--yes` one); `h7 plugin deny g` prints `denied g (disabled)`; `h7 plugin approve nope --yes` exits 1 with `no plugin named nope`.

- [ ] **Step 4: Run them to see them fail**

Run: `cargo test -p h7-plugin permissions config && cargo test -p h7-plugin --test manager`
Expected: FAIL.

- [ ] **Step 5: Implement**

`permissions.rs`:

```rust
//! `plugin.toml`: what a plugin may use, approved by the user, checked on every call.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest { pub description: Option<String>, pub permissions: PermissionSet }

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlManifest { plugin: Option<TomlPlugin>, permissions: Option<TomlPermissions> }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlPlugin { description: Option<String> }

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlPermissions {
    #[serde(default)] fs: TomlFs,
    #[serde(default)] exec: Vec<String>,
    #[serde(default)] sessions: SessionAccess,
    #[serde(default)] memory: Vec<MemoryScope>,
    #[serde(default)] network: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlFs { #[serde(default)] read: Vec<String>, #[serde(default)] write: Vec<String> }

pub fn read_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join("plugin.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("plugin.toml: {error}")),
    };
    let parsed: TomlManifest = toml::from_str(&text).map_err(|e| format!("plugin.toml: {e}"))?;
    let p = parsed.permissions.unwrap_or_default();
    if p.network {
        return Err("plugin.toml: network access is reserved and cannot be granted yet".into());
    }
    for path in p.fs.read.iter().chain(&p.fs.write) {
        if !is_root_pattern(path) {
            return Err(format!("plugin.toml: fs path {path:?} must be absolute or start with ~/, {{plugin}}, {{data}} or {{project}}"));
        }
    }
    if p.exec.iter().any(|e| e.trim().is_empty()) {
        return Err("plugin.toml: exec entries must be program names or absolute paths".into());
    }
    Ok(Some(Manifest {
        description: parsed.plugin.and_then(|p| p.description),
        permissions: PermissionSet { fs_read: p.fs.read, fs_write: p.fs.write, exec: p.exec, sessions: p.sessions, memory: p.memory }.normalized(),
    }))
}

fn is_root_pattern(path: &str) -> bool {
    path == "~" || path.starts_with("~/")
        || ["{plugin}", "{data}", "{project}"].iter().any(|p| path == *p || path.starts_with(&format!("{p}/")))
        || Path::new(path).is_absolute()
}
```

`Grants::fs`: expand the path (`~` → `std::env::home_dir()`, as `h7_protocol::paths::home_dir` does; must then be absolute, else `invalid_argument`); reject a final component that is not `Component::Normal`; canonicalize the path if it exists, else canonicalize its parent and join the file name (a missing parent: `not_found`); expand each granted root (`~`, `{plugin}` → `self.dir`, `{data}` → `paths::plugin_data_dir(plugin)` created with `create_dir_all` on first use, `{project}` → every entry of `projects`), canonicalize those that exist, and accept if the path `starts_with` one of them (`Write` looks only at `fs_write`; `Read` at both lists). The error message: `plugin <p> may not <read|write> <path> (plugin.toml grants: fs.read = [...], fs.write = [...])`. `Grants::exec`: the program must equal a listed entry; then `exec::resolve_program` (`not_found`: `program <x> not found on PATH`). Messages for sessions and memory as in the tests.

`config.rs`: `PluginsFile.approved` (`#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]`).

`instance.rs`: `InstanceConfig.grants: Grants` (`InstanceConfig::new(name, dir, link)` sets `Grants::none(name, dir)`; the manager overwrites it); `ApiContext.grants: Rc<Grants>` set from it. `test_util::TestState::with` builds its `ApiContext` with `grants: Rc::new(Grants::none("test-plugin", dir.path()))`.

`manager.rs`: a helper used by `start`, `reload` and `set_enabled(true)`:

```rust
/// Whether a plugin may load. (Not `Gate`: `crate::gate::Gate` is the sandbox's call gate.)
enum Admit { Load(Grants), Ask(PermissionSet), Fail(String) }

fn admit(&self, name: &str, dir: &Path, file: &PluginsFile) -> Admit {
    match read_manifest(dir) {
        Err(error) => Admit::Fail(error),
        Ok(None) => Admit::Load(Grants::none(name, dir)),
        Ok(Some(m)) if m.permissions.is_empty() => Admit::Load(Grants::none(name, dir)),
        Ok(Some(m)) if file.approved.get(name) == Some(&m.permissions) => Admit::Load(Grants::new(name, dir, m.permissions)),
        Ok(Some(m)) => Admit::Ask(m.permissions),
    }
}
```

`Ask` sets the info to `PluginInfo { state: NeedsApproval, permissions: Some(set), .. }` (as M4's `failed()` / `disabled()` helpers build theirs; those and every other `PluginInfo` literal gain `permissions`) and starts nothing. `approve` implements the rules above under `control`, bumps `changes`. `list()` fills `permissions` for every plugin with a manifest (so `h7 plugin list` can show what a loaded plugin holds).

`handlers.rs`: `plugin.approve` (long-running): `PluginApproveParams` → `host.approve(&name, &permissions.normalized(), approved)` → `PluginInfo`; `hello` adds `PLUGIN_APPROVALS` with a host. `lib.rs`: the `changes()` watcher of Task 8 also lists the host's plugins and pushes `plugin.approval_needed` (`capability::PLUGIN_APPROVALS`) for each `NeedsApproval` plugin whose `(name, permissions)` it has not announced yet; it forgets a name once that plugin leaves `needs_approval`.

`cmd/plugin.rs`: the M4 enum `PluginCommand { List { json }, Reload { name }, Enable { name }, Disable { name } }` gains `Approve { name: String, #[arg(long)] yes: bool }` ("Approve the permissions a plugin asks for") and `Deny { name: String }` ("Refuse a plugin's permissions; it stays disabled"), handled in its `run`. `approve`: fetch `plugin.list`; unknown → `h7: no plugin named <name> in <dir>` (M4's message for enable/disable), exit 1; not `needs_approval` → `h7: <name> is <state>; nothing to approve`, exit 1; print `plugin <name> asks to:` and one `  - <line>` per `describe()` line; unless `--yes`, ask `approve? [y/N] ` on stderr and read one line from stdin (`y` or `yes`, any case, approves; anything else prints `not approved`, exit 1); send `plugin.approve` with the listed set; print `approved <name> (<state>)`. `deny` sends `approved: false` with the listed set (or an empty one) and prints `denied <name> (disabled)`. `list_text(infos, dir)` gains a `PluginState::NeedsApproval => "needs_approval"` arm (Task 1 added a placeholder) and, under a `needs_approval` row, `  asks to: <lines joined with "; ">`.

- [ ] **Step 6: Run the tests**

Run: `cargo test --workspace`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add Cargo.toml Cargo.lock crates
git commit -m "Plugins: plugin.toml permissions, approval by the user, grants checked by the host"
```

---

### Task 10: `h7.sessions`, and context, model and mode for a plugin's own session

**Files:**
- Create: `crates/h7-plugin/src/api/sessions.rs`, `crates/h7-plugin/tests/plugins/{ask,observer,looper}/{init.luau,plugin.toml}`, `crates/h7-plugin/tests/primitives.rs`
- Modify: `crates/h7-plugin/src/{api/mod.rs,api/ctx.rs,api/register.rs,registry.rs,instance.rs,manager.rs,limits.rs,prelude.luau}`
- Test: unit tests in `api/sessions.rs`, `api/ctx.rs`; `tests/primitives.rs`

**Interfaces:**
- Consumes: Task 8 (`SessionActions` methods, `CoreError`, tools with a session), Task 9 (`ApiContext.grants`, `Grants::sessions`), Tasks 2-4.
- Produces: `h7.sessions.{list, get, history, wait, create, send, interrupt, close}`; ctx fields `attach`, `set_model`, `set_mode`, `backend`, `model`, `mode`, `cwd` (command and tool ctx; hook ctx gets `attach`); tools take `fn(input, ctx)`; `h7.tool` spec `timeout_ms` (default `TOOL_BUDGET`, at most `MAX_TOOL_BUDGET`); `limits::{MAX_TOOL_BUDGET, SESSION_SENDS_PER_MINUTE, WAIT_DEFAULT}`; `api::core_host_error(CoreError) -> HostError`; the test-only plugins `ask`, `observer`, `looper`; the `tests/primitives.rs` harness (`Harness::start(&[names])`, `session`, `turn`, `turn_approving_tools`, `run_command`, `last_notice`, `info`, `sessions`, `all_events`, `settle`), which later tasks extend.

```rust
/// A tool may ask for up to this (`timeout_ms`), e.g. to wait for another agent.
pub const MAX_TOOL_BUDGET: Duration = Duration::from_secs(600);
/// `h7.sessions.create` and `h7.sessions.send`, per plugin, per minute.
pub const SESSION_SENDS_PER_MINUTE: usize = 120;
/// `h7.sessions.wait` without a timeout: the calling job's own budget still applies.
pub const WAIT_DEFAULT: Duration = Duration::from_secs(600);
```

Error mapping (`api/mod.rs`, `core_host_error`): `Session(NotFound)` → `not_found`; `Session(Exited)` → `exited`; `Session(HopLimit)` → `limit`; `Session(Timeout)` → `timeout`; `Session(Unsupported | TooLarge)` and `Invalid` → `invalid_argument`; `Memory(ScopeFull | ValueTooLarge)` → `limit`; `Memory(KeyInvalid)` → `invalid_argument`; `Memory(Conflict)` never reaches a plugin (Task 11's `update` retries); anything else → `internal`. The message is the error's `Display`.

Values reaching Luau: a session is the `SessionInfo` serialised (`{ id, backend, cwd, state, created_at_ms, last_seq, queued, pending_approvals, model, mode }`); `history` returns an array of `{ seq, event }` with each event as in hooks; `wait` returns `{ state, turn, is_error, result }` (the last three nil when no turn ended).

The test-only plugins (`crates/h7-plugin/tests/plugins/`; the README of that directory says: "test fixtures for the plugin API; H7 does not ship or install them"):

`ask/plugin.toml`:

```toml
[plugin]
description = "Test-only: an agent tool that asks a helper agent"

[permissions]
sessions = "drive"
```

`ask/init.luau`:

```lua
-- ask_agent: starts a helper session beside the caller's, relays the question, waits, returns the answer.
h7.tool({
    name = "ask_agent",
    description = "Ask another agent a question and get its answer",
    input_schema = {
        type = "object",
        properties = { question = { type = "string" } },
        required = { "question" },
    },
    timeout_ms = 600000,
}, function(input, ctx)
    if not ctx.session then
        error({ code = "invalid_argument", message = "ask_agent needs a session" })
    end
    local me = h7.sessions.get(ctx.session)
    local helper = h7.sessions.create({ backend = me.backend, cwd = me.cwd })
    local turn = h7.sessions.send(helper, input.question, { from = ctx.session })
    local done = h7.sessions.wait(helper, { turn = turn })
    h7.sessions.close(helper)
    if done.is_error then
        error({ code = "internal", message = "the helper failed: " .. tostring(done.result) })
    end
    return done.result or ""
end)
```

`observer/plugin.toml`: `[permissions]\nsessions = "read"`. `observer/init.luau`:

```lua
-- Test-only: reads sessions; may not drive them.
h7.command("observe", function(_, ctx)
    local lines = {}
    for _, s in h7.sessions.list() do
        table.insert(lines, s.id .. " " .. s.state)
    end
    local history = h7.sessions.history(ctx.session, 0, 3)
    table.insert(lines, "first: " .. history[1].event.type)
    local ok, e = pcall(h7.sessions.send, ctx.session, "hi")
    table.insert(lines, "send: " .. (ok and "ok" or e.code))
    ctx.notice(table.concat(lines, "\n"))
end)

h7.command("context", function(args, ctx)
    ctx.attach("from observer: " .. args)
    ctx.notice("attached")
end)

h7.command("switch", function(args, ctx)
    ctx.set_model(args)
    ctx.notice(ctx.backend.name .. " " .. table.concat(ctx.backend.models, ",") .. " " .. tostring(ctx.mode))
end)
```

`looper/plugin.toml`: `[permissions]\nsessions = "drive"`. `looper/init.luau`:

```lua
-- Test-only: tries to bounce a message between two sessions for ever.
local peer = {}
h7.command("pair", function(args, ctx)
    peer[ctx.session] = args
    peer[args] = ctx.session
    h7.sessions.send(args, "bounce", { from = ctx.session })
end)

h7.on("turn_completed", function(_, ctx)
    local other = peer[ctx.session]
    if other then
        local ok, e = pcall(h7.sessions.send, other, "bounce", { from = ctx.session })
        if not ok then
            h7.log.warn("stopped: " .. e.code)
            peer[ctx.session] = nil
        end
    end
end)
```

(Sending from a hook: the hook's `ctx.session` is the session whose turn completed; `h7.sessions.send` awaits the core on the server runtime, which for the fake returns well within the 100 ms hook budget. The chain is a→b (hop 1), b→a (2), a→b (3), b→a (4), then a→b is refused: the assertion is on the hops, not on the plugin's fault count.)

- [ ] **Step 1: Failing unit tests**

`api/sessions.rs` (a `TestState` whose link holds a `RecordingActions` implementing the new methods over in-memory data). Two test-support changes make that possible: M4's `RecordingActions { calls, thread, hung }` moves from `api/ctx.rs`'s `mod tests` into `test_util.rs` (`pub`, its fields `pub`; `api/ctx.rs` tests import it), and grows the new `SessionActions` methods, each recording a line (`"relay a b x"`, `"attach s1 test-plugin x"`, …) and answering from small in-memory data (two sessions `a` and `b` on backend `fake`, models `fake-1, fake-2`); and `TestState` (which builds its `ApiContext` with `link: None`) gains `TestState::with_parts(grants: Grants, link: Option<SessionLink>) -> TestState` (64 MiB, no extra globals), `TestState::new()` being `with_parts(Grants::none("test-plugin", dir), None)` as Task 9 left it:

```rust
// sessions_need_their_grant: with Grants::none, every h7.sessions.* raises permission_denied;
//   with sessions = "read", list/get/history/wait work and create/send/interrupt/close raise permission_denied.
// send_with_from_is_a_relay: with "drive", h7.sessions.send("b", "x", { from = "a" }) calls actions.relay("a","b","x")
//   and returns its turn; without opts it calls actions.send("b","x").
// wait_options: { until = "idle" } -> WaitFor::Idle; { until = "exited" } -> Exited; { turn = 3 } -> Turn(3);
//   { until = "soon" } -> invalid_argument; { timeout = 50 } passes 50 ms; no timeout passes WAIT_DEFAULT.
// errors_map_to_codes: NotFound -> not_found, Exited -> exited, HopLimit -> limit, Timeout -> timeout.
// sends_are_rate_limited: the 121st create-or-send within a minute raises limit.
```

`api/ctx.rs`:

```rust
// command_ctx_has_the_session_facts: ctx.cwd, ctx.model, ctx.mode, ctx.backend.name/models/modes
//   from the link's actions (list + backend_info); ctx.backend is frozen.
// attach_and_switch_go_to_the_own_session: ctx.attach("x") -> actions.attach(session, plugin name, "x");
//   ctx.set_model("m") -> actions.set_model(session, "m"); no grant needed (Grants::none).
// hook_ctx_attach: hook ctx has attach; approve still works.
// tool_ctx_without_a_session: session nil; attach/send raise invalid_argument "no session for this call".
```

Write each in full in the style of M4's `command_ctx_sends_and_notices_through_the_link` in `api/ctx.rs` (`runtime()`, a `SessionLink { runtime: handle, actions }`, `on_plugin_thread`, `TestState`, `command_ctx(&st.lua, &st.wrap, …)`, `st.function`, `st.call(&f, ctx, SECOND)`).

- [ ] **Step 2: Failing end-to-end tests in `tests/primitives.rs`**

The harness: copies the named directories from `concat!(env!("CARGO_MANIFEST_DIR"), "/tests/plugins/")` into `<home>/plugins/` (as `tests/examples.rs`'s `install(home, names)` does for M4's fixtures), writes `plugins.json` approving each one's `plugin.toml` (read with `permissions::read_manifest`; `PluginsFile { approved, .. }.save`), starts the in-process server with the fake backend and `PluginManager` exactly as `tests/manager.rs`'s `serve()` does (`run(ServerConfig { enable_fake_backend: true, take_start_lock: true, plugins: Some(manager), .. })`, then waits for the manager's first change), and connects an `h7_client::Client` with `["commands", "completion", "plugin_approvals"]`, keeping its notifications (`take_notifications`) in a background task that stores them per session.

```rust
#[tokio::test]
async fn ask_agent_starts_a_helper_and_returns_its_answer() {
    let h = Harness::start(&["ask"]).await;
    let s = h.session().await;
    let events = h.turn_approving_tools(&s, r#"call ask_agent {"question":"2+2?"}"#).await;
    // The fake echoes: the helper answered "echo: 2+2?".
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolResult { output, is_error: false, .. } if output == "echo: 2+2?")));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Relay { hop: 1, text, .. } if text == "2+2?")));
    // The helper was closed.
    assert_eq!(h.sessions().await.iter().filter(|i| i.state != SessionState::Exited).count(), 1);
}

#[tokio::test]
async fn read_access_cannot_drive() {
    let h = Harness::start(&["observer"]).await;
    let s = h.session().await;
    h.run_command(&s, "observe", "").await.unwrap();
    let text = h.last_notice(&s).await;
    assert!(text.contains(&format!("{s} idle")), "{text}");
    assert!(text.contains("first: session_started"), "{text}");
    assert!(text.ends_with("send: permission_denied"), "{text}");
}

#[tokio::test]
async fn context_model_and_mode_from_a_command() {
    let h = Harness::start(&["observer"]).await;
    let s = h.session().await;
    h.run_command(&s, "context", "tabs").await.unwrap();
    let events = h.turn(&s, "go").await;
    assert!(events.contains(&AgentEvent::Context { text: "from observer: tabs".into(), from: "observer".into() }));
    h.run_command(&s, "switch", "fake-2").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "fake fake-1,fake-2 nil");
    assert_eq!(h.info(&s).await.model.as_deref(), Some("fake-2"));
    assert!(h.run_command(&s, "switch", "gpt").await.unwrap_err().message.contains("no model 'gpt'"));
}

#[tokio::test]
async fn a_plugin_cannot_loop_sessions_past_four_hops() {
    let h = Harness::start(&["looper"]).await;
    let a = h.session().await;
    let b = h.session().await;
    h.run_command(&a, "pair", &b).await.unwrap();
    // Wait until both are idle and stay idle for 300 ms.
    h.settle(&[&a, &b], Duration::from_millis(300)).await;
    let relays = h.all_events(&a).await.into_iter().chain(h.all_events(&b).await)
        .filter_map(|e| match e { AgentEvent::Relay { hop, .. } => Some(hop), _ => None })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(relays.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4]);
    let refused = h.all_events(&a).await.into_iter().chain(h.all_events(&b).await)
        .any(|e| matches!(e, AgentEvent::Notice { level: NoticeLevel::Warn, text } if text.contains("more than 4 hops")));
    assert!(refused);
}
```

(The harness methods: `session()` creates a fake session in a fresh temp cwd and returns its id; `turn(s, text)` sends and collects until `TurnCompleted`; `turn_approving_tools` also answers every `ApprovalRequested` with `approve: true`; `run_command(s, name, args) -> Result<(), RpcError>`; `last_notice`, `info`, `sessions`, `all_events` (subscribe from 0 and drain the replay), `settle`.)

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-plugin sessions ctx && cargo test -p h7-plugin --test primitives`
Expected: FAIL.

- [ ] **Step 4: Implement**

`api/ctx.rs`: `command_ctx(lua, wrap, session, link)` gains the plugin name (`plugin: &str`, the `from` of `ctx.attach`) and, with a link, the fields above (the facts read once through `actions.list()` and `actions.backend_info(session)`); `hook_ctx(lua, wrap, session, approvals)` gains `plugin: &str` and `link: Option<SessionLink>` for its `attach`; the tool ctx is `command_ctx` for the call's session, or a table with `session = nil` whose `attach`/`send`/`notice` raise `invalid_argument` "no session for this call". Their call sites in `instance.rs` pass `shared.name` and `shared.link`.

`api/sessions.rs`: `install(lua, raw, cx)` adds `raw.sessions_list`, `sessions_get`, `sessions_history`, `sessions_wait`, `sessions_create`, `sessions_send`, `sessions_interrupt`, `sessions_close`, each made with `host_async_reply` (sync ones with `host_fn` + `reply`) and doing, in order: the grant check (`cx.grants.sessions(SessionAccess::Read | Drive)`), argument checks (`invalid_argument`), for create/send the rate limiter (a `RefCell<VecDeque<Instant>>` in `ApiContext`, entries older than 60 s dropped), then the core call on the server runtime through `AbortOnDrop(link.runtime.spawn(…))` exactly as M4's `ctx.send`. `history`'s `limit` defaults to and is capped at `HISTORY_LIMIT`. The prelude adds:

```lua
    sessions = {
        list = wrap(raw.sessions_list),
        get = wrap(raw.sessions_get),
        history = wrap(raw.sessions_history),
        wait = wrap(raw.sessions_wait),
        create = wrap(raw.sessions_create),
        send = wrap(raw.sessions_send),
        interrupt = wrap(raw.sessions_interrupt),
        close = wrap(raw.sessions_close),
    },
```

`api/ctx.rs`: `command_ctx` gains `attach`, `set_model`, `set_mode` (own session, no grant) and the frozen fields `cwd`, `model`, `mode`, `backend = { name, models, modes }` read once when the ctx is built (`actions.list()` + `actions.backend_info(session)`); `hook_ctx` gains `attach`; a new `tool_ctx(lua, wrap, session: Option<&str>, link)` is `command_ctx` for `Some`, and for `None` a table whose `send`/`attach`/`notice`/`set_model`/`set_mode` raise `invalid_argument` ("no session for this call") and whose `session` is nil. `ctx.attach` passes the plugin's name as `from`.

`register.rs` (`h7.tool`): reads an optional `timeout_ms` (integer, 1 to `MAX_TOOL_BUDGET` ms) into `ToolEntry.timeout`. `instance.rs`: `Job::Tool` gains `session_id: Option<String>`; the tool job calls the handler with `(input, tool_ctx(..))` and the deadline `now + entry.timeout` (the caller side waits for `entry.timeout` as well). `manager.rs`: `call_tool(session_id, name, input)` passes the session on.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-plugin`
Expected: PASS, including M4's `tests/source_rules.rs` and `no_closure_keeps_the_state_alive`.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Plugin API: h7.sessions, relays from plugins, ctx attach, model and mode"
```

---

### Task 11: `h7.memory` and the `memory_changed` topic

**Files:**
- Create: `crates/h7-plugin/src/api/memory.rs`, `crates/h7-plugin/tests/plugins/{notes-memory,memory-watch}/{init.luau,plugin.toml}`
- Modify: `crates/h7-plugin/src/{api/mod.rs,api/register.rs,api/ctx.rs,registry.rs,instance.rs,manager.rs,prelude.luau,prelude.rs}`, `crates/h7-plugin/tests/primitives.rs`
- Test: unit tests in `api/memory.rs`, `api/register.rs`; `tests/primitives.rs`

**Interfaces:**
- Consumes: Task 5 (`MemoryStore`, `Scope`, `ServerTopic`, `TOPIC_NAMES`), Task 8 (`SessionActions::{memory, topics, project_root}`), Task 9 (`Grants::{memory, any_memory}`), Task 10 (`core_host_error`, the harness).
- Produces: `h7.memory.{get, set, delete, list, update}`; `ctx.memory` (command, tool and hook ctx); `Prelude.memory_for: Function`; `h7.on("memory_changed", fn(change))`; `Registry.topics: Vec<TopicHook { name, handler }>`; `PluginHandle::{topic(&self, topic: &ServerTopic), wants_topic(&self, name) -> bool}`; `Job::Topic`; the manager forwards every server topic to the plugins that hooked it; `limits::UPDATE_RETRIES = 8`.

Scope resolution (`api/memory.rs`): the scope name is `"global"`, `"project"` or `"session"` (else `invalid_argument`); the grant is checked first (`permission_denied`); `project` and `session` need a session, given as `opts.session` (else `invalid_argument`: "project memory needs a session: pass { session = id } or use ctx.memory"). `project` → `Scope::Project(actions.project_root(session))`; `session` → `Scope::Session(id)`. Writes pass `by: Some(plugin name)`. Inside a command, tool or hook, `ctx.memory` is the same table bound to the ctx's session (`ctx.memory.get("project", key)`), built by the prelude's `memory_for(session)`, which passes `{ session = session }` on every call; it is never inferred from "the running job", because jobs of one plugin interleave at awaits. A tool called without a session gets a `ctx.memory` whose project and session calls raise `invalid_argument`.

`update(scope, key, fn, opts?)` is Luau in the prelude over two raw functions, so no lock is ever held while plugin code runs:

```lua
local function update(scope, key, fn, opts)
    for _ = 1, raw.memory_update_retries do
        local value, version = wrap(raw.memory_get_versioned)(scope, key, opts)
        local new = fn(value)
        local ok, written = wrap(raw.memory_cas)(scope, key, version, new, opts)
        if ok then
            return written
        end
    end
    error({ code = "limit", message = "h7.memory.update: the value kept changing; gave up" }, 2)
end
```

(`memory_get_versioned` returns `(value or nil, version or 0)`; `memory_cas(scope, key, expected, new_or_nil, opts)` returns `(true, new)` or `(false)` on `Conflict`; any other error raises.)

Test-only plugins:

`notes-memory/plugin.toml`: `[permissions]\nmemory = ["project"]`. `notes-memory/init.luau`:

```lua
-- Test-only: the agent tools §9.1 described for a memory plugin.
h7.tool({
    name = "memory_write",
    description = "Save a value under a key in this project's memory",
    input_schema = { type = "object", properties = { key = { type = "string" }, value = {} }, required = { "key", "value" } },
}, function(input, ctx)
    ctx.memory.set("project", "notes-memory/" .. input.key, input.value)
    return "saved " .. input.key
end)

h7.tool({
    name = "memory_read",
    description = "Read a key from this project's memory, or list the keys",
    input_schema = { type = "object", properties = { key = { type = "string" } } },
}, function(input, ctx)
    if input.key then
        return ctx.memory.get("project", "notes-memory/" .. input.key)
    end
    return h7.json.array(ctx.memory.list("project", "notes-memory/"))
end)

-- Test-only: what §9.1 described as /remember and /recall. Not built into H7.
-- (M4's command form: `args` is the text after the name. Declared arguments come in Task 14.)
h7.command({ name = "remember", description = "Save a note for this project" }, function(args, ctx)
    if args == "" then
        error({ code = "invalid_argument", message = "usage: /remember <text>" })
    end
    local n = ctx.memory.update("project", "notes-memory/count", function(old) return (old or 0) + 1 end)
    ctx.memory.set("project", string.format("notes-memory/note/%06d", n), args)
    ctx.notice("remembered")
end)

h7.command("recall", function(_, ctx)
    local lines = {}
    for _, key in ctx.memory.list("project", "notes-memory/note/") do
        table.insert(lines, "- " .. ctx.memory.get("project", key))
    end
    if #lines == 0 then
        ctx.notice("no notes")
        return
    end
    local text = table.concat(lines, "\n")
    ctx.attach("Notes the user asked you to recall:\n" .. text)
    ctx.notice(text)
end)

h7.command("count", function(_, ctx)
    local n = ctx.memory.update("project", "notes-memory/count", function(old) return (old or 0) + 1 end)
    ctx.notice("count " .. n)
end)
```

`memory-watch/plugin.toml`: `[permissions]\nmemory = ["global"]`. `memory-watch/init.luau`:

```lua
-- Test-only: counts memory changes it hears about, and may not touch project memory.
local heard = {}
h7.on("memory_changed", function(change)
    table.insert(heard, change.scope .. ":" .. change.key .. ":" .. tostring(change.by))
end)

h7.command("heard", function(_, ctx)
    ctx.notice(table.concat(heard, ","))
end)

h7.command("poke", function(_, ctx)
    h7.memory.set("global", "poked", true)
    local ok, e = pcall(h7.memory.get, "project", "x")
    ctx.notice("project: " .. e.code)
end)
```

- [ ] **Step 1: Failing unit tests**

`api/memory.rs` (a `TestState::with_parts(grants, Some(link))` whose `RecordingActions::memory()` (in `test_util.rs` since Task 10) returns a real `MemoryStore` in a temp dir and whose `project_root` maps every session to `/proj`):

```rust
// get_set_delete_list_in_each_scope: with memory = [global, project, session] and ctx session "s1":
//   set/get round-trips tables, strings, numbers, booleans (h7.null stays null); list("p/") returns the sorted keys;
//   delete returns true then false.
// a_scope_needs_its_grant: memory = ["global"] -> project get raises permission_denied, global works.
// project_and_session_need_a_session: h7.memory.get("project", "k") raises invalid_argument;
//   with { session = "s1" } it works; ctx.memory.get("project", "k") in a command for session "s1" reads the same value;
//   a tool ctx without a session raises invalid_argument for project and session scopes and works for global.
// update_is_atomic_against_other_writers: a Rust thread bumps the same key 200 times through compare_and_set
//   while a plugin loop calls update(fn(n) return (n or 0) + 1 end) 200 times; the final value is 400.
// update_gives_up_after_retries: a test hook makes every cas conflict; update raises limit.
// limits_surface: a 70 KiB string value raises limit; a key with a newline raises invalid_argument.
// writes_are_signed: a set from plugin "p" publishes MemoryChange { by: Some("p"), .. }.
```

`api/register.rs`: `h7.on("memory_changed", f)` is accepted only with some memory grant (else `permission_denied`: topics carry keys of every scope); `h7.on("memory_changed", 42)` is `invalid_argument`. (`h7.on("context", f)` and `h7.on("relay", f)` are refused since Task 1.)

- [ ] **Step 2: Failing tests in `tests/primitives.rs`**

```rust
#[tokio::test]
async fn memory_tools_share_project_memory_across_sessions() {
    let h = Harness::start(&["notes-memory"]).await;
    let project = h.project_dir();               // a temp dir with .git, shared by both sessions
    let a = h.session_in(&project).await;
    let b = h.session_in(&project).await;
    h.turn_approving_tools(&a, r#"call memory_write {"key":"style","value":"tabs"}"#).await;
    let events = h.turn_approving_tools(&b, r#"call memory_read {"key":"style"}"#).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolResult { output, .. } if output == "tabs")));
    let elsewhere = h.session().await;
    let events = h.turn_approving_tools(&elsewhere, r#"call memory_read {}"#).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolResult { output, .. } if output == "[]")));
    for _ in 0..3 { h.run_command(&a, "count", "").await.unwrap(); }
    assert_eq!(h.last_notice(&a).await, "count 3");
}

#[tokio::test]
async fn memory_changes_reach_hooked_plugins() {
    let h = Harness::start(&["notes-memory", "memory-watch"]).await;
    let s = h.session().await;
    h.run_command(&s, "poke", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "project: permission_denied");
    h.run_command(&s, "count", "").await.unwrap();
    // Topics are delivered asynchronously: poll the watcher for up to 1 s.
    let heard = h.poll_notice(&s, "heard", |t| t.contains("project:notes-memory/count")).await;
    assert!(heard.contains("global:poked:memory-watch"), "{heard}");
    assert!(heard.contains("project:notes-memory/count:notes-memory"), "{heard}");
    // The test plugin's /remember writes are heard too, signed by it.
    h.run_command(&s, "remember", "x").await.unwrap();
    let heard = h.poll_notice(&s, "heard", |t| t.contains("notes-memory/note/")).await;
    assert!(heard.contains("project:notes-memory/note/000002:notes-memory"), "{heard}");
}

#[tokio::test]
async fn remember_and_recall_live_only_in_the_test_plugin() {
    let h = Harness::start(&["notes-memory"]).await;
    let project = h.project_dir();
    let a = h.session_in(&project).await;
    h.run_command(&a, "remember", "we use tabs").await.unwrap();
    let b = h.session_in(&project).await;
    h.run_command(&b, "recall", "").await.unwrap();
    assert_eq!(h.last_notice(&b).await, "- we use tabs");
    let events = h.turn(&b, "go").await;
    assert!(events.contains(&AgentEvent::Context {
        text: "Notes the user asked you to recall:\n- we use tabs".into(), from: "notes-memory".into() }));
    // Without the plugin, H7 has no such commands.
    let bare = Harness::start(&[]).await;
    let s = bare.session().await;
    assert_eq!(bare.run_command(&s, "remember", "x").await.unwrap_err().code, code::UNKNOWN_COMMAND);
}
```

(`Harness` gains `project_dir`, `session_in(dir)`, and `poll_notice(session, command, until)`, which runs the command every 50 ms until the last notice satisfies `until`, for at most 1 s.)

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-plugin memory register && cargo test -p h7-plugin --test primitives memory`
Expected: FAIL.

- [ ] **Step 4: Implement**

`api/memory.rs`: `raw.memory_get`, `memory_get_versioned`, `memory_set`, `memory_delete`, `memory_list`, `memory_cas` (all `host_fn` + `reply`: `MemoryStore` takes only std locks and short file writes, so calling it on the plugin thread is acceptable; the file write is at most `PROJECT_BYTES`), `raw.memory_update_retries = UPDATE_RETRIES`; values convert with `convert::{to_lua, from_lua}` (M4's JSON budget applies). The prelude's `h7.memory = { get, set, delete, list, update }`.

`register.rs` `on`: a name in `TOPIC_NAMES` registers a `TopicHook` (grant check: `cx.grants.any_memory()`), checked before `mask_of` (which knows only event types); the `NOT_HOOKABLE` refusal from Task 1 stays.

`instance.rs`: `Job::Topic { value: serde_json::Value, deadline: Instant }` runs every topic handler for `value["type"]` with `(value_as_table)` under `budgets.hook`; a raise or overrun is a fault (it is called by the server on its own, like a hook); nothing is returned. `PluginHandle::topic(&ServerTopic)` serialises the topic, `try_send`s the job (a full queue is a fault) and does not wait for it. `wants_topic(name)` reads `Loaded.topics`.

`manager.rs` `start`: if `actions.topics()` is `Some(rx)`, spawn a forwarder on the server runtime: for each topic, take the current chain (as the interceptor does) and call `plugin.topic(&topic)` for every plugin that `wants_topic`; `Lagged` is logged and skipped; it ends on `Closed` or when the manager stops (an `AbortOnDrop` held by the manager).

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-plugin`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Plugin API: h7.memory with atomic update; memory_changed topic"
```

---

### Task 12: Files, programs and timers

**Files:**
- Create: `crates/h7-plugin/src/api/system.rs`, `crates/h7-plugin/tests/plugins/{git-status,files}/{init.luau,plugin.toml}`
- Modify: `crates/h7-plugin/Cargo.toml` (target-specific dev-dependencies `libc` / `windows-sys`), `crates/h7-plugin/src/{api/mod.rs,api/ctx.rs,instance.rs,manager.rs,limits.rs,prelude.luau,test_util.rs}`, `crates/h7-plugin/tests/primitives.rs`
- Test: unit tests in `api/system.rs`, `instance.rs`; `tests/primitives.rs`

**Interfaces:**
- Consumes: Task 6 (`exec::{run, ExecRequest, EXEC_*}`), Task 9 (`Grants::{fs, exec}`, `Access`), Task 8 (`PluginHost::status_dirty`, `StatusCx.cwd`, `SessionActions::{list, project_root}`), M4 prelude `handle(method, remove, id)`.
- Produces: `h7.fs.{read, write, list, exists}`, `h7.exec`, `h7.after`, `h7.every`, `h7.status_changed`; `instance::FaultCounter` (shared by the caller side and the plugin thread); `InstanceConfig.status_dirty: Option<Arc<dyn Fn() + Send + Sync>>`; status ctx gains `cwd`; `limits::{FS_MAX_BYTES, EXEC_MAX_CHILDREN, MAX_TIMERS, MIN_AFTER, MIN_EVERY, TIMER_BUDGET}`.

```rust
/// `h7.fs.read` and `h7.fs.write`.
pub const FS_MAX_BYTES: usize = 8 * 1024 * 1024;
/// `h7.exec` children running at once, per plugin.
pub const EXEC_MAX_CHILDREN: usize = 8;
/// Timers alive at once, per plugin.
pub const MAX_TIMERS: usize = 64;
pub const MIN_AFTER: Duration = Duration::from_millis(1);
pub const MIN_EVERY: Duration = Duration::from_millis(100);
/// One timer callback.
pub const TIMER_BUDGET: Duration = Duration::from_secs(10);
```

Rules:
- `h7.fs.*` take a path string, checked by `Grants::fs` with the project roots of the open sessions (`actions.list()` → `project_root`); `read` returns the file's bytes as a Luau string (refuses files over `FS_MAX_BYTES`: `limit`); `write(path, text)` writes a temp file beside it then renames (parent must exist: `not_found`); `list(path)` returns `{ { name, kind = "file" | "dir" | "other" }, … }` sorted by name; `exists(path)` returns a boolean (it needs read access too). File I/O runs on the plugin thread's runtime through `tokio::task::spawn_blocking`, awaited by a `host_async_reply`.
- `h7.exec(program, args, opts)`: `Grants::exec(program)`; `args` an array of strings; `opts.cwd` an existing directory (default: the plugin's `{data}` directory, created on demand); `opts.timeout` ms (default `EXEC_DEFAULT_TIMEOUT`, at most `EXEC_MAX_TIMEOUT`); `opts.stdin` a string ≤ `EXEC_STDIN_BYTES`. At most `EXEC_MAX_CHILDREN` at once (`limit`). The run happens on the server runtime inside `AbortOnDrop(link.runtime.spawn(exec::run(request)))`: when the job's budget ends, the plugin stops or the state is dropped, the future is dropped and the tree is killed (Task 6). Returns `{ code, stdout, stderr, truncated, timed_out }`.
- `h7.after(ms, fn)` / `h7.every(ms, fn)` return the prelude's `handle("cancel", raw.timer_cancel, id)`. A timer is a `spawn_local` task on the plugin thread that sleeps, then runs `fn()` through `prelude::invoke` with the deadline `now + TIMER_BUDGET`; an `every` tick is skipped while the previous call still runs (`MissedTickBehavior::Skip`). A raise or overrun is a fault (counted through `FaultCounter`; 5 stop the plugin, as for hooks). All timers end when the plugin stops (the `LocalSet` is dropped). Timers made while `init.luau` runs start after the load has finished.
- `h7.status_changed()` calls `InstanceConfig.status_dirty` (the manager's closure bumps the `status_dirty` watch, which the status drivers throttle as in M4).

Test-only plugins:

`git-status/plugin.toml`: `[permissions]\nexec = ["git"]`. `git-status/init.luau`:

```lua
-- Test-only: the §9.1 git-status example. The status function stays fast (100 ms budget):
-- it reads a cache that a timer refreshes with git.
local branches = {}   -- cwd -> branch text
local wanted = {}     -- cwds seen by the status function

local function refresh()
    for cwd in wanted do
        local out = h7.exec("git", { "rev-parse", "--abbrev-ref", "HEAD" }, { cwd = cwd, timeout = 2000 })
        local text = out.code == 0 and string.gsub(out.stdout, "%s+$", "") or nil
        if branches[cwd] ~= text then
            branches[cwd] = text
            h7.status_changed()
        end
    end
end

h7.every(200, refresh)

h7.status(function(ctx)
    if not wanted[ctx.cwd] then
        wanted[ctx.cwd] = true
        h7.after(1, refresh)
    end
    local branch = branches[ctx.cwd]
    return branch and ("⎇ " .. branch) or nil
end)
```

`files/plugin.toml`:

```toml
[permissions]
fs = { read = ["{project}"], write = ["{data}"] }
exec = ["git"]
```

`files/init.luau`:

```lua
-- Test-only: files inside and outside the grants, a program outside the grants, timers.
h7.command("files", function(_, ctx)
    local out = {}
    local root = ctx.cwd
    table.insert(out, "exists " .. tostring(h7.fs.exists(root .. "/a.txt")))
    table.insert(out, "read " .. h7.fs.read(root .. "/a.txt"))
    local names = {}
    for _, e in h7.fs.list(root) do table.insert(names, e.name .. ":" .. e.kind) end
    table.insert(out, "list " .. table.concat(names, ","))
    local ok, e = pcall(h7.fs.write, root .. "/b.txt", "no")
    table.insert(out, "write project " .. (ok and "ok" or e.code))
    ok, e = pcall(h7.exec, "curl", {})
    table.insert(out, "curl " .. (ok and "ok" or e.code))
    ctx.notice(table.concat(out, "\n"))
end)

local ticks = 0
local timer = h7.every(100, function() ticks += 1 end)
h7.after(50, function() ticks += 100 end)
h7.command("ticks", function(_, ctx) ctx.notice(tostring(ticks)) end)
h7.command("stop-ticks", function(_, ctx) timer:cancel() timer:cancel() ctx.notice("stopped") end)
```

- [ ] **Step 1: Failing unit tests**

`api/system.rs` (a `TestState` with grants and a link):

```rust
// fs_round_trip_inside_data: write then read then list then exists in {data}; a write over FS_MAX_BYTES raises limit.
// fs_outside_grants_is_denied: read of a temp file outside every root -> permission_denied; the file is untouched.
// exec_runs_a_granted_program: exec("git", {"--version"}) -> code 0, stdout starts with "git version".
// exec_refuses_ungranted_and_bad_options: "curl" -> permission_denied; args = "x" -> invalid_argument;
//   timeout = 0 -> invalid_argument; cwd that does not exist -> not_found.
// exec_is_killed_with_the_budget: a command handler with a 300 ms budget runs exec of the `echo_lines`
//   example (its path given through test_globals, granted by absolute path) with stdin "spawn-child\n" and a
//   10 s timeout; the handler is cut at the budget; the child pid (the example prints it first) is gone within 3 s.
//   (`h7-server`'s test helpers are `#[cfg(test)]` and invisible to `h7-plugin`: `test_util.rs` gains its own
//   `echo_lines()` (builds `cargo build -p h7-server --example echo_lines --message-format=json` once, as
//   `h7_server::backend::testing::example` does) and a small `pid_alive(pid) -> bool` (Unix: `libc::kill(pid, 0)`;
//   Windows: `OpenProcess` + `GetExitCodeProcess`), which needs `libc` / `windows-sys` as target-specific
//   dev-dependencies of `h7-plugin`, both already in the workspace.)
// exec_children_are_limited: 9 concurrent execs of a 1 s sleep (`echo_lines --sleep 1`) -> the 9th raises limit.
```

`instance.rs`:

```rust
// timers_fire_and_cancel: after(20) sets a global; every(100) counts; after 450 ms the count is 4 or 5;
//   cancel stops it; cancel twice is harmless; after(0) and every(50) raise invalid_argument; the 65th live timer raises limit.
// a_raising_timer_counts_faults_and_stops_the_plugin: every(100, function() error("x") end) -> Stopped("disabled after 5 faults: …") within 1.5 s.
// timers_end_with_the_plugin: a timer that increments a counter in an Arc (through test_globals) stops changing it after stop().
// status_changed_calls_the_hook: InstanceConfig.status_dirty counts calls; h7.status_changed() twice -> 2.
```

- [ ] **Step 2: Failing tests in `tests/primitives.rs`**

```rust
#[tokio::test]
async fn git_status_shows_the_branch() {
    let h = Harness::start(&["git-status"]).await;
    let repo = h.git_repo("feature-x");          // git init -b feature-x, one commit, in a temp dir
    let s = h.session_in(&repo).await;
    let segment = h.wait_status(&s, |segments| segments.iter().any(|x| x.plugin == "git-status")).await;
    assert_eq!(segment[0].text, "⎇ feature-x");
    h.git(&repo, &["checkout", "-b", "other"]);
    let segment = h.wait_status(&s, |segments| segments.iter().any(|x| x.text == "⎇ other")).await;
    assert_eq!(segment.len(), 1);
    // A cwd that is not a repository has no segment.
    let plain = h.session().await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(h.status(&plain).await.is_empty());
}

#[tokio::test]
async fn files_and_programs_stay_inside_their_grants() {
    let h = Harness::start(&["files"]).await;
    let project = h.project_dir();
    std::fs::write(project.join("a.txt"), "hello").unwrap();
    let s = h.session_in(&project).await;
    h.run_command(&s, "files", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "exists true\nread hello\nlist .git:dir,a.txt:file\nwrite project permission_denied\ncurl permission_denied");
    assert!(!project.join("b.txt").exists());
}

#[tokio::test]
async fn timers_run_and_stop() {
    let h = Harness::start(&["files"]).await;
    let s = h.session().await;
    tokio::time::sleep(Duration::from_millis(450)).await;
    h.run_command(&s, "ticks", "").await.unwrap();
    // The timers started when the plugin loaded: `after(50)` added 100, `every(100)` ticked at least 3 times.
    let n: u32 = h.last_notice(&s).await.parse().unwrap();
    assert!(n >= 103, "{n}");
    h.run_command(&s, "stop-ticks", "").await.unwrap();
    h.run_command(&s, "ticks", "").await.unwrap();
    let stopped: u32 = h.last_notice(&s).await.parse().unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.run_command(&s, "ticks", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await.parse::<u32>().unwrap(), stopped);
}
```

(`Harness` gains `git_repo(branch)`, `git(dir, args)`, `status(session)` (the last `status.updated` segments seen for it) and `wait_status(session, until)` (up to 3 s). The timer assertions are lower bounds and equalities only, never upper bounds, so a slow CI runner cannot fail them.)

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-plugin system instance && cargo test -p h7-plugin --test primitives`
Expected: FAIL.

- [ ] **Step 4: Implement**

`instance.rs`: move fault counting into

```rust
/// Faults of one plugin, counted by the caller side (hooks, status, topics) and by the
/// plugin thread (timers). Reaching FAULT_LIMIT stops the plugin.
pub(crate) struct FaultCounter {
    count: AtomicU32,
    health: Arc<HealthTx>,
}

impl FaultCounter {
    /// M4's `PluginHandle::note_fault`, moved here unchanged.
    pub(crate) fn fault(&self, plugin: &str, fault: &Fault) {
        if matches!(fault, Fault::Stopped) {
            return;
        }
        let traceback = match fault {
            Fault::Raised { traceback, .. } => traceback.as_str(),
            _ => "",
        };
        tracing::warn!(plugin, fault = %fault, traceback, "plugin fault");
        let count = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        if count >= FAULT_LIMIT {
            self.health.stop(format!("disabled after {FAULT_LIMIT} faults: {fault}"));
        }
    }

    pub(crate) fn count(&self) -> u32 {
        self.count.load(Ordering::Relaxed)
    }
}
```

(`PluginHandle` replaces its `faults: AtomicU32` with `faults: Arc<FaultCounter>` built in `start` over the same `Arc<HealthTx>` and handed to the thread in `ThreadArgs`; `PluginHandle::faults()` returns `self.faults.count()`; M4's `note_fault` call sites call `self.faults.fault(&self.name, &fault)`.) `ApiContext` gains `timers: RefCell<Timers>` (`next_id: u64`, `live: HashMap<u64, tokio::task::AbortHandle>`, `pending: Vec<…>` for timers created during load, started when the registry closes), `faults: Arc<FaultCounter>`, `status_dirty: Option<Arc<dyn Fn() + Send + Sync>>`, `exec_running: Cell<usize>`. The timer task holds the handler `Function` and a weak `Lua` (never a strong one), upgrading it for each call. `api/system.rs` installs `raw.fs_read`, `fs_write`, `fs_list`, `fs_exists`, `exec`, `timer_after`, `timer_every`, `timer_cancel`, `status_changed`; the prelude adds `fs = { … }`, `exec = wrap(raw.exec)`, `after`/`every` returning `handle("cancel", raw.timer_cancel, id)`, `status_changed = wrap(raw.status_changed)`. `status_ctx` gains `cwd`. `manager.rs` gives each instance `status_dirty: Some(Arc::new(move || { status_tx.send_modify(|n| *n += 1); }))` and implements `PluginHost::status_dirty` over that watch.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-plugin` and `cargo test --workspace`
Expected: PASS, including `tests/source_rules.rs` (timers use `spawn_local`, never `std::thread::spawn`; no `RegistryKey`).

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Plugin API: h7.fs and h7.exec under grants, timers, status_changed"
```

---

### Task 13: Settings and `config.toml`

**Files:**
- Create: `crates/h7-server/src/config.rs`, `crates/h7-plugin/src/api/settings.rs`, `crates/h7/src/cmd/config.rs`, `crates/h7-plugin/tests/plugins/configurable/init.luau`
- Modify: `crates/h7-server/{Cargo.toml,src/lib.rs,src/state.rs,src/handlers.rs,src/plugins.rs}`, `crates/h7-plugin/src/{registry.rs,api/mod.rs,instance.rs,manager.rs,prelude.luau}`, `crates/h7/src/{main.rs,cmd/mod.rs}`, `crates/h7-plugin/tests/primitives.rs`
- Test: unit tests in `config.rs` (server), `api/settings.rs`, `cmd/config.rs`; `tests/primitives.rs`; `crates/h7/tests/e2e.rs`

**Interfaces:**
- Consumes: Task 1 (`SettingKind`, `SettingInfo`, `ConfigEntry`, `ConfigListResult`, `ConfigGetParams`, `ConfigSetParams`, `is_setting_key`, `paths::config_file`, `INVALID_SETTING`, `capability::CONFIG`), Task 8 (`SessionActions::setting`, `PluginHost::settings`), Task 9 (`toml` in the workspace).
- Produces: `config::{ConfigStore, ConfigError, parse_setting}`; `ServerState::config()`; handlers `config.list`, `config.get`, `config.set`; capability `config` with a host; `h7.setting(key, spec)` (load time only, at most `MAX_SETTINGS = 32`), `h7.settings.get(key)`; `Loaded.settings: Vec<SettingInfo>`; `h7 config get [key] | set <key> <value> | unset <key>`.

`config.toml` shape and rules (module docs): `[plugins.<plugin>]` tables of `key = value`; values are booleans, numbers or strings. The file is read when first needed and again whenever its modification time changes (hand edits take effect without a restart). A file that does not parse: reads give `None` (defaults apply; logged once per modification time at `warn`), and `set` refuses with `config.toml cannot be read: <error>; fix or remove it` rather than overwriting it. `set` writes the whole file (temp + rename): comments are not kept (README).

- [ ] **Step 1: Failing tests**

`h7-server/src/config.rs`:

```rust
// missing_file_reads_nothing: plugin_value("p", "k") == None; no file is created by reading.
// set_and_get: set_plugin_value("git-status", "interval_ms", Some(json!(500))) then plugin_value -> 500;
//   the file parses as TOML with [plugins.git-status] interval_ms = 500; unset (None) removes the key, and an
//   empty table is removed too.
// hand_edits_are_seen: write the file by hand (sleep 20 ms first so the mtime moves on coarse clocks) -> new value read.
// a_corrupt_file_is_not_overwritten: "[[[" -> reads None; set -> Err(Corrupt) and the file still holds "[[[".
// parse_setting_by_kind: Boolean "true"/"false" (else error "expected true or false"); Number "2.5" -> 2.5,
//   "x" -> error; Enum with values [a, b]: "b" ok, "c" -> "expected one of: a, b"; String any text.
```

`api/settings.rs`:

```rust
// declare_and_read: h7.setting("interval_ms", { type = "number", default = 200, description = "refresh" });
//   h7.settings.get("interval_ms") -> 200 with the stub's setting() None; -> 500 when the stub returns 500.
// bad_declarations: bad key "Interval", unknown type "color", default of the wrong type, enum without values,
//   enum default not in values, a second declaration of the same key, the 33rd setting -> invalid_argument / limit;
//   h7.setting after load -> invalid_argument "h7.setting can only be called while the plugin loads".
// undeclared_get: h7.settings.get("nope") -> invalid_argument.
// a_stored_value_of_the_wrong_type_reads_as_the_default: the stub returns "fast" for a number -> the default, and a warn is logged.
```

`tests/primitives.rs` with `configurable/init.luau`:

```lua
-- Test-only: declares settings and reads them live.
h7.setting("greeting", { type = "string", default = "hello", description = "What /greet says" })
h7.setting("loud", { type = "boolean", default = false })
h7.setting("level", { type = "enum", values = { "low", "high" }, default = "low" })
h7.command("greet", function(_, ctx)
    local text = h7.settings.get("greeting")
    if h7.settings.get("loud") then text = string.upper(text) end
    ctx.notice(text .. " " .. h7.settings.get("level"))
end)
```

```rust
#[tokio::test]
async fn settings_come_from_config_and_change_live() {
    let h = Harness::start(&["configurable"]).await;
    let s = h.session().await;
    h.run_command(&s, "greet", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "hello low");
    let list: ConfigListResult = h.request(method::CONFIG_LIST, json!({})).await.unwrap();
    assert_eq!(list.entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
               ["plugins.configurable.greeting", "plugins.configurable.level", "plugins.configurable.loud"]);
    h.request::<Empty>(method::CONFIG_SET, json!({"key": "plugins.configurable.loud", "value": "true"})).await.unwrap();
    h.request::<Empty>(method::CONFIG_SET, json!({"key": "plugins.configurable.level", "value": "high"})).await.unwrap();
    h.run_command(&s, "greet", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "HELLO high");
    let error = h.request::<Empty>(method::CONFIG_SET, json!({"key": "plugins.configurable.level", "value": "max"})).await.unwrap_err();
    assert_eq!((error.code, error.message.as_str()), (code::INVALID_SETTING, "plugins.configurable.level: expected one of: low, high"));
    let error = h.request::<ConfigEntry>(method::CONFIG_GET, json!({"key": "plugins.nope.x"})).await.unwrap_err();
    assert_eq!(error.code, code::INVALID_SETTING);
    let entry: ConfigEntry = h.request(method::CONFIG_GET, json!({"key": "plugins.configurable.loud"})).await.unwrap();
    assert_eq!((entry.value, entry.is_set), (json!(true), true));
    h.request::<Empty>(method::CONFIG_SET, json!({"key": "plugins.configurable.loud"})).await.unwrap();
    let entry: ConfigEntry = h.request(method::CONFIG_GET, json!({"key": "plugins.configurable.loud"})).await.unwrap();
    assert_eq!((entry.value, entry.is_set), (json!(false), false));
}
```

(`Harness` gains `request<T: DeserializeOwned>(method, params) -> Result<T, RpcError>`, a plain request on its client.)

`cmd/config.rs` unit test of the printer: `entry_line(&ConfigEntry)` gives `plugins.configurable.loud = true  (default false) — <description>` for a set value and `plugins.configurable.greeting = "hello"  (default)` otherwise. e2e: with `configurable` placed, `h7 config get` lists the three keys; `h7 config set plugins.configurable.loud true` prints `plugins.configurable.loud = true`; `h7 config get plugins.configurable.loud` prints the same line; `<home>/config.toml` contains `[plugins.configurable]` and `loud = true`; `h7 config unset plugins.configurable.loud` prints `plugins.configurable.loud = false  (default)`; `h7 config set plugins.configurable.level max` exits 1 with `expected one of: low, high`.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p h7-server config:: && cargo test -p h7-plugin settings && cargo test -p h7-plugin --test primitives settings && cargo test -p h7 config`
Expected: FAIL.

- [ ] **Step 3: Implement**

`h7-server`: `toml.workspace = true` in `Cargo.toml`; `config.rs` (`ConfigStore { path, cache: Mutex<Cache> }`, `Cache { mtime: Option<SystemTime>, table: Option<toml::Table>, corrupt: Option<String> }`; TOML values convert to JSON with `serde_json::to_value(&toml_value)`; JSON to TOML with `toml::Value::try_from(json)`; `ConfigError::{Corrupt(String), Io(String)}`); `ServerState` holds a `ConfigStore` over `paths::config_file()` (`state.config()`); `ServerActions::setting(plugin, key)` → `state.config().plugin_value(plugin, key)`. Handlers (short, `dispatch`; require a host, else `METHOD_NOT_FOUND`; `hello` adds `CONFIG` with a host): a key is `plugins.<plugin>.<key>`, found in `host.settings()` (else `INVALID_SETTING` `unknown setting <key> (is its plugin loaded?)`); `config.list` → one `ConfigEntry` per declared setting, sorted by key (`value` = stored value if it has the setting's type, else the default; `is_set` = a stored value of the right type exists); `config.get` → that entry; `config.set` → `None` unsets; `Some(text)` → `parse_setting` (`INVALID_SETTING` `<key>: <reason>`) → `set_plugin_value`; returns `Empty`.

`h7-plugin`: `Registry.settings: Vec<SettingInfo>`; `api/settings.rs` installs `raw.setting` (registration rules as the tests) and `raw.settings_get` (the plugin's own declaration gives the default and the type; the stored value via `actions.setting(name, key)` is used only if it has that type); prelude `setting = wrap(raw.setting)`, `settings = { get = wrap(raw.settings_get) }`; `Loaded.settings`; `PluginManager::settings()` concatenates every running plugin's.

`h7`: `Config` subcommand:

```rust
#[derive(Debug, clap::Subcommand)]
pub enum ConfigCommand {
    /// Show one setting, or every setting of the loaded plugins.
    Get { key: Option<String> },
    /// Set a setting in config.toml.
    Set { key: String, value: String },
    /// Remove a setting from config.toml (back to its default).
    Unset { key: String },
}
pub fn run(command: ConfigCommand) -> anyhow::Result<ExitCode>;
pub fn entry_line(entry: &ConfigEntry) -> String;
```

It connects with `cmd::connect(true)`; a server without the `config` capability → `h7: the server runs without plugins (H7_DISABLE_PLUGINS=1?)`, exit 1; an `INVALID_SETTING` error prints `h7: <message>`, exit 1. `main.rs`: `#[command(subcommand)] Config(ConfigCommand)` documented "Read and change settings".

- [ ] **Step 4: Run the tests**

Run: `cargo test --workspace`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates
git commit -m "Settings: config.toml, h7.setting and h7.settings.get, h7 config get/set/unset"
```

---

### Task 14: Declared command arguments, completion and key bindings for plugins

**Files:**
- Create: `crates/h7-plugin/tests/plugins/review/init.luau`
- Modify: `crates/h7-plugin/src/{api/register.rs,registry.rs,instance.rs,manager.rs,limits.rs,api/ctx.rs}`, `crates/h7-server/src/handlers.rs` (trim `Text` arguments), `crates/h7-plugin/tests/primitives.rs`
- Test: unit tests in `api/register.rs`; `tests/primitives.rs`

**Interfaces:**
- Consumes: Task 1 (`ArgSpec`, `ArgKind`, `KeyBinding`, `normalize_key`, `BUILTIN_COMMANDS`), Task 7 (`CommandArgs`, `args::complete`, handler `command.complete` calling `PluginHost::complete`, `PluginHost::keys`).
- Produces: `h7.command(name, { description, args }, fn)` (new) and `h7.command({ name, description, args }, fn)` (M4's table form gains `args`); per-argument `complete = fn(prefix, ctx)`; `fn(args_table, ctx)` for declared commands; `h7.key(key, command, args?)`; `CommandEntry.args`, `CommandEntry.completers: Vec<(String, Function)>`; `Registry.keys`; `Loaded.commands: Vec<CommandInfo>` (with `args`), `Loaded.keys: Vec<KeyBinding>`; `PluginHandle::complete(&self, session_id, command, arg, prefix) -> Vec<String>`; `PluginManager::{keys, complete}`; `limits::{MAX_ARGS = 8, MAX_KEYS = 16, MAX_COMPLETIONS = 100, COMPLETION_BUDGET = 100 ms}`.

Rules: an argument spec is `{ name, type = "string"|"enum"|"session"|"path"|"rest", description?, values?, optional?, complete? }`; `name` matches `is_setting_key`; `enum` needs `values` (non-empty strings); `rest` only last; after an optional argument every one is optional; at most `MAX_ARGS`; `complete` only on `string`/`rest` (others are completed by the core). A plugin command whose name is in `BUILTIN_COMMANDS` is refused (`invalid_argument`, M4's message "h7.command: /model is a built-in command and cannot be replaced", in force since Task 1 extended the list; the new call form goes through the same check) — that is what keeps plugins from shadowing built-ins. The text of a plain (`CommandArgs::Text`) command reaches the plugin trimmed: `command.run` trims it, as the TUI's `parse_command` already does. `h7.key`: `normalize_key` must accept it (`invalid_argument`); the command name must pass `is_command_name`; registration only at load; at most `MAX_KEYS`; a key already bound by an earlier plugin (name order) is skipped and noted in the later one's `detail` (`key ctrl+r is held by <first>`), as M4 does for command names. Bindings to built-in commands are allowed (`h7.key("ctrl+m", "model")`). `complete` runs the arg's `complete(prefix, ctx)` (ctx as a command's) under `COMPLETION_BUDGET`; it returns an array of strings, filtered by the core to those starting with `prefix`, at most `MAX_COMPLETIONS`; a raise, an overrun or a bad return gives an empty list, is logged, and counts no fault (the user asked for it, as for commands).

Test-only plugin `review/init.luau`:

```lua
-- Test-only: declared arguments, completion and a key binding.
h7.command("review", {
    description = "Review a file with a focus",
    args = {
        { name = "file", type = "path", description = "the file to review" },
        { name = "focus", type = "enum", values = { "bugs", "style", "tests" }, optional = true },
        { name = "note", type = "rest", optional = true, complete = function(prefix)
            return { "carefully", "quickly", "please" }
        end },
    },
}, function(args, ctx)
    ctx.notice(args.file .. "|" .. tostring(args.focus) .. "|" .. tostring(args.note))
end)

h7.command("plain", function(args, ctx) ctx.notice("plain:" .. args) end)

h7.key("ctrl+r", "review", "README.md bugs")
h7.key("alt+m", "model")
```

- [ ] **Step 1: Failing unit tests in `register.rs`**

```rust
// declared_args_are_kept: h7.command("review", { description = "d", args = { ... } }, f) -> CommandEntry.args equal to
//   the ArgSpecs (kinds, values, optional) and one completer for "note".
// bad_arg_specs: enum without values; rest not last; required after optional; complete on an enum; 9 args;
//   unknown type "color"; arg name "Bad" -> invalid_argument (limit for 9).
// builtin_names_are_refused: h7.command("model", { description = "x" }, f) and h7.command({ name = "mode", args = {} }, f)
//   -> invalid_argument "is a built-in command and cannot be replaced"; h7.command("remember", f) and
//   h7.command("recall", f) are accepted (not built in).
// keys: h7.key("Ctrl+R", "review", "a b") -> KeyBinding { key: "ctrl+r", command: "review", args: "a b", plugin };
//   h7.key("r", "x") and h7.key("ctrl+r", "Bad Name") -> invalid_argument; the 17th -> limit; after load -> invalid_argument.
```

- [ ] **Step 2: Failing tests in `tests/primitives.rs`**

```rust
#[tokio::test]
async fn declared_arguments_reach_the_plugin_parsed() {
    let h = Harness::start(&["review"]).await;
    let project = h.project_dir();
    let s = h.session_in(&project).await;
    h.run_command(&s, "review", r#"src/a.rs style be "very" careful"#).await.unwrap();
    assert_eq!(h.last_notice(&s).await, format!("{}|style|be \"very\" careful", project.join("src/a.rs").display()));
    h.run_command(&s, "review", "x.rs").await.unwrap();
    assert!(h.last_notice(&s).await.ends_with("x.rs|nil|nil"));
    let error = h.run_command(&s, "review", "x.rs loud").await.unwrap_err();
    assert_eq!(error.message, "usage: /review <file> [focus] [note…] (focus must be one of: bugs, style, tests)");
    h.run_command(&s, "plain", "  a  b ").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "plain:a  b");
}

#[tokio::test]
async fn completion_by_core_and_by_plugin() {
    let h = Harness::start(&["review"]).await;
    let project = h.project_dir();
    std::fs::create_dir(project.join("src")).unwrap();
    let s = h.session_in(&project).await;
    let complete = |args: &'static str| h.complete(&s, "review", args);
    assert_eq!(complete("sr").await, ["src/"]);
    assert_eq!(complete("src/ t").await, ["tests"]);
    assert_eq!(complete("src/ tests q").await, ["quickly"]);
    assert_eq!(complete("src/ tests ").await, ["carefully", "please", "quickly"]);
    // Built-ins complete through the same method.
    assert_eq!(h.complete(&s, "model", "fake-").await, ["fake-1", "fake-2"]);
}

#[tokio::test]
async fn keys_are_listed_and_changes_are_announced() {
    let h = Harness::start(&["review"]).await;
    let list: CommandListResult = h.request(method::COMMAND_LIST, json!({})).await.unwrap();
    assert_eq!(list.keys, [
        KeyBinding { key: "ctrl+r".into(), command: "review".into(), args: "README.md bugs".into(), plugin: "review".into() },
        KeyBinding { key: "alt+m".into(), command: "model".into(), args: String::new(), plugin: "review".into() },
    ]);
    let review = list.commands.iter().find(|c| c.name == "review").unwrap();
    assert_eq!(review.args.len(), 3);
    // A reload announces a change to completion clients.
    h.request::<PluginListResult>(method::PLUGIN_RELOAD, json!({"name": "review"})).await.unwrap();
    h.expect_notification(method::COMMAND_CHANGED, Duration::from_secs(1)).await;
}
```

(`Harness` gains `complete(session, name, args) -> Vec<String>` over `command.complete`, and `expect_notification(method, within)`.)

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-plugin register && cargo test -p h7-plugin --test primitives`
Expected: FAIL.

- [ ] **Step 4: Implement**

`register.rs` `command` (M4 accepts `(name, fn)` and `({ name, description }, fn)`): the three call forms (`(name, fn)`, `(spec_table, fn)`, `(name, opts_table, fn)`) are normalised to `(name, description, args, completers, handler)`; arg tables are read with `raw_get`; completers are kept as `Function`s. `key`: as the rules. `instance.rs`: `Job::Command` carries `CommandArgs`: `Text(s)` calls `fn(s, ctx)` as in M4; `Declared(map)` converts the map with `to_lua` and calls `fn(table, ctx)`. `Job::Complete { session_id, command, arg, prefix, deadline, reply }` finds the completer, calls it with `(prefix, command_ctx(..))`, converts an array of strings, filters by prefix, caps at `MAX_COMPLETIONS`, sorts. `manager.rs`: `Chain` (`Chain::build`) gains `keys: Vec<KeyBinding>` built like commands (first holder wins); `PluginHost::keys` returns them; `complete` finds the command's holder and calls `handle.complete`; `commands()` returns `CommandInfo`s with `args`; `run_command` passes `CommandArgs::Declared` to the holder (Task 7 answered `Failed` for it). The handler side (Task 7) already parses declared arguments and asks the host for `Ask` completions; it now also trims `Text` arguments.

- [ ] **Step 5: Run the tests**

Run: `cargo test --workspace`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Plugin API: declared command arguments with completion, key bindings"
```

---

### Task 15: The TUI: argument completion, key bindings, plugin approvals, new events

**Files:**
- Modify: `crates/h7/src/tui/{app.rs,keys.rs,mod.rs,view.rs,transcript.rs}`, `crates/h7/src/render.rs`, `crates/h7/src/tui/tests.rs`
- Test: unit tests in `app.rs`, `keys.rs`, `view.rs`, `transcript.rs`, `render.rs`; `tui/tests.rs` (real in-process server with a stub plugin host)

**Interfaces:**
- Consumes: Task 1 (`KeyBinding`, `CommandInfo.args`, `CommandComplete*`, `PluginApprovalNeededParams`, `PluginApproveParams`, `PermissionSet::describe`, `normalize_key`, `AgentEvent::{Context, Relay}`, capabilities, `CLIENT_COMMANDS` already used by the TUI), Task 7 (`command.complete`, built-ins listed), Task 9 (`plugin.approve`), Task 8 (`command.changed`); M4's TUI as merged: `app.rs` `Action::Commands(Vec<CommandInfo>)`, `Effect::{ListCommands, RunCommand { session_id, name, args }}`, `App::complete` (Tab on `/prefix`), `App::command_input`, `App::has_capability`, `parse_command`; `keys.rs` `pub fn map(key, mode)`, the private `fn normal(key)` (Ctrl+J/C/D/N/S/W and F1 are taken), `Command::Complete`; `view.rs` `fn help_lines(width, height, commands)` with its "Commands" section; `mod.rs` `Requests::send(&self, effect) -> Answer`, `fn failure(effect, error)`, `fn notified(notification) -> Option<Action>`, and the client made with `cmd::connect_with(true, vec![capability::COMMANDS.into()])`; `tui/tests.rs` `Server::start_with(Some(host))`, the `HelloHost` stub, `Ui::open`, `press`, `ctrl`, `key`.
- Produces:

```rust
// app.rs
pub enum Action { /* … */
    Commands { commands: Vec<CommandInfo>, keys: Vec<KeyBinding> },          // was Commands(Vec<CommandInfo>)
    Completions { input: String, candidates: Vec<String> },
    PluginApprovalNeeded(PluginInfo),
    CommandsChanged,
}
pub enum Effect { /* … */
    Complete { session_id: String, name: String, args: String },
    ApprovePlugin { name: String, permissions: PermissionSet, approved: bool },
    ListPlugins,
}
// keys.rs
Command::Bound(String)    // a key no built-in binding uses, normalised ("ctrl+r"), Normal mode
pub fn key_name(key: &KeyEvent) -> Option<String>;
```

Rules:
- The TUI connects with capabilities `["commands", "completion", "plugin_approvals"]` (`connect_with` in `tui/mod.rs`).
- Tab with input `/name ` + text (a space after a known command): `Effect::Complete { session_id: active, name, args: <text after the first space> }`; the result `Action::Completions` applies only if the input is unchanged: one candidate replaces the last word of the input (plus a trailing space unless it ends with `/`); several replace it with their common prefix and the status line lists them (at most 8, then `…`); none does nothing. M4's Tab on a bare `/prefix` (command names) is unchanged.
- Key bindings: `keys::normal` maps keys that have no built-in meaning (`ctrl+<letter|digit>` other than the built-ins c, d, j, n, s, w; any `alt+…`; `f2`–`f12`) to `Command::Bound(name)`; if `App`'s key list has that key, `Effect::RunCommand { session_id: active, name: command, args }`; a binding to a built-in key never fires (built-ins win) and is shown in help as `(shadowed)`. The help overlay gains a section "Plugin keys": `<key>  /<command> <args>  (<plugin>)`.
- Plugin approvals: on startup (when the server lists `plugin_approvals`) `Effect::ListPlugins`; every `needs_approval` plugin in the answer, and every `plugin.approval_needed` notification, queues an approval prompt. The prompt uses M2's approval bar area: `plugin <name> asks to: <describe lines joined with "; ">   a approve · d deny · Esc later`. `a` → `Effect::ApprovePlugin { approved: true, permissions: <as asked> }`, `d` → `approved: false`; Esc hides it until the next notification for that plugin. The bar never steals keys from a pending tool approval: tool approvals are shown first. A failed approval (`APPROVAL_STALE`) shows its message for 5 s and drops the prompt (the server re-announces the new set).
- `command.changed` → `Effect::ListCommands`.
- Transcript and `render.rs`: `Context { text, from }` is a dim item `⊕ context from <from>: <first line>` (the whole text in the expanded view, as tool output is); `Relay { from, to, hop, text }` is `⇄ <from short id> → <to short id> (hop <n>): <first line of text>`.

- [ ] **Step 1: Failing model tests in `app.rs`**

```rust
// tab_after_a_command_asks_for_completions: commands [review], active "s1", input "/review src/ t", Tab ->
//   [Effect::Complete { session_id: "s1", name: "review", args: "src/ t" }].
// completions_replace_the_last_word: Action::Completions { input: "/review src/ t", candidates: ["tests"] } -> input
//   "/review src/ tests "; ["src/"] for "/review sr" -> "/review src/" (no space after a slash);
//   ["carefully", "careless"] -> "/review x care" and the status lists both; a stale input (changed meanwhile) is left alone.
// a_bound_key_runs_its_command: keys [{ctrl+r -> review "README.md bugs"}], Command::Bound("ctrl+r") ->
//   [Effect::RunCommand { session_id: "s1", name: "review", args: "README.md bugs" }]; an unbound key does nothing.
// plugin_approval_prompt: Action::PluginApprovalNeeded(info with exec ["git"]) -> the bar text
//   "plugin g asks to: run git   a approve · d deny · Esc later"; 'a' -> [Effect::ApprovePlugin { name: "g",
//   permissions: {exec:[git]}, approved: true }] and the bar is gone; with a tool approval pending, the tool's bar shows first.
// commands_changed_refetches: Action::CommandsChanged -> [Effect::ListCommands].
// startup_lists_plugins_when_the_server_can_ask: capabilities with "plugin_approvals" -> effects include ListPlugins.
```

`keys.rs`: `key_name` gives `ctrl+r` for Ctrl+R, `alt+shift+x` for Alt+Shift+X, `f5` for F5, `None` for plain `r`; `normal` maps Ctrl+R to `Bound("ctrl+r")`, keeps Ctrl+N as `NewSession`, maps F1 to `Help`.

`view.rs`: `help_lines` with keys `[ctrl+r -> review, ctrl+n -> notes]` contains `ctrl+r  /review README.md bugs  (review)` and `ctrl+n  /notes  (p) (shadowed)`. `transcript.rs`/`render.rs`: the two new lines above, sanitised like other text.

- [ ] **Step 2: Failing integration test in `tui/tests.rs`**

Against an in-process server (`Server::start_with(Some(host))`) with a stub host (extend `HelloHost` or add a second one beside it) whose `commands()` has `review` with three args, whose `complete` returns `["quickly"]`, whose `keys()` has `ctrl+r`, and whose `list()` has one `needs_approval` plugin `g` (exec git) and `approve` records its call: typing `/review src/ tests q` + Tab shows `/review src/ tests quickly ` in the input; Ctrl+R makes the stub record `run_command review "README.md bugs"`; the approval bar shows `plugin g asks to: run git`, `a` makes the stub record `approve g true`.

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7 tui:: render::`
Expected: FAIL.

- [ ] **Step 4: Implement**

As the rules. `tui/mod.rs`: `Requests::send` handles `Effect::Complete` (`command.complete` → `Action::Completions { input: <the input at the time of the request>, candidates }`), `Effect::ApprovePlugin` (`plugin.approve`), `Effect::ListPlugins` (`plugin.list` → one `Action::PluginApprovalNeeded` per `needs_approval` plugin); `ListCommands` → `Action::Commands { commands, keys }`; `notified` maps `command.changed` → `Action::CommandsChanged` and `plugin.approval_needed` → `Action::PluginApprovalNeeded(params.plugin)`. `failure` messages: `could not complete`, `could not approve plugin <name>: <error>`.

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7
git commit -m "TUI: argument completion, plugin key bindings, plugin approval prompt, context and relay lines"
```

---

### Task 16: Every primitive together, end to end; README; the manual check

**Files:**
- Modify: `crates/h7-plugin/tests/primitives.rs`, `crates/h7-plugin/tests/source_rules.rs`, `crates/h7/tests/e2e.rs`, `README.md`, `crates/h7-server/src/backend/claude.rs` (module docs, after Step 6)
- Create: `crates/h7-plugin/tests/plugins/README.md`, `crates/h7-plugin/tests/not_shipped.rs`

**Interfaces:**
- Consumes: everything above.
- Produces: the proof that each §9.1 primitive works against the fake backend; the guarantee that H7 ships no plugin; the README section; the manual record for Claude.

- [ ] **Step 1: The plugins directory says what it is**

`crates/h7-plugin/tests/plugins/README.md`:

```markdown
# Test-only plugins

Fixtures for the plugin API tests (`tests/primitives.rs`). H7 does not ship,
install or embed any of them: each test copies the ones it needs into a
temporary H7 home. They double as small examples of the API.
```

- [ ] **Step 2: Failing guard and coverage tests**

`crates/h7-plugin/tests/not_shipped.rs`:

```rust
//! H7 ships no plugins (owner decision, M5). Nothing outside the tests may name the test plugins
//! or embed plugin sources.

#[test]
fn no_plugin_source_is_embedded_or_installed() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for crate_dir in ["crates/h7/src", "crates/h7-server/src", "crates/h7-plugin/src", "crates/h7-protocol/src", "crates/h7-client/src"] {
        for file in rust_files(&std::path::Path::new(root).join(crate_dir)) {
            let text = std::fs::read_to_string(&file).unwrap();
            // Backends embed their recorded JSON fixtures in tests (`include_str!("../../tests/fixtures/…")`);
            // only Luau sources matter here. The sandbox's prelude is the one embedded Luau file.
            let luau = text
                .match_indices("include_str!(")
                .filter(|(at, _)| text[*at..].lines().next().is_some_and(|line| line.contains(".luau\")")))
                .count();
            let allowed = file.ends_with("prelude.rs") && text.contains("include_str!(\"prelude.luau\")");
            assert!(luau == 0 || (allowed && luau == 1), "{}: embeds Luau source", file.display());
            for needle in ["tests/plugins", "examples/plugins"] {
                assert!(!text.contains(needle), "{}: names {needle}", file.display());
            }
        }
    }
    assert!(!std::path::Path::new(root).join("examples/plugins").exists(), "examples/plugins must not exist: H7 ships no plugins");
}

fn rust_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() { out.extend(rust_files(&path)); } else if path.extension().is_some_and(|e| e == "rs") { out.push(path); }
    }
    out
}
```

M4's example plugins `redact`, `notes` and `auto-read` were merged as test fixtures already: they live in `crates/h7-plugin/tests/plugins/`, `tests/examples.rs` installs them from there (`FIXTURES`), and `crates/h7/tests/e2e.rs` copies them by hand from the same place; `examples/plugins/` does not exist. Nothing moves: the guard pins that state. The prelude is embedded exactly once, by `crates/h7-plugin/src/prelude.rs` (`include_str!("prelude.luau")`), which is the allowance above.

`tests/primitives.rs`, one test that loads every test-only plugin at once and checks they coexist:

```rust
#[tokio::test]
async fn every_test_plugin_loads_together() {
    let names = ["ask", "configurable", "files", "git-status", "looper", "memory-watch", "notes-memory", "observer", "review",
                 "redact", "notes", "auto-read"];
    let h = Harness::start(&names).await;
    let list: PluginListResult = h.request(method::PLUGIN_LIST, json!({})).await.unwrap();
    for info in &list.plugins {
        assert_eq!(info.state, PluginState::Loaded, "{info:?}");
    }
    let mut sorted = names.to_vec();
    sorted.sort();
    assert_eq!(list.plugins.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), sorted);
    // Built-ins come first and no plugin took one of their names.
    let commands: CommandListResult = h.request(method::COMMAND_LIST, json!({})).await.unwrap();
    assert_eq!(commands.commands[..2].iter().map(|c| (c.name.as_str(), c.plugin.as_str())).collect::<Vec<_>>(), [("model", "h7"), ("mode", "h7")]);
    let s = h.session().await;
    let events = h.turn(&s, "hello").await;
    assert!(matches!(events.last(), Some(AgentEvent::TurnCompleted { is_error: false, .. })));
}

#[tokio::test]
async fn an_unapproved_plugin_runs_nothing() {
    // Harness::start_unapproved(&["files"]): plugins.json without the approval.
    // plugin.list shows files needs_approval with permissions; command.list has no /files; its timers never tick
    // (after 300 ms, approve it: /ticks then reports a small number, counted from the approval, not from the start).
}
```

Write the second in full.

- [ ] **Step 3: Run them to see them fail, then pass**

Run: `cargo test -p h7-plugin --test not_shipped --test primitives`
Expected: `not_shipped` passes at once (it guards what is already true); `every_test_plugin_loads_together` and `an_unapproved_plugin_runs_nothing` fail until written in full, then pass.

- [ ] **Step 4: e2e with the real binary**

`crates/h7/tests/e2e.rs` covers the CLI surface (slash commands are the TUI's; the built-ins are covered through the protocol in Task 7's `tests/server.rs` test): copy `observer` and `configurable` from `crates/h7-plugin/tests/plugins/` into the test home (the file's `FIXTURES` constant and its copy helper, as `the_three_example_plugins_end_to_end` does; every command through the `h7(home)` helper); `h7 plugin list` shows `observer  needs_approval` with `asks to: read sessions and their history` and `configurable  loaded`; `h7 plugin approve observer --yes` prints `approved observer (loaded)`; `h7 config get` lists the three `plugins.configurable.*` keys; `h7 run --backend fake "hello"` still prints `echo: hello`; with `H7_DISABLE_PLUGINS=1` on every command, `h7 config get` exits 1 with `the server runs without plugins`.

- [ ] **Step 5: README**

Update the "Plugins" section where it says what a plugin cannot do ("In this version a plugin has no file, process or network access": now file and process access exist under `plugin.toml` grants; network still does not), and add "What changed in milestone 5" after the "What changed in milestone 3" section (the README has no milestone 4 section; its plugin changes are described in "Plugins"):
- H7 ships no plugins; the plugin API is complete enough to write them (link to `crates/h7-plugin/tests/plugins/` as examples, saying they are test fixtures, not installed).
- Built-in commands `/model` and `/mode`, with what they do; plugins cannot take these names. H7 has no memory, ask or status plugins of its own; the test fixtures show how to write them.
- Permissions: `plugin.toml` (the file format block from Shared contracts), the approval prompt in the TUI and `h7 plugin approve <name>` / `deny`; a changed list asks again; calls outside the grant raise `permission_denied`.
- The API table of Shared contracts ("Plugin API (Luau), additions"), each with one short example taken from the test plugins.
- Memory: scopes, project = nearest `.git` ancestor, limits, files under `<home>/memory/`, session scope deleted on exit.
- Cross-agent messages: `h7.sessions.send(to, text, { from = id })`, recorded as `relay` in both logs, at most 4 hops, a user message resets the count; sends without `from` are rate-limited (120 per minute per plugin) and start at hop 0.
- Settings: `config.toml` `[plugins.<name>]`, `h7 config get|set|unset`; `set` rewrites the file without its comments.
- `h7.exec`: tree-killed on timeout, budget or plugin stop; output capped at 1 MiB per stream.
- Files list gains `config.toml`, `memory/`, `plugin-data/`; "Current limits": no network API; path grants are prefixes, not globs; no plugin UI beyond commands, segments and keys (M8).

- [ ] **Step 6 (manual, the real Claude CLI, at most five runs)**

Debug build (`target/debug/h7`, never a release binary), run from a scratch directory under the worktree's `.superpowers/sdd/scratch/`, with an isolated `H7_HOME` inside it, the `ask` and `observer` test plugins copied in and approved. Never pass `bypassPermissions` or any skip-permissions flag. Stop the server afterwards with `h7 server stop` (same binary, same `H7_HOME`). If the real CLI is unavailable or refuses, mark this step BLOCKED in the report and go on; a check that cannot finish within the five runs is recorded as not run, not as a failure:
1. In the TUI, `/model haiku` then a one-line prompt: the reply comes; `h7 ls` shows model `haiku`. Record what the CLI answered to `set_model` (the `control_response` in the log).
2. `/mode plan` then "create a file x.txt": the agent plans instead of writing. Record the `control_response` to `set_permission_mode`.
3. Start with `--permission-mode dontAsk` (a mode that never prompts, without bypassing anything: what no rule allows is denied), then `/mode default`, then "create a file y.txt": an approval is asked (the stdio prompt tool is always passed).
4. With the `notes-memory` test plugin copied in and approved: `/remember we use tabs`, then `/recall`, then "what do we use for indentation?": the answer uses the note (a `context` line from `notes-memory` is shown before the message).
5. "Use the ask_agent tool to ask another agent what 2+2 is, then tell me its answer": an approval for `mcp__h7__ask_agent`; after approving, the helper session appears in `h7 ls`, answers, is closed; `relay` lines show in both transcripts.

Write what was observed (protocol answers, any difference from the assumed request shapes) into the "Model and mode" section of `claude.rs`'s module docs. If the CLI rejects `set_model` or `set_permission_mode`, or prompts do not arrive after `dontAsk` → `default`, stop and report BLOCKED with the evidence rather than working around it.

- [ ] **Step 7: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add -A crates README.md
git commit -m "M5: test-only plugins prove every primitive; no plugin is shipped; README"
```

Confirm the CI run is green on ubuntu, windows and macos.

---

## Task order and parallelism

| Wave | Tasks | Why they do not collide |
|---|---|---|
| 1 | 1 | protocol types every later task uses |
| 2 | 2 | `backend/*` (`process.rs` codec, claude, codex, fake) + `session.rs` switch code and the `follow` helper |
| 3 | 3 ‖ 6 | `session.rs` queue and dispatch ‖ `tree.rs`, `exec.rs`, `backend/testing.rs`, `process.rs` tests (6 after 2: both touch `process.rs`) |
| 4 | 4 | `session.rs` create/wait/history, `project.rs`, alone |
| 5 | 5 | `memory.rs`, `bus.rs`, `session.rs` manager fields |
| 6 | 7 | `args.rs`, `commands.rs`, handlers, every `PluginHost::run_command` |
| 7 | 8 | `plugins.rs`, `state.rs`, handlers, bridge, every `PluginHost::call_tool` |
| 8 | 9 | `h7-plugin` manager, permissions, CLI |
| 9 | 10 → 11 → 12 → 13 → 14 | all extend the same `h7-plugin` files (`api/mod.rs`, `instance.rs`, prelude): run one after another |
| 10 | 15 | `crates/h7/src/tui/*` (can start after 9 if 13/14's protocol is stubbed; simplest after 14) |
| 11 | 16 | everything |

Dependencies: 1 —; 2 ← 1; 3 ← 2; 4 ← 3; 5 ← 1, 4 (`project_root` in its session test; both edit `session.rs`); 6 ← 2 (both edit `process.rs`); 7 ← 2, 3, 4, 5; 8 ← 2-7; 9 ← 8; 10 ← 9; 11 ← 10, 5; 12 ← 10, 6; 13 ← 10; 14 ← 7, 10; 15 ← 7, 8, 9, 14; 16 ← all. Tasks 3 and 6 may run in parallel: they share no file.

## Done when

- Every §9.1 primitive works against the fake backend through a test-only plugin in `crates/h7-plugin/tests/plugins/`: permissions and approval (`files`, unapproved), memory and `memory_changed` (`notes-memory`, `memory-watch`), `ctx.attach` (`observer`, `notes-memory`'s `/recall`), the sessions API and `wait` (`ask`, `observer`), relays and the hop limit (`looper`), `fs`/`exec`/timers (`files`, `git-status`), settings (`configurable`), model and mode (`/model`, `/mode`, `observer`), declared arguments, completion and keys (`review`).
- `/model` and `/mode` are the only built-in commands; they are listed first, work without any plugin host, and no plugin can take their names. `/remember` and `/recall` exist only in the test-only `notes-memory` plugin.
- H7 ships no plugin (`tests/not_shipped.rs`); `examples/plugins/` does not exist.
- A plugin with permissions runs nothing until approved; a changed `plugin.toml` asks again; a call outside the grant raises `permission_denied`.
- An M4 client and an M4 plugin (no `plugin.toml`) behave as before; `PROTOCOL_VERSION` is 1.
- All tests pass; CI is green on ubuntu, windows and macos; the manual check (Task 16 Step 6) is recorded.

## Decisions made while planning

1. **No shipped plugins; only `/model` and `/mode` built in** (owner, 2026-12-12). §9.1's `memory`, `ask` and `git-status` are rejected as shipped functionality and exist only as test fixtures, including the `memory` plugin's `/remember` and `/recall` (in `notes-memory`) and its `memory_read` / `memory_write` tools. `/model` and `/mode` (§9.1: "ship as plugin commands") are built into the server's command table. `BUILTIN_COMMANDS` (M4's constant) becomes `help`, `model`, `mode`; `CLIENT_COMMANDS` (`help`) is what a client handles itself. M4's three example plugins were already merged as test fixtures.
2. **`commands` and `completion` are advertised without a plugin host**, because the built-ins exist without one; this changes M4's `hello_advertises_commands_and_plugins_only_with_a_host` expectation (Task 7). Additive for clients.
3. **Approval is asked through the protocol, not by the server itself**: a `plugin.approval_needed` notification (capability `plugin_approvals`) and the `plugin.approve` method, used by the TUI's prompt bar and by `h7 plugin approve <name>` (interactive y/N or `--yes`) / `h7 plugin deny <name>`. `plugin.approve` carries the permission set the user saw; a different current `plugin.toml` is `APPROVAL_STALE`, so the user never approves something they were not shown. There is no install command (M4 has none), so "at install" is "at first load".
4. **Any change of the permission list asks again**, even a narrower one; until approved the plugin does not run at all (no partial grants).
5. **`plugin.toml` rejects unknown keys** and `network = true`; path grants are canonical prefixes with four placeholders (`~`, `{plugin}`, `{data}`, `{project}`), no globs (no glob dependency); `{project}` means the project of any open session; `exec` grants name programs exactly (resolved on PATH at call time) or give absolute paths.
6. **Memory scopes are shared between plugins** (the spec says "shared memory store"); the grant is per scope; a key convention (`<plugin>/…`) avoids clashes. `update` is optimistic (version compare-and-set, 8 retries) so no lock is ever held while plugin code runs.
7. **The session scope is deleted when its session exits**: sessions do not outlive the server, so their scope would be unreachable.
8. **`memory_changed` is a server topic beside the per-session bus** (`bus::Topics`), delivered to plugins only, not recorded, not sent to clients; hooking it needs some memory grant.
9. **`Relay` carries the text too** (`{ from, to, hop, text }`; the spec lists `from, to, hop`): without it the sender's log would not say what was sent. The hop of a message is the sender's current (or last delivered) turn's hop plus one; a user's message resets it to 0. Sends without `from` are plain messages at hop 0, rate-limited per plugin; that, and not the hop count, is what bounds a plugin that deliberately omits `from`.
10. **The session id is chosen before the backend is spawned** (reserved in the session list) so the MCP bridge of that session can tell the server which session a tool call comes from (`H7_SESSION`, `ToolCallParams.session_id`). Tools get a `ctx` like commands; M4's one-argument tools are unaffected.
11. **Context is recorded at delivery**, right before the `UserMessage` it joins, as `Context` events that bypass the bus; the recorded `UserMessage` keeps the user's own text; the agent gets the contexts and the message joined by blank lines.
12. **Model and mode lists are static data in `BackendInfo`** (`&'static [&'static str]`, so `BackendInfo` stays `Copy`); Claude: `sonnet`, `opus`, `haiku`; `default`, `acceptEdits`, `plan`, `bypassPermissions`. A switch is recorded as a `Notice` and updates `SessionInfo.model` / `.mode`.
13. **Claude always gets `--permission-prompt-tool stdio`**, in every mode, so a session switched out of a never-prompting mode (`bypassPermissions`, `dontAsk`) still routes prompts to H7 (checked by hand in Task 16 Step 6 with `dontAsk`; the manual check never uses `bypassPermissions`).
14. **Settings are plugin-declared only** in M5 (`plugins.<name>.<key>`); `config.*` methods and `h7 config` validate against the declarations, so a typo is an error, not a silent new key. `toml` is the one new dependency; `set` rewrites the file without comments.
15. **Timers and topic hooks count faults; completion callbacks do not** (they answer a user's keypress, like commands).
16. **`h7.exec` runs on the server runtime under `AbortOnDrop`**, so the job's budget, a plugin stop and a poisoned state all kill the process tree through the same drop path; output is capped per stream and the rest drained.
17. **Key bindings are synced through `command.list`** (`keys`) and refreshed on `command.changed`; built-in TUI keys always win, a shadowed binding is shown as such in help.
