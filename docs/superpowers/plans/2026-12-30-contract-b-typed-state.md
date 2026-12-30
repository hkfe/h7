# H7 0.6 contract plan (b): typed state, the SDK thread model, command routing

**Goal:** Every closed set in the state tree is a schema enum. The server publishes busy, needs you and agent end state. `@h7/client` owns the thread model, presentation policy and command routing, and the TUI only renders.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 6, and 8.10. Where this plan and the spec disagree, the spec wins.

**Fixes:** A3, A6, A7, A8, B1, B2, B3, B4 (client side), B5, B6, B7 (data side), B8, D2, D6, F2 (precedence), F3 (SDK side), and the crash risk.

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`; B12 is a proposal PR for Bressie10's review.

**Depends on:** plan (a) A1 (schema) and A8 (SDK intents) are merged.

## Order

```
B1 -> { B2, B3, B4, B5 } -> B6 -> { B7, B8, B9 } -> B10 -> B11 -> B12
```

B2, B3, B4 and B5 run in parallel. B7, B8 and B9 run in parallel.

## Tasks

### B1. Schema: state enums and derived props

- **Files:** `server/services/schema/tree.toml`, `server/services/schema/plugins.toml`, `server/services/schema/gateway.toml`, `server/services/schema/fields.lock`.
- **Changes:** Add enums `ThreadState`, `Tier`, `AgentState`, `WorkflowState`, `PromptState`, `ContextKind`, `PluginState`, `Trust` with the values of spec 6.1. Add the new props with new field numbers: `Thread.state` (20), `heat` (21), `busy` (22), `needs_you` (23), `ended_reason` (24); `Agent.state` (11), `ended` (12), `ended_ms` (13), `ordinal` (14), `result` (15), `kind` (16); `Workflow.state` (8); `Prompt.state` (10, after plan a's 7 to 9); `Notice.tone` (6); `Context.form` (4); `Plugin.state` (8), `trust` (9). Mark the old string props `doc = "Deprecated: read <new>. Removed in 0.7."`. `AttachInfo` gains `features` (8), `server_commit` (9), `server_channel` (10). Tree to `1.7.0`, plugins to `1.6.0`, gateway minor bump.
- **Tests:** generator goldens; the lock accepts the additions.
- **Parallel:** none; blocks the rest.

### B2. Threads: derivers write typed and derived props; crash turn end

- **Files:** `server/threads/src/derive.rs`, `server/threads/src/children.rs`, `server/threads/src/actor.rs`, `server/threads/src/state.rs`.
- **Changes:** Write `state`, `heat`, `busy`, `needs_you`, `ended_reason` beside the old strings. `busy` is true for `running` and `waiting`; `needs_you` is true while an open prompt or approval waits on a person. Agents get `state`, `ended`, `ended_ms` from the end entry, `ordinal` in start order under the parent, `result`, `kind`. Stop writing `dormant` anywhere. On restart, before resetting tier and queue (`actor.rs:1308-1325`), write `turn_ended` with `status = interrupted` for a turn that was running.
- **Tests:** deriver tests per state transition; busy and needs_you truth table; agent ordinal and ended_ms from entries; kill a thread actor mid-turn on the fake runtime and assert `turn_ended interrupted` and `busy = false`.
- **Parallel:** with B3, B4, B5.

### B3. Generator: enum decoders and the log kind registry

- **Files:** `server/services/gen/src/emit/ts.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/docs.rs`.
- **Changes:** Emit TS `decode<Enum>(raw, warnings)` that maps unknown numbers to `"unknown"` with a `Warnings` entry. Emit `KINDS` (Rust `registry::KINDS`, TS `ts/kinds.ts`): every `log = true` event as `<key>.<event>` to its event message and a one-line summary template built from its `doc` and first fields. Events may set `summary = "..."` in the schema to override the template.
- **Tests:** golden `kinds.ts`; an unknown enum number decodes to `unknown` and warns; a kind with a `summary` override uses it.
- **Parallel:** with B2, B4, B5.

### B4. Catalog: backend facts, one Command type, precedence

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/commands.toml`, `server/services/schema/fields.lock`, `server/services/impl/catalog/src/book.rs`, `server/services/impl/catalog/src/service.rs`, `server/backends/claude/src/catalog.rs`, `server/backends/codex/src/catalog.rs`, `server/backends/acp/src/catalog.rs`.
- **Changes:** `Provider` gains `takes_over` and `default`; `Choice` gains `risk` (enum `Risk { normal, elevated, bypass }`); backends fill them (Claude and Codex `takes_over = true`; Claude `default = true`; `acceptEdits` and `auto` are `elevated`, `bypassPermissions` and Codex `danger-full-access` are `bypass`). `catalog.Command` gains `usage`, `needs_thread`, `takes_args`, `arg_option`, `shadowed_by`. Remove `commands.Command` and `commands.list`. The command merge applies spec 6.5 precedence (client-local, built-in, plugin, skills of the provider), keeps losers as `/<source>:<name>` with `shadowed_by` set, and lists skills per provider. Plugin manifests may declare `usage` and `needs_thread` under `[commands.<name>]` (parser change in `server/plugins/host/src/manifest/parse/v3.rs`).
- **Tests:** risk and takes_over from each backend fixture; precedence table test; a shadowed agent command reachable as `/claude:review`; skills filtered by provider; `commands.list` gone.
- **Parallel:** with B2, B3, B5.

