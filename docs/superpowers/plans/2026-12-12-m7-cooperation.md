# M7 — Cooperation Building Blocks Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Plugins can make agents cooperate without a new H7 build: sessions carry labels (a role among them) that the core stores and shows, plugins run long work as cancellable background tasks, and H7's embedded Luau standard library adds `h7.workflow` (steps in order or in parallel over the sessions API, with cancellation) and `h7.mailbox` (inboxes over the memory store); the test-only example `review-loop` proves them together against the fake backend.

**Architecture:** The spec's split holds: mechanism, storage, delivery and security in core; behaviour and policy in plugins (§9). Three mechanisms are added in Rust because plugins cannot build them well alone: session labels (state the server owns, shown by windows), `h7.task` (work that outlives a command's 10 s budget, runs beside other work on the plugin thread, and ends with structured cancellation), and the loader of the standard library. The runner and the mailbox are Luau library code embedded in the binary as the chunks `@h7/workflow` and `@h7/mailbox`, loaded into every plugin state as `h7.workflow` and `h7.mailbox`; they register nothing, hold no grant and run with the grants of the plugin that calls them. H7 still ships no plugin: `coop-lab` and `review-loop` live under `crates/h7-plugin/tests/plugins/`.

**Tech Stack:** Rust 2024, tokio (`spawn_local`, `AbortHandle`, `watch`), serde/serde_json, async-trait, `mlua ~0.12.3` (`luau`, `async`, `serde`), `futures-util` (already a dependency of `h7-plugin`), ratatui for the switcher.

Spec: `docs/superpowers/specs/2026-12-12-h7-simple-architecture.md` §2 (the four rules, binding), §9 and §9.3. The M1/M2 contracts and the plans of M3 (`docs/superpowers/plans/2026-12-12-m3-shared-language.md`), M4 (`docs/superpowers/plans/2026-12-12-m4-plugins.md`) and M5 (`docs/superpowers/plans/2026-12-12-m5-core-primitives.md`) stay binding except where this plan changes them; where a plan and the merged code differ, the code wins (see "Interfaces consumed"). M6 (Codex) is not needed: nothing here names a backend.

## Global Constraints

