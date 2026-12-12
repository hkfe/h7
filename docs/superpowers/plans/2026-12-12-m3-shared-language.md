# H7 Milestone 3 — The Shared Language Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every backend speaks one vocabulary inside H7: tool calls and approval requests carry a `ToolKind`, H7 can say things of its own with a `Notice` event, the command type is `AgentCommand` in `h7-protocol`, backends describe themselves, and a `conform` stage between backend and bus refuses streams that break the backend contract.

**Architecture:** Small additive changes to types that exist. `h7-protocol` gains `ToolKind`, `NoticeLevel`, the `Notice` variant and the `command` module. The Claude translator maps its tool names to kinds; the fake backend emits kinds. A new `backend/conform.rs` holds the per-session checker; `Session::ingest` runs every backend event through it before the turn stamp and the bus, and a violation is recorded as a `BackendError` in place of the offending event. A test kit (`backend/kit.rs`) runs every backend's fixtures and scripts through the same checker. The TUI shows the kind next to a tool call and renders notices.

**Tech Stack:** unchanged from Milestone 2: Rust edition 2024, tokio, serde/serde_json, thiserror, async-trait, ratatui. No new dependencies.

Spec: `docs/superpowers/specs/2026-12-12-h7-simple-architecture.md`, §2 (the four rules) and §5 (M3). Milestone 1 and 2 contracts (`docs/superpowers/plans/2026-12-06-m1-core-slice.md`, `docs/superpowers/plans/2026-12-06-m2-interactive-client.md`) stay binding except where this plan changes them (`BackendCommand` becomes `AgentCommand`).

## Global Constraints

- Rust edition 2024 (`edition = "2024"` in the workspace); existing crate versions unchanged.
- No new dependencies unless unavoidable (none is needed by this plan).
- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean, and `cargo test --workspace` passing, at the end of every task.
- CI runs on ubuntu-latest, windows-latest and macos-latest (`.github/workflows/ci.yml`); no platform-only code without a `cfg` twin.
- Never run the real `claude` CLI from tests. This plan records no new fixtures.
- Fixtures sanitized: no user names, home paths, emails, keys or account ids in anything committed.
- `PROTOCOL_VERSION` stays 1. Every protocol change is additive: the new `kind` field is `#[serde(default)]`, the new `Notice` variant is read as `Unknown` by older clients (`#[serde(other)] Unknown` on `AgentEvent`, pinned by `an_unknown_event_type_is_read_as_unknown` in `event.rs`), and older clients ignore the unknown `kind` field (`AgentEvent` does not deny unknown fields).
- Rule 2 of the spec: nothing outside `crates/h7-server/src/backend/` knows which agent is running. `conform` is generic and lives in `backend/`.
- No `unwrap()`/`expect()` outside tests (`clippy.toml` allows them in tests only).
- TDD: write the failing test, watch it fail, implement, watch it pass, commit.
- One commit per task minimum, on branch `m3-agent-model`. Commit messages carry no co-author or tooling attribution lines.
- Do not push.

## File Structure

```
crates/h7-protocol/src/
  event.rs            + ToolKind, NoticeLevel, `kind` on ToolCall/ApprovalRequested, Notice variant
  command.rs          new: AgentCommand (was h7-server's BackendCommand)
  lib.rs              + pub mod command
crates/h7-server/src/
  backend/mod.rs      AgentCommand re-exported, BackendInfo, Backend::describe, + conform, + kit (tests)
  backend/claude.rs   tool_kind(); kinds on ToolCall/ApprovalRequested; cancel resolves only known requests
  backend/fake.rs     kind on `approve`; new `tool` script
  backend/process.rs  BackendCommand -> AgentCommand
  backend/conform.rs  new: the three invariants
  backend/kit.rs      new (cfg(test)): every backend's fixtures and scripts through conform
  session.rs          BackendCommand -> AgentCommand; conform stage in ingest
crates/h7-server/tests/server.rs   kind in the fake's approval event
crates/h7/src/
  render.rs           Notice lines; `..` in patterns
  tui/transcript.rs   Item::Tool gains kind; `⏵ Name (kind)  summary`; Notice items
  tui/app.rs          `..` in the approval pattern
  tui/view.rs         test of the kind on screen
README.md             "What changed in milestone 3"; UI legend
```

## Shared contracts

```rust
// h7-protocol/src/event.rs
#[serde(rename_all = "snake_case")]
pub enum ToolKind { Read, Edit, Shell, Search, Web, Plugin, #[default] #[serde(other)] Other }
impl ToolKind { pub fn as_str(self) -> &'static str }       // "read", "edit", ...

#[serde(rename_all = "snake_case")]
pub enum NoticeLevel { Error, Warn, #[serde(other)] Info }  // `other` must be the last variant

AgentEvent::ToolCall { id: String, name: String, #[serde(default)] kind: ToolKind, input: Value }
AgentEvent::ApprovalRequested { id: String, tool: String, #[serde(default)] kind: ToolKind, input: Value }
AgentEvent::Notice { level: NoticeLevel, text: String }    // wire: {"type":"notice","level":"warn","text":"..."}

// h7-protocol/src/command.rs
pub enum AgentCommand { UserMessage(String), Interrupt, Approval { id: String, approved: bool }, Shutdown }

// h7-server/src/backend/mod.rs
pub use h7_protocol::command::AgentCommand;
pub struct BackendInfo { pub name: &'static str, pub tool_injection: bool }
trait Backend { fn name(&self) -> &'static str; fn describe(&self) -> BackendInfo /* default: tool_injection false */; async fn spawn(..) }

// h7-server/src/backend/conform.rs
pub enum Violation { UnknownToolResult(String), ResolvedNotOpen(String), AfterExit }
impl Violation { pub fn into_event(self) -> AgentEvent }    // BackendError { "backend event dropped: <violation>" }
pub struct Conform;                                         // Default
impl Conform { pub fn check(&mut self, event: &AgentEvent) -> Result<(), Violation> }

// h7-server/src/backend/claude.rs
pub fn tool_kind(name: &str) -> ToolKind
```

Claude tool names to kinds (spec §5.1): `Read`, `Glob`, `LS` → `read`; `Edit`, `Write`, `MultiEdit`, `NotebookEdit` → `edit`; `Bash` → `shell`; `Grep` → `search`; `WebFetch`, `WebSearch` → `web`; names starting `mcp__h7__` → `plugin`; anything else → `other`. The recorded fixtures use `Read` (`tool.jsonl`) and `Write` (the three `approval_*.jsonl`).

The invariants (spec §5.4), as checked on the backend's own stream:

1. A `ToolResult` names a `ToolCall` id already seen in this session. An `ApprovalRequested` may name a tool call or a fresh id, so it is not checked; it opens the request (again, if the id was used before).
2. An `ApprovalResolved` names a request the backend opened and has not resolved since.
3. Nothing follows `SessionExited`.

---

### Task 1: Types — ToolKind, Notice, AgentCommand, BackendInfo

**Files:**
- Modify: `crates/h7-protocol/src/event.rs`
- Create: `crates/h7-protocol/src/command.rs`
- Modify: `crates/h7-protocol/src/lib.rs`
- Modify: `crates/h7-server/src/backend/mod.rs`
- Modify: `crates/h7-server/src/backend/claude.rs` (constructors, `describe`, two test sites)
- Modify: `crates/h7-server/src/backend/fake.rs` (rename, `describe`, kind on `approve`, docs)
- Modify: `crates/h7-server/src/backend/process.rs` (rename only)
- Modify: `crates/h7-server/src/session.rs` (rename, one test helper)
- Modify: `crates/h7-server/tests/server.rs` (one test helper)
- Modify: `crates/h7/src/render.rs`, `crates/h7/src/tui/transcript.rs`, `crates/h7/src/tui/app.rs`, `crates/h7/src/tui/view.rs` (compile fixes only)
- Modify: `README.md`

**Interfaces:**
- Consumes: nothing new.
- Produces: `h7_protocol::event::{ToolKind, NoticeLevel}`, `ToolKind::as_str`, `AgentEvent::Notice { level, text }`, the `kind` fields, `h7_protocol::command::AgentCommand`, `h7_server::backend::{AgentCommand, BackendInfo}`, `Backend::describe`. After this task the Claude translator still emits `ToolKind::Other` (Task 2 maps names); the fake's `approve` request already carries `ToolKind::Shell`; clients show nothing for `Notice` yet (Task 4).

- [ ] **Step 1: Write the failing protocol tests**

In `crates/h7-protocol/src/event.rs`, in `mod tests`, change the two tool events of `every_variant_round_trips` and add a notice to its list (after the `Raw` entry):

```rust
            AgentEvent::ToolCall {
                id: "1".into(),
                name: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({"c": "ls"}),
            },
```