### B5. Schema and commands: client-local commands and catalog built-ins

- **Files:** `server/services/schema/ui.toml`, `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/ts.rs`, `server/commands/src/builtin.rs`, `server/commands/src/catalog_cmds.rs` (new).
- **Changes:** A `[client_commands.<name>]` section (`label`, `doc`, `action`) with `/clear`, `/resume`, `/quit`; generator emits `registry::CLIENT_COMMANDS` and TS `CLIENT_COMMANDS` and lists them in the catalog with `source = "client"`. Server built-ins `/model`, `/mode`, `/effort`, `/backend` as spec 6.5: no argument opens the picker intent; an argument calls `catalog.select`; a change to `elevated` or `bypass` risk first sends an `ask confirm` intent.
- **Tests:** generator refuses a client command that collides with a built-in; each catalog built-in with and without arguments; risk confirmation asks before selecting.
- **Parallel:** with B2, B3, B4.

### B6. Selection owns model, mode, effort; cross-service children

- **Files:** `server/services/gen/src/validate.rs`, `server/services/gen/src/ir.rs`, `server/services/schema/tree.toml`, `server/services/schema/catalog.toml`, `server/threads/src/derive.rs`, `server/services/impl/catalog/src/service.rs`.
- **Changes:** The generator accepts `children = ["catalog.Selection"]`. `Thread` lists it. The thread deriver mirrors `Thread.model`, `mode`, `effort` from `catalog.selected` only; client write paths for mode and effort on the thread are removed from the SDK in B7.
- **Tests:** generator accepts a cross-service child and refuses an unknown one; selecting writes the mirror; a `thread/*/selection/*` subscription sees the selection.
- **Parallel:** none.

### B7. `@h7/client`: thread, agent and transcript models

- **Files:** `sdk/ts/src/model/threads.ts`, `sdk/ts/src/model/agents.ts`, `sdk/ts/src/model/transcript.ts`, `sdk/ts/src/model/queue.ts`, `sdk/ts/src/model/send.ts` (all new), `sdk/ts/src/index.ts`, `sdk/ts/src/client/caps.ts`, `sdk/ts/src/client/client.ts`.
- **Changes:** `ThreadsModel`, `AgentsModel`, `TranscriptReducer` (through generated `KINDS`, unknown kinds give a `fallback` row and a warning), queue view, and `send` returning the server's `{ seq, queued }` with an idempotency key echoed in `LogEntry.cause`. Subscriptions use `thread/*` and `thread/*/selection/*`, not `**`. `caps.ts` is fed from `AttachInfo.features`. Remove the thread mode and effort write helpers.
- **Tests:** on `FakeGateway` with recorded fixtures: busy follows the record; agents end with server `ended_ms`; streamed text deltas; unknown kind fallback; send correlation; capability gating from attach.
- **Parallel:** with B8, B9.