- Rust edition 2024. `thiserror` for library errors; `anyhow` only in the `h7` binary and in `h7-server`'s top-level `run`.
- `mlua = { version = "~0.12.3", features = ["luau", "async", "serde"] }`, a dependency of `h7-plugin` only. Never `send`, `luau-jit` or `vendored`. `h7-server` never links `mlua` or `h7-plugin`.
- No new dependencies. Everything here uses what the workspace has after M5 (`tokio`, `futures-util`, `serde_json`, `toml`).
- No `unwrap()`/`expect()` outside tests, except on values proven infallible with a comment saying why.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass at the end of every task. CI: ubuntu-latest, windows-latest, macos-latest. No platform-only code without a `cfg` twin.
- `PROTOCOL_VERSION` stays 1. Protocol changes are additive behind capabilities or as optional fields (`#[serde(default)]`, skipped when empty). The one protocol change here, `SessionInfo.labels`, is an optional field: an M2-M5 client ignores it and works unchanged.
- Tests never run the real `claude` CLI. Only Task 7 Step 6 does, by hand, at most three runs. No new recorded fixture; if one is ever added it is sanitised: absolute paths → `REDACTED_PATH`, ids and keys → `REDACTED`, emails → `REDACTED_EMAIL`; fake keys use the prefix `sk-test-`.
- Tests always set `H7_HOME` to a temp dir (`TempHome` in-process, the `h7(home)` helper in `crates/h7/tests/e2e.rs`).
- **H7 ships no plugins.** Every API here is proven by test-only plugins under `crates/h7-plugin/tests/plugins/`, never installed, copied into a home by H7, or embedded in the binary. The standard library (`crates/h7-plugin/src/std/*.luau`) is library code, not a plugin: it is embedded, registers nothing (no `h7.on`, `h7.command`, `h7.tool`, `h7.status`, `h7.key`, `h7.setting`) and has no grant of its own. `tests/not_shipped.rs` enforces both.
- Every Luau state is made by `h7_plugin::sandbox::build`; plugin Luau runs only on plugin threads; host functions only via `api::host_fn` / `api::host_async_fn` / `api::host_async_reply`; plugin functions only via `prelude::invoke`. No Rust closure in a state captures a strong `Lua`; no `RefCell` borrow is held across a call into Luau; the host holds `mlua::Function`/`Value` handles, never `RegistryKey` (M4's `tests/source_rules.rs` stays green).
- Rule 2: nothing outside `crates/h7-server/src/backend/` knows which agent runs. The workflow runner and the mailbox name no backend; `review-loop` uses the backend of the session it was started from.
- Rule 3: label changes are session metadata, not events; nothing new passes through or bypasses the bus. Relays made by workflows are M5 relays (recorded in both logs, at most 4 hops).
- Rule 4: every new `h7.*` call is checked against the calling plugin's grants in Rust before it does anything (`h7.sessions.label` needs `sessions = "drive"`); library code gets no grant of its own; tasks run inside the plugin's sandbox, under its memory limit and its thread, and end when it stops.
- TDD: failing test, see it fail, implement, see it pass, commit. One commit per task minimum, on branch `m7-cooperation`. Commit messages are plain: no `Co-Authored-By`, no tool or assistant attribution lines. Do not push.
- Debug builds only. A C++17 compiler is needed for Luau.

## Interfaces consumed

M7 starts from `main` with M3, M4 and M5 merged. The names below were checked against the code at `e6598fb` (M5 complete except its last test-and-docs task, which adds `tests/not_shipped.rs`, `Harness::start_unapproved` / `start_with` and `every_test_plugin_loads_together` to `tests/primitives.rs`). Where the merged code still differs in a name or path, adjust the `use` lines and call sites, not the design.

### From M3

- `h7_protocol::event::{AgentEvent, NoticeLevel}`; `AgentEvent::{Notice { level, text }, TurnCompleted { is_error, .. }, UserMessage { text, turn }}`.

### From M4

- Protocol: `h7_protocol::plugin::{PluginState, PluginListResult, CommandListResult, BUILTIN_COMMANDS}` (`["help", "model", "mode"]`), `methods::method::{PLUGIN_LIST, COMMAND_LIST, SESSION_LIST}`.
- `h7_server::plugins::{SessionActions, PluginHost}` (`SessionActions` is an `#[async_trait]` trait; `ServerActions(WeakState)` is `pub(crate)` and its `state()` helper returns `Result<ServerState, SessionError>`, `ShuttingDown` when gone); `state::WeakState`.
- `h7-plugin`: `api::{ApiContext, host_fn, host_async_fn, host_async_reply, install}` (`host_fn`'s closure gets `&Lua`; `host_async_fn`'s gets an owned `Lua`; `host_async_reply`'s gets `&Lua` and returns a future of `Result<R, HostError>`); `prelude::{Prelude { h7, invoke, wrap, memory_for }, invoke, reply}` (`invoke(lua: &Lua, gate: &Arc<Gate>, shim: &Function, f: &Function, args, deadline: Instant) -> Result<MultiValue, HandlerError>`, resuming a latched panic); the prelude's `wrap` and `handle(method, remove, id)`; `sandbox::{build, load_text(lua, bytes, chunk_name), install_require}`; `gate::Gate` (`Gate::of(lua) -> Option<Arc<Gate>>`, `pub(crate)`); `error::{ErrorCode, HostError, HandlerError { Raised { code, message, traceback }, Budget, Memory, Poisoned }}`; `link::{SessionLink { runtime, actions }, AbortOnDrop}`; `registry::Registry { open, .. }`; `instance::{PluginHandle, InstanceConfig { .., test_globals: Option<fn(&Lua) -> mlua::Result<()>> }, Budgets, FaultCounter, panic_reason}`; `limits::COMMAND_BUDGET` (10 s); `test_util::{on_plugin_thread, runtime, RecordingActions, SECOND, TestState { lua, gate, shim, wrap, memory_for, registry, .. }, TestState::{new, with, with_parts(grants, link), run, call, function, open_registry, close_registry}}` (`Registry::default()` is closed, so a plain `TestState::new()` is past its load).
- The job model: one plugin thread, one `LocalSet`; every job is a `spawn_local` task; jobs interleave at awaits and at the gate's time slices; dropping a job's future drops its `invoke` and aborts its server-side work through `AbortOnDrop`. Plugin-made coroutines do not exist (the sandbox removes `coroutine.create/wrap/resume/…`), so concurrency inside one plugin is only ever separate local tasks.
- The sandbox's `require` resolves only inside the plugin's directory and refuses names with `..`, `:`, NUL or a leading slash.

### From M5

- `h7_server::session::{SessionManager, SessionError, MAX_HOPS}` (`MAX_HOPS = 4`); `SessionError::{NotFound, Exited, Unsupported, HopLimit, TooLarge, Timeout}`; `SessionManager::{relay, wait, history, list, close}`.
- `h7_server::plugins::CoreError { Session, Memory, Invalid, Unavailable }`; the `SessionActions` methods `create, list, relay, interrupt, close, history, wait, memory, project_root` with default bodies; `ServerActions` implements them over a weak `ServerState`.
- `h7_server::memory::{MemoryStore, Scope, MemoryError}` with `compare_and_set`; per-value size limit (a 70 KiB value raises `limit`).
- `h7-plugin`: `permissions::Grants` with `Grants::sessions(SessionAccess)`; `ApiContext { name, version, dir, log, registry: Rc<RefCell<Registry>>, link: Option<SessionLink>, grants: Rc<Grants>, sends, system: system::SystemState }`; `api::core_host_error(CoreError) -> HostError`; `api/sessions.rs` (`raw.sessions_*`, the create/send rate limiter `rate_check`, and the helpers `on_server(link, |actions| future)`, `no_server()`, `text_arg(&Value, what)`, `whole_number(&Value)`, `options(&Value, call)`, `field(&Option<Table>, name)`); `api/memory.rs`; `api/system.rs` (timers: the prelude's shim is stored by `system::set_shim(&cx, prelude.invoke.clone())` in `api::install`, read in `fire` from `cx.system.timers`; a timer call is wrapped in `catch_unwind` and a panic or `Poisoned` stops the plugin through `cx.system.faults`); `limits::{SESSION_SENDS_PER_MINUTE, WAIT_DEFAULT, UPDATE_RETRIES}`.
- Luau: `h7.sessions.{list, get, history, wait, create, send, interrupt, close}`; a session reaches Luau as the serialised `SessionInfo`; `wait(id, { turn = n, timeout = ms })` returns `{ state, turn, is_error, result }` (`turn`, `is_error`, `result` are nil when the session exited before the turn ended) and caps `timeout` at `WAIT_DEFAULT` (600 s), raising `timeout` when it passes; `send(to, text, { from = id })` is a relay; `h7.memory.{get, set, delete, list, update}` with `(scope, key, …, { session = id }?)`; `update(scope, key, fn, opts?)` retries a compare-and-set up to 8 times and returns the written value; `fn` returning nil deletes.
- `h7.plugin.name`; `h7.sleep(ms)`; `h7.now()` (milliseconds since the epoch, a number).
- `plugin.toml` `[permissions]` with `sessions = "drive"` and `memory = ["project"]`; the test harness approves each test plugin's `plugin.toml`.
- The fake backend: echoes every message (`AssistantText` "echo: <text>", turn result "echo: <text>"); the message `approve` asks for approval and waits, and an interrupt ends that turn in error; models `fake-1`, `fake-2`.
- Tests: `crates/h7-plugin/tests/primitives.rs` with a private `struct Harness` and `Harness::{start, session, session_in, project_dir, turn, run_command (-> Result<(), RpcError>), last_notice, poll_notice, info, sessions, all_events (async), until, settle, request}`; `crates/h7-plugin/tests/not_shipped.rs` (added by M5's last task; it counts `include_str!(…".luau")` per file and allows exactly one, in `prelude.rs`); `crates/h7-plugin/tests/plugins/README.md`; `crates/h7-server/tests/plugin_host.rs` with `StubHost` (`#[derive(Default)]`, `async fn actions()`), `start(Some(stub.clone()))`, `Conn::open().await`, `conn.hello(&[]).await`, `conn.request(method, params) -> Response`, `ok::<T>(response)`, `shutdown(conn, server)`; `crates/h7-plugin/src/test_util.rs` `RecordingActions` (records each call as a line in `calls: Mutex<Vec<String>>`, e.g. `"create fake prompt=None mode=None"`; the ids `missing`, `gone`, `hops`, `slow` fail) and `api/sessions.rs`' test helper `run(access, source) -> (String, Vec<String>)` (runs `source`, which returns one string, against a `RecordingActions`).

### Checked against the merged code (e6598fb)

1. **Built-in commands** are `BUILTIN_COMMANDS = ["help", "model", "mode"]` (owner decision); plugins cannot shadow them. M7's test commands (`review-loop`, `review-stop`, `review-inbox`, `tag`, `wf-*`, `mail-*`) collide with none.
2. **Where the harness lives.** `Harness` is private to `tests/primitives.rs`. Task 2 moves it (with `install`, `WAIT`, `FIXTURES`, the `Events`/`Statuses` aliases and, once M5's last task has landed, `start_with`/`start_unapproved`) into `crates/h7-plugin/tests/support/mod.rs` so a second test file can use it.
3. **Calling a plugin function from a host-spawned local task.** The timers do it: `system::set_shim` stores the prelude's `invoke` in `cx.system.timers`, `fire` reads it there and gets the gate with `Gate::of(&lua)`. Task 4 reuses that store through a new `system::shim(&ApiContext) -> Option<Function>` instead of adding a field, and wraps each call in `catch_unwind` as `fire` does.
4. **`spawn_local` in unit tests.** `test_util::on_plugin_thread` runs on `thread::spawn_plugin_thread`, which drives a `LocalSet`: `spawn_local` works in Task 4's unit tests as it does on a plugin thread.
5. **`ApiContext` literals.** The new `tasks` field is added at every `ApiContext { … }` literal: `src/instance.rs`, `src/test_util.rs`, `src/gate.rs` (a test), `tests/sandbox.rs`, `examples/stack_probe.rs` (`rg "ApiContext \{" crates/h7-plugin`). The last two are outside the crate, so `api::task` is a `pub mod` and `task::Tasks` a `pub` type with private fields (as `system::SystemState` is).
6. **`SessionInfo` literals.** `labels` is added at every `SessionInfo { … }` literal: `crates/h7-protocol/src/methods.rs` (tests), `crates/h7-server/src/session.rs` (`Session::info`), `crates/h7/src/cmd/send.rs` (test), `crates/h7/src/tui/app.rs` (one in non-test code, the placeholder pushed for a session not yet listed, and one in tests), `crates/h7/src/tui/{view,tests}.rs` (tests), `crates/h7-plugin/src/test_util.rs` (`RecordingActions::info`): `rg "SessionInfo \{" crates`.
7. **`h7.sessions.create` options** are read by `raw.sessions_create` with `field(&opts, name)` (raw access); an unknown key is ignored. Task 2 reads `labels` the same way.
8. **`h7.sessions.wait` caps `timeout` at `WAIT_DEFAULT` (600 s).** The runner (Task 6) therefore waits in slices of at most 600 s until the workflow's deadline, retrying on `timeout`.
9. **`SessionManager::list()`** returns `Vec<SessionInfo>` of every session still in memory (exited ones included, up to `max_exited`); `Log` is built in one literal in `Session::new`; `Session::lock()` returns its guard; `SessionManager::get(id)` is `pub(crate)` and fails with `NotFound`.
10. **`SessionError`'s match in `handlers.rs` is exhaustive** (`session_error`, `Unsupported | TooLarge | HopLimit → INVALID_PARAMS`): Task 1 adds `InvalidLabel` there.

## File Structure

```
crates/h7-protocol/src/
  methods.rs                    + SessionInfo.labels; ROLE_LABEL, MAX_LABELS, LABEL_VALUE_CHARS, is_label_key, is_label_value
crates/h7-server/src/
  session.rs                    + Log.labels, LabelChanges, SessionManager::label, SessionError::InvalidLabel
  plugins.rs                    + SessionActions::label (default), ServerActions::label
  handlers.rs                   InvalidLabel -> INVALID_PARAMS (session_error's match is exhaustive)
crates/h7-server/tests/plugin_host.rs   + labels test
crates/h7-plugin/src/
  error.rs                      + ErrorCode::{Cancelled, Failed}
  limits.rs                     + MAX_TASKS, TASK_BUDGET, MAX_TASK_BUDGET, FINALLY_BUDGET, FINISHED_TASKS_KEPT
  api/mod.rs                    pub mod task; ApiContext + tasks; install: task, stdlib; core_host_error + InvalidLabel
  api/system.rs                 + shim(&ApiContext), the timers' stored shim for h7.task
  api/sessions.rs               + raw.sessions_label; create reads `labels`
  api/task.rs        (new)      h7.task: spawn, join, cancel, status, any; structured cancellation; finally
  test_util.rs                  RecordingActions::label
  stdlib.rs          (new)      the embedded standard library: MODULES, install
  std/mailbox.luau   (new)      @h7/mailbox
  std/workflow.luau  (new)      @h7/workflow
  sandbox.rs                    require refuses "@…" names, pointing at h7.workflow / h7.mailbox
  prelude.luau                  + h7.sessions.label, h7.task
  lib.rs                        + mod stdlib
crates/h7-plugin/tests/
  support/mod.rs     (moved)    the Harness from primitives.rs, + wait_notice, wait_session, wait_event
  primitives.rs                 uses support::Harness; every_test_plugin_loads_together lists the M7 plugins
  cooperation.rs     (new)      labels, mailbox, workflow, review-loop
  instance.rs                   + tasks_end_with_the_plugin, require_of_the_standard_library_points_at_h7
  not_shipped.rs                allows the stdlib's include_str!s; the stdlib registers nothing
  plugins/coop-lab/{init.luau,plugin.toml}      (new, test-only)
  plugins/review-loop/{init.luau,plugin.toml}   (new, test-only)
crates/h7/src/tui/view.rs       the switcher shows a session's role
README.md                       "What changed in milestone 7"
```

## Shared contracts

### Protocol (`h7-protocol/src/methods.rs`)

```rust
pub struct SessionInfo {
    // … every M1-M5 field …
    /// Labels plugins gave the session (`role`, `workflow`, …). Absent on the wire when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

/// The label that names a session's role; windows show it.
pub const ROLE_LABEL: &str = "role";
/// Labels one session may carry.
pub const MAX_LABELS: usize = 16;
/// The longest label value, in characters.
pub const LABEL_VALUE_CHARS: usize = 64;
/// `^[a-z][a-z0-9_.-]{0,31}$`.
pub fn is_label_key(key: &str) -> bool;
/// 1 to `LABEL_VALUE_CHARS` characters, none of them a control character.
pub fn is_label_value(value: &str) -> bool;
```

No new method and no new capability: labels are set by plugins and read by every client through `session.list`.

### Core (`h7-server`)

```rust
// session.rs
/// What `label` changes: `Some` sets a label, `None` removes it.
pub type LabelChanges = BTreeMap<String, Option<String>>;
SessionError::InvalidLabel(String)     // #[error("{0}")]
impl SessionManager {
    /// All or nothing. Returns every label of the session after the change.
    pub fn label(&self, id: &str, changes: LabelChanges) -> Result<BTreeMap<String, String>, SessionError>;
}

// plugins.rs, SessionActions (default: Err(CoreError::Unavailable))
fn label(&self, id: &str, changes: LabelChanges) -> Result<BTreeMap<String, String>, CoreError>;
```

### Plugin API (Luau), additions

| Call | Grant | Meaning |
|---|---|---|
| `h7.sessions.label(id, { key = "value", other = false })` | `sessions = "drive"` | Sets string labels, removes `false` ones; returns all the session's labels. All or nothing. |
| `h7.sessions.create({ …, labels = { role = "reviewer" } })` | `sessions = "drive"` | Creates, then labels the new session (labels are checked before anything is created). |
| `h7.task.spawn(fn, { timeout = ms, parent = task, finally = fn(outcome) }?)` | none | Runs `fn(task)` beside the caller as its own job. Returns a task. Not while the plugin loads. |
| `task:join()` | none | Waits; returns the task's value or raises its error (`code` kept; `failed` for a plain string error; `timeout`; `cancelled`; `limit` for out of memory). |
| `task:cancel()` | none | Ends the task and its children now (their running calls are dropped, their server-side work aborted), then runs `finally`. Harmless on a finished task. |
| `task:status()` | none | `"running"`, `"done"`, `"failed"`, `"timeout"` or `"cancelled"`. |
| `h7.task.any({ task, … })` | none | Waits until one has finished; returns it. |
| `h7.workflow.run(spec, input?)` | what the steps use | Starts a workflow as a task; returns `wf` with `wf.id`, `wf.name`, `wf:cancel()`, `wf:wait() -> result`, `wf:status() -> { status, step }`. |
| `h7.workflow.get(id)`, `h7.workflow.list()` | none | This plugin's running workflows. |
| `h7.mailbox.open(name, { scope, session, max }?)` | `memory = [scope]` | A mailbox; `box:post(to, body, { from }?) -> id`, `box:take(to, n?)`, `box:peek(to)`, `box:count(to)`, `box:wait(to, { timeout, poll }?)`. |

Task rules: a task's deadline is its `timeout` (default `TASK_BUDGET`, 30 min; at most `MAX_TASK_BUDGET`, 4 h), never later than its parent's. When a task ends, however it ends, its running children are cancelled first and waited for, then its `finally` runs (budget `FINALLY_BUDGET`, 10 s; a raise is logged, not a fault), then joiners wake. A task that raises or overruns is not a fault (like a command). At most `MAX_TASKS` (64) run at once per plugin. Stopping, reloading or disabling the plugin drops every task without running `finally`. `finally` gets `{ status, value?, error = { code, message }? }`.

Workflow `spec`:

```lua
{
    name = "review-loop",          -- [a-z][a-z0-9_-]*, at most 32 characters
    steps = { step, … },           -- non-empty; names unique among siblings
    timeout = 1800000,             -- ms, optional (default 30 min)
    close_sessions = false,        -- close the sessions cx.session made when the workflow ends
    on_end = function(result) end, -- optional; runs inside the workflow's finally (10 s)
}
-- step:
{ name = "implement", run = function(cx, input) return output end }
{ name = "checks", parallel = { step, … } }   -- output: { [branch name] = branch output }
```

The first step gets `input`; each next step gets the previous step's output; the workflow's output is the last step's. A parallel step runs each branch as a child task with the same input and fails fast: the first branch to fail cancels the others. `cx` is `{ id, name, results = { [path] = output }, session(opts), ask(session, text, opts?), relay(from, to, text, opts?), label(session, labels) }`: `cx.session` is `h7.sessions.create` plus the labels `workflow = cx.id` and `role = opts.role`, and remembers the session; `ask` sends and waits for that turn (raising `failed` if it ended in error), `relay` sends with `{ from = from }` (an M5 relay) and waits. Waits default to the workflow's remaining time. `result` is `{ status, output, error, steps = { { name, status, ms } }, sessions }` where step names are paths (`checks/lint`). When the workflow ends other than `done`, every session it made that is still running is interrupted; with `close_sessions`, all are closed. The id is `<plugin>:<task id>`.

Mailbox: an inbox is the memory key `h7/mailbox/<name>/<to>` in the chosen scope (default `project`, which needs `session`), value `{ next, messages = [ { id, from, body, at } ] }`; `post` and `take` are `h7.memory.update` (atomic against every other writer); ids count up per inbox; a full inbox (`max`, default 100, at most 1000; or the memory store's value limit) raises `limit`; `wait` polls every `poll` ms (default 200) and takes what arrives, raising `timeout` after `timeout` ms (default 60 000). Names match `[a-z0-9][a-z0-9_-]*` (≤ 32); addresses are 1 to 64 of `A-Z a-z 0-9 _ . : -` (session ids, roles).

---

### Task 1: Session labels in the core

**Files:**
- Modify: `crates/h7-protocol/src/methods.rs`, `crates/h7-server/src/session.rs`, `crates/h7-server/src/plugins.rs`, `crates/h7-server/src/handlers.rs`, every `SessionInfo { … }` literal (Check 6)
- Test: unit tests in `methods.rs` and `session.rs`; `crates/h7-server/tests/plugin_host.rs`

**Interfaces:**
- Consumes: M5 `SessionActions`, `CoreError`, `ServerActions`, `SessionManager`.
- Produces: `SessionInfo.labels`; `ROLE_LABEL`, `MAX_LABELS`, `LABEL_VALUE_CHARS`, `is_label_key`, `is_label_value`; `session::LabelChanges`; `SessionError::InvalidLabel(String)`; `SessionManager::label`; `SessionActions::label` (default `Err(CoreError::Unavailable)`), implemented by `ServerActions`.

- [ ] **Step 1: Failing protocol tests** (in `methods.rs` `mod tests`)

```rust
#[test]
fn session_info_labels_are_optional_on_the_wire() {
    // What an M5 server sends: no labels.
    let old = r#"{"id":"s1","backend":"fake","cwd":"/w","state":"idle","created_at_ms":1,"last_seq":0}"#;
    let info: SessionInfo = serde_json::from_str(old).unwrap();
    assert!(info.labels.is_empty());
    assert!(serde_json::to_value(&info).unwrap().get("labels").is_none());
    let mut labelled = info.clone();
    labelled.labels.insert("role".into(), "reviewer".into());
    let json = serde_json::to_value(&labelled).unwrap();
    assert_eq!(json["labels"], serde_json::json!({ "role": "reviewer" }));
    assert_eq!(serde_json::from_value::<SessionInfo>(json).unwrap(), labelled);
}

#[test]
fn label_keys_and_values() {
    let long_key = "k".repeat(32);
    for good in ["role", "workflow", "a", "team.x", "a-b_c9", long_key.as_str()] {
        assert!(is_label_key(good), "{good}");
    }
    let too_long = "k".repeat(33);
    for bad in ["", "Role", "9a", "a b", "a/b", "é", too_long.as_str()] {
        assert!(!is_label_key(bad), "{bad}");
    }
    assert!(is_label_value("reviewer"));
    assert!(is_label_value(&"v".repeat(LABEL_VALUE_CHARS)));
    assert!(is_label_value("review-loop:3"));
    assert!(!is_label_value(""));
    assert!(!is_label_value(&"v".repeat(LABEL_VALUE_CHARS + 1)));
    assert!(!is_label_value("a\nb"));
    assert!(!is_label_value("a\u{7f}"));
}
```

- [ ] **Step 2: Failing core tests** (in `session.rs` `mod tests`, beside M5's relay tests; `manager`, `create`, `params` are the existing helpers)

```rust
    fn changes(pairs: &[(&str, Option<&str>)]) -> LabelChanges {
        pairs.iter().map(|(k, v)| (k.to_string(), v.map(str::to_string))).collect()
    }

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[tokio::test]
    async fn labels_are_set_removed_and_listed() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        let now = sessions.label(&id, changes(&[("role", Some("reviewer")), ("workflow", Some("p:1"))])).unwrap();
        assert_eq!(now, labels(&[("role", "reviewer"), ("workflow", "p:1")]));
        let now = sessions.label(&id, changes(&[("workflow", None), ("role", Some("implementer")), ("absent", None)])).unwrap();
        assert_eq!(now, labels(&[("role", "implementer")]));
        let info = sessions.list().into_iter().find(|i| i.id == id).unwrap();
        assert_eq!(info.labels, now);
    }

    #[tokio::test]
    async fn bad_labels_change_nothing() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        sessions.label(&id, changes(&[("role", Some("a"))])).unwrap();
        let bad_key = sessions.label(&id, changes(&[("role", Some("b")), ("Bad", Some("x"))]));
        assert!(matches!(bad_key, Err(SessionError::InvalidLabel(ref m)) if m.contains("Bad")), "{bad_key:?}");
        let long = "v".repeat(LABEL_VALUE_CHARS + 1);
        assert!(matches!(sessions.label(&id, changes(&[("role", Some(&long))])), Err(SessionError::InvalidLabel(_))));
        let many: Vec<(String, Option<String>)> = (0..MAX_LABELS).map(|i| (format!("k{i}"), Some("v".to_string()))).collect();
        let too_many = sessions.label(&id, many.into_iter().collect());
        assert!(matches!(too_many, Err(SessionError::InvalidLabel(ref m)) if m.contains("at most 16")), "{too_many:?}");
        assert_eq!(sessions.list().into_iter().find(|i| i.id == id).unwrap().labels, labels(&[("role", "a")]));
        assert!(matches!(sessions.label("nope", changes(&[("role", Some("a"))])), Err(SessionError::NotFound(_))));
        sessions.close(&id).await.unwrap();
        assert!(matches!(sessions.label(&id, changes(&[("role", Some("b"))])), Err(SessionError::Exited(_))));
        // An exited session keeps the labels it had.
        assert_eq!(sessions.list().into_iter().find(|i| i.id == id).unwrap().labels, labels(&[("role", "a")]));
    }
```

- [ ] **Step 3: Failing integration test** (in `crates/h7-server/tests/plugin_host.rs`, beside `core_actions_reach_the_sessions`; add `SessionListResult` and `ROLE_LABEL` to the `h7_protocol::methods` import and `LabelChanges` to the `h7_server::session` import)

```rust
#[tokio::test]
async fn plugins_label_sessions_and_clients_see_the_labels() {
    let _home = TempHome::new();
    let stub = Arc::new(StubHost::default());
    let server = start(Some(stub.clone()));
    let mut c = Conn::open().await;
    c.hello(&[]).await;
    let actions = stub.actions().await;
    let params = SessionCreateParams {
        backend: "fake".into(),
        cwd: std::env::temp_dir(),
        prompt: None,
        permission_mode: None,
    };
    let a = actions.create(params).await.unwrap();
    let set: LabelChanges = [("role".to_string(), Some("reviewer".to_string()))].into();
    let now = actions.label(&a, set).unwrap();
    assert_eq!(now.get(ROLE_LABEL).map(String::as_str), Some("reviewer"));
    // Every client sees them through session.list.
    let list: SessionListResult = ok(c.request(method::SESSION_LIST, json!({})).await);
    let info = list.sessions.iter().find(|s| s.id == a).unwrap();
    assert_eq!(info.labels.get("role").map(String::as_str), Some("reviewer"));
    let bad: LabelChanges = [("Bad".to_string(), Some("x".to_string()))].into();
    assert!(matches!(
        actions.label(&a, bad),
        Err(CoreError::Session(SessionError::InvalidLabel(_)))
    ));
    shutdown(c, server).await;
}
```

- [ ] **Step 4: Run them to see them fail**

Run: `cargo test -p h7-protocol label && cargo test -p h7-server label && cargo test -p h7-server --test plugin_host labels`
Expected: FAIL to compile (`no field labels`, `no function is_label_key`, `no method label`).

- [ ] **Step 5: Implement**

`methods.rs` (add `use std::collections::BTreeMap;`):

```rust
/// The label that names a session's role; windows show it.
pub const ROLE_LABEL: &str = "role";
/// Labels one session may carry.
pub const MAX_LABELS: usize = 16;
/// The longest label value, in characters.
pub const LABEL_VALUE_CHARS: usize = 64;

/// `^[a-z][a-z0-9_.-]{0,31}$`: label keys.
pub fn is_label_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some('a'..='z'))
        && key.len() <= 32
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '-'))
}

/// 1 to `LABEL_VALUE_CHARS` characters, none of them a control character.
pub fn is_label_value(value: &str) -> bool {
    let count = value.chars().count();
    (1..=LABEL_VALUE_CHARS).contains(&count) && !value.chars().any(char::is_control)
}
```

and the field on `SessionInfo`:

```rust
    /// Labels plugins gave the session (`role`, `workflow`, …). Absent on the wire when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
```

Every other `SessionInfo { … }` literal gains `labels: BTreeMap::new()` (Check 6).

`session.rs`: the imports become `use std::collections::{BTreeMap, VecDeque};` and `use h7_protocol::methods::{LABEL_VALUE_CHARS, MAX_LABELS, SessionCreateParams, SessionCreateResult, SessionInfo, is_label_key, is_label_value};`. `Log` gains `labels: BTreeMap<String, String>` (`labels: BTreeMap::new()` in the one `Log { … }` literal, in `Session::new`); `Session::info` fills `labels: log.labels.clone()`; `SessionError` gains `#[error("{0}")] InvalidLabel(String)`.

```rust
/// What `label` changes: `Some` sets a label, `None` removes it.
pub type LabelChanges = BTreeMap<String, Option<String>>;

fn check_labels(changes: &LabelChanges) -> Result<(), SessionError> {
    for (key, value) in changes {
        if !is_label_key(key) {
            return Err(SessionError::InvalidLabel(format!("label key '{key}' must match [a-z][a-z0-9_.-]* (at most 32)")));
        }
        if let Some(value) = value
            && !is_label_value(value)
        {
            return Err(SessionError::InvalidLabel(format!(
                "label {key}: a value is 1 to {LABEL_VALUE_CHARS} characters without control characters"
            )));
        }
    }
    Ok(())
}

impl Session {
    fn label(&self, changes: &LabelChanges) -> Result<BTreeMap<String, String>, SessionError> {
        check_labels(changes)?;
        let mut log = self.lock();
        if log.state == SessionState::Exited {
            return Err(SessionError::Exited(self.id.clone()));
        }
        let mut next = log.labels.clone();
        for (key, value) in changes {
            match value {
                Some(value) => next.insert(key.clone(), value.clone()),
                None => next.remove(key),
            };
        }
        if next.len() > MAX_LABELS {
            return Err(SessionError::InvalidLabel(format!("a session has at most {MAX_LABELS} labels")));
        }
        log.labels = next.clone();
        Ok(next)
    }
}

impl SessionManager {
    /// Sets and removes labels of a session, all or nothing; returns all its labels after the change.
    pub fn label(&self, id: &str, changes: LabelChanges) -> Result<BTreeMap<String, String>, SessionError> {
        self.get(id)?.label(&changes)
    }
}
```

Module docs, new section "Labels": labels are metadata the server owns for the session's life; they are not events and are not recorded in the log; an exited session keeps its labels and refuses changes; the core gives no label a meaning except `role`, which windows show.

`handlers.rs`: the match in `session_error` is exhaustive; add `| SessionError::InvalidLabel(_)` to the arm `SessionError::Unsupported(_) | SessionError::TooLarge(_) | SessionError::HopLimit { .. } => code::INVALID_PARAMS`.

`plugins.rs` (imports: `use std::collections::BTreeMap;`, and `LabelChanges` beside `SessionError, WaitFor, WaitOutcome` from `crate::session`), in `trait SessionActions` after `project_root`:

```rust
    /// Sets (`Some`) and removes (`None`) labels of a session, all or nothing;
    /// returns all its labels after the change.
    fn label(&self, _id: &str, _changes: LabelChanges) -> Result<BTreeMap<String, String>, CoreError> {
        Err(CoreError::Unavailable)
    }
```

and in `impl SessionActions for ServerActions`, using its `state()` helper like the other methods:

```rust
    fn label(&self, id: &str, changes: LabelChanges) -> Result<BTreeMap<String, String>, CoreError> {
        Ok(self.state()?.sessions().label(id, changes)?)
    }
```

- [ ] **Step 6: Run the tests**

Run: `cargo test --workspace`
Expected: PASS (every M1-M5 test unchanged apart from the added `labels` field in literals).

- [ ] **Step 7: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates
git commit -m "Sessions: labels owned by the server, a role among them"
```

---

### Task 2: `h7.sessions.label`, labels at create, the shared test harness

**Files:**
- Create: `crates/h7-plugin/tests/support/mod.rs` (moved), `crates/h7-plugin/tests/cooperation.rs`, `crates/h7-plugin/tests/plugins/coop-lab/{init.luau,plugin.toml}`
- Modify: `crates/h7-plugin/src/{api/sessions.rs,api/mod.rs,prelude.luau,test_util.rs}`, `crates/h7-plugin/tests/primitives.rs`
- Test: unit tests in `api/sessions.rs`; `tests/cooperation.rs`

**Interfaces:**
- Consumes: Task 1 (`SessionActions::label`, `LabelChanges`, `SessionError::InvalidLabel`, `is_label_key`, `is_label_value`, `MAX_LABELS`, `LABEL_VALUE_CHARS`); M5 `api/sessions.rs` (`on_server`, `no_server`, `text_arg`, `field`, `options`, `rate_check`, the test helper `run`), `Grants::sessions`, `core_host_error`, `test_util::RecordingActions` (its test double).
- Produces: `h7.sessions.label(id, labels) -> labels`; `h7.sessions.create({ …, labels })`; `api::sessions::label_changes(value: Value, allow_remove: bool) -> Result<LabelChanges, HostError>`; `core_host_error` maps `Session(InvalidLabel)` → `invalid_argument`; `tests/support::Harness` (moved) with `wait_notice(session, until) -> String`, `wait_session(until) -> SessionInfo`, `wait_event(session, until) -> Vec<AgentEvent>`; the test-only plugin `coop-lab` with `/tag`.

- [ ] **Step 1: Move the harness**

`git mv` is not possible for part of a file: cut `struct Harness`, its `impl` (including `Drop`), `fn install`, the constants `WAIT` and `FIXTURES` and the aliases `Events` and `Statuses` out of `tests/primitives.rs` into `tests/support/mod.rs` unchanged, with the `use` lines they need (make the struct, its fields that tests read, its methods and `WAIT` `pub`; start `support/mod.rs` with `#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]`, since each test binary uses only some helpers). `primitives.rs` keeps its tests and `#![allow(…)]` line and gains `mod support;` and `use support::{Harness, WAIT};` (drop the imports only the harness used, or clippy's `unused_imports` fails the build). Run `cargo test -p h7-plugin --test primitives` — PASS, nothing else changed. Then add to `impl Harness` (`Instant`, `Duration`, `AgentEvent` and `SessionInfo` are already imported there):

```rust
    /// The text of the last `Notice` in `session`, once it satisfies `until` (polled every 50 ms, at most 10 s).
    pub async fn wait_notice(&self, session: &str, until: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let last = self.all_events(session).await.into_iter().rev().find_map(|e| match e {
                AgentEvent::Notice { text, .. } => Some(text),
                _ => None,
            });
            if let Some(text) = &last
                && until(text)
            {
                return text.clone();
            }
            assert!(Instant::now() < deadline, "no matching notice in {session} within 10 s; the last was {last:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The first session satisfying `until` (polled every 50 ms, at most 10 s).
    pub async fn wait_session(&self, until: impl Fn(&SessionInfo) -> bool) -> SessionInfo {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(info) = self.sessions().await.into_iter().find(|s| until(s)) {
                return info;
            }
            assert!(Instant::now() < deadline, "no matching session within 10 s: {:?}", self.sessions().await);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Every event of `session` once one of them satisfies `until` (polled every 50 ms, at most 10 s).
    pub async fn wait_event(&self, session: &str, until: impl Fn(&AgentEvent) -> bool) -> Vec<AgentEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let events = self.all_events(session).await;
            if events.iter().any(&until) {
                return events;
            }
            assert!(Instant::now() < deadline, "no matching event in {session} within 10 s: {events:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
```

(The 10 s are a test's patience, not an assertion on speed.)

- [ ] **Step 2: Failing unit tests**

`RecordingActions` (in `src/test_util.rs`) gains a `label` beside its other actions: it records `format!("label {id} {changes:?}")`, refuses the key `refused` with `SessionError::InvalidLabel` (after recording), and answers the changes' `Some` values as the labels:

```rust
    fn label(
        &self,
        id: &str,
        changes: h7_server::session::LabelChanges,
    ) -> Result<std::collections::BTreeMap<String, String>, h7_server::plugins::CoreError> {
        Self::fail(id)?;
        self.note(format!("label {id} {changes:?}"));
        if changes.contains_key("refused") {
            return Err(SessionError::InvalidLabel("bad".into()).into());
        }
        Ok(changes
            .into_iter()
            .filter_map(|(key, value)| value.map(|value| (key, value)))
            .collect())
    }
```

In `api/sessions.rs` `mod tests` (the existing `run(access, source) -> (String, Vec<String>)` helper and `CODES` prelude):

```rust
    #[test]
    fn label_needs_drive_and_goes_to_the_core() {
        let (out, calls) = run(
            SessionAccess::Read,
            r#"local ok, e = pcall(h7.sessions.label, "a", { role = "x" })
               return ok and "ok" or e.code"#,
        );
        assert_eq!(out, "permission_denied");
        assert!(calls.is_empty(), "{calls:?}");
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"local l = h7.sessions.label("a", { role = "x", team = false })
               return l.role .. "," .. tostring(l.team)"#,
        );
        assert_eq!(out, "x,nil");
        assert_eq!(calls, [r#"label a {"role": Some("x"), "team": None}"#]);
    }

    #[test]
    fn label_arguments_are_checked_before_the_core() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local function code(...)
                local ok, e = pcall(h7.sessions.label, ...)
                return ok and "ok" or e.code
            end
            return table.concat({
                code("a", { role = 3 }),
                code("a", { "positional" }),
                code("a", { Bad = "x" }),
                code("a", { role = string.rep("v", 65) }),
                code("a", "role"),
                code(42, { role = "x" }),
                code("a", { refused = "x" }),
            }, " ")"#,
        );
        assert_eq!(out, ["invalid_argument"; 7].join(" "));
        // Only the last one reached the core (which refused it).
        assert_eq!(calls, [r#"label a {"refused": Some("x")}"#]);
    }

    #[test]
    fn create_labels_the_new_session() {
        let (out, calls) = run(
            SessionAccess::Drive,
            r#"
            local id = h7.sessions.create({ backend = "fake", cwd = "/tmp", labels = { role = "worker" } })
            -- `false` is not allowed at create, and a bad label creates nothing.
            local ok, e = pcall(h7.sessions.create, { backend = "fake", cwd = "/tmp", labels = { role = false } })
            return id .. "," .. e.code"#,
        );
        assert_eq!(out, "c1,invalid_argument");
        assert_eq!(
            calls,
            [
                "create fake prompt=None mode=None",
                r#"label c1 {"role": Some("worker")}"#
            ]
        );
    }
```

Extend `sessions_need_their_grant` too: add `code(s.label, "a", { role = "x" })` to its list (denied under `None` and `Read`, `ok` under `Drive`; the expected strings and the recorded calls of the `Read` run change accordingly).

- [ ] **Step 3: Failing end-to-end test**

`crates/h7-plugin/tests/plugins/coop-lab/plugin.toml`:

```toml
[plugin]
description = "Test-only: drives h7.task, h7.workflow, h7.mailbox and session labels"

[permissions]
sessions = "drive"
memory = ["project"]
```

`crates/h7-plugin/tests/plugins/coop-lab/init.luau` (Tasks 5 and 6 add to it):

```lua
-- Test-only (M7): cooperation building blocks. H7 does not ship or install it.

h7.command("tag", function(role, ctx)
    local labels = h7.sessions.label(ctx.session, { role = role, team = "lab" })
    local after = h7.sessions.label(ctx.session, { team = false })
    ctx.notice(labels.role .. " " .. labels.team .. " " .. tostring(after.team))
end)
```

`crates/h7-plugin/tests/cooperation.rs`:

```rust
//! M7: labels, tasks, the mailbox, workflows and the review-loop example, against the fake backend.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use support::Harness;

#[tokio::test]
async fn a_plugin_labels_its_session_and_clients_see_the_role() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "tag", "reviewer").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "reviewer lab nil");
    let info = h.info(&s).await;
    assert_eq!(info.labels.get("role").map(String::as_str), Some("reviewer"));
    assert!(!info.labels.contains_key("team"));
    let error = h.run_command(&s, "tag", "").await.unwrap_err();
    assert!(error.message.contains("label role"), "{}", error.message);
}
```

- [ ] **Step 4: Run them to see them fail**

Run: `cargo test -p h7-plugin --lib sessions && cargo test -p h7-plugin --test cooperation`
Expected: FAIL (`h7.sessions.label` is nil).

- [ ] **Step 5: Implement**

`api/sessions.rs`:

```rust
/// A Luau table of labels: string keys; a string value sets, `false` removes (only if `allow_remove`).
/// Checked here too, so that a bad label fails before anything happens (e.g. before a create).
pub(crate) fn label_changes(value: Value, allow_remove: bool) -> Result<LabelChanges, HostError> {
    let what = if allow_remove { "a string or false" } else { "a string" };
    let Value::Table(table) = value else {
        return Err(HostError::invalid_argument("labels must be a table of key = value"));
    };
    let mut changes = LabelChanges::new();
    // `pairs` uses raw `next`: no plugin metamethod runs here.
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(|error| HostError::invalid_argument(error.to_string()))?;
        let Value::String(key) = key else {
            return Err(HostError::invalid_argument("label keys are strings"));
        };
        let key = key.to_str().map_err(|_| HostError::invalid_argument("a label key is not UTF-8"))?.to_string();
        if !is_label_key(&key) {
            return Err(HostError::invalid_argument(format!("label key '{key}' must match [a-z][a-z0-9_.-]* (at most 32)")));
        }
        let value = match value {
            Value::String(text) => {
                let text = text.to_str().map_err(|_| HostError::invalid_argument("a label value is not UTF-8"))?.to_string();
                if !is_label_value(&text) {
                    return Err(HostError::invalid_argument(format!(
                        "label {key}: 1 to {LABEL_VALUE_CHARS} characters without control characters"
                    )));
                }
                Some(text)
            }
            Value::Boolean(false) if allow_remove => None,
            _ => return Err(HostError::invalid_argument(format!("label {key}: {what}"))),
        };
        changes.insert(key, value);
    }
    if changes.len() > MAX_LABELS {
        return Err(HostError::invalid_argument(format!("at most {MAX_LABELS} labels")));
    }
    Ok(changes)
}
```

Imports added to `api/sessions.rs`: `h7_protocol::methods::{LABEL_VALUE_CHARS, MAX_LABELS, is_label_key, is_label_value}` and `h7_server::session::LabelChanges`.

`install` adds `raw.sessions_label` after `sessions_history`: a synchronous `host_fn` (the core call takes only std locks, like `notice` and `history`), checking in order the grant, the id, the labels:

```rust
    let (g, l) = (Rc::clone(&grants), link.clone());
    raw.set(
        "sessions_label",
        host_fn(lua, move |lua, (id, labels): (Value, Value)| {
            let result = (|| {
                g.sessions(SessionAccess::Drive)?;
                let id = text_arg(&id, "sessions.label(id, labels): the id")?;
                let changes = label_changes(labels, true)?;
                let link = l.as_ref().ok_or_else(no_server)?;
                let now = link.actions.label(&id, changes).map_err(core_host_error)?;
                let table = lua.create_table().map_err(internal)?;
                for (key, value) in now {
                    table.raw_set(key, value).map_err(internal)?;
                }
                Ok(table)
            })();
            reply(lua, result)
        })?,
    )?;
```

`raw.sessions_create` reads the labels in its `prepared` closure, after `backend` and `cwd` and before `rate_check` (so a bad label is neither counted nor created):

```rust
                let labels = match field(&opts, "labels") {
                    Value::Nil => None,
                    value => Some(label_changes(value, false)?),
                };
                // … params as today …
                rate_check(&log)?;
                Ok((params, labels))
```

and its future labels the new session in the same server-side task:

```rust
            async move {
                let (params, labels) = prepared?;
                on_server(l, move |actions| async move {
                    let id = actions.create(params).await?;
                    if let Some(labels) = labels {
                        actions.label(&id, labels).map_err(|error| {
                            CoreError::Invalid(format!("session {id} was created but not labelled: {error}"))
                        })?;
                    }
                    Ok(id)
                })
                .await
            }
```

`api/mod.rs` `core_host_error`: `SessionError::InvalidLabel(_)` joins the arm `CoreError::Session(SessionError::Unsupported(_) | SessionError::TooLarge(_)) | CoreError::Invalid(_)` → `ErrorCode::InvalidArgument`.

`prelude.luau`, inside `sessions = { … }` of the `h7` table: `label = wrap(raw.sessions_label),`.

- [ ] **Step 6: Run the tests**

Run: `cargo test -p h7-plugin`
Expected: PASS, including `tests/primitives.rs` through the moved harness and M4's `tests/source_rules.rs`.

- [ ] **Step 7: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Plugin API: h7.sessions.label and labels at create; shared test harness"
```

---

### Task 3: The switcher shows a session's role

**Files:**
- Modify: `crates/h7/src/tui/view.rs`
- Test: `view.rs` unit tests

**Interfaces:**
- Consumes: Task 1 (`SessionInfo.labels`, `ROLE_LABEL`).
- Produces: a switcher row is `<marker><star> <id>  <state>  [<role>  ]<cwd>`; `ROLE_WIDTH = 16` cells.

- [ ] **Step 1: Failing test** (in `view.rs` `mod tests`, beside `the_switcher_lists_sessions_with_state_and_cwd`)

```rust
    #[test]
    fn the_switcher_shows_a_session_role() {
        let mut app = app();
        let mut reviewer = info("s1", CWD, 2, SessionState::Idle);
        reviewer.labels.insert(ROLE_LABEL.into(), "reviewer".into());
        let mut long = info("s2", "/somewhere/else", 3, SessionState::Running);
        long.labels.insert(ROLE_LABEL.into(), "a-role-name-longer-than-sixteen".into());
        app.update(Action::Sessions(vec![info("s0", "/elsewhere", 1, SessionState::Running), reviewer, long]));
        app.update(Action::Resize(100, 24));
        app.update(ctrl('s'));
        let screen = render(&app, 100, 24);
        let first = screen.row_with("s0");
        assert!(screen.rows[first].contains("s0  running   /elsewhere"), "{}", screen.rows[first]);
        assert!(screen.rows[first + 1].contains("s1  idle      reviewer  /work/project"), "{}", screen.rows[first + 1]);
        // Cut to 16 cells, so a long role cannot push the cwd out.
        assert!(screen.rows[first + 2].contains("a-role-name-lon…  /somewhere/else"), "{}", screen.rows[first + 2]);
    }
```

(If `transcript::truncate` marks a cut differently than `…`, assert on what it produces; the point is the width.)

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test -p h7 the_switcher_shows_a_session_role`
Expected: FAIL (no role in the row).

- [ ] **Step 3: Implement** (in `draw_switcher`, where `head` is built)

```rust
/// The most cells of a role the switcher shows.
const ROLE_WIDTH: usize = 16;

        let role = info
            .labels
            .get(ROLE_LABEL)
            .map(|role| format!("{}  ", truncate(&one_line(role), ROLE_WIDTH)))
            .unwrap_or_default();
        let head = format!(
            "{marker}{star} {}  {}  {role}",
            pad(id, id_width),
            pad(state_name(info.state), 8)
        );
```

(`use h7_protocol::methods::ROLE_LABEL;`. The cwd keeps the room that is left, as today.)

- [ ] **Step 4: Run the tests**

Run: `cargo test -p h7`
Expected: PASS (the existing switcher tests have no labels and are unchanged).

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7
git commit -m "TUI: the session switcher shows a session's role"
```

---

### Task 4: `h7.task`, background work with structured cancellation

**Files:**
- Create: `crates/h7-plugin/src/api/task.rs`
- Modify: `crates/h7-plugin/src/{api/mod.rs,api/system.rs,error.rs,limits.rs,prelude.luau}`, the `ApiContext` literals (`src/{instance.rs,test_util.rs,gate.rs}`, `tests/sandbox.rs`, `examples/stack_probe.rs`), `crates/h7-plugin/tests/instance.rs`
- Test: unit tests in `api/task.rs`; `tests/instance.rs`

**Interfaces:**
- Consumes: M4 `ApiContext`, `Registry.open`, `host_fn`, `host_async_fn`, `reply`, `prelude::invoke`, `Gate::of`, `HandlerError`, `instance::panic_reason`, `SystemState.faults` (`FaultCounter::stop`); the timers' pattern in `api/system.rs` (Check 3).
- Produces: `h7.task.{spawn, any}`, task handles `{ id, join, cancel, status }`; `pub mod api::task`; `ApiContext.tasks: RefCell<task::Tasks>`; `system::shim(&ApiContext) -> Option<Function>`; `ErrorCode::{Cancelled, Failed}` (`"cancelled"`, `"failed"`); `limits::{MAX_TASKS, TASK_BUDGET, MAX_TASK_BUDGET, FINALLY_BUDGET, FINISHED_TASKS_KEPT}`.

```rust
// limits.rs
/// Tasks running at once, per plugin.
pub const MAX_TASKS: usize = 64;
/// A task's budget when it asks for none.
pub const TASK_BUDGET: Duration = Duration::from_secs(30 * 60);
/// The most a task may ask for (`timeout`).
pub const MAX_TASK_BUDGET: Duration = Duration::from_secs(4 * 60 * 60);
/// One run of a task's `finally`.
pub const FINALLY_BUDGET: Duration = Duration::from_secs(10);
/// Finished tasks whose outcome is kept for `join` and `status`; older ones are forgotten.
pub const FINISHED_TASKS_KEPT: usize = 256;
```

- [ ] **Step 1: Failing unit tests** (in `api/task.rs` `mod tests`)

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::{Duration, Instant};

    use mlua::Value;

    use crate::error::HandlerError;
    use crate::test_util::{TestState, on_plugin_thread};

    const LONG: Duration = Duration::from_secs(10);

    fn state() -> TestState {
        let st = TestState::new();
        st.close_registry();
        st
    }

    async fn run_text(st: &TestState, source: &str) -> String {
        let values = st.run(source, LONG).await.unwrap();
        match values.into_iter().next() {
            Some(Value::String(text)) => text.to_string_lossy(),
            other => panic!("expected a string, got {other:?}"),
        }
    }

    #[test]
    fn a_task_runs_beside_its_caller_and_join_returns_its_value() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local t = h7.task.spawn(function(self) h7.sleep(20) return "v" .. self.id end)
                local before = t:status()
                local value = t:join()
                return before .. " " .. value .. " " .. t:status() .. " " .. t:join()
            "#).await;
            assert_eq!(text, "running v1 done v1");
        });
    }

    #[test]
    fn join_raises_the_tasks_error_with_its_code() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local a = h7.task.spawn(function() error({ code = "nope", message = "x" }) end)
                local b = h7.task.spawn(function() error("plain") end)
                local _, ea = pcall(a.join, a)
                local _, eb = pcall(b.join, b)
                return ea.code .. " " .. ea.message .. " " .. eb.code .. " " .. tostring(string.find(eb.message, "plain") ~= nil) .. " " .. a:status()
            "#).await;
            assert_eq!(text, "nope x failed true failed");
        });
    }

    #[test]
    fn a_task_ends_at_its_timeout() {
        on_plugin_thread(|| async {
            let st = state();
            let started = Instant::now();
            let text = run_text(&st, r#"
                local t = h7.task.spawn(function() h7.sleep(5000) end, { timeout = 50 })
                local _, e = pcall(t.join, t)
                return e.code .. " " .. t:status()
            "#).await;
            assert_eq!(text, "timeout timeout");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn cancel_drops_the_running_call_then_runs_finally() {
        on_plugin_thread(|| async {
            let st = state();
            let started = Instant::now();
            let text = run_text(&st, r#"
                local ended
                local t = h7.task.spawn(function() h7.sleep(5000) return "late" end,
                    { finally = function(o) ended = o.status end })
                h7.sleep(10)
                t:cancel()
                t:cancel()
                local _, e = pcall(t.join, t)
                return e.code .. " " .. tostring(ended) .. " " .. t:status()
            "#).await;
            assert_eq!(text, "cancelled cancelled cancelled");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn finally_sees_the_value_and_the_error() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local seen = {}
                local ok = h7.task.spawn(function() return 7 end, { finally = function(o) table.insert(seen, o.status .. "=" .. o.value) end })
                local bad = h7.task.spawn(function() error({ code = "x", message = "m" }) end,
                    { finally = function(o) table.insert(seen, o.status .. "=" .. o.error.code .. "/" .. o.error.message) end })
                ok:join()
                pcall(bad.join, bad)
                return table.concat(seen, " ")
            "#).await;
            assert_eq!(text, "done=7 failed=x/m");
        });
    }

    #[test]
    fn children_end_with_their_parent_before_its_finally() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local log = {}
                local child
                local parent = h7.task.spawn(function(self)
                    child = h7.task.spawn(function() h7.sleep(5000) end,
                        { parent = self, finally = function(o) table.insert(log, "child " .. o.status) end })
                    h7.sleep(10)
                    return "parent"
                end, { finally = function(o) table.insert(log, "parent " .. o.status) end })
                local value = parent:join()
                return value .. " | " .. table.concat(log, ", ") .. " | " .. child:status()
            "#).await;
            assert_eq!(text, "parent | child cancelled, parent done | cancelled");
        });
    }

    #[test]
    fn cancelling_a_parent_cancels_its_children() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local child
                local parent = h7.task.spawn(function(self)
                    child = h7.task.spawn(function() h7.sleep(5000) end, { parent = self })
                    h7.sleep(5000)
                end)
                h7.sleep(20)
                parent:cancel()
                pcall(parent.join, parent)
                return parent:status() .. " " .. child:status()
            "#).await;
            assert_eq!(text, "cancelled cancelled");
        });
    }

    #[test]
    fn a_child_never_outlives_its_parents_deadline() {
        on_plugin_thread(|| async {
            let st = state();
            let started = Instant::now();
            let text = run_text(&st, r#"
                local child
                local parent = h7.task.spawn(function(self)
                    child = h7.task.spawn(function() h7.sleep(5000) end, { parent = self, timeout = 600000 })
                    child:join()
                end, { timeout = 100 })
                pcall(parent.join, parent)
                return child:status()
            "#).await;
            // The child's own deadline was cut to its parent's; whichever noticed first, it is over.
            assert!(text == "timeout" || text == "cancelled", "{text}");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn any_returns_the_first_to_finish() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local a = h7.task.spawn(function() h7.sleep(400) return "a" end)
                local b = h7.task.spawn(function() h7.sleep(20) return "b" end)
                local c = h7.task.spawn(function() h7.sleep(300) return "c" end)
                local first = h7.task.any({ a, b, c })
                return first:join() .. " " .. tostring(first == b)
            "#).await;
            assert_eq!(text, "b true");
        });
    }

    #[test]
    fn bad_calls_raise_codes() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local function code(f, ...) local ok, e = pcall(f, ...) return ok and "ok" or e.code end
                local f = function() end
                return table.concat({
                    code(h7.task.spawn, 42),
                    code(h7.task.spawn, f, { timeout = 0 }),
                    code(h7.task.spawn, f, { timeout = 1.5 }),
                    code(h7.task.spawn, f, { timeout = 4 * 3600 * 1000 + 1 }),
                    code(h7.task.spawn, f, { finally = 3 }),
                    code(h7.task.spawn, f, { parent = 3 }),
                    code(h7.task.spawn, f, { parent = { id = 999 } }),
                    code(h7.task.any, {}),
                    code(h7.task.any, { 1 }),
                }, " ")
            "#).await;
            assert_eq!(text, "invalid_argument invalid_argument invalid_argument invalid_argument invalid_argument invalid_argument not_found invalid_argument invalid_argument");
        });
    }

    #[test]
    fn at_most_64_tasks_run_at_once() {
        on_plugin_thread(|| async {
            let st = state();
            let text = run_text(&st, r#"
                local tasks = {}
                for i = 1, 64 do tasks[i] = h7.task.spawn(function() h7.sleep(5000) end) end
                local ok, e = pcall(h7.task.spawn, function() end)
                tasks[1]:cancel()
                pcall(tasks[1].join, tasks[1])
                local again = h7.task.spawn(function() return "ok" end)
                local out = e.code .. " " .. again:join()
                for _, t in tasks do t:cancel() end
                return out
            "#).await;
            assert_eq!(text, "limit ok");
        });
    }

    #[test]
    fn no_task_while_the_plugin_loads() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            st.open_registry();
            let text = run_text(&st, r#"local ok, e = pcall(h7.task.spawn, function() end) return e.code .. ": " .. e.message"#).await;
            assert_eq!(text, "invalid_argument: h7.task.spawn cannot be called while the plugin loads");
        });
    }

    #[test]
    fn a_caller_that_stops_waiting_leaves_the_task_running() {
        on_plugin_thread(|| async {
            let st = state();
            // The joining call runs out of budget; the task does not care.
            let first = st.call(&st.function(r#"saved = h7.task.spawn(function() h7.sleep(100) return "done" end) saved:join()"#), (), Duration::from_millis(30)).await;
            assert!(matches!(first, Err(HandlerError::Budget)), "{first:?}");
            assert_eq!(run_text(&st, r#"return saved:join() .. " " .. saved:status()"#).await, "done done");
        });
    }
}
```

`tests/instance.rs` (add `AtomicU32` to the `std::sync::atomic` import):

```rust
static TICKS: AtomicU32 = AtomicU32::new(0);

/// `tick()`: counts in `TICKS`. Installed through `InstanceConfig.test_globals`.
fn tick_global(lua: &mlua::Lua) -> mlua::Result<()> {
    let tick = h7_plugin::api::host_fn(lua, |_, ()| {
        TICKS.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })?;
    lua.globals().set("tick", tick)
}

#[tokio::test]
async fn tasks_end_with_the_plugin() {
    let p = start_with(
        r#"h7.command("bg", function()
               h7.task.spawn(function() while true do h7.sleep(20) tick() end end)
           end)"#,
        |c| c.test_globals = Some(tick_global),
    )
    .await
    .unwrap();
    p.command("s1", "bg", "").await.unwrap();
    tokio::time::sleep(ms(200)).await;
    assert!(TICKS.load(Ordering::SeqCst) > 0);
    p.stop().await;
    let stopped = TICKS.load(Ordering::SeqCst);
    tokio::time::sleep(ms(200)).await;
    assert_eq!(TICKS.load(Ordering::SeqCst), stopped);
}
```

(The command returns at once; the task outlives it and the command's 10 s budget. `start_with` and `ms` are the file's helpers; `test_globals` runs inside `sandbox::build`, after the gate is installed, so `host_fn` works there.)

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p h7-plugin --lib task && cargo test -p h7-plugin --test instance tasks_end`
Expected: FAIL (`h7.task` is nil).

- [ ] **Step 3: Implement**

`error.rs`: `ErrorCode::Cancelled` → `"cancelled"`, `ErrorCode::Failed` → `"failed"`.

`api/mod.rs`: `pub mod task;` beside the other modules, and `ApiContext` gains

```rust
    /// The plugin's tasks (`h7.task`).
    pub tasks: RefCell<task::Tasks>,
```

(`tasks: Default::default()` at every literal, Check 5.) `install` calls `task::install(lua, &raw, &cx)?;` after `system::install(lua, &raw, &cx)?;`. The shim is the one the timers use, already stored by `system::set_shim(&cx, prelude.invoke.clone())`; `api/system.rs` gains a reader for it:

```rust
/// The prelude's `invoke`, once `api::install` has stored it: for plugin functions
/// called from host-spawned local tasks (timers, `h7.task`).
pub(crate) fn shim(cx: &ApiContext) -> Option<Function> {
    cx.system.timers.borrow().shim.clone()
}
```

`api/task.rs`:

```rust
//! `h7.task`: work of a plugin that outlives one command's budget.
//!
//! A task is a local task on the plugin thread (like a timer) that calls its
//! function through `prelude::invoke` under its own deadline, so it runs
//! beside every other job of the plugin and interleaves with them at awaits
//! and time slices. Plugins cannot do this alone: the sandbox gives them no
//! coroutines, and every other job has a short budget.
//!
//! Cancellation is structured. A task never outlives its parent's deadline;
//! when a task ends, however it ends, its running children are cancelled and
//! waited for first, then its `finally` runs, then its joiners wake. `cancel`
//! drops the running call at once (its server-side work is aborted through
//! `AbortOnDrop`, as for a job cut at its budget). Stopping the plugin drops
//! every task without running `finally`.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table, Value, WeakLua};
use tokio::sync::watch;

use super::{ApiContext, host_async_fn, host_fn, system};
use crate::error::{ErrorCode, HandlerError, HostError};
use crate::gate::Gate;
use crate::instance::panic_reason;
use crate::limits::{FINALLY_BUDGET, FINISHED_TASKS_KEPT, MAX_TASK_BUDGET, MAX_TASKS, TASK_BUDGET};
use crate::prelude::{self, reply};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskStatus { Running, Done, Failed, Timeout, Cancelled }

impl TaskStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            TaskStatus::Timeout => "timeout",
            TaskStatus::Cancelled => "cancelled",
        }
    }
}

pub(crate) enum Outcome {
    Done(Value),
    Failed { code: String, message: String },
    Timeout,
    Cancelled,
}

impl Outcome {
    fn status(&self) -> TaskStatus {
        match self {
            Outcome::Done(_) => TaskStatus::Done,
            Outcome::Failed { .. } => TaskStatus::Failed,
            Outcome::Timeout => TaskStatus::Timeout,
            Outcome::Cancelled => TaskStatus::Cancelled,
        }
    }
}

pub(crate) struct TaskEntry {
    id: u64,
    deadline: Instant,
    children: RefCell<Vec<u64>>,
    /// The local task running the function; taken by whoever aborts it.
    abort: RefCell<Option<tokio::task::AbortHandle>>,
    finally: RefCell<Option<Function>>,
    /// Set by whoever ends the task first (its own run, or a cancel). Never cleared.
    ending: Cell<bool>,
    outcome: RefCell<Option<Outcome>>,
    done: watch::Sender<bool>,
}

impl TaskEntry {
    /// True for the one caller that gets to end the task.
    fn claim(&self) -> bool {
        !self.ending.replace(true)
    }
}

/// The tasks of one plugin state (`ApiContext.tasks`).
#[derive(Default)]
pub struct Tasks {
    next_id: u64,
    entries: HashMap<u64, Rc<TaskEntry>>,
    finished: VecDeque<u64>,
}

impl Tasks {
    fn get(&self, id: u64) -> Option<Rc<TaskEntry>> {
        self.entries.get(&id).cloned()
    }

    fn running(&self) -> usize {
        self.entries.values().filter(|e| e.outcome.borrow().is_none()).count()
    }

    fn finished(&mut self, id: u64) {
        self.finished.push_back(id);
        while self.finished.len() > FINISHED_TASKS_KEPT {
            if let Some(old) = self.finished.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

struct Options { timeout: Duration, parent: Option<u64>, finally: Option<Function> }

fn options(value: Value) -> Result<Options, HostError> {
    let mut options = Options { timeout: TASK_BUDGET, parent: None, finally: None };
    let table = match value {
        Value::Nil => return Ok(options),
        Value::Table(table) => table,
        _ => return Err(HostError::invalid_argument("h7.task.spawn(fn, opts?): opts must be a table")),
    };
    match table.raw_get::<Value>("timeout").map_err(lua_error)? {
        Value::Nil => {}
        value => {
            let ms = whole_ms(&value).filter(|ms| *ms >= 1 && u128::from(*ms) <= MAX_TASK_BUDGET.as_millis());
            let ms = ms.ok_or_else(|| HostError::invalid_argument(format!(
                "h7.task.spawn: timeout is a whole number of milliseconds from 1 to {}", MAX_TASK_BUDGET.as_millis()
            )))?;
            options.timeout = Duration::from_millis(ms);
        }
    }
    match table.raw_get::<Value>("parent").map_err(lua_error)? {
        Value::Nil => {}
        value => options.parent = Some(whole_ms(&value).ok_or_else(|| HostError::invalid_argument("h7.task.spawn: parent must be a task"))?),
    }
    match table.raw_get::<Value>("finally").map_err(lua_error)? {
        Value::Nil => {}
        Value::Function(f) => options.finally = Some(f),
        _ => return Err(HostError::invalid_argument("h7.task.spawn: finally must be a function")),
    }
    Ok(options)
}

/// A non-negative whole number (Luau numbers may be integers or floats).
fn whole_ms(value: &Value) -> Option<u64> {
    match value {
        Value::Integer(n) => u64::try_from(*n).ok(),
        Value::Number(n) if n.fract() == 0.0 && *n >= 0.0 && *n <= u64::MAX as f64 => Some(*n as u64),
        _ => None,
    }
}

fn lua_error(error: mlua::Error) -> HostError {
    HostError::new(ErrorCode::Internal, error.to_string())
}

fn not_found(id: u64) -> HostError {
    HostError::new(ErrorCode::NotFound, format!("no task {id} (unknown, or finished long ago)"))
}

fn task_id(value: Value) -> Result<u64, HostError> {
    whole_ms(&value).ok_or_else(|| HostError::invalid_argument("a task id is a whole number"))
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set("task_spawn", host_fn(lua, move |lua, (f, opts): (Value, Value)| reply(lua, spawn(lua, &c, f, opts)))?)?;
    let c = Rc::clone(cx);
    raw.set("task_cancel", host_fn(lua, move |lua, id: Value| reply(lua, task_id(id).and_then(|id| cancel(lua, &c, id))))?)?;
    let c = Rc::clone(cx);
    raw.set("task_status", host_fn(lua, move |lua, id: Value| {
        let status = task_id(id).and_then(|id| {
            let entry = c.tasks.borrow().get(id).ok_or_else(|| not_found(id))?;
            let status = entry.outcome.borrow().as_ref().map_or(TaskStatus::Running, Outcome::status);
            Ok(status.as_str())
        });
        reply(lua, status)
    })?)?;
    let c = Rc::clone(cx);
    raw.set("task_join", host_async_fn(lua, move |lua, id: Value| join(lua, Rc::clone(&c), id))?)?;
    let c = Rc::clone(cx);
    raw.set("task_any", host_async_fn(lua, move |lua, ids: Value| any(lua, Rc::clone(&c), ids))?)?;
    Ok(())
}

fn spawn(lua: &Lua, cx: &Rc<ApiContext>, f: Value, opts: Value) -> Result<u64, HostError> {
    if cx.registry.borrow().open {
        return Err(HostError::invalid_argument("h7.task.spawn cannot be called while the plugin loads"));
    }
    let Value::Function(f) = f else {
        return Err(HostError::invalid_argument("h7.task.spawn(fn, opts?): fn must be a function"));
    };
    let options = options(opts)?;
    let mut deadline = Instant::now() + options.timeout;
    let mut tasks = cx.tasks.borrow_mut();
    if tasks.running() >= MAX_TASKS {
        return Err(HostError::new(ErrorCode::Limit, format!("h7.task.spawn: at most {MAX_TASKS} tasks run at once")));
    }
    let parent = match options.parent {
        None => None,
        Some(id) => {
            let parent = tasks.get(id).ok_or_else(|| not_found(id))?;
            if parent.ending.get() {
                return Err(HostError::new(ErrorCode::Cancelled, format!("task {id} is ending")));
            }
            deadline = deadline.min(parent.deadline);
            Some(parent)
        }
    };
    tasks.next_id += 1;
    let id = tasks.next_id;
    let entry = Rc::new(TaskEntry {
        id,
        deadline,
        children: RefCell::default(),
        abort: RefCell::default(),
        finally: RefCell::new(options.finally),
        ending: Cell::new(false),
        outcome: RefCell::default(),
        done: watch::channel(false).0,
    });
    tasks.entries.insert(id, Rc::clone(&entry));
    drop(tasks);
    if let Some(parent) = parent {
        parent.children.borrow_mut().push(id);
    }
    // Starts once the caller yields: the prelude has made the handle by then.
    let handle = tokio::task::spawn_local(run(Rc::clone(cx), lua.weak(), Rc::clone(&entry), f));
    *entry.abort.borrow_mut() = Some(handle.abort_handle());
    Ok(id)
}

/// The gate and the shim, to call plugin functions from a local task.
fn invoker(lua: &Lua, cx: &ApiContext) -> Option<(std::sync::Arc<Gate>, Function)> {
    Some((Gate::of(lua)?, system::shim(cx)?))
}

/// Calls `f` as the timers do: a panic latched by a host function (resumed by `invoke`)
/// or a poisoned state stops the plugin instead of unwinding through the plugin thread.
/// `None` when the state is gone or unusable.
async fn call(
    cx: &ApiContext,
    weak: &WeakLua,
    f: &Function,
    args: impl mlua::IntoLuaMulti,
    deadline: Instant,
) -> Option<Result<MultiValue, HandlerError>> {
    let lua = weak.try_upgrade()?;
    let (gate, shim) = invoker(&lua, cx)?;
    let result = AssertUnwindSafe(prelude::invoke(&lua, &gate, &shim, f, args, deadline))
        .catch_unwind()
        .await;
    match result {
        Ok(Err(HandlerError::Poisoned)) => {
            if let Some(faults) = &cx.system.faults {
                faults.stop("a host function failed");
            }
            None
        }
        Ok(result) => Some(result),
        Err(payload) => {
            stop_on_panic(cx, payload);
            None
        }
    }
}

fn stop_on_panic(cx: &ApiContext, payload: Box<dyn Any + Send>) {
    let reason = panic_reason(&*payload);
    tracing::error!(plugin = %cx.name, %reason, "a task panicked; stopping the plugin");
    if let Some(faults) = &cx.system.faults {
        faults.stop(format!("panicked: {reason}"));
    }
    // Leaked, not dropped: a payload whose drop panics must not end the thread here.
    std::mem::forget(payload);
}

async fn run(cx: Rc<ApiContext>, weak: WeakLua, entry: Rc<TaskEntry>, f: Function) {
    // `None`: the state is being dropped or the plugin is stopping; nothing more runs.
    let Some(result) = call(&cx, &weak, &f, (), entry.deadline).await else { return };
    let outcome = match result {
        Ok(values) => Outcome::Done(values.into_iter().next().unwrap_or(Value::Nil)),
        Err(HandlerError::Raised { code, message, .. }) => Outcome::Failed { code: code.unwrap_or_else(|| ErrorCode::Failed.as_str().to_string()), message },
        Err(HandlerError::Budget) => Outcome::Timeout,
        Err(HandlerError::Memory) => Outcome::Failed { code: ErrorCode::Limit.as_str().to_string(), message: "the plugin ran out of memory".into() },
        Err(HandlerError::Poisoned) => return, // handled by `call`
    };
    if !matches!(outcome, Outcome::Done(_)) {
        tracing::debug!(plugin = %cx.name, task = entry.id, status = outcome.status().as_str(), "a task ended");
    }
    if entry.claim() {
        finish(cx, weak, entry, outcome).await;
    }
}

/// Ends a task that is not ending yet: drops its running call and finishes it as cancelled in a new local task.
fn end(cx: &Rc<ApiContext>, weak: &WeakLua, entry: &Rc<TaskEntry>) {
    if entry.claim() {
        if let Some(abort) = entry.abort.borrow_mut().take() {
            abort.abort();
        }
        // Boxed: `finish` ends children through `end`, so the future type would be recursive.
        tokio::task::spawn_local(Box::pin(finish(Rc::clone(cx), weak.clone(), Rc::clone(entry), Outcome::Cancelled)));
    }
}

fn cancel(lua: &Lua, cx: &Rc<ApiContext>, id: u64) -> Result<(), HostError> {
    let entry = cx.tasks.borrow().get(id).ok_or_else(|| not_found(id))?;
    end(cx, &lua.weak(), &entry);
    Ok(())
}

async fn finish(cx: Rc<ApiContext>, weak: WeakLua, entry: Rc<TaskEntry>, outcome: Outcome) {
    // Children first: a task's work does not outlive it.
    let children = std::mem::take(&mut *entry.children.borrow_mut());
    let mut waits = Vec::new();
    for id in children {
        let Some(child) = cx.tasks.borrow().get(id) else { continue };
        end(&cx, &weak, &child);
        waits.push(child.done.subscribe());
    }
    for mut done in waits {
        // A child's finish is bounded by its own finally budget; this bound only guards against a lost state.
        let _ = tokio::time::timeout(FINALLY_BUDGET + Duration::from_secs(1), done.wait_for(|d| *d)).await;
    }
    let finally = entry.finally.borrow_mut().take();
    let table = match (&finally, weak.try_upgrade()) {
        (Some(_), Some(lua)) => match outcome_table(&lua, &outcome) {
            Ok(table) => Some(table),
            Err(error) => {
                tracing::warn!(plugin = %cx.name, task = entry.id, %error, "a task's outcome could not be built");
                None
            }
        },
        _ => None, // the strong `Lua` is dropped here, before the call below upgrades again
    };
    if let (Some(finally), Some(table)) = (finally, table) {
        let deadline = Instant::now() + FINALLY_BUDGET;
        if let Some(Err(error)) = call(&cx, &weak, &finally, table, deadline).await {
            tracing::warn!(plugin = %cx.name, task = entry.id, error = ?error, "a task's finally failed");
        }
    }
    *entry.outcome.borrow_mut() = Some(outcome);
    entry.done.send_replace(true);
    cx.tasks.borrow_mut().finished(entry.id);
}

/// `{ status, value?, error = { code, message }? }` for `finally`.
fn outcome_table(lua: &Lua, outcome: &Outcome) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("status", outcome.status().as_str())?;
    match outcome {
        Outcome::Done(value) => table.set("value", value.clone())?,
        Outcome::Failed { code, message } => {
            let error = lua.create_table()?;
            error.set("code", code.as_str())?;
            error.set("message", message.as_str())?;
            table.set("error", error)?;
        }
        Outcome::Timeout | Outcome::Cancelled => {}
    }
    Ok(table)
}

/// `(true, value)` or `(false, { code, message })`, for the prelude's `wrap`.
fn joined(lua: &Lua, outcome: Option<&Outcome>) -> mlua::Result<MultiValue> {
    let raise = |code: &str, message: &str| -> mlua::Result<MultiValue> {
        let error = lua.create_table()?;
        error.set("code", code)?;
        error.set("message", message)?;
        (false, error).into_lua_multi(lua)
    };
    match outcome {
        Some(Outcome::Done(value)) => (true, value.clone()).into_lua_multi(lua),
        Some(Outcome::Failed { code, message }) => raise(code, message),
        Some(Outcome::Timeout) => raise("timeout", "the task ran out of time"),
        Some(Outcome::Cancelled) => raise("cancelled", "the task was cancelled"),
        None => raise("internal", "the task ended without an outcome"),
    }
}

fn join(lua: Lua, cx: Rc<ApiContext>, id: Value) -> impl std::future::Future<Output = mlua::Result<MultiValue>> {
    let weak = lua.weak();
    let found = task_id(id).and_then(|id| cx.tasks.borrow().get(id).ok_or_else(|| not_found(id)));
    drop(lua); // never keep the state alive while waiting
    async move {
        let entry = match found {
            Ok(entry) => entry,
            Err(error) => {
                let lua = weak.try_upgrade().ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
                return reply(&lua, Err::<(), _>(error));
            }
        };
        let mut done = entry.done.subscribe();
        let _ = done.wait_for(|d| *d).await;
        let lua = weak.try_upgrade().ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
        joined(&lua, entry.outcome.borrow().as_ref())
    }
}

fn any(lua: Lua, cx: Rc<ApiContext>, ids: Value) -> impl std::future::Future<Output = mlua::Result<MultiValue>> {
    let weak = lua.weak();
    let entries: Result<Vec<Rc<TaskEntry>>, HostError> = (|| {
        let Value::Table(list) = ids else {
            return Err(HostError::invalid_argument("h7.task.any(tasks): an array of tasks"));
        };
        let mut entries = Vec::new();
        for value in list.sequence_values::<Value>() {
            let id = task_id(value.map_err(lua_error)?)?;
            entries.push(cx.tasks.borrow().get(id).ok_or_else(|| not_found(id))?);
        }
        if entries.is_empty() || entries.len() > MAX_TASKS {
            return Err(HostError::invalid_argument(format!("h7.task.any: 1 to {MAX_TASKS} tasks")));
        }
        Ok(entries)
    })();
    drop(lua);
    async move {
        let result = match entries {
            Err(error) => Err(error),
            Ok(entries) => {
                let waits = entries.iter().map(|entry| {
                    let mut done = entry.done.subscribe();
                    Box::pin(async move { let _ = done.wait_for(|d| *d).await; })
                });
                let ((), index, _) = futures_util::future::select_all(waits).await;
                Ok(entries[index].id)
            }
        };
        let lua = weak.try_upgrade().ok_or_else(|| mlua::Error::runtime("the plugin's state is gone"))?;
        reply(&lua, result)
    }
}
```

(`host_async_fn` hands `f` an owned `Lua`, which `join` and `any` drop before they wait. `select_all` on a list whose first entry is already done returns it at once. `as` casts on the checked float range are exact for whole numbers below 2^53, which covers every allowed timeout.)

`prelude.luau` adds, beside `handle`:

```lua
-- Task handles: `t:join()`, `t:cancel()`, `t:status()`; the functions ignore the `self` the colon passes.
local task_join, task_cancel, task_status = wrap(raw.task_join), wrap(raw.task_cancel), wrap(raw.task_status)
local task_spawn, task_any = wrap(raw.task_spawn), wrap(raw.task_any)

local function task_handle(id)
    return table.freeze({
        id = id,
        join = function() return task_join(id) end,
        cancel = function() task_cancel(id) end,
        status = function() return task_status(id) end,
    })
end

local task = {
    spawn = function(fn, opts)
        if type(fn) ~= "function" then
            error({ code = "invalid_argument", message = "h7.task.spawn(fn, opts?): fn must be a function" }, 2)
        end
        local raw_opts = nil
        if opts ~= nil then
            if type(opts) ~= "table" then
                error({ code = "invalid_argument", message = "h7.task.spawn(fn, opts?): opts must be a table" }, 2)
            end
            local parent = opts.parent
            if parent ~= nil and (type(parent) ~= "table" or type(parent.id) ~= "number") then
                error({ code = "invalid_argument", message = "h7.task.spawn: parent must be a task" }, 2)
            end
            raw_opts = { timeout = opts.timeout, finally = opts.finally, parent = parent and parent.id }
        end
        local handle
        -- The task starts only once this caller yields, so `handle` is set before `fn` runs.
        local id = task_spawn(function() return fn(handle) end, raw_opts)
        handle = task_handle(id)
        return handle
    end,
    any = function(list)
        if type(list) ~= "table" then
            error({ code = "invalid_argument", message = "h7.task.any(tasks): an array of tasks" }, 2)
        end
        local ids = {}
        for i, t in list do
            if type(t) ~= "table" or type(t.id) ~= "number" then
                error({ code = "invalid_argument", message = "h7.task.any: every element must be a task" }, 2)
            end
            ids[i] = t.id
        end
        local id = task_any(ids)
        for _, t in list do
            if t.id == id then
                return t
            end
        end
    end,
}
```

and `task = task,` in the `h7` table.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p h7-plugin`
Expected: PASS, including `tests/source_rules.rs` (`no_registry_keys`, `host_functions_are_made_in_one_place`, `no_closure_holds_a_strong_lua`: tasks use `spawn_local`, the futures hold `WeakLua` and upgrade per call, no `lua.clone()`) and `tests/sandbox.rs`' `no_closure_keeps_the_state_alive`.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Plugin API: h7.task, background work with structured cancellation"
```

---

### Task 5: The embedded standard library and `h7.mailbox`

**Files:**
- Create: `crates/h7-plugin/src/stdlib.rs`, `crates/h7-plugin/src/std/mailbox.luau`
- Modify: `crates/h7-plugin/src/{lib.rs,api/mod.rs,sandbox.rs}`, `crates/h7-plugin/tests/not_shipped.rs`, `crates/h7-plugin/tests/instance.rs`, `crates/h7-plugin/tests/plugins/coop-lab/init.luau`, `crates/h7-plugin/tests/cooperation.rs`
- Test: unit tests in `stdlib.rs`; `tests/instance.rs`; `tests/not_shipped.rs`; `tests/cooperation.rs`

**Interfaces:**
- Consumes: Task 4 (`h7.task.spawn` in the tests); M5 `h7.memory.{get, update}` and the memory grant.
- Produces: `stdlib::{MODULES, install}`; `h7.mailbox.open(name, opts?)` and the box methods (Shared contracts); `require("@…")` refused with a pointer to `h7.<module>`; coop-lab's `/mail-*` commands.

**Decision recorded here:** the standard library is embedded in the binary (`include_str!`) as the chunks `@h7/mailbox` and `@h7/workflow` and loaded into every plugin state as fields of `h7`, not through `require`. It is library code, not a plugin: no registration, no grant, no state outside the plugin's own Luau heap. Loading it before the memory limit is set means its bytecode does not count against a plugin's limit, as for the prelude. One way to reach it (`h7.mailbox`), so `require("@h7/mailbox")` is refused with a message saying so.

- [ ] **Step 1: Failing unit tests**

`stdlib.rs`:

```rust
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::MODULES;
    use crate::test_util::{TestState, on_plugin_thread};
    use std::time::Duration;

    #[test]
    fn the_library_is_in_every_state_and_frozen() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st.run(r#"return type(h7.mailbox.open) .. " " .. tostring(table.isfrozen(h7.mailbox))"#, Duration::from_secs(1)).await.unwrap();
            assert_eq!(out.into_iter().next().unwrap().to_string().unwrap(), "function true");
        });
    }

    #[test]
    fn library_errors_name_the_library() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st.run(r#"local ok, e = pcall(h7.mailbox.open, 42) return e.code .. " " .. e.message"#, Duration::from_secs(1)).await.unwrap();
            let text = out.into_iter().next().unwrap().to_string().unwrap();
            assert!(text.starts_with("invalid_argument h7.mailbox: "), "{text}");
        });
    }

    #[test]
    fn the_library_runs_with_the_callers_grants() {
        on_plugin_thread(|| async {
            // TestState has no grants: the library cannot reach memory either.
            let st = TestState::new();
            let out = st.run(r#"local ok, e = pcall(function() return h7.mailbox.open("x", { scope = "global" }):peek("a") end) return e.code"#, Duration::from_secs(1)).await.unwrap();
            assert_eq!(out.into_iter().next().unwrap().to_string().unwrap(), "permission_denied");
        });
    }

    #[test]
    fn the_library_registers_nothing() {
        for (name, source) in MODULES {
            for call in ["h7.on(", "h7.command(", "h7.tool(", "h7.status(", "h7.key(", "h7.setting("] {
                assert!(!source.contains(call), "@h7/{name} calls {call}: library code registers nothing");
            }
        }
    }
}
```

`tests/instance.rs`, beside `require_stays_inside_the_plugin`:

```rust
#[tokio::test]
async fn require_of_the_standard_library_points_at_h7() {
    for name in ["@h7/mailbox", "@x"] {
        let error = start(&format!("require({name:?})")).await.err().unwrap();
        assert!(error.contains("h7.mailbox"), "{error}");
    }
}
```

`tests/not_shipped.rs` (as M5's last task wrote it): in `no_plugin_source_is_embedded_or_installed`, the allowance after the `luau` count (the number of `include_str!(…".luau")` in the file) becomes:

```rust
            // The prelude and the standard library are the embedded Luau files, each in its one place.
            let allowed = (file.ends_with("prelude.rs")
                && text.contains("include_str!(\"prelude.luau\")")
                && luau == 1)
                || (file.ends_with("stdlib.rs") && luau <= STD_MODULES);
            assert!(luau == 0 || allowed, "{}: embeds Luau source", file.display());
```

with `const STD_MODULES: usize = 2;` at the top of the file, and a new test:

```rust
#[test]
fn the_standard_library_is_library_code() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/std");
    let stdlib = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/stdlib.rs")).unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let source = std::fs::read_to_string(&path).unwrap();
        for call in ["h7.on(", "h7.command(", "h7.tool(", "h7.status(", "h7.key(", "h7.setting("] {
            assert!(!source.contains(call), "{}: library code registers nothing", path.display());
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(stdlib.contains(&format!("include_str!(\"std/{name}\")")), "{name} is not loaded by stdlib.rs");
    }
}
```

- [ ] **Step 2: Failing end-to-end tests**

Append to `coop-lab/init.luau`:

```lua
local function box(ctx, max)
    return h7.mailbox.open("lab", { scope = "project", session = ctx.session, max = max })
end

h7.command("mail-post", function(args, ctx)
    local to, text = string.match(args, "^(%S+)%s+(.+)$")
    local id = box(ctx, 3):post(to, { text = text }, { from = ctx.session })
    ctx.notice("posted " .. id)
end)

h7.command("mail-peek", function(to, ctx)
    ctx.notice(box(ctx):count(to) .. " waiting, first " .. tostring((box(ctx):peek(to)[1] or {}).id))
end)

h7.command("mail-take", function(to, ctx)
    local parts = {}
    for _, m in box(ctx):take(to) do
        table.insert(parts, m.id .. ":" .. m.body.text .. (m.from == ctx.session and "@me" or ""))
    end
    ctx.notice("took " .. (#parts > 0 and table.concat(parts, ",") or "none"))
end)

h7.command("mail-wait", function(to, ctx)
    h7.task.spawn(function()
        h7.sleep(100)
        box(ctx):post(to, { text = "late" })
    end)
    local got = box(ctx):wait(to, { timeout = 5000, poll = 20 })
    ctx.notice("waited " .. got[1].body.text)
end)

h7.command("mail-race", function(to, ctx)
    local tasks = {}
    for i = 1, 5 do
        tasks[i] = h7.task.spawn(function()
            for _ = 1, 10 do
                box(ctx, 1000):post(to, { text = "r" })
            end
        end)
    end
    for _, t in tasks do
        t:join()
    end
    local ids, n = {}, 0
    for _, m in box(ctx, 1000):take(to) do
        if not ids[m.id] then
            ids[m.id] = true
            n += 1
        end
    end
    ctx.notice("race " .. n)
end)
```

`tests/cooperation.rs`:

```rust
#[tokio::test]
async fn a_mailbox_keeps_messages_in_order_until_taken() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "mail-post", "bob one").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 1");
    h.run_command(&s, "mail-post", "bob two").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 2");
    h.run_command(&s, "mail-peek", "bob").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "2 waiting, first 1");
    h.run_command(&s, "mail-take", "bob").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "took 1:one@me,2:two@me");
    h.run_command(&s, "mail-take", "bob").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "took none");
    // Ids keep counting after a take; another address is another inbox.
    h.run_command(&s, "mail-post", "bob three").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 3");
    h.run_command(&s, "mail-post", "carol one").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "posted 1");
}