```rust
            AgentEvent::ApprovalRequested {
                id: "2".into(),
                tool: "Bash".into(),
                kind: ToolKind::Shell,
                input: json!({}),
            },
```

```rust
            AgentEvent::Notice {
                level: NoticeLevel::Warn,
                text: "plugin slow".into(),
            },
```

Then add these tests at the end of `mod tests`:

```rust
    #[test]
    fn tool_events_carry_their_kind_on_the_wire() {
        let call = AgentEvent::ToolCall {
            id: "1".into(),
            name: "Bash".into(),
            kind: ToolKind::Shell,
            input: json!({"command": "ls"}),
        };
        assert_eq!(
            serde_json::to_value(&call).unwrap(),
            json!({"type": "tool_call", "id": "1", "name": "Bash", "kind": "shell", "input": {"command": "ls"}})
        );
        let asked = AgentEvent::ApprovalRequested {
            id: "a1".into(),
            tool: "Write".into(),
            kind: ToolKind::Edit,
            input: json!({}),
        };
        assert_eq!(
            serde_json::to_value(&asked).unwrap(),
            json!({"type": "approval_requested", "id": "a1", "tool": "Write", "kind": "edit", "input": {}})
        );
    }

    #[test]
    fn every_kind_is_named_as_on_the_wire() {
        use ToolKind::*;
        for kind in [Read, Edit, Shell, Search, Web, Plugin, Other] {
            assert_eq!(serde_json::to_value(kind).unwrap(), json!(kind.as_str()));
        }
        assert_eq!(ToolKind::default(), ToolKind::Other);
    }

    /// A kind added by a newer server must not make the whole event unreadable.
    #[test]
    fn a_kind_from_a_newer_server_reads_as_other() {
        let newer = json!({"type": "tool_call", "id": "1", "name": "Task", "kind": "delegate", "input": null});
        let event: AgentEvent = serde_json::from_value(newer).unwrap();
        assert!(
            matches!(
                event,
                AgentEvent::ToolCall {
                    kind: ToolKind::Other,
                    ..
                }
            ),
            "{event:?}"
        );
    }

    /// Session log lines (and events from a milestone 2 server) written
    /// before kinds existed still read, with every kind `Other`.
    #[test]
    fn pre_m3_log_lines_still_read() {
        #[derive(Deserialize)]
        struct LogLine {
            seq: u64,
            event: AgentEvent,
        }
        let lines = [
            r#"{"seq":4,"event":{"type":"tool_call","id":"toolu_1","name":"Read","input":{"file_path":"note.txt"}}}"#,
            r#"{"seq":5,"event":{"type":"approval_requested","id":"a1","tool":"shell","input":{"command":"echo hi"}}}"#,
        ];
        let read: Vec<LogLine> = lines
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(read[0].seq, 4);
        assert_eq!(
            read[0].event,
            AgentEvent::ToolCall {
                id: "toolu_1".into(),
                name: "Read".into(),
                kind: ToolKind::Other,
                input: json!({"file_path": "note.txt"}),
            }
        );
        assert_eq!(read[1].seq, 5);
        assert_eq!(
            read[1].event,
            AgentEvent::ApprovalRequested {
                id: "a1".into(),
                tool: "shell".into(),
                kind: ToolKind::Other,
                input: json!({"command": "echo hi"}),
            }
        );
    }

    #[test]
    fn a_notice_has_a_level_and_a_text() {
        let notice = AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: "plugin slow".into(),
        };
        assert_eq!(
            serde_json::to_string(&notice).unwrap(),
            r#"{"type":"notice","level":"warn","text":"plugin slow"}"#
        );
        for (level, name) in [
            (NoticeLevel::Info, "info"),
            (NoticeLevel::Warn, "warn"),
            (NoticeLevel::Error, "error"),
        ] {
            assert_eq!(serde_json::to_value(level).unwrap(), json!(name));
        }
        // A level added by a newer server reads as info.
        let newer: AgentEvent =
            serde_json::from_str(r#"{"type":"notice","level":"debug","text":"t"}"#).unwrap();
        assert_eq!(
            newer,
            AgentEvent::Notice {
                level: NoticeLevel::Info,
                text: "t".into(),
            }
        );
    }
```

- [ ] **Step 2: Run the protocol tests to verify they fail**

Run: `cargo test -p h7-protocol --lib event`
Expected: FAIL to compile, with errors such as `cannot find type ToolKind in this scope`, `no variant named Notice` and `struct variant AgentEvent::ToolCall has no field named kind`.

- [ ] **Step 3: Add the types to `event.rs`**

In `crates/h7-protocol/src/event.rs`, replace the `ToolCall` and `ApprovalRequested` variants:

```rust
    ToolCall {
        id: String,
        /// The agent's own name for the tool.
        name: String,
        /// What the tool does, in H7's terms; `Other` in events written
        /// before kinds existed.
        #[serde(default)]
        kind: ToolKind,
        input: Value,
    },
```

```rust
    ApprovalRequested {
        id: String,
        /// The agent's own name for the tool.
        tool: String,
        /// What the tool does, in H7's terms; `Other` in events written
        /// before kinds existed.
        #[serde(default)]
        kind: ToolKind,
        input: Value,
    },
```

Add the `Notice` variant between `Raw { .. }` and the `Unknown` fallback (which must stay last):

```rust
    /// A message from H7 or a plugin rather than from the agent.
    Notice {
        level: NoticeLevel,
        text: String,
    },
```

After the `AgentEvent` enum, add:

```rust
/// What a tool does, whatever the agent calls it. Each backend maps its own
/// tool names to a kind, so that a rule such as "always allow reads" means
/// the same for every agent. A kind this build does not know (sent by a newer
/// server) reads as `Other`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Edit,
    Shell,
    Search,
    Web,
    /// A tool a plugin added (spec §6.2, Milestone 4).
    Plugin,
    // `#[serde(other)]` must be on the last variant.
    #[default]
    #[serde(other)]
    Other,
}

impl ToolKind {
    /// The kind's name, as on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Shell => "shell",
            Self::Search => "search",
            Self::Web => "web",
            Self::Plugin => "plugin",
            Self::Other => "other",
        }
    }
}

/// How much a `Notice` matters. A level this build does not know (sent by a
/// newer server) reads as `Info`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Error,
    Warn,
    // `#[serde(other)]` must be on the last variant.
    #[serde(other)]
    Info,
}
```

- [ ] **Step 4: Add `AgentCommand` to `h7-protocol`**

Create `crates/h7-protocol/src/command.rs`:

```rust
//! Commands to an agent: what a session asks of the agent it runs. Named
//! here, beside the events, so that every part of H7 (the server's backends,
//! later the plugin host) uses one type. Not sent over the wire: clients ask
//! with methods (`session.send`, `session.interrupt`, `session.approve`,
//! `session.close`) and the server turns those into commands.

/// One command to an agent backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentCommand {
    /// A user message: starts a turn.
    UserMessage(String),
    /// Interrupts the running turn.
    Interrupt,
    /// A client's answer to the backend's `ApprovalRequested { id, .. }`.
    Approval { id: String, approved: bool },
    /// Stops the agent; its event stream then ends with `SessionExited`.
    Shutdown,
}
```

In `crates/h7-protocol/src/lib.rs` add `pub mod command;` above `pub mod event;`:

```rust
pub mod codec;
pub mod command;
pub mod event;
```

- [ ] **Step 5: Run the protocol tests to verify they pass**

Run: `cargo test -p h7-protocol`
Expected: PASS (`test result: ok`, 0 failed), including `pre_m3_log_lines_still_read`, `a_kind_from_a_newer_server_reads_as_other` and `a_notice_has_a_level_and_a_text`. The other crates do not compile yet.

- [ ] **Step 6: Write the failing `describe` test**

At the end of `crates/h7-server/src/backend/mod.rs` add:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    /// A backend that keeps the default description.
    struct Plain;

    #[async_trait::async_trait]
    impl Backend for Plain {
        fn name(&self) -> &'static str {
            "plain"
        }

        async fn spawn(&self, _: SessionConfig) -> anyhow::Result<BackendHandle> {
            anyhow::bail!("never spawned")
        }
    }

    #[test]
    fn backends_describe_themselves() {
        assert_eq!(
            claude::ClaudeBackend.describe(),
            BackendInfo {
                name: "claude",
                tool_injection: true,
            }
        );
        assert_eq!(
            fake::FakeBackend.describe(),
            BackendInfo {
                name: "fake",
                tool_injection: true,
            }
        );
        assert_eq!(
            Plain.describe(),
            BackendInfo {
                name: "plain",
                tool_injection: false,
            }
        );
    }
}
```

- [ ] **Step 7: Replace `BackendCommand` with `AgentCommand` and add `BackendInfo`**

In `crates/h7-server/src/backend/mod.rs`, delete the `BackendCommand` enum and put in its place:

```rust
/// What a session asks of its backend; defined in `h7-protocol` so that the
/// plugin host can name it too.
pub use h7_protocol::command::AgentCommand;

/// What a backend can do, beyond running a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendInfo {
    pub name: &'static str,
    /// Whether the backend's agent can be given extra tools over MCP (used
    /// for plugin tools from Milestone 4).
    pub tool_injection: bool,
}
```

Change `BackendHandle.commands` to `pub commands: mpsc::Sender<AgentCommand>,` and the trait to:

```rust
#[async_trait::async_trait]
pub trait Backend: Send + Sync {
    fn name(&self) -> &'static str;

    /// What the backend can do. By default: its name, and no tool injection.
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: self.name(),
            tool_injection: false,
        }
    }

    async fn spawn(&self, config: SessionConfig) -> anyhow::Result<BackendHandle>;
}
```

Rename every other use (code, tests and doc comments) mechanically:

Run: `sed -i 's/BackendCommand/AgentCommand/g' crates/h7-server/src/backend/fake.rs crates/h7-server/src/backend/process.rs crates/h7-server/src/session.rs`
Then: `grep -rn BackendCommand crates`
Expected: no output.

- [ ] **Step 8: Describe the Claude and fake backends**

In `crates/h7-server/src/backend/claude.rs`, change the import to `use super::{Backend, BackendHandle, BackendInfo, SessionConfig};` and add to `impl Backend for ClaudeBackend`, after `name`:

```rust
    /// Claude Code takes extra tools from MCP servers (`--mcp-config`).
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: BACKEND,
            tool_injection: true,
        }
    }
```

In `crates/h7-server/src/backend/fake.rs`, change the import to `use super::{AgentCommand, Backend, BackendHandle, BackendInfo, SessionConfig};` and add to `impl Backend for FakeBackend`, after `name`:

```rust
    /// Scripted, so it can stand in for a backend that takes extra tools.
    fn describe(&self) -> BackendInfo {
        BackendInfo {
            name: "fake",
            tool_injection: true,
        }
    }
```

- [ ] **Step 9: Give every tool event in `h7-server` a kind**

`crates/h7-server/src/backend/claude.rs`:
- import: `use h7_protocol::event::{AgentEvent, ToolKind};`
- in `parse_line`, the `tool_use` arm becomes (Task 2 replaces `ToolKind::Other` with the real mapping):

```rust
            Some("tool_use") => Some(AgentEvent::ToolCall {
                id: string(&block["id"])?,
                name: string(&block["name"])?,
                kind: ToolKind::Other,
                input: block["input"].clone(),
            }),
```

- in `permission_request`, the last line becomes:

```rust
    Some(AgentEvent::ApprovalRequested {
        id,
        tool,
        kind: ToolKind::Other,
        input,
    })
```

- in `mod tests`: in `tool_fixture_pairs_a_call_with_its_result`, change `let AgentEvent::ToolCall { id, name, input } = &events[call] else {` to `let AgentEvent::ToolCall { id, name, input, .. } = &events[call] else {`; the `requested` helper becomes:

```rust
    fn requested(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "Write".into(),
            kind: ToolKind::Other,
            input: serde_json::json!({"file_path": "REDACTED_PATH\\probe.txt", "content": "hi"}),
        }
    }
```

`crates/h7-server/src/backend/fake.rs`:
- import: `use h7_protocol::event::{AgentEvent, ToolKind};`
- the module doc's `approve` sentence becomes: ``//! The message `approve` asks for approval [`APPROVAL_ID`] (tool `shell`, kind``, ``//! `shell`, input `{"command":"echo hi"}`), waits for the answer, then replies``
- in `script`, the `approve` request:

```rust
                .send(AgentEvent::ApprovalRequested {
                    id: APPROVAL_ID.into(),
                    tool: "shell".into(),
                    kind: ToolKind::Shell,
                    input: serde_json::json!({"command": "echo hi"}),
                })
```

- in `mod tests`, `approval_requested()` gets `kind: ToolKind::Shell,` after `tool: "shell".into(),`.