### B8. `@h7/client`: presentation policy and command routing

- **Files:** `sdk/ts/src/model/presentation.ts`, `sdk/ts/src/model/commands.ts` (new), `sdk/ts/src/client/intents.ts`.
- **Changes:** `shownNow(mounts, window)` (respects `Mount.client`), dismissal, idle timer, and the toast queue from plan (a) joined with toast mounts. `runCommand(line, thread)` and `completions(prefix, thread)` as spec 6.5, using `CLIENT_COMMANDS`, the catalog rows and `arg_option`.
- **Tests:** a mount for another window is not shown; idle and dismissal; each `runCommand` outcome; `/mode <TAB>` completes from the Option.
- **Parallel:** with B7, B9.

### B9. `@h7/client`: pairing and key store

- **Files:** `sdk/ts/src/model/pairing.ts` (new), `sdk/ts/src/index.ts`.
- **Changes:** `KeyStore` and `Signer` interfaces and the pairing state machine moved from `clients/tui/src/connection/sdk/identity.ts`, storage-agnostic. A Node `FileKeyStore` stays in the TUI.
- **Tests:** pairing state machine transitions with an in-memory store; signature round trip.
- **Parallel:** with B7, B8.

### B10. TUI renders the SDK models

- **Files:** `clients/tui/src/state/app.ts`, `clients/tui/src/state/agents.ts`, `clients/tui/src/state/plugin_ui.ts`, `clients/tui/src/state/questions.ts`, `clients/tui/src/state/views.ts`, `clients/tui/src/connection/sdk/server.ts`, `clients/tui/src/connection/sdk/ports.ts`; deleted: `clients/tui/src/connection/sdk/model.ts`, `decode.ts`, `agents.ts`, `builtins.ts`, `identity.ts`, `clients/tui/src/model.ts`.
- **Changes:** `app.ts` reads `ThreadsModel`, `AgentsModel`, `TranscriptReducer`, `presentation` and `runCommand`, and keeps only layout, focus and key dispatch. Delete the 0.5 event model, the 0.5 view pieces, `THREAD_COMMANDS`, `TUI_COMMANDS` and the no-op `onDelta`. `/rename`, `/pin`, `/fork` reach the plugins. Mode risk comes from `Choice.risk`. The TUI port file keeps only spawn, connect and a pass-through adapter.
- **Tests:** existing TUI tests updated to the SDK models; a test that `/rename` calls `commands.run`; `choice_lint` passes with the lists gone.
- **Parallel:** none.

### B11. Conformance runner and generated ledger

- **Files:** `sdk/ts/conformance/` (new: `runner.ts`, `scenarios/*.json`), `tools/client_parity.py`, `clients/tui/parity.toml`, `clients/tui/src/conformance.test.ts` (new), `.github/workflows/ci.yml`.
- **Changes:** Scenario fixtures (recorded stream plus expected model outputs and intents) for busy, needs you, agent end, unknown kind, every intent kind, every command outcome. A runner each client calls with its adapter and `IntentSurface`. The ledger is generated per property, enum value and intent kind; `supported` must name a scenario id; `gap: not triaged yet` fails the release check; allow-list entries carry an expiry date.
- **Tests:** runner self-tests; the parity check fails on a `supported` item with no scenario.
- **Parallel:** none.

### B12. Desktop proposal PR (for Bressie10's review)

- **Files:** `docs/proposals/2026-12-30-desktop-contract.md` (new), on its own branch.
- **Changes:** One PR that describes spec 9.4 for `clients/desktop`: render the SDK models, implement `IntentSurface`, drop `OWN`, `HERE`, `NOT_YET`, `THE_APPS`, `IN_PLACE`, `LOOSER`, `wire/lasting.rs`, read `Plugin.trust`, load `gate_policy.json`, set `0.6.0-dev`, add the conformance test. It lists file by file what changes and links the scenarios. It does not touch `clients/desktop` code. Bressie10 decides; nobody else merges it.
- **Tests:** none (document).
- **Parallel:** can open any time after B11.