#[tokio::test]
async fn a_full_inbox_refuses_and_bad_addresses_are_refused() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    for _ in 0..3 {
        h.run_command(&s, "mail-post", "dan x").await.unwrap();
    }
    let error = h.run_command(&s, "mail-post", "dan x").await.unwrap_err();
    assert!(error.message.contains("the inbox of dan is full (3 messages)"), "{}", error.message);
    let error = h.run_command(&s, "mail-post", "a/b x").await.unwrap_err();
    assert!(error.message.contains("h7.mailbox: an address"), "{}", error.message);
}

#[tokio::test]
async fn waiting_takes_what_arrives() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "mail-wait", "erin").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "waited late");
}

#[tokio::test]
async fn concurrent_posts_lose_nothing() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "mail-race", "fay").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "race 50");
}
```

- [ ] **Step 3: Run them to see them fail**

Run: `cargo test -p h7-plugin --lib stdlib && cargo test -p h7-plugin --test instance require_of && cargo test -p h7-plugin --test not_shipped --test cooperation`
Expected: FAIL (`h7.mailbox` is nil; no `stdlib.rs`).

- [ ] **Step 4: Implement**

`crates/h7-plugin/src/stdlib.rs`:

```rust
//! H7's Luau standard library: library code embedded in the binary and
//! loaded into every plugin state as `h7.<module>`.
//!
//! It is not a plugin. It registers nothing, holds no grant and keeps no
//! state outside the plugin's own heap; every `h7.*` call it makes is
//! checked against the grants of the plugin that called it. Each chunk is
//! called once, at build time, with the `h7` table (before the sandbox
//! freezes it) and returns its module table. Chunk names are `@h7/<module>`,
//! so tracebacks point into the library.

