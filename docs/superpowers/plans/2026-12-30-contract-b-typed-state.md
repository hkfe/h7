# H7 0.6 contract plan (b): typed state, the SDK thread model, command routing

**Goal:** Every closed set in the state tree is a schema enum. The server publishes busy, needs you and agent end state. `@h7/client` owns the thread model, presentation policy and command routing, and the TUI only renders.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 6, and 8.10. Where this plan and the spec disagree, the spec wins.

**Fixes:** A3, A6, A7, A8, B1, B2, B3, B4 (client side), B5, B6, B7 (data side), B8, D2, D6, F2 (precedence), F3 (SDK side), and the crash risk.

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`; B12 is a proposal PR for Bressie10's review. A task that edits `server/services/schema/` lists `fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another schema task. Every field added to an existing message is `T?`, a list or a map (spec 5.2).

**Depends on:** plan (a) A1 (schema), A5 (built-ins return `CommandReply`) and A8 (SDK intents) are merged.

## Order

```
B1 -> { B2, B2b, B3, B5 } -> B4 -> { B5b, B6 } -> { B7, B8, B9 } -> B10 -> B11 -> B12
```

B2, B2b, B3 and B5 run in parallel (B5 is the only schema task among them). B4 needs B5's `CLIENT_COMMANDS` for its precedence. B5b needs B4's `takes_over` and `risk`. B5b and B6 run in parallel (B6 is the only schema task of the two). B7, B8 and B9 run in parallel.

## Tasks

### B1. Schema: state enums and derived props