`crates/h7-server/src/session.rs`, in `mod tests`: add `use h7_protocol::event::ToolKind;` beside the other `use` lines, and in the `requested` helper add `kind: ToolKind::Shell,` after `tool: "shell".into(),` (it is compared with the fake's request).

`crates/h7-server/tests/server.rs`: change the import to `use h7_protocol::event::{AgentEvent, SessionState, ToolKind};` and add `kind: ToolKind::Shell,` after `tool: "shell".into(),` in `approval_requested()`.

- [ ] **Step 10: Run the server tests**

Run: `cargo test -p h7-server`
Expected: PASS (`test result: ok`, 0 failed, for the lib tests and `tests/server.rs`), including `backend::tests::backends_describe_themselves`.

- [ ] **Step 11: Make the `h7` crate compile with the new fields and variant**

`crates/h7/src/render.rs`:
- the approval arm's pattern becomes `AgentEvent::ApprovalRequested { id, tool, input, .. } => writeln!(`
- add `| AgentEvent::Notice { .. }` to the silent arm, just above `// An event type from a newer server.` (Task 4 prints notices).
- in `mod tests`: add `use h7_protocol::event::ToolKind;` under `use serde_json::json;`, and add `kind: ToolKind::Other,` to the four tool-event literals: the `ToolCall` in `tool_call_prints_its_name`, the `ApprovalRequested` in `approvals_print_their_id_tool_input_and_answer`, and the `approval` and `tool` literals in `control_characters_are_escaped_on_a_terminal` (after `name:` / `tool:`).

`crates/h7/src/tui/transcript.rs`:
- in `Transcript::apply`, the patterns become `AgentEvent::ToolCall { id, name, input, .. } => {` and `AgentEvent::ApprovalRequested { id, tool, input, .. } => {`
- the last arm becomes:

```rust
            // Notices are shown from Task 4 on.
            AgentEvent::Usage { .. }
            | AgentEvent::Raw { .. }
            | AgentEvent::Notice { .. }
            | AgentEvent::Unknown => {}
```

- in `mod tests`: add `use h7_protocol::event::ToolKind;` under `use serde_json::json;`, and add `kind: ToolKind::Other,` after `name:` in each `AgentEvent::ToolCall` literal (in `chunks_separated_by_a_tool_call_are_separate_items`, `a_tool_result_updates_its_call_by_id`, `text_entering_the_transcript_is_sanitised`, `the_line_count_matches_wrap_at_every_width`, `a_tool_result_for_a_dropped_call_adds_nothing`) and after `tool:` in the `AgentEvent::ApprovalRequested` literal of `an_approval_resolution_updates_its_request`.

`crates/h7/src/tui/app.rs`:
- in the event handler, `AgentEvent::ApprovalRequested { id, tool, input } => {` becomes `AgentEvent::ApprovalRequested { id, tool, input, .. } => {`
- in `mod model_tests`: add `use h7_protocol::event::ToolKind;` under `use serde_json::json;` and `kind: ToolKind::Other,` after `tool: "shell".into(),` in `request`.

`crates/h7/src/tui/view.rs`, in `mod tests`: the import becomes `use h7_protocol::event::{AgentEvent, SessionState, ToolKind};`; add `kind: ToolKind::Other,` after `tool:` in `request()` and after `name:` in the two `ToolCall` literals of `the_transcript_shows_items_with_their_markers` (the screen it checks is unchanged).

Then: `cargo check --workspace --all-targets`
Expected: `Finished`, no errors. If a construction or exhaustive pattern was missed, the error names its file and line: add `kind: ToolKind::Other,` to a literal, or `..` to a pattern, as above.

- [ ] **Step 12: Start the README's milestone 3 section**

In `README.md`, insert above `## Current limits`:

```markdown
## What changed in milestone 3

Every backend now speaks the same vocabulary inside H7:

- Tool calls and approval requests carry a `kind` saying what the tool does,
  whatever the agent calls it: `read`, `edit`, `shell`, `search`, `web`,
  `plugin` or `other`. The agent's own tool name stays beside it.
- A new event, `notice` (`level` `info`, `warn` or `error`, and a `text`),
  carries messages from H7 itself or, later, from plugins.

The protocol version is still 1. Both changes are additive: an event without
`kind` (a session log or a milestone 2 server) reads as kind `other`, and a
milestone 2 client ignores `kind` and skips `notice` events.
```

- [ ] **Step 13: Run the full checks**

Run: `cargo fmt --all` then `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: no formatting diff (the `sed` rename may have left imports out of order; `cargo fmt --all` sorts them), no clippy warnings, every test result `ok`.

- [ ] **Step 14: Commit**

```bash
git add crates/h7-protocol crates/h7-server crates/h7 README.md
git commit -m "Protocol: tool kinds, notices, AgentCommand and backend descriptions"
```

---

### Task 2: Backends emit kinds

**Files:**
- Modify: `crates/h7-server/src/backend/claude.rs`
- Modify: `crates/h7-server/src/backend/fake.rs`

**Interfaces:**
- Consumes: `ToolKind`, the `kind` fields, `AgentCommand` (Task 1).
- Produces: `pub fn claude::tool_kind(name: &str) -> ToolKind`; Claude `ToolCall`/`ApprovalRequested` with mapped kinds; a Claude `control_cancel_request` resolves an approval only if it names a permission request the adapter still holds unanswered; the fake's `tool` script (`ToolCall { id: "t<N>", name: "read", kind: Read, input: {"file_path": "note.txt"} }`, then `ToolResult`, text, `TurnCompleted`), used by Task 3's kit.

Why the cancel change: invariant 2 (Task 3) turns an `ApprovalResolved` for a request that was never opened into a `BackendError`. Today the adapter resolves the id of every `control_cancel_request`, which may name a control request that was not a permission prompt. Only a request whose input is still kept (asked, neither answered nor cancelled yet) is resolved from now on. A cancel of an answered request was never needed: the answer is its resolution. A session interrupt cancels its pending approvals itself, so a request whose kept input was evicted (more than 256 open at once) still ends.

- [ ] **Step 1: Write the failing Claude tests**

In `crates/h7-server/src/backend/claude.rs`, `mod tests`:

Change the `requested` helper's `kind: ToolKind::Other,` to `kind: ToolKind::Edit,`.

In `tool_fixture_pairs_a_call_with_its_result`, after `assert_eq!(name, "Read");` add:

```rust
        assert!(
            matches!(
                &events[call],
                AgentEvent::ToolCall {
                    kind: ToolKind::Read,
                    ..
                }
            ),
            "{events:#?}"
        );
```

In `assert_approval_between_call_and_result`, after the `let AgentEvent::ToolCall { id: call_id, .. } = &events[call] else { unreachable!() };` statement add:

```rust
        assert!(
            matches!(
                &events[call],
                AgentEvent::ToolCall {
                    kind: ToolKind::Edit,
                    ..
                }
            ),
            "{events:#?}"
        );
```

Replace `approval_interrupt_fixture_cancels_the_request_and_fails_the_turn` with a version that parses the fixture under an id of its own (the kept inputs are shared by tests running in parallel, and now only a cancel of a kept request resolves it):

```rust
    #[test]
    fn approval_interrupt_fixture_cancels_the_request_and_fails_the_turn() {
        let recorded = "7eea2ebd-586c-406a-845d-af278d24ecf4";
        let id = "test-interrupt-fixture";
        let events = parse_fixture(&APPROVAL_INTERRUPT.replace(recorded, id));
        assert_approval_between_call_and_result(&events, id);
        let requested = position(&events, "ApprovalRequested", |e| {
            matches!(e, AgentEvent::ApprovalRequested { .. })
        });
        let cancelled = position(&events, "ApprovalResolved", |e| {
            *e == AgentEvent::ApprovalResolved {
                id: id.into(),
                approved: false,
            }
        });
        assert!(requested < cancelled, "{events:#?}");
        assert!(
            matches!(
                events.last(),
                Some(AgentEvent::TurnCompleted { is_error: true, .. })
            ),
            "{events:#?}"
        );
    }
```

Replace `a_cancelled_request_is_resolved_as_denied_and_kept_as_raw` with:

```rust
    #[test]
    fn a_cancelled_permission_request_is_resolved_as_denied_and_kept_as_raw() {
        // The id may name a control request other than a permission prompt,
        // so the line itself is kept too.
        let id = "test-cancel-resolves";
        parse_line(&permission_request_line(id));
        let line = format!(r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#);
        assert_eq!(
            parse_line(&line),
            vec![
                AgentEvent::ApprovalResolved {
                    id: id.into(),
                    approved: false,
                },
                AgentEvent::Raw {
                    backend: "claude".into(),
                    data: serde_json::from_str(&line).unwrap(),
                },
            ]
        );
    }

    /// Resolving a request nobody asked about, or one already answered,
    /// would break the event contract: such a cancel is only kept as `Raw`.
    #[test]
    fn a_cancel_of_a_request_not_open_is_only_raw() {
        let raw = |line: &str| AgentEvent::Raw {
            backend: "claude".into(),
            data: serde_json::from_str(line).unwrap(),
        };
        let unknown = r#"{"type":"control_cancel_request","request_id":"never-asked-r1"}"#;
        assert_eq!(parse_line(unknown), vec![raw(unknown)]);

        let id = "test-cancel-after-answer";
        parse_line(&permission_request_line(id));
        approval_line(id, true);
        let answered = format!(r#"{{"type":"control_cancel_request","request_id":"{id}"}}"#);
        assert_eq!(parse_line(&answered), vec![raw(&answered)]);
    }

    #[test]
    fn tool_names_map_to_kinds() {
        use ToolKind::*;
        let cases = [
            ("Read", Read),
            ("Glob", Read),
            ("LS", Read),
            ("Edit", Edit),
            ("Write", Edit),
            ("MultiEdit", Edit),
            ("NotebookEdit", Edit),
            ("Bash", Shell),
            ("Grep", Search),
            ("WebFetch", Web),
            ("WebSearch", Web),
            ("mcp__h7__note_add", Plugin),
            ("mcp__other__note_add", Other),
            ("Task", Other),
            ("TodoWrite", Other),
            ("read", Other),
            ("", Other),
        ];
        for (name, kind) in cases {
            assert_eq!(tool_kind(name), kind, "{name}");
        }
    }
```

- [ ] **Step 2: Write the failing fake test**

In `crates/h7-server/src/backend/fake.rs`, `mod tests`, add:

```rust
    /// What a `tool` turn with tool call `id` must emit, spelled out.
    fn expected_tool_turn(id: &str) -> Vec<AgentEvent> {
        vec![
            AgentEvent::ToolCall {
                id: id.into(),
                name: "read".into(),
                kind: ToolKind::Read,
                input: serde_json::json!({"file_path": "note.txt"}),
            },
            AgentEvent::ToolResult {
                id: id.into(),
                output: serde_json::json!("hi"),
                is_error: false,
            },
            AgentEvent::AssistantText {
                text: "note.txt says hi".into(),
                partial: false,
            },
            AgentEvent::TurnCompleted {
                is_error: false,
                result: Some("note.txt says hi".into()),
                turn: None,
            },
        ]
    }

    #[tokio::test]
    async fn tool_reads_a_file_with_a_fresh_call_id_each_time() {
        let mut h = spawn().await;
        for id in ["t1", "t2"] {
            send(&h, AgentCommand::UserMessage("tool".into())).await;
            assert_eq!(next_n(&mut h, 4).await, expected_tool_turn(id));
        }
    }
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test -p h7-server --lib backend`
Expected: FAIL to compile with `cannot find function tool_kind in this scope`. (With that function stubbed, the kind assertions, `a_cancel_of_a_request_not_open_is_only_raw` and the fake test would fail on their asserts.)

- [ ] **Step 4: Map Claude tool names to kinds**

In `crates/h7-server/src/backend/claude.rs`, below `const DENIED`, add:

```rust
/// The prefix of the tools H7 serves to the CLI over MCP (plugin tools,
/// Milestone 4): `mcp__<server>__<tool>`, with H7's server named `h7`.
const PLUGIN_TOOL_PREFIX: &str = "mcp__h7__";

/// The kind of a Claude Code tool, by its name. Tools not listed (`Task`,
/// `TodoWrite`, other MCP servers' tools, ...) are `Other`.
pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Read" | "Glob" | "LS" => ToolKind::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Bash" => ToolKind::Shell,
        "Grep" => ToolKind::Search,
        "WebFetch" | "WebSearch" => ToolKind::Web,
        name if name.starts_with(PLUGIN_TOOL_PREFIX) => ToolKind::Plugin,
        _ => ToolKind::Other,
    }
}
```

In `parse_line`, the `tool_use` arm becomes:

```rust
            Some("tool_use") => {
                let name = string(&block["name"])?;
                Some(AgentEvent::ToolCall {
                    id: string(&block["id"])?,
                    kind: tool_kind(&name),
                    name,
                    input: block["input"].clone(),
                })
            }
```

In `permission_request`, the last expression becomes:

```rust
    Some(AgentEvent::ApprovalRequested {
        kind: tool_kind(&tool),
        id,
        tool,
        input,
    })
```

The `control_cancel_request` arm of `parse_line` becomes:

```rust
        // Only a permission request this adapter asked about and that is
        // still unanswered is resolved. The line is kept either way: the id
        // may name a control request other than a permission prompt.
        Some("control_cancel_request") => (
            string(&value["request_id"])
                .filter(|id| take_input(id).is_some())
                .map(|id| AgentEvent::ApprovalResolved {
                    id,
                    approved: false,
                })
                .into_iter()
                .collect(),
            false,
        ),
```

Update the module docs at the top of the file:
- the `assistant` bullet: ``//!   "id","name","input"}` (mapped to `ToolCall`, with its `kind` from``, ``//!   [`tool_kind`]).``
- the `control_request` bullet: `` `request.input` are mapped to `ApprovalRequested { id, tool, kind, input }` `` (kind from [`tool_kind`]) instead of `` `ApprovalRequested { id, tool, input }` ``.
- the `control_cancel_request` bullet becomes:

```rust
//! - `control_cancel_request` (`request_id`): the CLI withdraws a control
//!   request, e.g. its open permission request when the turn is interrupted
//!   (it then rejects the tool use itself and ends the turn). If the id names
//!   a permission request this adapter still holds unanswered (see "What the
//!   CLI accepts on stdin"), it is mapped to `ApprovalResolved { id,
//!   approved: false }`; the line always follows as `Raw`, since the id may
//!   name another kind of control request. Resolving a request that is not
//!   open would break the event contract the session checks.
```

- [ ] **Step 5: Add the fake's `tool` script**

In `crates/h7-server/src/backend/fake.rs`, add to the module docs, after the `approve` paragraph:

```rust
//! The message `tool` reads `note.txt`: a `ToolCall` (name `read`, kind
//! `read`, ids `t1`, `t2`, ... in the session), its `ToolResult` `hi`, a
//! final text and the end of the turn.
```

In `script`, declare `let mut tool_calls = 0u32;` beside `let mut stubborn = false;`, and add this block right after the `if text == "crash" { ... }` block:

```rust
        if text == "tool" {
            tool_calls += 1;
            for event in tool_turn(format!("t{tool_calls}")) {
                let _ = events.send(event).await;
            }
            continue;
        }
```

Add below `burst_count`:

```rust
/// The events of a `tool` turn, with tool call `id`.
fn tool_turn(id: String) -> [AgentEvent; 4] {
    let reply = "note.txt says hi";
    [
        AgentEvent::ToolCall {
            id: id.clone(),
            name: "read".into(),
            kind: ToolKind::Read,
            input: serde_json::json!({"file_path": "note.txt"}),
        },
        AgentEvent::ToolResult {
            id,
            output: serde_json::json!("hi"),
            is_error: false,
        },
        AgentEvent::AssistantText {
            text: reply.into(),
            partial: false,
        },
        AgentEvent::TurnCompleted {
            is_error: false,
            result: Some(reply.into()),
            turn: None,
        },
    ]
}
```

- [ ] **Step 6: Run the tests to verify they pass**

Run: `cargo test -p h7-server`
Expected: PASS, including `tool_names_map_to_kinds`, `tool_fixture_pairs_a_call_with_its_result`, the three approval fixture tests, `a_cancelled_permission_request_is_resolved_as_denied_and_kept_as_raw`, `a_cancel_of_a_request_not_open_is_only_raw` and `tool_reads_a_file_with_a_fresh_call_id_each_time`.

- [ ] **Step 7: Run the full checks**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: clean, every test result `ok`.

- [ ] **Step 8: Commit**

```bash
git add crates/h7-server/src/backend/claude.rs crates/h7-server/src/backend/fake.rs
git commit -m "Backends: Claude and fake emit tool kinds"
```

---

### Task 3: The conform stage and the shared test kit

**Files:**
- Create: `crates/h7-server/src/backend/conform.rs`
- Create: `crates/h7-server/src/backend/kit.rs`
- Modify: `crates/h7-server/src/backend/mod.rs`
- Modify: `crates/h7-server/src/session.rs`
- Modify: `README.md`

**Interfaces:**
- Consumes: `AgentEvent` with kinds, `claude::parse_line`, the fake's `tool`/`approve`/`crash` scripts (Task 2), `AgentCommand` (Task 1).
- Produces: `backend::conform::{Conform, Violation}`; `Conform::check(&mut self, &AgentEvent) -> Result<(), Violation>`; `Violation::into_event(self) -> AgentEvent`; `Session::ingest` runs every backend event through a per-session `Conform` before the turn stamp and the bus. A violation is recorded as `BackendError { message: "backend event dropped: <violation>" }` in place of the event; an event after `SessionExited` is dropped.

The stage sees only the backend's own stream. An approval answered by a client, or cancelled by the session on interrupt or exit, is still open to it, so the backend's own later resolution of that request passes the stage; the session log then drops it as before (an `ApprovalResolved` for an approval that is not pending is not recorded). `session.rs` tests such as `a_backend_resolution_clears_the_pending_approval` rely on that and must keep passing unchanged.

- [ ] **Step 1: Write the failing `conform` unit tests**

Create `crates/h7-server/src/backend/conform.rs` with only a module doc and its tests for now:

```rust
//! The `conform` stage: what every backend's event stream must uphold,
//! checked by the session before an event reaches the bus.

#[cfg(test)]
mod tests {
    use h7_protocol::event::{AgentEvent, ToolKind};
    use serde_json::json;

    use super::*;

    fn call(id: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: "Read".into(),
            kind: ToolKind::Read,
            input: json!({}),
        }
    }

    fn result(id: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.into(),
            output: json!("ok"),
            is_error: false,
        }
    }

    fn requested(id: &str) -> AgentEvent {
        AgentEvent::ApprovalRequested {
            id: id.into(),
            tool: "Write".into(),
            kind: ToolKind::Edit,
            input: json!({}),
        }
    }

    fn resolved(id: &str) -> AgentEvent {
        AgentEvent::ApprovalResolved {
            id: id.into(),
            approved: false,
        }
    }

    fn checked(events: &[AgentEvent]) -> Vec<Result<(), Violation>> {
        let mut conform = Conform::default();
        events.iter().map(|e| conform.check(e)).collect()
    }

    #[test]
    fn a_well_formed_stream_passes() {
        let events = [
            AgentEvent::SessionStarted {
                backend: "test".into(),
                model: None,
                backend_session_id: None,
            },
            call("t1"),
            requested("p1"),
            resolved("p1"),
            result("t1"),
            // A result may come turns after its call.
            AgentEvent::TurnCompleted {
                is_error: false,
                result: None,
                turn: None,
            },
            result("t1"),
            AgentEvent::SessionExited { code: Some(0) },
        ];
        assert!(checked(&events).iter().all(Result::is_ok));
    }

    #[test]
    fn a_tool_result_needs_its_call() {
        assert_eq!(
            checked(&[call("t1"), result("t2"), result("t1")]),
            [
                Ok(()),
                Err(Violation::UnknownToolResult("t2".into())),
                Ok(()),
            ]
        );
    }

    /// Approvals may name their tool call or a fresh id: not checked.
    #[test]
    fn an_approval_may_name_its_tool_call_or_a_fresh_id() {
        assert!(
            checked(&[call("t1"), requested("t1"), requested("fresh")])
                .iter()
                .all(Result::is_ok)
        );
    }

    #[test]
    fn a_resolution_needs_an_open_request_and_comes_once() {
        assert_eq!(
            checked(&[resolved("x"), requested("x"), resolved("x"), resolved("x")]),
            [
                Err(Violation::ResolvedNotOpen("x".into())),
                Ok(()),
                Ok(()),
                Err(Violation::ResolvedNotOpen("x".into())),
            ]
        );
    }

    /// The fake asks for `a1` on every `approve`: asked again, it is open again.
    #[test]
    fn a_request_asked_again_is_open_again() {
        let events = [requested("a1"), resolved("a1"), requested("a1"), resolved("a1")];
        assert!(checked(&events).iter().all(Result::is_ok));
    }

    #[test]
    fn nothing_follows_session_exited() {
        let exited = AgentEvent::SessionExited { code: None };
        let text = AgentEvent::AssistantText {
            text: "late".into(),
            partial: false,
        };
        assert_eq!(
            checked(&[exited.clone(), text, exited]),
            [Ok(()), Err(Violation::AfterExit), Err(Violation::AfterExit)]
        );
    }

    #[test]
    fn a_violation_becomes_a_backend_error_naming_it() {
        assert_eq!(
            Violation::UnknownToolResult("t9".into()).into_event(),
            AgentEvent::BackendError {
                message: "backend event dropped: tool result for unknown tool call t9".into(),
            }
        );
        assert_eq!(
            Violation::ResolvedNotOpen("p1".into()).into_event(),
            AgentEvent::BackendError {
                message: "backend event dropped: approval p1 was resolved, but it is not an open request"
                    .into(),
            }
        );
    }
}
```

In `crates/h7-server/src/backend/mod.rs` add `pub mod conform;` between `pub mod claude;` and `pub mod fake;`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test -p h7-server --lib backend::conform`
Expected: FAIL to compile: `cannot find type Conform in this scope`, `failed to resolve: use of undeclared type Violation`.

- [ ] **Step 3: Implement `Conform`**

In `crates/h7-server/src/backend/conform.rs`, replace the one-line module doc with the following (keep the `mod tests` below it):

```rust
//! The `conform` stage: what every backend's event stream must uphold,
//! checked by the session on each event before it reaches the bus (see
//! "Conformance" in [`crate::session`]).
//!
//! 1. A `ToolResult` names a `ToolCall` id already seen in the session. An
//!    `ApprovalRequested` may name a tool call or a fresh id, so it is not
//!    checked; it opens the request (again, if the id was used before).
//! 2. An `ApprovalResolved` names a request the backend opened and has not
//!    resolved since: it answers an open request, once.
//! 3. Nothing follows `SessionExited`.
//!
//! Only the backend's own stream is seen: a request a client answered is
//! still open here. The tool call ids seen are kept for the whole session.

use std::collections::HashSet;

use h7_protocol::event::AgentEvent;

/// A broken invariant; the offending event is not recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Violation {
    #[error("tool result for unknown tool call {0}")]
    UnknownToolResult(String),
    #[error("approval {0} was resolved, but it is not an open request")]
    ResolvedNotOpen(String),
    #[error("event after the session exited")]
    AfterExit,
}

impl Violation {
    /// The `BackendError` recorded in place of the offending event.
    pub fn into_event(self) -> AgentEvent {
        AgentEvent::BackendError {
            message: format!("backend event dropped: {self}"),
        }
    }
}

/// The state of the checks for one session's stream.
#[derive(Debug, Default)]
pub struct Conform {
    /// Ids of every `ToolCall` seen.
    calls: HashSet<String>,
    /// Ids of the requests opened and not resolved since.
    open: HashSet<String>,
    exited: bool,
}

impl Conform {
    /// Checks the next event of the stream. A violation leaves the state as
    /// it was, as if the event had not come.
    pub fn check(&mut self, event: &AgentEvent) -> Result<(), Violation> {
        if self.exited {
            return Err(Violation::AfterExit);
        }
        match event {
            AgentEvent::ToolCall { id, .. } => {
                self.calls.insert(id.clone());
            }
            AgentEvent::ToolResult { id, .. } => {
                if !self.calls.contains(id) {
                    return Err(Violation::UnknownToolResult(id.clone()));
                }
            }
            AgentEvent::ApprovalRequested { id, .. } => {
                self.open.insert(id.clone());
            }
            AgentEvent::ApprovalResolved { id, .. } => {
                if !self.open.remove(id) {
                    return Err(Violation::ResolvedNotOpen(id.clone()));
                }
            }
            AgentEvent::SessionExited { .. } => self.exited = true,
            _ => {}
        }
        Ok(())
    }
}
```

Run: `cargo test -p h7-server --lib backend::conform`
Expected: PASS (7 tests).

- [ ] **Step 4: Write the failing session tests**

In `crates/h7-server/src/session.rs`, `mod tests`, at the end (after the approval tests, so `requested` and `resolved` are in scope), add:

```rust
    // ---- Conformance ----

    fn tool_call(id: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.into(),
            name: "read".into(),
            kind: ToolKind::Read,
            input: serde_json::json!({}),
        }
    }

    fn tool_result(id: &str) -> AgentEvent {
        AgentEvent::ToolResult {
            id: id.into(),
            output: serde_json::json!("ok"),
            is_error: false,
        }
    }

    fn dropped(message: &str) -> AgentEvent {
        AgentEvent::BackendError {
            message: format!("backend event dropped: {message}"),
        }
    }

    /// Sends `events` from the stuck backend, then a marker, and returns what
    /// the session recorded up to the marker.
    async fn recorded_from_backend(events: Vec<AgentEvent>) -> (SessionManager, Vec<AgentEvent>) {
        let (sessions, backend) = stuck_manager(EventBus::new());
        let id = create(&sessions, stuck_params()).await;
        for event in events {
            backend.events().send(event).await.unwrap();
        }
        backend.events().send(text("marker", false)).await.unwrap();
        let events = events_until(&sessions, &id, |e| *e == text("marker", false)).await;
        (sessions, events.into_iter().map(|(_, e)| e).collect())
    }

    #[tokio::test]
    async fn a_tool_result_without_its_call_becomes_a_backend_error() {
        let _home = TempHome::new();
        let (sessions, recorded) = recorded_from_backend(vec![
            tool_result("ghost"),
            tool_call("t1"),
            tool_result("t1"),
        ])
        .await;
        assert_eq!(
            recorded,
            vec![
                dropped("tool result for unknown tool call ghost"),
                tool_call("t1"),
                tool_result("t1"),
                text("marker", false),
            ]
        );
        // The session goes on.
        assert_ne!(sessions.list()[0].state, SessionState::Exited);
    }

    #[tokio::test]
    async fn a_resolution_the_backend_never_asked_for_becomes_a_backend_error() {
        let _home = TempHome::new();
        let (sessions, recorded) = recorded_from_backend(vec![
            resolved("nope", true),
            requested("x"),
            resolved("x", true),
            resolved("x", true),
        ])
        .await;
        let not_open = |id: &str| {
            dropped(&format!(
                "approval {id} was resolved, but it is not an open request"
            ))
        };
        assert_eq!(
            recorded,
            vec![
                not_open("nope"),
                requested("x"),
                resolved("x", true),
                not_open("x"),
                text("marker", false),
            ]
        );
        assert_eq!(sessions.list()[0].pending_approvals, 0);
    }
```

- [ ] **Step 5: Run them to verify they fail**

Run: `cargo test -p h7-server --lib -- session::tests::a_tool_result_without_its_call session::tests::a_resolution_the_backend_never_asked`
Expected: FAIL, 2 tests. The first records `ToolResult { id: "ghost", .. }` where the `BackendError` is expected; the second has no `BackendError` at all (the log silently drops the stray resolutions).

- [ ] **Step 6: Put `conform` in the session's path**

In `crates/h7-server/src/session.rs`:

Add the import: `use crate::backend::conform::{Conform, Violation};` (beside `use crate::backend::{AgentCommand, ...};`).

Add a field to `struct Session`, after `bus`:

```rust
    /// Checks the backend's events before anything else sees them; locked
    /// only on its own, never with `log`.
    conform: Mutex<Conform>,
```

and initialise it in `Session::start`, after `bus,`:

```rust
            conform: Mutex::new(Conform::default()),
```

At the start of `fn ingest`, before `// Stamp a turn end ...`, add:

```rust
        // See "Conformance" in the module docs.
        let Some(event) = self.conformed(event) else {
            return Ingested::Exited;
        };
```

Add this method to `impl Session`, right after `ingest`:

```rust
    /// Runs a backend event through the `conform` stage: a violation is
    /// replaced by a `BackendError` saying what was dropped, and an event
    /// after `SessionExited` is dropped (`None`).
    fn conformed(&self, event: AgentEvent) -> Option<AgentEvent> {
        let checked = self
            .conform
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .check(&event);
        match checked {
            Ok(()) => Some(event),
            Err(Violation::AfterExit) => None,
            Err(violation) => {
                tracing::warn!(session_id = %self.id, %violation, ?event, "backend event breaks the contract; dropped");
                Some(violation.into_event())
            }
        }
    }
```

In the module docs, insert a section between `# Turns` and `# Approvals`:

```rust
//! # Conformance
//!
//! Every event from the backend first passes the `conform` stage
//! ([`crate::backend::conform`]), before the turn stamp and the bus. An event
//! that breaks the backend contract (a `ToolResult` for a tool call the
//! backend never made, an `ApprovalResolved` for a request it did not open or
//! already resolved) is not recorded: a `BackendError` naming it is recorded
//! in its place, and the session goes on. The stage sees the backend's stream
//! only, so a request answered by a client or cancelled by the session is
//! still open to it: the backend's own later resolution passes, and is then
//! not recorded (see "Approvals"). Nothing after `SessionExited` is let
//! through; the pump stops there anyway.
//!
```

Run: `cargo test -p h7-server`
Expected: PASS, the two new session tests included, and every existing test unchanged (the approval tests in particular).

- [ ] **Step 7: Write the shared test kit**

Create `crates/h7-server/src/backend/kit.rs`:

```rust
//! The shared test kit: every backend's recorded fixtures and scripted
//! sessions must pass the `conform` checks. A new backend adds its fixtures
//! or scripts here.

use std::time::Duration;

use h7_protocol::event::AgentEvent;

use super::conform::Conform;
use super::fake::FakeBackend;
use super::{AgentCommand, Backend, BackendHandle, SessionConfig};

/// Fails, naming the stream and the event, if `events` breaks an invariant.
fn assert_conforms(name: &str, events: &[AgentEvent]) {
    let mut conform = Conform::default();
    for (index, event) in events.iter().enumerate() {
        if let Err(violation) = conform.check(event) {
            panic!("{name}: event {index} ({event:?}) breaks the contract: {violation}");
        }
    }
}

const CLAUDE_FIXTURES: [(&str, &str); 5] = [
    ("claude text", include_str!("../../tests/fixtures/claude/text.jsonl")),
    ("claude tool", include_str!("../../tests/fixtures/claude/tool.jsonl")),
    (
        "claude approval_allow",
        include_str!("../../tests/fixtures/claude/approval_allow.jsonl"),
    ),
    (
        "claude approval_deny",
        include_str!("../../tests/fixtures/claude/approval_deny.jsonl"),
    ),
    (
        "claude approval_interrupt",
        include_str!("../../tests/fixtures/claude/approval_interrupt.jsonl"),
    ),
];

#[test]
fn every_claude_fixture_conforms() {
    for (name, fixture) in CLAUDE_FIXTURES {
        let events: Vec<AgentEvent> = fixture.lines().flat_map(super::claude::parse_line).collect();
        assert!(
            events.iter().any(|e| matches!(e, AgentEvent::TurnCompleted { .. })),
            "{name}: no turn"
        );
        assert_conforms(name, &events);
    }
}

const WAIT: Duration = Duration::from_secs(5);

async fn next(handle: &mut BackendHandle) -> Option<AgentEvent> {
    tokio::time::timeout(WAIT, handle.events.recv())
        .await
        .expect("timed out waiting for a fake event")
}

/// Runs a fake session: each message is one turn, every approval request
/// is answered with `approved`, and the session is shut down at the end.
/// Returns every event, up to the closed stream.
async fn fake_session(messages: &[&str], approved: bool) -> Vec<AgentEvent> {
    let config = SessionConfig {
        cwd: std::env::temp_dir(),
        permission_mode: None,
    };
    let mut handle = FakeBackend.spawn(config).await.unwrap();
    let mut events = Vec::new();
    for message in messages {
        handle
            .commands
            .send(AgentCommand::UserMessage((*message).into()))
            .await
            .unwrap();
        loop {
            let event = next(&mut handle).await.expect("the fake ended mid-turn");
            if let AgentEvent::ApprovalRequested { id, .. } = &event {
                let answer = AgentCommand::Approval {
                    id: id.clone(),
                    approved,
                };
                handle.commands.send(answer).await.unwrap();
            }
            let ends = matches!(
                event,
                AgentEvent::TurnCompleted { .. } | AgentEvent::SessionExited { .. }
            );
            events.push(event);
            if ends {
                break;
            }
        }
    }
    // After a crash the fake no longer takes commands.
    let _ = handle.commands.send(AgentCommand::Shutdown).await;
    while let Some(event) = next(&mut handle).await {
        events.push(event);
    }
    events
}

#[tokio::test]
async fn every_fake_script_conforms() {
    let sessions = [
        (
            "fake allowed",
            fake_session(&["hi", "tool", "approve", "tool", "approve", "burst 3"], true).await,
        ),
        ("fake denied", fake_session(&["approve", "tool"], false).await),
        ("fake crash", fake_session(&["tool", "crash"], true).await),
    ];
    for (name, events) in sessions {
        assert_conforms(name, &events);
        let exits = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SessionExited { .. }))
            .count();
        assert_eq!(exits, 1, "{name}: {events:#?}");
        assert!(
            matches!(events.last(), Some(AgentEvent::SessionExited { .. })),
            "{name}: SessionExited is not last: {events:#?}"
        );
    }
}
```

In `crates/h7-server/src/backend/mod.rs` add, below `pub mod fake;`:

```rust
#[cfg(test)]
mod kit;
```

- [ ] **Step 8: Run the kit**

Run: `cargo test -p h7-server --lib backend::kit`
Expected: PASS (`every_claude_fixture_conforms`, `every_fake_script_conforms`). If a fixture fails, the panic names the stream, the event index and the invariant; fix the translator, never the fixture.

Check the kit catches a broken stream: temporarily change the fake's `tool_turn` to give the `ToolResult` the id `"oops"`, run the command again, and confirm `every_fake_script_conforms` fails with `fake allowed: event ... breaks the contract: tool result for unknown tool call oops`. Revert the change (`git diff crates/h7-server/src/backend/fake.rs` must show nothing).

- [ ] **Step 9: README**

In `README.md`, in "What changed in milestone 3", add after the `notice` bullet:

```markdown
- The server checks what each backend sends before recording it: a tool
  result for a tool call the agent never made, or the answer to a permission
  request it never asked (or already answered), is replaced in the session by
  an error saying what was dropped, and the session goes on.
```

- [ ] **Step 10: Run the full checks**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: clean, every test result `ok`.

- [ ] **Step 11: Commit**

```bash
git add crates/h7-server/src/backend crates/h7-server/src/session.rs README.md
git commit -m "Server: conform stage between backend and bus, with a shared test kit"
```

---

### Task 4: The TUI shows kinds and notices

**Files:**
- Modify: `crates/h7/src/tui/transcript.rs`
- Modify: `crates/h7/src/tui/view.rs` (tests)
- Modify: `crates/h7/src/render.rs`
- Modify: `README.md`

**Interfaces:**
- Consumes: `ToolKind`, `ToolKind::as_str`, `NoticeLevel`, `AgentEvent::Notice` (Task 1); the fake's `tool` script for the manual check (Task 2).
- Produces: `Item::Tool { id, name, kind: ToolKind, summary, status }`; a tool call line `⏵ <name> (<kind>)  <summary>`, without the parenthesis for kind `other` (so events from older servers and unknown tools look as before); notices in the transcript (`info` → `· text`, `warn` → `· warning: text`, `error` → `✗ text`) and in the plain-text commands (`[notice] text` on stdout, `[warning] text` and `[error] text` on stderr). The approval bar and the plain-text `[tool] <name>` / `[approval <id>] <tool> <input>` lines are unchanged, so scripts that read them keep working.

- [ ] **Step 1: Write the failing transcript tests**

In `crates/h7/src/tui/transcript.rs`, `mod tests`, change `use h7_protocol::event::ToolKind;` to `use h7_protocol::event::{NoticeLevel, ToolKind};` and add `kind: ToolKind::Other,` after the `name:` line of every `Item::Tool { ... }` literal in the tests (in `items_wrap_with_their_prefixes_and_kinds`, `every_other_item_has_a_line` (two), `items_wrap_at_width_one_and_zero`, `a_tool_result_updates_its_call_by_id` (two), `text_entering_the_transcript_is_sanitised`, `the_tail_is_the_end_of_the_whole_wrap`). Then add:

```rust
    #[test]
    fn a_tool_call_keeps_its_kind() {
        let t = applied(&[AgentEvent::ToolCall {
            id: "t1".into(),
            name: "Bash".into(),
            kind: ToolKind::Shell,
            input: json!({"command": "ls"}),
        }]);
        assert_eq!(
            t.items(),
            [Item::Tool {
                id: "t1".into(),
                name: "Bash".into(),
                kind: ToolKind::Shell,
                summary: "ls".into(),
                status: ToolStatus::Running,
            }]
        );
    }

    #[test]
    fn a_tool_line_shows_the_kind_unless_it_is_other() {
        let tool = |name: &str, kind| Item::Tool {
            id: "t".into(),
            name: name.into(),
            kind,
            summary: "x".into(),
            status: ToolStatus::Done,
        };
        let items = [
            tool("Read", ToolKind::Read),
            tool("Write", ToolKind::Edit),
            tool("mcp__h7__note_add", ToolKind::Plugin),
            tool("Task", ToolKind::Other),
        ];
        assert_eq!(
            texts(&wrap(&items, 60)),
            [
                (LineKind::ToolDone, "⏵ Read (read)  x"),
                (LineKind::ToolDone, "⏵ Write (edit)  x"),
                (LineKind::ToolDone, "⏵ mcp__h7__note_add (plugin)  x"),
                (LineKind::ToolDone, "⏵ Task  x"),
            ]
        );
    }

    #[test]
    fn notices_show_by_level() {
        let notice = |level, text: &str| AgentEvent::Notice {
            level,
            text: text.into(),
        };
        let t = applied(&[
            text("cut sh", true),
            notice(NoticeLevel::Info, "plugin loaded"),
            notice(NoticeLevel::Warn, "plugin slow\u{1b}"),
            notice(NoticeLevel::Error, "plugin failed"),
        ]);
        assert_eq!(
            t.items(),
            [
                assistant("cut sh", false),
                Item::Notice("plugin loaded".into()),
                Item::Notice("warning: plugin slow\u{FFFD}".into()),
                Item::Error("plugin failed".into()),
            ]
        );
    }
```

- [ ] **Step 2: Write the failing view and render tests**

In `crates/h7/src/tui/view.rs`, `mod tests`, change the import to `use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState, ToolKind};` and add next to `the_transcript_shows_items_with_their_markers`:

```rust
    #[test]
    fn a_tool_call_shows_its_kind_and_a_notice_its_level() {
        let mut app = attached();
        events(
            &mut app,
            vec![
                AgentEvent::ToolCall {
                    id: "t1".into(),
                    name: "Read".into(),
                    kind: ToolKind::Read,
                    input: json!({"file_path": "src/main.rs"}),
                },
                AgentEvent::ToolCall {
                    id: "t2".into(),
                    name: "Frobnicate".into(),
                    kind: ToolKind::Other,
                    input: json!({"path": "x"}),
                },
                AgentEvent::Notice {
                    level: NoticeLevel::Warn,
                    text: "plugin slow".into(),
                },
            ],
        );
        let screen = resized(&mut app, 80, 24);
        assert_eq!(
            screen.rows[..3],
            [
                "⏵ Read (read)  src/main.rs",
                "⏵ Frobnicate  x",
                "· warning: plugin slow",
            ]
        );
    }
```

In `crates/h7/src/render.rs`, `mod tests`, change `use h7_protocol::event::ToolKind;` to `use h7_protocol::event::{NoticeLevel, ToolKind};` and add:

```rust
    #[test]
    fn notices_print_by_level() {
        let notice = |level| AgentEvent::Notice {
            level,
            text: "plugin\nsays".into(),
        };
        assert_eq!(
            rendered(&notice(NoticeLevel::Info)),
            ("[notice] plugin\nsays\n".into(), String::new())
        );
        assert_eq!(
            rendered(&notice(NoticeLevel::Warn)),
            (String::new(), "[warning] plugin\nsays\n".into())
        );
        assert_eq!(
            rendered(&notice(NoticeLevel::Error)),
            (String::new(), "[error] plugin\nsays\n".into())
        );
        let osc = "\x1b]0;title\x07";
        let shown = "\\u{1b}]0;title\\u{7}";
        let on_terminal = AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: format!("hi{osc}"),
        };
        assert_eq!(
            rendered_to(&on_terminal, BOTH).0,
            format!("[notice] hi{shown}\n")
        );
    }
```

- [ ] **Step 3: Run them to verify they fail**

Run: `cargo test -p h7 --bin h7`
Expected: FAIL to compile in `transcript.rs` with `variant Item::Tool has no field named kind` (the `h7` crate is a binary only, so its unit tests run under `--bin h7`). Once `Item::Tool` has the field, `a_tool_line_shows_the_kind_unless_it_is_other`, `notices_show_by_level`, `a_tool_call_shows_its_kind_and_a_notice_its_level` and `notices_print_by_level` fail on their asserts until Steps 4-5.

- [ ] **Step 4: Implement kinds and notices in the transcript**

In `crates/h7/src/tui/transcript.rs`:

The import becomes `use h7_protocol::event::{AgentEvent, NoticeLevel, ToolKind};`, and in `mod tests` delete the now redundant `use h7_protocol::event::{NoticeLevel, ToolKind};` (`use super::*;` brings both).

`Item::Tool` becomes:

```rust
    /// A tool call with a one-line summary of its input.
    Tool {
        id: String,
        /// The agent's own name for the tool.
        name: String,
        kind: ToolKind,
        summary: String,
        status: ToolStatus,
    },
```

In `Transcript::apply`, the `ToolCall` arm becomes:

```rust
            AgentEvent::ToolCall {
                id,
                name,
                kind,
                input,
            } => {
                self.close_partial();
                self.push(Item::Tool {
                    id: id.clone(),
                    name: sanitize(name),
                    kind: *kind,
                    summary: summarize(input),
                    status: ToolStatus::Running,
                });
            }
```

and the last arms become:

```rust
            AgentEvent::Notice { level, text } => {
                self.close_partial();
                self.push(match level {
                    NoticeLevel::Info => Item::Notice(sanitize(text)),
                    NoticeLevel::Warn => Item::Notice(sanitize(&format!("warning: {text}"))),
                    NoticeLevel::Error => Item::Error(sanitize(text)),
                });
            }
            AgentEvent::Usage { .. } | AgentEvent::Raw { .. } | AgentEvent::Unknown => {}
```

In `wrap_item`, the `Item::Tool` arm becomes:

```rust
        Item::Tool {
            name,
            kind,
            summary,
            status,
            ..
        } => {
            let line_kind = match status {
                ToolStatus::Running => LineKind::ToolRunning,
                ToolStatus::Done => LineKind::ToolDone,
                ToolStatus::Failed(_) => LineKind::ToolFailed,
            };
            // `other` says nothing the name does not.
            let label = match kind {
                ToolKind::Other => name.clone(),
                kind => format!("{name} ({})", kind.as_str()),
            };
            push(line_kind, truncate(&format!("⏵ {label}  {summary}"), width));
            if let ToolStatus::Failed(error) = status {
                push(LineKind::ToolError, truncate(&format!("✗ {error}"), width));
            }
        }
```

- [ ] **Step 5: Print notices in the plain-text commands**

In `crates/h7/src/render.rs`, the import becomes `use h7_protocol::event::{AgentEvent, NoticeLevel};`; in `mod tests` change `use h7_protocol::event::{NoticeLevel, ToolKind};` to `use h7_protocol::event::ToolKind;`. Remove `| AgentEvent::Notice { .. }` from the silent arm and add, after the `BackendError` arm:

```rust
        // From H7 or a plugin: warnings and errors go where errors go.
        AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: said,
        } => writeln!(out, "[notice] {}", text(said, on_out)),
        AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: said,
        } => writeln!(err, "[warning] {}", text(said, on_err)),
        AgentEvent::Notice {
            level: NoticeLevel::Error,
            text: said,
        } => writeln!(err, "[error] {}", text(said, on_err)),
```

- [ ] **Step 6: Run the tests to verify they pass**

Run: `cargo test -p h7`
Expected: PASS, including `a_tool_call_keeps_its_kind`, `a_tool_line_shows_the_kind_unless_it_is_other`, `notices_show_by_level`, `a_tool_call_shows_its_kind_and_a_notice_its_level`, `notices_print_by_level`, and the existing `the_transcript_shows_items_with_their_markers` (its tool calls are kind `other`, so its screen is unchanged).

- [ ] **Step 7: README**

In `README.md`, in the UI legend block under "The interactive UI", replace the line ` ⏵ tool name  one-line summary of its input` with:

```
 ⏵ tool name (kind)  one-line summary of its input
 · notice (from H7: session start, dropped events, plugins later)
```

and add after that block's following paragraph ("The transcript fills the screen ..."):

```markdown
A tool call shows the agent's name for the tool and, in parentheses, its kind
(`read`, `edit`, `shell`, `search`, `web`, `plugin`); a tool of kind `other`
shows its name only.
```

In "What changed in milestone 3", add the bullet:

```markdown
- The UI shows the kind next to each tool call (`⏵ Write (edit)  probe.txt`),
  and shows notices: `info` and `warn` as `·` lines, `error` as a `✗` line.
  `run`, `attach` and `send` print `[notice] ...` on stdout and
  `[warning] ...` or `[error] ...` on stderr; their `[tool]` and
  `[approval]` lines are unchanged.
```

- [ ] **Step 8: Manual check against the fake backend**

Run, from the worktree root, with a throw-away home (the auto-started server inherits the environment, so it registers the fake backend):

```bash
export H7_HOME="$(mktemp -d)" H7_ENABLE_FAKE_BACKEND=1
cargo run -p h7 -- run --backend fake tool
```

Expected: `[tool] read` then `note.txt says hi`, and exit status 0 (the plain-text line is unchanged by design). The session stays on the server. Now run `cargo run -p h7` in the same shell: bare `h7` attaches to that session (the most recent one in this directory). Type `tool` and Enter; the transcript shows `⏵ read (read)  note.txt` above `note.txt says hi`. Quit with Ctrl+D (input empty), then:

```bash
cargo run -p h7 -- server stop
unset H7_HOME H7_ENABLE_FAKE_BACKEND
```

- [ ] **Step 9: Run the full checks**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: clean, every test result `ok`.

- [ ] **Step 10: Commit**

```bash
git add crates/h7/src README.md
git commit -m "TUI: show tool kinds and notices"
```

---

## Done when (spec §5.5)

- The Claude and fake backends emit kinds: Task 2 (`tool_names_map_to_kinds`, the fixture tests, the fake's `tool` and `approve`).
- `conform` is in the path: Task 3 (`Session::ingest`, the two session tests, the kit).
- Old logs replay: Task 1 (`pre_m3_log_lines_still_read`, `a_kind_from_a_newer_server_reads_as_other`).
- The TUI shows the kind next to a tool call: Task 4.
- All existing tests pass: every task ends with `cargo test --workspace`.