use mlua::{Lua, Table};

use crate::sandbox::load_text;

/// (field of `h7`, source), in load order: a later module may use an earlier one.
pub(crate) const MODULES: &[(&str, &str)] = &[
    ("mailbox", include_str!("std/mailbox.luau")),
];

pub(crate) fn install(lua: &Lua, h7: &Table) -> mlua::Result<()> {
    for (name, source) in MODULES {
        let chunk = load_text(lua, source.as_bytes(), &format!("=@h7/{name}"))?;
        let module: Table = chunk.call(h7.clone())?;
        h7.raw_set(*name, module)?;
    }
    Ok(())
}
```

`lib.rs`: `mod stdlib;`. `api/mod.rs` `install`: right after `system::set_shim(&cx, prelude.invoke.clone());`, `crate::stdlib::install(lua, &prelude.h7)?;` (still inside `sandbox::build`'s `install_api` closure: before the sandbox freezes `h7` and before the memory limit is set). `sandbox.rs` `install_require`: first thing in the `require` closure, before `let refused = …`,

```rust
        if name.starts_with('@') {
            return Err(mlua::Error::runtime(format!(
                "require: '{name}' is not a module; H7's standard library is already loaded as h7.mailbox and h7.workflow"
            )));
        }
```

`crates/h7-plugin/src/std/mailbox.luau`:

```lua
-- @h7/mailbox: inboxes over the memory store, for agents and plugins that
-- cooperate. Library code embedded in H7, not a plugin: it registers nothing
-- and runs with the grants of the plugin that calls it (posting to a project
-- mailbox needs memory = ["project"]).
--
-- An inbox is the memory key h7/mailbox/<name>/<to>, value
-- { next = n, messages = [ { id, from, body, at } ] }. Every change is an
-- h7.memory.update, atomic against every other writer.
local h7 = ...