- **Files:** `server/services/schema/tree.toml`, `server/services/schema/plugins.toml`, `server/services/schema/gateway.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated).
- **Changes:** Add enums `ThreadState`, `Tier`, `AgentState`, `WorkflowState`, `PromptState`, `ContextKind`, `PluginState`, `Trust` with the values of spec 6.1. Add the new props with new field numbers, every one optional (`?`) as the spec 6.1 table gives them: `Thread.state` (20), `heat` (21), `busy` (22), `needs_you` (23), `ended_reason` (24); `Agent.state` (11), `ended` (12), `ended_ms` (13), `ordinal` (14), `result` (15), `kind` (16); `Workflow.state` (8); `Prompt.state` (10, after plan a's 7 to 9); `Notice.tone` (6); `Context.form` (4); `Plugin.state` (8), `trust` (9), `capability` (10). Mark the old string props `doc = "Deprecated: read <new>. Removed in 0.7."`. `AttachInfo` gains `features` (8, `list<string>`), `server_commit` (9, `string?`), `server_channel` (10, `string?`). Tree to `1.7.0`, plugins to `1.6.0`, gateway minor bump.
- **Tests:** generator goldens; the lock accepts the additions.
- **Parallel:** none; blocks the rest.

### B2. Threads: derivers write typed and derived props; crash turn end

- **Files:** `server/threads/src/derive.rs`, `server/threads/src/children.rs`, `server/threads/src/actor.rs`, `server/threads/src/state.rs`.
- **Changes:** Write `Thread.state`, `heat`, `busy`, `needs_you`, `ended_reason` beside the old strings. `busy` is true for `running` and `waiting`; `needs_you` is true while an open prompt or approval waits on a person. Agents get `state`, `ended`, `ended_ms` from the end entry, `ordinal` in start order under the parent, `result`, `kind`. Also write `Workflow.state`, `Prompt.state` for prompts under a thread, `Notice.tone` and `Context.form`. On restart, before resetting tier and queue (`actor.rs:1308-1325`), write `turn_ended` with `status = interrupted` for a turn that was running.
- **Tests:** deriver tests per state transition for every node above; busy and needs_you truth table; agent ordinal and ended_ms from entries; kill a thread actor mid-turn on the fake runtime and assert `turn_ended interrupted` and `busy = false`.
- **Parallel:** with B2b, B3, B5.

### B2b. Host and gateway write their typed props

- **Files:** `server/plugins/host/src/listing.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/derive.rs`, `server/plugins/host/src/packages/index.rs`, `server/gateway/src/session.rs`, `server/gateway/src/lib.rs`.
- **Changes:** The host writes `plugins.Plugin.state` beside `status`, `trust` (from the registry index entry and the install source: official, community or a dev folder), and `capability` (`plugin:<name>.v<major>` on start, cleared on stop), and `Prompt.state` for plugin prompts (plan a, A4). The gateway fills `AttachInfo.features` (this node's service capability set), `server_commit` and `server_channel` (from the build values of plan d, D1; unset before D1 lands) where it builds `AttachInfo` (`session.rs`, about line 589).
- **Tests:** a plugin's `state` follows start, wait, stop and break; `trust` per source; `capability` set on start and cleared on stop; `AttachInfo` carries features, commit and channel.
- **Parallel:** with B2, B3, B5.

### B3. Generator: enum decoders and the log kind registry

- **Files:** `server/services/gen/src/emit/ts.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/docs.rs`, `sdk/ts/src/gen/*` (regenerated).
- **Changes:** Emit TS `decode<Enum>(raw, warnings)` that maps unknown numbers to `"unknown"` with a `Warnings` entry. Emit `KINDS` (Rust `registry::KINDS`, TS `ts/kinds.ts`): every `log = true` event as `<key>.<event>` to its event message and a one-line summary template built from its `doc` and first fields. Events may set `summary = "..."` in the schema to override the template.
- **Tests:** golden `kinds.ts`; an unknown enum number decodes to `unknown` and warns; a kind with a `summary` override uses it.
- **Parallel:** with B2, B2b, B5.

### B5. Schema: client-local commands

- **Files:** `server/services/schema/ui.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/impl/catalog/src/book.rs`.
- **Changes:** A `[client_commands.<name>]` section (`label`, `doc`, `action`) with `/clear` (a new chat in the same folder in this window), `/resume` and `/quit`. The generator emits `registry::CLIENT_COMMANDS` and TS `CLIENT_COMMANDS`. The catalog book lists them with `source = "client"`.
- **Tests:** generator refuses a client command that collides with a built-in; the catalog lists the three with `source = "client"`.
- **Parallel:** with B2, B2b, B3.

### B4. Catalog: backend facts, one Command type, precedence

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/commands.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/services/impl/catalog/src/book.rs`, `server/services/impl/catalog/src/service.rs`, `server/backends/claude/src/catalog.rs`, `server/backends/codex/src/catalog.rs`, `server/backends/acp/src/catalog.rs`, `server/plugins/host/src/manifest/parse/v3.rs`.
- **Changes:** `Provider` gains `takes_over` and `default` (`bool?`); `Choice` gains `risk` (`Risk?`, enum `Risk { normal, elevated, bypass }`); backends fill them (Claude and Codex `takes_over = true`; Claude `default = true`; `acceptEdits` and `auto` are `elevated`, `bypassPermissions` and Codex `danger-full-access` are `bypass`). `catalog.Command` gains `usage`, `needs_thread`, `takes_args`, `arg_option`, `shadowed_by`, all optional. `commands.Command` and `commands.list` stay, marked deprecated, and are removed at 0.7. The command merge applies spec 6.5 precedence (client-local from B5's `CLIENT_COMMANDS`, built-in, plugin, skills of the provider), keeps losers as `/<provider or plugin>:<name>` with `shadowed_by` set, and lists skills per provider. Plugin manifests may declare `usage` and `needs_thread` under `[commands.<name>]` (parser change in `v3.rs`).
- **Tests:** risk and takes_over from each backend fixture; precedence table test; a shadowed skill reachable as `/claude:review` (not `/skill:claude:review`) and a shadowed plugin command as `/usage:usage`; skills filtered by provider; `commands.list` still answers.
- **Parallel:** none (after B5).

### B5b. Commands: catalog built-ins

- **Files:** `server/commands/src/builtin.rs`, `server/commands/src/catalog_cmds.rs` (new).
- **Changes:** Server built-ins as spec 6.5, with their full argument forms. `/model [model] [effort]`, `/mode [mode]`, `/effort [effort]`: no argument opens the picker intent; arguments call `catalog.select`; a change to `elevated` or `bypass` risk first sends an `ask confirm` intent. `/backend [<id> [--new]]`: no argument opens the picker; `<id>` uses `catalog.select` when the thread has not started, `thread.swap_backend` when the provider has `takes_over = true`, and a new thread in the same folder (named `<title> · <agent>`, with an `open { kind = thread }` intent) when it cannot take over or the line has `--new`.
- **Tests:** each built-in with and without arguments; `/model opus high` sets both; risk confirmation asks before selecting; `/backend` takes each of its three paths.
- **Parallel:** with B6.

### B6. Selection owns model, mode, effort

- **Files:** `server/services/schema/tree.toml`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/threads/src/derive.rs`, `server/services/impl/catalog/src/service.rs`.
- **Changes:** `Thread` lists `children = ["catalog.Selection"]` (generator support landed in plan a, A1). The thread deriver mirrors `Thread.model`, `mode`, `effort` from `catalog.selected` only; client write paths for mode and effort on the thread are removed from the SDK in B7.
- **Tests:** selecting writes the mirror; a `thread/*/selection/*` subscription sees the selection.
- **Parallel:** with B5b.

### B7. `@h7/client`: thread, agent and transcript models

- **Files:** `sdk/ts/src/model/threads.ts`, `sdk/ts/src/model/agents.ts`, `sdk/ts/src/model/transcript.ts`, `sdk/ts/src/model/queue.ts`, `sdk/ts/src/model/send.ts` (all new), `sdk/ts/src/index.ts`, `sdk/ts/src/client/caps.ts`, `sdk/ts/src/client/client.ts`.
- **Changes:** `ThreadsModel`, `AgentsModel`, `TranscriptReducer` (through generated `KINDS`, unknown kinds give a `fallback` row and a warning), queue view, and `send` returning the server's `{ seq, queued }` with an idempotency key echoed in `LogEntry.cause`. Unset new props are read as spec 6.1 says (old string through the decoder, bools `false`, ordinal by start time). Subscriptions use `thread/*` and `thread/*/selection/*`, not `**`. `caps.ts` is fed from `AttachInfo.features` plus the live `plugins.Plugin.capability` props. Remove the thread mode and effort write helpers.
- **Tests:** on `FakeGateway` with recorded fixtures: busy follows the record; an older server's tree without the new props; agents end with server `ended_ms`; streamed text deltas; unknown kind fallback; send correlation; capability gating from attach and from a plugin starting and stopping.
- **Parallel:** with B8, B9.

### B8. `@h7/client`: presentation policy and command routing

- **Files:** `sdk/ts/src/model/presentation.ts`, `sdk/ts/src/model/commands.ts` (new), `sdk/ts/src/client/intents.ts`.
- **Changes:** `shownNow(mounts, window)` (respects `Mount.client`), dismissal, idle timer, and the toast queue from plan (a) joined with toast mounts. `runCommand(line, thread)` and `completions(prefix, thread)` as spec 6.5, using `CLIENT_COMMANDS`, the catalog rows and `arg_option`.
- **Tests:** a mount for another window is not shown; idle and dismissal; each `runCommand` outcome; `/mode <TAB>` completes from the Option.
- **Parallel:** with B7, B9.

### B9. `@h7/client`: pairing and key store

- **Files:** `sdk/ts/src/model/pairing.ts` (new), `sdk/ts/src/index.ts`.
- **Changes:** `KeyStore` and `Signer` interfaces and the pairing state machine moved from `clients/tui/src/connection/sdk/identity.ts`, storage-agnostic. A Node `FileKeyStore` stays in the TUI. `LOCAL_TOOLS` keeps `logs:read` and `server:stop` (spec 7.1).
- **Tests:** pairing state machine transitions with an in-memory store; signature round trip; the local window's tools still name `logs:read` and `server:stop`.
- **Parallel:** with B7, B8.

### B10. TUI renders the SDK models

- **Files:** `clients/tui/src/state/app.ts`, `clients/tui/src/state/agents.ts`, `clients/tui/src/state/plugin_ui.ts`, `clients/tui/src/state/questions.ts`, `clients/tui/src/state/views.ts`, `clients/tui/src/connection/sdk/server.ts`, `clients/tui/src/connection/sdk/ports.ts`; deleted: `clients/tui/src/connection/sdk/model.ts`, `decode.ts`, `agents.ts`, `builtins.ts`, `identity.ts`, `clients/tui/src/model.ts`.
- **Changes:** `app.ts` reads `ThreadsModel`, `AgentsModel`, `TranscriptReducer`, `presentation` and `runCommand`, and keeps only layout, focus and key dispatch. `/clear`, `/resume` and `/quit` run locally from `runCommand`'s `{ local }` result (so the TUI stops sending `/quit` to the server). Delete the 0.5 event model, the 0.5 view pieces, `THREAD_COMMANDS`, `TUI_COMMANDS` and the no-op `onDelta`. `/rename`, `/pin`, `/fork` reach the plugins. `/model`, `/mode`, `/effort`, `/backend` reach the server built-ins (B5b) with their full argument forms. Mode risk comes from `Choice.risk`. The TUI port file keeps only spawn, connect and a pass-through adapter.
- **Tests:** existing TUI tests updated to the SDK models; a test that `/rename` calls `commands.run`; `/quit` and `/clear` run locally; `/backend codex --new` reaches the server; `choice_lint` passes with the lists gone.
- **Parallel:** none.

### B11. Conformance runner and generated ledger

- **Files:** `sdk/ts/conformance/` (new: `runner.ts`, `scenarios/*.json`), `devtools/qa/parity/client_parity.py`, `devtools/qa/parity/test_client_parity.py`, `clients/tui/parity.toml`, `clients/tui/src/conformance.test.ts` (new), `.github/workflows/ci.yml`.
- **Changes:** Scenario fixtures (recorded stream plus expected model outputs and intents) for busy, needs you, agent end, unknown kind, every intent kind, every `ViewKind`, every command outcome. A runner each client calls with its adapter and `IntentSurface`. The ledger is generated per property, enum value and intent kind; `supported` must name a scenario id; `gap: not triaged yet` fails the release check; allow-list entries carry an expiry date. `clients/desktop/parity.toml` is left out of the check and is never regenerated until Bressie10's proposal (B12) lands; it has open "not triaged" items and only he edits it.
- **Tests:** runner self-tests; the parity check fails on a `supported` item with no scenario; the check skips the desktop ledger and does not write it.
- **Parallel:** none.

### B12. Desktop proposal PR (for Bressie10's review)

- **Files:** `docs/proposals/2026-12-30-desktop-contract.md` (new), on its own branch.
- **Changes:** One PR that describes spec 9.4 for `clients/desktop`: render the SDK models, implement `IntentSurface` for every `ViewKind`, drop `OWN`, `HERE`, `NOT_YET`, `THE_APPS`, `IN_PLACE`, `LOOSER`, `wire/lasting.rs`, read `Plugin.trust`, load `gate_policy.json`, follow the `ui` to `actions` id rename (plan c, C2a), set `0.6.0-dev`, add the conformance test, and bring `parity.toml` into the release check. It notes that the pairing tools `logs:read` and `server:stop` keep their names. It lists file by file what changes and links the scenarios. It does not touch `clients/desktop` code. Bressie10 decides; nobody else merges it.
- **Tests:** none (document).
- **Parallel:** can open any time after B11.