local NAME = "^[a-z0-9][a-z0-9_-]*$"
local ADDRESS = "^[%w_.:-]+$"
local DEFAULT_MAX, MOST = 100, 1000
local DEFAULT_TIMEOUT, DEFAULT_POLL = 60000, 200

local function invalid(message)
    error({ code = "invalid_argument", message = "h7.mailbox: " .. message }, 0)
end

local function whole(n, low, high)
    return type(n) == "number" and n % 1 == 0 and n >= low and n <= high
end

local function address(to)
    if type(to) ~= "string" or #to == 0 or #to > 64 or not string.match(to, ADDRESS) then
        invalid("an address is 1 to 64 letters, digits, '_', '.', ':' or '-'")
    end
    return to
end

local Box = {}
Box.__index = Box

function Box:key(to)
    return "h7/mailbox/" .. self.name .. "/" .. address(to)
end

function Box:inbox(to)
    return h7.memory.get(self.scope, self:key(to), self.opts)
end

function Box:post(to, body, opts)
    local key = self:key(to)
    local from = opts and opts.from
    if from ~= nil then
        address(from)
    end
    local max, id = self.max, nil
    h7.memory.update(self.scope, key, function(inbox)
        inbox = inbox or { next = 1, messages = {} }
        if #inbox.messages >= max then
            error({ code = "limit", message = "h7.mailbox: the inbox of " .. to .. " is full (" .. max .. " messages)" }, 0)
        end
        id = inbox.next
        local messages = h7.json.array(inbox.messages)
        table.insert(messages, { id = id, from = from, body = body, at = h7.now() })
        return { next = id + 1, messages = messages }
    end, self.opts)
    return id
end

function Box:take(to, n)
    if n ~= nil and not whole(n, 1, MOST) then
        invalid("take(to, n?): n is a whole number from 1 to 1000")
    end
    local inbox = self:inbox(to)
    if inbox == nil or #inbox.messages == 0 then
        return {}
    end
    local taken = {}
    h7.memory.update(self.scope, self:key(to), function(current)
        -- update may call this more than once: start over each time.
        taken = {}
        local rest = h7.json.array({})
        local messages = current and current.messages or {}
        local count = math.min(n or #messages, #messages)
        for i, m in messages do
            table.insert(i <= count and taken or rest, m)
        end
        return { next = current and current.next or 1, messages = rest }
    end, self.opts)
    return taken
end

function Box:peek(to)
    local inbox = self:inbox(to)
    return inbox and inbox.messages or {}
end

function Box:count(to)
    return #self:peek(to)
end

function Box:wait(to, opts)
    local timeout = opts and opts.timeout or DEFAULT_TIMEOUT
    local poll = opts and opts.poll or DEFAULT_POLL
    if not whole(timeout, 1, 4 * 3600 * 1000) or not whole(poll, 10, 60000) then
        invalid("wait(to, { timeout, poll }?): whole milliseconds; poll at least 10")
    end
    local deadline = h7.now() + timeout
    while true do
        local got = self:take(to)
        if #got > 0 then
            return got
        end
        if h7.now() >= deadline then
            error({ code = "timeout", message = "h7.mailbox: nothing arrived for " .. to }, 0)
        end
        h7.sleep(poll)
    end
end

table.freeze(Box)

local function open(name, opts)
    if type(name) ~= "string" or #name > 32 or not string.match(name, NAME) then
        invalid("a mailbox name matches [a-z0-9][a-z0-9_-]* (at most 32 characters)")
    end
    if opts ~= nil and type(opts) ~= "table" then
        invalid("open(name, opts?): opts must be a table")
    end
    opts = opts or {}
    local scope = opts.scope or "project"
    if scope ~= "global" and scope ~= "project" and scope ~= "session" then
        invalid("scope is global, project or session")
    end
    local max = opts.max or DEFAULT_MAX
    if not whole(max, 1, MOST) then
        invalid("max is a whole number from 1 to 1000")
    end
    return setmetatable({
        name = name,
        scope = scope,
        max = max,
        opts = opts.session and { session = opts.session } or nil,
    }, Box)
end

return table.freeze({ open = open })
```

(A value over the memory store's own limit raises M5's `limit` from `update`; the README says an inbox holds at most `max` messages and at most one memory value.)

- [ ] **Step 5: Run the tests**

Run: `cargo test -p h7-plugin`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Standard library: embedded @h7 modules; h7.mailbox over the memory store"
```

---

### Task 6: `h7.workflow`, the runner

**Files:**
- Create: `crates/h7-plugin/src/std/workflow.luau`
- Modify: `crates/h7-plugin/src/stdlib.rs` (`MODULES`), `crates/h7-plugin/tests/not_shipped.rs` (`STD_MODULES` stays 2), `crates/h7-plugin/tests/plugins/coop-lab/init.luau`, `crates/h7-plugin/tests/cooperation.rs`
- Test: `stdlib.rs` unit test; `tests/cooperation.rs`

**Interfaces:**
- Consumes: Task 4 (`h7.task.{spawn, any}`, `join`, `cancel`, `status`, `finally`), Task 2 (`h7.sessions.label`, `create` with `labels`), M5 `h7.sessions.{create, get, send, wait, interrupt, close}`, `h7.plugin.name`.
- Produces: `h7.workflow.{run, get, list}`, `wf:{cancel, wait, status}`, the `cx` and `result` shapes of Shared contracts; coop-lab's `/wf-*` commands.

- [ ] **Step 1: Failing tests**

`stdlib.rs` `mod tests`:

```rust
    #[test]
    fn no_workflow_starts_while_the_plugin_loads() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let text = |values: mlua::MultiValue| values.into_iter().next().unwrap().to_string().unwrap();
            let out = st.run("return tostring(#h7.workflow.list())", Duration::from_secs(1)).await.unwrap();
            assert_eq!(text(out), "0");
            st.open_registry();
            let out = st
                .run(
                    r#"local ok, e = pcall(h7.workflow.run, { name = "w", steps = { { name = "a", run = function() end } } })
                       return e.code .. " " .. tostring(#h7.workflow.list())"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            // The task underneath cannot start while the plugin loads.
            assert_eq!(text(out), "invalid_argument 0");
        });
    }
```

Append to `coop-lab/init.luau`:

```lua
local function report(ctx, label)
    return function(result)
        local parts = {}
        for _, step in result.steps do
            table.insert(parts, step.name .. "=" .. step.status)
        end
        table.sort(parts)
        local text = label .. " " .. result.status
        if result.status == "done" then
            text ..= ": " .. tostring(result.output)
        end
        if result.error then
            text ..= " (" .. result.error.code .. ")"
        end
        ctx.notice(text .. " [" .. table.concat(parts, ",") .. "]")
    end
end

h7.command("wf-seq", function(_, ctx)
    h7.workflow.run({
        name = "seq",
        steps = {
            { name = "a", run = function(_, input) return input .. ">a" end },
            { name = "b", run = function(_, input) h7.sleep(10) return input .. ">b" end },
            { name = "c", run = function(cx, input) return input .. ">c|" .. cx.results.a end },
        },
        on_end = report(ctx, "seq"),
    }, "start")
end)

h7.command("wf-par", function(_, ctx)
    h7.workflow.run({
        name = "par",
        steps = {
            { name = "p", parallel = {
                { name = "x", run = function(_, input) h7.sleep(50) return input .. "x" end },
                { name = "y", run = function(_, input) h7.sleep(10) return input .. "y" end },
            } },
            { name = "join", run = function(_, out) return out.x .. "+" .. out.y end },
        },
        on_end = report(ctx, "par"),
    }, "-")
end)

h7.command("wf-fail", function(_, ctx)
    h7.workflow.run({
        name = "fail",
        steps = {
            { name = "p", parallel = {
                { name = "slow", run = function() h7.sleep(5000) return "late" end },
                { name = "bad", run = function() h7.sleep(20) error({ code = "bad", message = "no" }) end },
            } },
            { name = "never", run = function() return "ran" end },
        },
        on_end = report(ctx, "fail"),
    })
end)

h7.command("wf-timeout", function(_, ctx)
    h7.workflow.run({
        name = "slow",
        timeout = 100,
        steps = { { name = "wait", run = function() h7.sleep(5000) end } },
        on_end = report(ctx, "slow"),
    })
end)

h7.command("wf-sessions", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    h7.workflow.run({
        name = "talk",
        close_sessions = true,
        steps = {
            { name = "hello", run = function(cx)
                local worker = cx.session({ backend = me.backend, cwd = me.cwd, role = "worker" })
                local labels = h7.sessions.get(worker).labels
                return labels.role .. "@" .. labels.workflow .. " " .. cx.ask(worker, "hello")
            end },
        },
        on_end = report(ctx, "talk"),
    })
end)

local held
h7.command("wf-hold", function(_, ctx)
    local me = h7.sessions.get(ctx.session)
    held = h7.workflow.run({
        name = "hold",
        steps = {
            { name = "stuck", run = function(cx)
                -- The fake's `approve` asks for approval and waits for an answer that never comes.
                local worker = cx.session({ backend = me.backend, cwd = me.cwd, role = "worker" })
                return cx.ask(worker, "approve")
            end },
        },
        on_end = report(ctx, "hold"),
    })
    local listed = h7.workflow.list()
    ctx.notice("holding " .. held.id .. " " .. #listed .. " " .. tostring(h7.workflow.get(held.id) == held))
end)

h7.command("wf-release", function(_, ctx)
    held:cancel()
    local result = held:wait()
    ctx.notice("released " .. result.status .. " " .. held:status().status .. " " .. #h7.workflow.list())
end)

h7.command("wf-bad", function(_, ctx)
    local f = function() end
    local specs = {
        {},
        { name = "Bad", steps = { { name = "a", run = f } } },
        { name = "x", steps = {} },
        { name = "x", steps = { { name = "a" } } },
        { name = "x", steps = { { name = "a", run = f }, { name = "a", run = f } } },
        { name = "x", steps = { { name = "a", run = f, parallel = { { name = "b", run = f } } } } },
        { name = "x", timeout = 0, steps = { { name = "a", run = f } } },
    }
    local codes = {}
    for _, spec in specs do
        local ok, e = pcall(h7.workflow.run, spec)
        table.insert(codes, ok and "ok" or e.code)
    end
    ctx.notice(table.concat(codes, " "))
end)
```

`tests/cooperation.rs` (add `use h7_protocol::event::{AgentEvent, SessionState};` below `mod support;`):

```rust
async fn workflow_notice(h: &Harness, s: &str, command: &str, label: &str) -> String {
    h.run_command(s, command, "").await.unwrap();
    h.wait_notice(s, |t| t.starts_with(&format!("{label} "))).await
}

#[tokio::test]
async fn steps_run_in_order_and_pass_their_output_on() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-seq", "seq").await;
    assert_eq!(text, "seq done: start>a>b>c|start>a [a=done,b=done,c=done]");
}

#[tokio::test]
async fn parallel_branches_get_the_same_input_and_their_outputs_are_joined() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-par", "par").await;
    assert_eq!(text, "par done: -x+-y [join=done,p/x=done,p/y=done,p=done]");
}

#[tokio::test]
async fn a_failing_branch_cancels_its_siblings_and_stops_the_workflow() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-fail", "fail").await;
    // `slow` would have been `done` after 5 s had it not been cancelled; `never` never started.
    assert_eq!(text, "fail failed (bad) [p/bad=failed,p/slow=cancelled,p=failed]");
}

#[tokio::test]
async fn a_workflow_ends_at_its_timeout() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-timeout", "slow").await;
    assert_eq!(text, "slow timeout [wait=timeout]");
}

#[tokio::test]
async fn workflow_sessions_are_labelled_asked_and_closed() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    let text = workflow_notice(&h, &s, "wf-sessions", "talk").await;
    assert!(text.starts_with("talk done: worker@coop-lab:"), "{text}");
    assert!(text.ends_with(" echo: hello [hello=done]"), "{text}");
    let worker = h.wait_session(|i| i.labels.get("role").map(String::as_str) == Some("worker")).await;
    assert!(worker.labels["workflow"].starts_with("coop-lab:"));
    let worker = h.wait_session(|i| i.id == worker.id && i.state == SessionState::Exited).await;
    assert_eq!(worker.state, SessionState::Exited);
}

#[tokio::test]
async fn cancelling_a_workflow_interrupts_its_sessions() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "wf-hold", "").await.unwrap();
    let holding = h.last_notice(&s).await;
    assert!(holding.starts_with("holding coop-lab:") && holding.ends_with(" 1 true"), "{holding}");
    let worker = h.wait_session(|i| i.labels.get("role").map(String::as_str) == Some("worker") && i.pending_approvals == 1).await;
    h.run_command(&s, "wf-release", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, "released cancelled cancelled 0");
    // The report of on_end came first: it ran inside the workflow's finally, before wait returned.
    let events = h.all_events(&s).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text == "hold cancelled [stuck=cancelled]")));
    // The worker's turn was interrupted: it ended in error, and the session is still there.
    h.wait_event(&worker.id, |e| matches!(e, AgentEvent::TurnCompleted { is_error: true, .. })).await;
    assert_ne!(h.info(&worker.id).await.state, SessionState::Exited);
}

#[tokio::test]
async fn bad_workflow_specs_are_refused() {
    let h = Harness::start(&["coop-lab"]).await;
    let s = h.session().await;
    h.run_command(&s, "wf-bad", "").await.unwrap();
    assert_eq!(h.last_notice(&s).await, ["invalid_argument"; 7].join(" "));
}
```

(`table.sort` compares bytes and `/` sorts before `=`, so `p/…` entries come before `p=…`, hence the orders above.)

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p h7-plugin --test cooperation`
Expected: the new workflow tests FAIL (`h7.workflow` is nil); the label and mailbox tests still PASS.

- [ ] **Step 3: Implement**

`stdlib.rs` `MODULES` gains `("workflow", include_str!("std/workflow.luau")),` after `mailbox`.

`crates/h7-plugin/src/std/workflow.luau`:

```lua
-- @h7/workflow: steps in order or in parallel over the sessions API, with
-- cancellation. Library code embedded in H7, not a plugin: it registers
-- nothing and runs with the grants of the plugin that calls it (sessions made
-- by cx.session need sessions = "drive").
--
-- A workflow is one h7.task; each parallel branch is a child task, so
-- cancelling the workflow (or its timeout, or a failing branch) ends every
-- branch that is still running, at once.
local h7 = ...

local DEFAULT_TIMEOUT = 30 * 60 * 1000   -- limits::TASK_BUDGET
local MOST_TIMEOUT = 4 * 3600 * 1000     -- limits::MAX_TASK_BUDGET
local NAME = "^[a-z][a-z0-9_-]*$"

local running = {}   -- id -> workflow, for this plugin

local function invalid(message)
    error({ code = "invalid_argument", message = "h7.workflow: " .. message }, 0)
end

local function check_name(name, what)
    if type(name) ~= "string" or #name == 0 or #name > 32 or not string.match(name, NAME) then
        invalid(what .. " must match [a-z][a-z0-9_-]* (at most 32 characters)")
    end
end

local function check_steps(steps, where)
    if type(steps) ~= "table" or #steps == 0 then
        invalid(where .. ": steps must be a non-empty array")
    end
    local seen = {}
    for i, step in ipairs(steps) do
        if type(step) ~= "table" then
            invalid(string.format("%s: step %d is not a table", where, i))
        end
        check_name(step.name, string.format("%s: the name of step %d", where, i))
        if seen[step.name] then
            invalid(where .. ": two steps are named " .. step.name)
        end
        seen[step.name] = true
        if step.parallel ~= nil then
            if step.run ~= nil then
                invalid(where .. ": step " .. step.name .. " has both run and parallel")
            end
            check_steps(step.parallel, where .. "/" .. step.name)
        elseif type(step.run) ~= "function" then
            invalid(where .. ": step " .. step.name .. " needs run = function(cx, input) or parallel = { … }")
        end
    end
end

-- Steps -------------------------------------------------------------------

local function new_record(state, path)
    local record = { name = path, status = "running", ms = 0, started = h7.now() }
    table.insert(state.steps, record)
    return record
end

local function close_record(record, status)
    record.status = status
    record.ms = h7.now() - record.started
end

local run_step, run_parallel

local function run_steps(cx, steps, input, task, state)
    local value = input
    for _, step in ipairs(steps) do
        value = run_step(cx, step, step.name, value, task, state)
    end
    return value
end

run_step = function(cx, step, path, input, task, state, record)
    record = record or new_record(state, path)
    state.step = path
    local ok, result = pcall(function()
        if step.parallel then
            return run_parallel(cx, step, path, input, task, state)
        end
        return step.run(cx, input)
    end)
    if not ok then
        close_record(record, "failed")
        error(result, 0)
    end
    close_record(record, "done")
    cx.results[path] = result
    return result
end

run_parallel = function(cx, step, path, input, task, state)
    local branches = {}
    for _, branch in ipairs(step.parallel) do
        local branch_path = path .. "/" .. branch.name
        local record = new_record(state, branch_path)
        local child = h7.task.spawn(function(self)
            return run_step(cx, branch, branch_path, input, self, state, record)
        end, { parent = task })
        table.insert(branches, { task = child, name = branch.name, record = record })
    end
    local outputs, pending = {}, table.clone(branches)
    while #pending > 0 do
        local tasks = {}
        for i, b in pending do
            tasks[i] = b.task
        end
        local first = h7.task.any(tasks)
        local index = 1
        for i, b in pending do
            if b.task == first then
                index = i
            end
        end
        local b = table.remove(pending, index)
        local ok, value = pcall(b.task.join, b.task)
        if not ok then
            -- Fail fast: the other branches end now.
            for _, other in pending do
                other.task:cancel()
                close_record(other.record, "cancelled")
            end
            for _, other in pending do
                pcall(other.task.join, other.task)
            end
            error(value, 0)
        end
        outputs[b.name] = value
    end
    return outputs
end

-- Sessions ----------------------------------------------------------------

-- h7.sessions.wait waits at most limits::WAIT_DEFAULT per call: longer waits are slices.
local WAIT_SLICE = 600000

local function finish_turn(wf, session, turn, opts)
    local deadline = if opts and opts.timeout then h7.now() + opts.timeout else wf.deadline
    local done
    while true do
        local left = math.max(1, math.floor(deadline - h7.now()))
        local ok, result = pcall(h7.sessions.wait, session, { turn = turn, timeout = math.min(left, WAIT_SLICE) })
        if ok then
            done = result
            break
        end
        if type(result) ~= "table" or result.code ~= "timeout" or h7.now() >= deadline then
            error(result, 0)
        end
    end
    if done.turn == nil then
        error({
            code = "failed",
            message = string.format("%s exited before turn %d ended", session, turn),
        }, 0)
    end
    if done.is_error then
        error({
            code = "failed",
            message = string.format("turn %d of %s failed: %s", turn, session, tostring(done.result)),
        }, 0)
    end
    return done.result or ""
end

local function make_cx(wf)
    local cx = { id = wf.id, name = wf.name, results = {} }
    function cx.session(opts)
        if type(opts) ~= "table" then
            invalid("cx.session(opts): opts must be a table")
        end
        local create = table.clone(opts)
        local labels = table.clone(opts.labels or {})
        labels.workflow = wf.id
        if opts.role ~= nil then
            labels.role = opts.role
        end
        create.role = nil
        create.labels = labels
        local id = h7.sessions.create(create)
        table.insert(wf.sessions, id)
        return id
    end
    function cx.ask(session, text, opts)
        return finish_turn(wf, session, h7.sessions.send(session, text), opts)
    end
    function cx.relay(from, to, text, opts)
        return finish_turn(wf, to, h7.sessions.send(to, text, { from = from }), opts)
    end
    function cx.label(session, labels)
        return h7.sessions.label(session, labels)
    end
    return cx
end

-- Workflows ---------------------------------------------------------------

local function handle(wf)
    return table.freeze({
        id = wf.id,
        name = wf.name,
        cancel = function()
            wf.task:cancel()
        end,
        wait = function()
            pcall(wf.task.join, wf.task)
            return wf.result or { status = wf.task:status(), steps = wf.state.steps, sessions = wf.sessions }
        end,
        status = function()
            return { status = wf.state.status, step = wf.state.step }
        end,
    })
end

local function cleanup(wf, spec, outcome)
    local state = wf.state
    state.status = outcome.status
    for _, record in state.steps do
        if record.status == "running" or
            (record.status ~= "done" and (outcome.status == "timeout" or outcome.status == "cancelled")) then
            close_record(record, outcome.status == "failed" and "cancelled" or outcome.status)
        end
        record.started = nil
    end
    for _, id in wf.sessions do
        if outcome.status ~= "done" then
            local ok, info = pcall(h7.sessions.get, id)
            if ok and (info.state == "running" or info.state == "starting") then
                pcall(h7.sessions.interrupt, id)
            end
        end
        if spec.close_sessions then
            pcall(h7.sessions.close, id)
        end
    end
    wf.result = {
        status = outcome.status,
        output = outcome.value,
        error = outcome.error,
        steps = state.steps,
        sessions = table.clone(wf.sessions),
    }
    running[wf.id] = nil
    if spec.on_end then
        local ok, e = pcall(spec.on_end, wf.result)
        if not ok then
            h7.log.warn("workflow " .. wf.id .. ": on_end failed: " .. tostring(type(e) == "table" and e.message or e))
        end
    end
end

local function run(spec, input)
    if type(spec) ~= "table" then
        invalid("run(spec, input?): spec must be a table")
    end
    check_name(spec.name, "the workflow name")
    check_steps(spec.steps, spec.name)
    if spec.on_end ~= nil and type(spec.on_end) ~= "function" then
        invalid("on_end must be a function")
    end
    local timeout = spec.timeout or DEFAULT_TIMEOUT
    if type(timeout) ~= "number" or timeout % 1 ~= 0 or timeout < 1 or timeout > MOST_TIMEOUT then
        invalid("timeout is a whole number of milliseconds, at most 4 hours")
    end
    local wf = {
        name = spec.name,
        sessions = {},
        deadline = h7.now() + timeout,
        state = { status = "running", step = nil, steps = {} },
    }
    local cx
    wf.task = h7.task.spawn(function(self)
        return run_steps(cx, spec.steps, input, self, wf.state)
    end, {
        timeout = timeout,
        finally = function(outcome)
            cleanup(wf, spec, outcome)
        end,
    })
    -- The task starts only once this caller yields: cx is ready by then.
    wf.id = h7.plugin.name .. ":" .. wf.task.id
    cx = make_cx(wf)
    wf.handle = handle(wf)
    running[wf.id] = wf
    return wf.handle
end

return table.freeze({
    run = run,
    get = function(id)
        local wf = running[id]
        return wf and wf.handle
    end,
    list = function()
        local out = {}
        for id, wf in running do
            table.insert(out, { id = id, name = wf.name, step = wf.state.step })
        end
        table.sort(out, function(a, b)
            return a.id < b.id
        end)
        return out
    end,
})
```

(`finish_turn` waits in slices of `WAIT_SLICE` because `h7.sessions.wait` caps its timeout at `WAIT_DEFAULT` (Check 8). Errors raised inside `finish_turn` and `invalid` use level 0, so the table reaches the step's `pcall` as is. `cx.results` is keyed by path; a parallel step's output is keyed by branch name. When the budget fires, the gate keeps raising until the task's call is dropped; `cleanup` runs afterwards in the task's `finally`, so the step records are set from the outcome, not from what the cut code managed to do.)

- [ ] **Step 4: Run the tests**

Run: `cargo test -p h7-plugin`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin
git commit -m "Standard library: h7.workflow runs steps in order or in parallel, with cancellation"
```

---

### Task 7: The test-only `review-loop` example, README, the manual check

**Files:**
- Create: `crates/h7-plugin/tests/plugins/review-loop/{init.luau,plugin.toml}`
- Modify: `crates/h7-plugin/tests/cooperation.rs`, `crates/h7-plugin/tests/primitives.rs` (`every_test_plugin_loads_together`), `crates/h7-plugin/tests/plugins/README.md`, `README.md`
- Test: `tests/cooperation.rs`, `tests/primitives.rs`

**Interfaces:**
- Consumes: Tasks 1-6; M5 relays (`AgentEvent::Relay { from, to, hop, text }`), the fake backend's echo and `approve`.
- Produces: the proof of §9.3 end to end; the README section; the manual record.

- [ ] **Step 1: The example**

`crates/h7-plugin/tests/plugins/review-loop/plugin.toml`:

```toml
[plugin]
description = "Test-only: implement in one session, review in another, hand the findings back once"

[permissions]
sessions = "drive"
memory = ["project"]
```

`crates/h7-plugin/tests/plugins/review-loop/init.luau`:

```lua
-- Test-only example (M7): implement in one session, review in another, hand
-- the findings back once. H7 does not ship or install it.
--
-- Three steps of one h7.workflow: an implementer session does the task; a
-- reviewer session gets the work as a relay (hop 1) and its findings go to
-- the implementer's inbox; the findings are taken from the inbox and relayed
-- back to the implementer once (hop 2), whose answer ends the loop.
local running = {}   -- origin session -> workflow

local function inbox(session)
    return h7.mailbox.open("review-loop", { scope = "project", session = session })
end

h7.command({
    name = "review-loop",
    description = "Implement a task, review it in another session, apply the findings once",
}, function(task, ctx)
    if task == "" then
        error({ code = "invalid_argument", message = "usage: /review-loop <task>" })
    end
    if running[ctx.session] then
        error({ code = "invalid_argument", message = "a review loop is already running for this session" })
    end
    local me = h7.sessions.get(ctx.session)
    local box = inbox(ctx.session)
    local wf = h7.workflow.run({
        name = "review-loop",
        steps = {
            { name = "implement", run = function(cx, input)
                local implementer = cx.session({ backend = me.backend, cwd = me.cwd, role = "implementer" })
                return { implementer = implementer, work = cx.ask(implementer, input) }
            end },
            { name = "review", run = function(cx, state)
                local reviewer = cx.session({ backend = me.backend, cwd = me.cwd, role = "reviewer" })
                local findings = cx.relay(state.implementer, reviewer,
                    "Review this work. List concrete findings, most important first:\n\n" .. state.work)
                box:post(state.implementer, { findings = findings }, { from = reviewer })
                return state
            end },
            { name = "fix", run = function(cx, state)
                local messages = box:take(state.implementer)
                if #messages ~= 1 then
                    error({ code = "failed", message = "expected one set of findings, found " .. #messages })
                end
                local m = messages[1]
                return cx.relay(m.from, state.implementer, "Apply these review findings:\n\n" .. m.body.findings)
            end },
        },
        on_end = function(result)
            running[ctx.session] = nil
            if result.status == "done" then
                ctx.notice("review-loop done: " .. result.output)
                return
            end
            local at = "?"
            for _, step in result.steps do
                if step.status ~= "done" then
                    at = step.name
                    break
                end
            end
            ctx.notice("review-loop " .. result.status .. " at " .. at, "warn")
        end,
    }, task)
    running[ctx.session] = wf
    ctx.notice("review-loop started: " .. wf.id)
end)

h7.command({ name = "review-stop", description = "Stop the review loop started from this session" }, function(_, ctx)
    local wf = running[ctx.session]
    if not wf then
        ctx.notice("no review loop is running for this session")
        return
    end
    wf:cancel()
    wf:wait()
end)

h7.command({ name = "review-inbox", description = "Count the findings waiting for a session" }, function(session, ctx)
    ctx.notice(inbox(ctx.session):count(session) .. " messages")
end)
```

- [ ] **Step 2: Failing tests**

`tests/cooperation.rs`:

```rust
fn with_role<'a>(sessions: &'a [h7_protocol::methods::SessionInfo], role: &str) -> Vec<&'a h7_protocol::methods::SessionInfo> {
    sessions.iter().filter(|s| s.labels.get("role").map(String::as_str) == Some(role)).collect()
}

#[tokio::test]
async fn review_loop_implements_reviews_and_hands_the_findings_back_once() {
    let h = Harness::start(&["review-loop"]).await;
    let project = h.project_dir();
    let origin = h.session_in(&project).await;
    h.run_command(&origin, "review-loop", "add a test").await.unwrap();
    let started = h.last_notice(&origin).await;
    let wf = started.strip_prefix("review-loop started: ").unwrap_or_else(|| panic!("{started}")).to_string();
    assert!(wf.starts_with("review-loop:"), "{wf}");
    let done = h.wait_notice(&origin, |t| t.starts_with("review-loop ") && !t.starts_with("review-loop started")).await;
    assert!(done.starts_with("review-loop done: echo: Apply these review findings:"), "{done}");

    let sessions = h.sessions().await;
    let implementers = with_role(&sessions, "implementer");
    let reviewers = with_role(&sessions, "reviewer");
    assert_eq!((implementers.len(), reviewers.len()), (1, 1));
    let (implementer, reviewer) = (implementers[0], reviewers[0]);
    assert_eq!(implementer.labels["workflow"], wf);
    assert_eq!(reviewer.labels["workflow"], wf);
    // Both stay, idle, for the user to look at.
    assert_eq!((implementer.state, reviewer.state), (SessionState::Idle, SessionState::Idle));

    // The reviewer got the work once, as hop 1.
    let review_events = h.all_events(&reviewer.id).await;
    let into_reviewer: Vec<_> = review_events.iter().filter_map(|e| match e {
        AgentEvent::Relay { from, to, hop, text } if *to == reviewer.id => Some((from.clone(), *hop, text.clone())),
        _ => None,
    }).collect();
    assert_eq!(into_reviewer.len(), 1);
    assert_eq!((into_reviewer[0].0.as_str(), into_reviewer[0].1), (implementer.id.as_str(), 1));
    assert!(into_reviewer[0].2.ends_with("\n\necho: add a test"), "{}", into_reviewer[0].2);

    // The findings came back to the implementer exactly once, as hop 2.
    let implement_events = h.all_events(&implementer.id).await;
    let into_implementer: Vec<_> = implement_events.iter().filter_map(|e| match e {
        AgentEvent::Relay { from, to, hop, text } if *to == implementer.id => Some((from.clone(), *hop, text.clone())),
        _ => None,
    }).collect();
    assert_eq!(into_implementer.len(), 1);
    assert_eq!((into_implementer[0].0.as_str(), into_implementer[0].1), (reviewer.id.as_str(), 2));
    assert!(into_implementer[0].2.starts_with("Apply these review findings:\n\necho: Review this work."), "{}", into_implementer[0].2);
    // Two turns for the implementer (the task, the findings), one for the reviewer.
    let turns = |events: &[AgentEvent]| events.iter().filter(|e| matches!(e, AgentEvent::TurnCompleted { is_error: false, .. })).count();
    assert_eq!((turns(&implement_events), turns(&review_events)), (2, 1));

    // The findings were taken from the inbox: nothing is left to hand back again.
    h.run_command(&origin, "review-inbox", &implementer.id).await.unwrap();
    assert_eq!(h.last_notice(&origin).await, "0 messages");
}

#[tokio::test]
async fn review_stop_cancels_the_loop_and_interrupts_the_implementer() {
    let h = Harness::start(&["review-loop"]).await;
    let origin = h.session().await;
    // The fake's `approve` asks for an approval and waits: the implement step stays in its turn.
    h.run_command(&origin, "review-loop", "approve").await.unwrap();
    let implementer = h.wait_session(|s| s.labels.get("role").map(String::as_str) == Some("implementer") && s.pending_approvals == 1).await;
    h.run_command(&origin, "review-stop", "").await.unwrap();
    assert_eq!(h.last_notice(&origin).await, "review-loop cancelled at implement");
    h.wait_event(&implementer.id, |e| matches!(e, AgentEvent::TurnCompleted { is_error: true, .. })).await;
    assert!(with_role(&h.sessions().await, "reviewer").is_empty());
    // A new loop may start once the old one is over.
    h.run_command(&origin, "review-loop", "again").await.unwrap();
    assert!(h.last_notice(&origin).await.starts_with("review-loop started: "));
}

#[tokio::test]
async fn review_loop_refuses_bad_use() {
    let h = Harness::start(&["review-loop"]).await;
    let origin = h.session().await;
    let error = h.run_command(&origin, "review-loop", "").await.unwrap_err();
    assert!(error.message.contains("usage: /review-loop <task>"), "{}", error.message);
    h.run_command(&origin, "review-stop", "").await.unwrap();
    assert_eq!(h.last_notice(&origin).await, "no review loop is running for this session");
    h.run_command(&origin, "review-loop", "approve").await.unwrap();
    let error = h.run_command(&origin, "review-loop", "twice").await.unwrap_err();
    assert!(error.message.contains("already running"), "{}", error.message);
    h.run_command(&origin, "review-stop", "").await.unwrap();
}
```

`tests/primitives.rs`, `every_test_plugin_loads_together` (added by M5's last task): add `"coop-lab"` and `"review-loop"` to `names`.

`crates/h7-plugin/tests/plugins/README.md`: its first sentence names the test files the fixtures serve; make it `(tests/primitives.rs and tests/cooperation.rs)`. Nothing else changes there: `coop-lab` and `review-loop` are test-only like the rest.

- [ ] **Step 3: Run them**

Run: `cargo test -p h7-plugin --test cooperation review && cargo test -p h7-plugin --test primitives every_test_plugin && cargo test -p h7-plugin --test not_shipped`
Expected: PASS (the example uses only APIs from Tasks 1-6; a failure here is a bug in those tasks, fixed there with a test of its own).

- [ ] **Step 4: README**

Add "What changed in milestone 7" after milestone 5's section (or 6's, whichever is last):
- Sessions carry labels; the `role` label shows in the session switcher. Plugins set them with `h7.sessions.label(id, { role = "reviewer", other = false })` (needs `sessions = "drive"`) or at `h7.sessions.create({ …, labels = { … } })`. Limits: 16 labels, keys `[a-z][a-z0-9_.-]*` (≤ 32), values 1 to 64 characters. Labels live as long as the session, are visible in `session.list` (`SessionInfo.labels`), and mean nothing to the core besides `role` being shown.
- `h7.task`: background work beyond a command's 10 s, with the table of Shared contracts; budgets (30 min default, 4 h at most, `finally` 10 s), 64 at once, structured cancellation, everything ends with the plugin.
- H7's Luau standard library: embedded in the binary, loaded into every plugin as `h7.workflow` and `h7.mailbox`; library code, not plugins; it runs with your plugin's grants. `require("@h7/…")` is not needed and refused.
- `h7.workflow`: the spec, `cx`, `result` and cancellation rules of Shared contracts, with the `review-loop` example inline (from `crates/h7-plugin/tests/plugins/review-loop/init.luau`, labelled as a test fixture that H7 does not install).
- `h7.mailbox`: the contract of Shared contracts; inboxes are memory values, so they follow the memory scopes and limits of milestone 5.
- Current limits: workflows and tasks do not survive a plugin reload or a server restart; sessions a workflow made stay open unless `close_sessions` is set; relays between workflow sessions count hops like any other (at most 4 per chain).

- [ ] **Step 5: Commit**

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
git add crates/h7-plugin README.md
git commit -m "M7: the test-only review-loop proves workflows, labels and the mailbox together; README"
```

- [ ] **Step 6 (manual, the real Claude CLI, at most three runs)**

Debug build only (`target/debug/h7` of this worktree; never a release binary). Everything in a scratch directory under the worktree's `.superpowers/sdd/scratch/`: an isolated `H7_HOME` there, a scratch git repository with one small source file, `crates/h7-plugin/tests/plugins/review-loop` copied into `<scratch home>/plugins/` by hand and approved with `h7 plugin approve review-loop --yes`. Never bypass permissions (no `bypassPermissions`, no dangerously-skip flags); answer approvals in the TUI. Stop the server afterwards with `h7 server stop` using the same debug binary and `H7_HOME`. If the real CLI is unavailable or refuses, mark this step BLOCKED in the report and go on; a check that cannot be run within the three runs, or needs a human at a terminal, is recorded as "owner manual check: …" and does not block the task:
1. In the TUI, `/review-loop add a one-line comment at the top of <file>`. Approve the implementer's edit when asked. Expected: `review-loop started: review-loop:1`, two new sessions in the switcher showing `implementer` and `reviewer`, `relay` lines in both transcripts (hop 1 into the reviewer, hop 2 back), then `review-loop done: …`.
2. `/review-loop <a larger task>`, then `/review-stop` while the implementer is working. Expected: `review-loop cancelled at implement` (or `at review`), the running turn stops, no further relay.
3. `h7 ls` after both: the sessions are listed; none was closed.

Record what was observed (any difference from the fake's behaviour, e.g. in how Claude answers an interrupt) in the README's milestone 7 section under "Checked by hand". If a relay or an interrupt does not reach Claude as M5 describes, stop and report BLOCKED with the evidence.

Confirm the CI run is green on ubuntu, windows and macos.

---

## Task order and parallelism

| Wave | Tasks | Why they do not collide |
|---|---|---|
| 1 | 1 | protocol and core types the rest uses |
| 2 | 2 ‖ 3 | `h7-plugin` sessions API and harness ‖ `crates/h7/src/tui/view.rs` |
| 3 | 4 | `h7-plugin` `api/mod.rs`, prelude, new `api/task.rs` (after 2: same files) |
| 4 | 5 → 6 | the stdlib loader, then the module that needs it (same `stdlib.rs`, same test plugin) |
| 5 | 7 | everything |

Dependencies: 1 —; 2 ← 1; 3 ← 1; 4 ← 2 (shares `api/mod.rs`, `prelude.luau`); 5 ← 4 (`h7.task` in the mailbox tests); 6 ← 2, 4, 5; 7 ← all.

## Done when

- `h7.sessions.label` and labels at create work against the fake backend, need `sessions = "drive"`, and the switcher shows a session's role; an M5 client works unchanged (`labels` absent when empty; `PROTOCOL_VERSION` is 1).
- `h7.task` runs work beyond a command's budget, joins, times out, cancels (children first, `finally` after), and ends with the plugin.
- The standard library is embedded as `@h7/mailbox` and `@h7/workflow`, loaded as `h7.mailbox` and `h7.workflow`, registers nothing, and runs with the caller's grants (`tests/not_shipped.rs`, `stdlib.rs` tests).
- `h7.workflow` runs steps in order and in parallel, fails fast, times out, cancels, interrupts and optionally closes its sessions (`coop-lab`).
- `h7.mailbox` keeps messages in order, atomically, with limits and waiting (`coop-lab`).
- The test-only `review-loop` implements in one session, reviews in another and hands the findings back exactly once (relay hops 1 and 2, the inbox emptied), and `/review-stop` cancels it and interrupts the implementer.
- H7 ships no plugin; all tests pass; CI is green on ubuntu, windows and macos; the manual check is recorded.

## Decisions made while planning

1. **The standard library is embedded, as library code, not plugins.** Its two modules are compiled into `h7-plugin` with `include_str!` (`src/std/*.luau`, chunk names `@h7/mailbox`, `@h7/workflow`) and loaded into every plugin state at build time as `h7.mailbox` and `h7.workflow`. They register nothing, have no grant and no state outside the calling plugin's heap, so they do not contradict "H7 ships no plugins": nothing runs unless a plugin calls it. One way to reach them: `require("@…")` is refused with a pointer to the `h7` fields. The `not_shipped` guard is widened to exactly these files and checks that they register nothing.
2. **`h7.task` is a public core mechanism.** The runner needs work that outlives a command's 10 s budget, runs beside other jobs, and can be cancelled as a tree; plugins cannot build that (no coroutines in the sandbox; every other job is short). It is useful on its own (background jobs, timeouts), so it is public rather than a private hook of the runner. Parallel branches are separate local tasks, never nested `invoke` calls: the gate tracks one poll at a time, and separate tasks are what M4's job model already proves safe.
3. **Cancellation is structured and immediate.** A task never outlives its parent's deadline; ending a task ends its running children first; `cancel` drops the running call at once (server-side work is aborted through `AbortOnDrop`), then `finally` runs with a 10 s budget. Cleanup that needs Luau (interrupting sessions, reporting) lives in `finally`, which is how the workflow interrupts its sessions after a cancel, a timeout or a failure. Nothing runs after the plugin stops.
4. **A role is a label.** `role` is the one label windows show; the core gives it no other meaning (what a reviewer may do is policy: a plugin picks the reviewer's mode or tools through M5's APIs). Labels are server-owned session metadata, not events (rule 3 unaffected), set only by plugins, visible to every client through `SessionInfo.labels`, kept on exited sessions, all-or-nothing on change. `h7.sessions.create` labels right after creating (two core calls in one server-side task) instead of a new `SessionCreateParams` field, so no protocol method changes.
5. **The workflow is a library over the sessions API, not a core engine.** Steps are Luau functions; the runner only sequences, parallelises, labels, waits and cleans up. Session ownership is by label (`workflow = <plugin>:<task id>`), so any plugin or window can see which sessions belong to which workflow. Sessions are kept after the workflow ends unless `close_sessions` is set, because the user usually wants to read them.
6. **Hand-back is a relay, the record is the mailbox.** `review-loop` relays the work to the reviewer (hop 1) and the findings back (hop 2), well inside M5's limit of 4; the findings pass through the implementer's inbox, and taking them empties it, which is what makes "once" checkable. The mailbox is generic: inboxes are memory values (`h7/mailbox/<name>/<to>`), updated with M5's compare-and-set `update`, so it needs no new core storage and inherits memory scopes, grants, limits and the `memory_changed` topic.
7. **Waiting for mail polls.** `box:wait` polls `take` (default every 200 ms) instead of hooking `memory_changed`: library code may not register hooks, and a 200 ms poll of one key is cheap. A plugin that wants push delivery hooks `memory_changed` itself.
8. **Test-only plugins only.** `coop-lab` proves each block on its own and `review-loop` proves them together; both live under `crates/h7-plugin/tests/plugins/`, are copied into a temporary home by the tests, and are never installed or embedded. The M5 test harness moves to `tests/support/mod.rs` so both test files share it.
