# H7 0.6 contract plan (b): typed state, the SDK thread model, command routing, thread routes

**Goal:** Every closed set in the state tree is a schema enum. The server publishes busy, needs you and agent end state. `@h7/client` owns the thread model, presentation policy and command routing, and the TUI only renders. A thread is not tied to a backend or model: it has a route, and moving it sends the new model the whole history that fits its window.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 6, and 8.10, for the B tasks. `docs/superpowers/specs/2026-12-30-h7-thread-routes-design.md` (the "routes spec") for the R tasks and for the B task amendments marked "Routes:". Where this plan and a spec disagree, the spec wins. Where the two specs disagree, the contract spec wins except at the extensions the routes spec lists in its section 12.

**Fixes:** A3, A6, A7, A8, B1, B2, B3, B4 (client side), B5, B6, B7 (data side), B8, D2, D6, F2 (precedence), F3 (SDK side), and the crash risk. The R tasks fix the problems in routes spec 1.1.

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`; B12 is a proposal PR for Bressie10's review. A task that edits `server/services/schema/` is marked **(S)**, lists `fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another (S) task, in this plan or any other. Two tasks that edit the same file never run in parallel; where that could happen the task says which goes first. The one exception is adding exports to `sdk/ts/src/index.ts`: the later PR rebases. Every field added to an existing message is `T?`, a list or a map (spec 5.2). A file marked "(new)" does not exist on `staging` today.

**Depends on:** plan (a) A1 (schema), A5 (built-ins return `CommandReply`) and A8 (SDK intents) are merged. R11 also needs plan (a) A3 and Plugin API v3 tasks V1.1 and V1.2; R12 needs v3 V5.1 (`docs/superpowers/plans/2026-12-30-plugin-api-v3.md`).

## Order

```
B1(S) -> { B2, B2b, B3, B5(S) } -> B4(S) -> { B5b, R1(S) }

R1 -> { R2, R3, R4 }
R2 -> { B6(S), R5 }
B6 -> { B7, B8, B9 }
{ R3, R4, R5, B6 } -> R6 -> R7 -> { R11(S)*, R13 -> R12* }
{ B6, R5 } -> R8 -> { R9 (after B5b), R10 (after R4) }
B7 -> R14
{ R14, B8, B9 } -> B10 -> B11 -> B12
{ R7, R9, R10 } -> R15

* waits for Plugin API v3 tasks (R11: V1.1, V1.2; R12: V5.1)
```

B2, B2b, B3 and B5 run in parallel (B5 is the only schema task among them). B4 needs B5's `CLIENT_COMMANDS` for its precedence. B5b needs B4's `takes_over` and `risk`. R1 runs in parallel with B5b; it is a schema task after B4 because both edit `catalog.toml`. R2 goes before B6 because both edit `server/threads/src/derive.rs`, and B6's mirror rule reads the route R2 derives. B6 and R5 run in parallel. B7, B8 and B9 run in parallel.

Which R tasks run beside which B tasks:

| R task | Runs in parallel with |
|---|---|
| R1 (S) | B5b |
| R2 | B5b, R3, R4 |
| R3, R4 | B5b, R2, R5, B6, B7, B8, B9, B10, B11 |
| R5 | B6, B7, B8, B9, R3, R4 |
| R6 | B7, B8, B9, B10, B11, R8, R9 |
| R7 | B7 to B12, R8, R9, R10, R14 |
| R8 | B7, B8, B9, R6, R7 |
| R9, R10 | B7 to B12, R6, R7, R13, R14 |
| R13 | B10, B11, B12, R9, R10, R11, R14 |
| R14 | B8, B9, R6 to R10, R13 |
| R11 (S), R12, R15 | any B task still open that is not (S) |

Files shared by R tasks, in order: `server/threads/src/actor.rs` (R5, R6, R7, then R11), `server/threads/src/seed/mod.rs` (R3, R6, R7, R13, then R12), `server/threads/src/derive.rs` (B2, R2, B6, then R6), `server/services/impl/catalog/src/service.rs` (B4, B6, then R8), `server/backends/*/backend.toml` (R8, then R10).

## Tasks

### B1. Schema: state enums and derived props (S)

- **Files:** `server/services/schema/tree.toml`, `server/services/schema/plugins.toml`, `server/services/schema/gateway.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated).
- **Changes:** Add enums `ThreadState`, `Tier`, `AgentState`, `WorkflowState`, `PromptState`, `ContextKind`, `PluginState`, `Trust` with the values of spec 6.1. Add the new props with new field numbers, every one optional (`?`) as the spec 6.1 table gives them: `Thread.state` (20), `heat` (21), `busy` (22), `needs_you` (23), `ended_reason` (24); `Agent.state` (11), `ended` (12), `ended_ms` (13), `ordinal` (14), `result` (15), `kind` (16); `Workflow.state` (8); `Prompt.state` (10, after plan a's 7 to 9); `Notice.tone` (6); `Context.form` (4); `Plugin.state` (8), `trust` (9), `capability` (10). Mark the old string props `doc = "Deprecated: read <new>. Removed in 0.7."`. `AttachInfo` gains `features` (8, `list<string>`), `server_commit` (9, `string?`), `server_channel` (10, `string?`). Tree to `1.7.0`, plugins to `1.6.0`, gateway minor bump.
- **Tests:** generator goldens; the lock accepts the additions.
- **Parallel:** none; blocks the rest.

### B2. Threads: derivers write typed and derived props; crash turn end

- **Files:** `server/threads/src/derive.rs`, `server/threads/src/children.rs`, `server/threads/src/actor.rs`, `server/threads/src/state.rs`.
- **Changes:** Write `Thread.state`, `heat`, `busy`, `needs_you`, `ended_reason` beside the old strings. `busy` is true for `running` and `waiting`; `needs_you` is true while an open prompt or approval waits on a person. Agents get `state`, `ended`, `ended_ms` from the end entry, `ordinal` in start order under the parent, `result`, `kind`. Also write `Workflow.state`, `Prompt.state` for prompts under a thread, `Notice.tone` and `Context.form`. On restart, before resetting tier and queue (`actor.rs:1308-1325`), write `turn_ended` with `status = interrupted` for a turn that was running.
- **Routes:** `busy` is also true while a mirrored subagent is open, because a pending route (R5) applies only when `busy` turns false (routes spec 6.3).
- **Tests:** deriver tests per state transition for every node above; busy and needs_you truth table, an open mirrored subagent included; agent ordinal and ended_ms from entries; kill a thread actor mid-turn on the fake runtime and assert `turn_ended interrupted` and `busy = false`.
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

### B5. Schema: client-local commands (S)

- **Files:** `server/services/schema/ui.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/impl/catalog/src/book.rs`.
- **Changes:** A `[client_commands.<name>]` section (`label`, `doc`, `action`) with `/clear` (a new chat in the same folder in this window), `/resume` and `/quit`. The generator emits `registry::CLIENT_COMMANDS` and TS `CLIENT_COMMANDS`. The catalog book lists them with `source = "client"`.
- **Tests:** generator refuses a client command that collides with a built-in; the catalog lists the three with `source = "client"`.
- **Parallel:** with B2, B2b, B3.

### B4. Catalog: backend facts, one Command type, precedence (S)

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/commands.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/services/impl/catalog/src/book.rs`, `server/services/impl/catalog/src/service.rs`, `server/backends/claude/src/catalog.rs`, `server/backends/codex/src/catalog.rs`, `server/backends/acp/src/catalog.rs`, `server/plugins/host/src/manifest/parse/v3.rs`.
- **Changes:** `Provider` gains `takes_over` and `default` (`bool?`); `Choice` gains `risk` (`Risk?`, enum `Risk { normal, elevated, bypass }`); backends fill them (Claude and Codex `takes_over = true`; Claude `default = true`; `acceptEdits` and `auto` are `elevated`, `bypassPermissions` and Codex `danger-full-access` are `bypass`). `catalog.Command` gains `usage`, `needs_thread`, `takes_args`, `arg_option`, `shadowed_by`, all optional. `commands.Command` and `commands.list` stay, marked deprecated, and are removed at 0.7. The command merge applies spec 6.5 precedence (client-local from B5's `CLIENT_COMMANDS`, built-in, plugin, skills of the provider), keeps losers as `/<provider or plugin>:<name>` with `shadowed_by` set, and lists skills per provider. Plugin manifests may declare `usage` and `needs_thread` under `[commands.<name>]` (parser change in `v3.rs`).
- **Routes:** R8 later sets `takes_over = true` for every backend with a `[seed]` table (routes spec 12, T3). B4 keeps the values above.
- **Tests:** risk and takes_over from each backend fixture; precedence table test; a shadowed skill reachable as `/claude:review` (not `/skill:claude:review`) and a shadowed plugin command as `/usage:usage`; skills filtered by provider; `commands.list` still answers.
- **Parallel:** none (after B5).

### B5b. Commands: catalog built-ins

- **Files:** `server/commands/src/builtin.rs`, `server/commands/src/catalog_cmds.rs` (new).
- **Changes:** Server built-ins as spec 6.5, with their full argument forms. `/model [model] [effort]`, `/mode [mode]`, `/effort [effort]`: no argument opens the picker intent; arguments call `catalog.select`; a change to `elevated` or `bypass` risk first sends an `ask confirm` intent. `/backend [<id> [--new]]`: no argument opens the picker; `<id>` uses `catalog.select` when the thread has not started, `thread.swap_backend` when the provider has `takes_over = true`, and a new thread in the same folder (named `<title> · <agent>`, with an `open { kind = thread }` intent) when it cannot take over or the line has `--new`.
- **Routes:** B5b ships as written. After R5, `thread.swap_backend` is an alias of `thread.set_route`, so its path already waits instead of refusing a busy thread. R9 then moves `/backend <id>` to `catalog.select` (routes spec 12, T4).
- **Tests:** each built-in with and without arguments; `/model opus high` sets both; risk confirmation asks before selecting; `/backend` takes each of its three paths.
- **Parallel:** with R1, R2.

### R1. Schema: routes, origin, seeds, summaries, accounts (S)

- **Files:** `server/services/schema/thread.toml`, `server/services/schema/tree.toml`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated).
- **Changes:** As routes spec 6.1. In `thread.toml` (to `1.5.0`): type `Route`; enums `RouteChange`, `TurnPurpose`, `SeedKind`, `SummaryMaker`; call `set_route` with its errors `thread_route_unknown`, `thread_route_mirrored`, `thread_route_denied`, `thread_route_declined`; events `route_requested`, `route_changed`, `context_summary`, `seed_sent`; `origin` on `text` (2), `thinking` (2), `tool_call` (5), `tool_result` (4); `route` (1) and `purpose` (2) on `turn_started`; `backend` (8), `account` (9), `resumed` (10) on `session_started`. Mark `swap_backend`, `set_model`, `backend_swapped` and `model_changed` `doc = "Deprecated: ... Removed in 0.7."` (the events stay readable forever; only new writes stop). In `tree.toml`: `Thread.route` (25), `pending_route` (26), `history_tokens` (27), all optional; if v3 V0.6 has taken 25, use the next free numbers and say so in the PR. In `catalog.toml`: type `Account`, `Provider.accounts` (list), `Selection.account` (4), `select` arg `account` (5). If v3 V0.1 has landed, the four codes carry `class` and `retry` (routes spec 6.1).
- **Tests:** generator goldens for the new types and kinds; the lock accepts every addition; `KINDS` lists the four new log kinds (B3).
- **Depends on:** B1, B3, B4.
- **Parallel:** with B5b. Not with any other (S) task.

### R2. Threads: route and native sessions in the reducer; migration

- **Files:** `server/threads/src/state.rs`, `server/threads/src/derive.rs`, `server/threads/src/route.rs` (new), `server/threads/src/facts.rs`, `server/threads/src/lib.rs`, `server/threads/tests/it/route_state.rs` (new), `server/threads/tests/it/fixtures/routes/*.jsonl` (new: recorded old threads).
- **Changes:** `ThreadState` gains `route`, `pending_route`, `native: BTreeMap<(String, Option<String>), Native { session_id, synced_to, model }>` and `seed_due`, and loses `session_id`, `earlier`, `handoff` and `handoff_since` as stored fields (routes spec 7.1). The reducer derives the route from `created`, `backend_swapped`, `model_changed` and `route_changed`, in log order; `route_requested` sets or clears `pending_route`; `session_started` fills `native` (an old entry with no `backend` uses the applied route's backend); every entry moves the applied session's `synced_to`; `route_changed` freezes the outgoing one; `seed_sent` moves the target's. Migration as routes spec 10: old `session_id` and `earlier` become `native` entries, an old `handoff = true` becomes `seed_due`. `route.rs` holds `origin_at(seq)` and the `Route` helpers. The thread deriver writes `Thread.route`, `pending_route`, and mirrors `Thread.backend` and `Thread.model` from the applied route (routes spec 6.5). Snapshot version goes up one; an older snapshot is rebuilt from the log.
- **Tests:** recorded old threads (a swap to Codex and back, a resume that failed, a handoff in flight, `earlier` with two backends) reduce to the expected `route`, `native` and `seed_due`, and their log bytes and hash chain are unchanged; `origin_at` matches the route at each seq; `route_requested` sets and clears pending; an old snapshot rebuilds; the mirror props follow the applied route, not a pending one.
- **Depends on:** R1, B2.
- **Parallel:** with B5b, R3, R4. Goes before B6 and R5.

### R3. Seed renderer and budget

- **Files:** `server/threads/src/seed/mod.rs` (new), `server/threads/src/seed/render.rs` (new), `server/threads/src/seed/budget.rs` (new), `server/threads/src/seed/frame.rs` (new), `server/backends/runtime/src/handoff.rs`, `server/backends/runtime/src/hot.rs`, `server/threads/tests/it/seed.rs` (new), `server/threads/tests/it/golden/seed/*.txt` (new).
- **Changes:** A pure module, no I/O: given log entries, a target route's window, `fill`, `reserve`, `max_bytes`, image support and an optional summary, return the seed text, the images to attach and the `seed_sent` numbers. Item caps, the fill order (all if it fits; else summary first, then whole turns newest first, the newest turn always), the entry table and the `[kind]` tool lines of routes spec 7.3 and 7.4. The full and delta frames of 7.5 with `<h7-history>`. `estimate(entry)` (`ceil(bytes / 3)`, images 1,600) for budgets and `history_tokens`. `plan(entries, target, summaries)` answers "fits", "fits with summary S" or "needs a summary up to seq X". The runtime's frame stripper (`handoff.rs`, `hot.rs`) strips `<h7-history>` and still strips `<h7-handoff>`. `server/threads/src/handoff.rs` stays until R6 removes it.
- **Tests:** goldens for a fitting history, an overflowing one with a summary, a delta, a target without images, one tool of every `ToolKind`, an `[other]` tool, a huge tool result cut head and tail, thinking left out, notices and diffs left out; the newest turn always goes; `plan` picks the right cut on a turn boundary; budget arithmetic per `fill` and `reserve`; both frames are stripped.
- **Depends on:** R1.
- **Parallel:** with B5b, R2, R4, R5, B6, B7, B8, B9, B10, B11.

### R4. Runtime: route on the session, resume outcome, origin stamping

- **Files:** `server/backends/runtime/src/session.rs`, `server/backends/runtime/src/hot.rs`, `server/backends/runtime/src/warm.rs`, `server/backends/claude/src/driver.rs`, `server/backends/codex/src/driver.rs`, `server/backends/acp/src/driver.rs`, `server/backends/api/src/engine.rs`, `server/backends/services/src/codec.rs`, `server/backends/claude/tests/it/resume.rs` (new), `server/backends/codex/tests/it/resume.rs` (new), `server/backends/acp/tests/it/resume.rs` (new).
- **Changes:** `SessionStart` gains `account: Option<String>` and `account_env: Vec<(String, String)>` (empty until R10). Heating reports `resumed: bool` for the session asked for: Codex from `thread/resume`, ACP from `session/load`, `api` from its warm state, Claude from its launch (a `--resume` that fails before the first turn is relaunched as a new session and reported as not resumed). `session_started` is logged with `backend`, `account` and `resumed`. Warm state is kept per backend and account instead of dropped on a swap. The codec stamps `origin` on `text`, `thinking`, `tool_call` and `tool_result` from the session's route.
- **Tests:** per backend, recorded fixtures for a resume that works and one that fails give the right `resumed`; Claude's failed `--resume` relaunches once and reports `resumed = false`; agent entries carry `origin`; warm state for two backends survives a switch between them.
- **Depends on:** R1.
- **Parallel:** with B5b, R2, R3, R5, B6, B7 to B11.

### B6. Selection owns model, mode, effort (S)

- **Files:** `server/services/schema/tree.toml`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/threads/src/derive.rs`, `server/services/impl/catalog/src/service.rs`.
- **Changes:** `Thread` lists `children = ["catalog.Selection"]` (generator support landed in plan a, A1). The thread deriver mirrors `Thread.mode` and `effort` from `catalog.selected` only; client write paths for mode and effort on the thread are removed from the SDK in B7.
- **Routes:** `Thread.model` and `Thread.backend` are not mirrored from `catalog.selected`. They mirror the applied route, which R2 already derives (routes spec 6.5, T2). Selection and the mirrors differ only while `Thread.pending_route` is set.
- **Tests:** selecting writes the mode and effort mirrors; a `thread/*/selection/*` subscription sees the selection; a pick of another model while the thread is busy changes `Selection.model` but not `Thread.model` until the route applies.
- **Depends on:** R2 (same `derive.rs`).
- **Parallel:** with B5b, R3, R4, R5.

### R5. Threads: `set_route`, pending routes, apply at idle, aliases

- **Files:** `server/threads/src/route.rs`, `server/threads/src/settings.rs`, `server/threads/src/calls.rs`, `server/threads/src/actor.rs`, `server/threads/src/msg.rs`, `server/threads/src/codes.rs`, `server/threads/tests/it/set_route.rs` (new), `server/threads/tests/it/settings.rs`.
- **Changes:** `thread.set_route` as routes spec 6.2: check (closed, mirrored, unknown or off backend, model, account), same route clears pending, busy writes `route_requested` and answers `pending = true`, otherwise apply. Apply as 6.3 steps 1, 3, 4 and 6: `kind = model` keeps the native session (live model change or restart with resume, as `set_model` does today); `kind = session` cools the outgoing session, logs `route_changed` with the mode carried by today's rule and effort reset, and leaves `seed_due` to the reducer. The actor applies a pending route when `busy` turns false (turn end, last approval or prompt closed, last mirrored subagent ended) and after a restart. The queue goes on after the route applies. `swap_backend` and `set_model` become aliases that build a route and call `set_route`; their "the thread is working" refusal is gone. Step 2 of 6.3 (seed plan and summary) is a stub that always plans "fits" until R7; step 5 (after hook) comes in R11.
- **Tests:** each case of routes spec 14 "Set route": unknown route, mirrored agent, same route clears pending, busy gives pending, a newer request replaces the older, apply at turn end, at last approval closing and at last mirrored agent ending, interrupt keeps pending, restart restores and applies after the crash `turn_ended`, queued messages send on the new route; `swap_backend` and `set_model` on an idle thread log `route_changed` and answer as before; the existing `settings.rs` swap tests move to `set_route`.
- **Depends on:** R2.
- **Parallel:** with B6, B7, B8, B9, R3, R4.

### R6. Threads: send with a delta or full seed

- **Files:** `server/threads/src/actor.rs`, `server/threads/src/seed/mod.rs`, `server/threads/src/derive.rs`, `server/threads/src/handoff.rs` (deleted), `server/threads/src/lib.rs`, `server/threads/tests/it/send_seed.rs` (new).
- **Changes:** Routes spec 7.2. With `seed_due` set, `send_say` heats first (resume from `native` for the route's backend and account), reads `resumed`, then builds a delta seed (resumed) or a full seed (not resumed, no native session, or a delta that does not fit) with R3, logs `seed_sent`, and sends the seed in front of the person's text. Budget inputs come from the catalog (`Model.context_window`, `Model.images`), the setting `routes/seed_fill` and the backend's `[seed]` values (defaults until R8). With no summary available for an overflowing full seed, R6 uses the `cut` maker text (routes spec 8.3, row 4) until R7 lands. The thread deriver writes `Thread.history_tokens` from `estimate` per entry. `handoff_text`, `handoff.rs` and the 0.5 notice text go.
- **Tests:** on the fake runtime: resumed gives a delta seed; a failed resume gives a full seed with the earlier turns; no native session gives a full seed; `seed_sent` is logged just before `user_message` and the logged text has no frame; `seed_due` clears; images attach only for an image model; `history_tokens` grows with the log.
- **Depends on:** R3, R4, R5, B6 (same `derive.rs`).
- **Parallel:** with B7 to B11, R8, R9.

### R7. Threads: overflow summary by the outgoing model

- **Files:** `server/threads/src/seed/summary.rs` (new), `server/threads/src/seed/mod.rs`, `server/threads/src/actor.rs`, `server/threads/src/route.rs`, `server/threads/src/approval/gate.rs`, `server/backends/runtime/src/helper.rs`, `server/threads/tests/it/summary.rs` (new).
- **Changes:** Routes spec 8. At apply time (6.3 step 2), when `plan` says a summary is needed and no stored summary's tail fits, run a summary turn on the outgoing session: `turn_started.purpose = summary`, the backend's read-only mode where it can switch live (restored after), every tool call denied by the gate with "summary turn: no tools", the fixed prompt of 8.2, the reply logged once as `context_summary` (`maker = outgoing_session`) and not as `text`, usage and cost logged as usual. Fallbacks in order: `outgoing_helper` and `target_helper` through `helper.rs` in chunks that fit the helper's window, each rolled into the last, then `cut`. A reply that is empty, under 50 words or a refusal counts as failed. A new summary rolls in the prior one and records `prior_seq`. The same fallbacks run at send time when a failed resume needs a full seed that has no summary.
- **Tests:** on the fake runtime and a fake helper: a summary turn in read-only mode with a tool call denied; the text is logged as `context_summary` and never as `text`; each fallback in order when the one before fails; a backend that cannot switch mode live goes straight to `outgoing_helper`; the cut text names left-out turns, files and tools; a rolled summary records `prior_seq`; a stored summary whose tail fits is reused with no new turn.
- **Depends on:** R6.
- **Parallel:** with B7 to B12, R8, R9, R10, R14.

### R8. Catalog: `select` goes through `set_route`; seed facts per backend

- **Files:** `server/services/impl/catalog/src/service.rs`, `server/services/impl/catalog/src/book.rs`, `server/backends/claude/src/catalog.rs`, `server/backends/codex/src/catalog.rs`, `server/backends/acp/src/catalog.rs`, `server/backends/api/src/catalog.rs`, `server/backends/claude/backend.toml`, `server/backends/codex/backend.toml`, `server/backends/api/backend.toml`, `server/backends/acp/presets/gemini.toml`, `server/backends/acp/presets/opencode.toml`, `server/backends/contract/src/manifest.rs`, `server/services/impl/catalog/tests/it/select_route.rs` (new).
- **Changes:** `apply_pick` calls `thread.set_route` once with the whole route (provider, model, account) instead of `swap_backend` then `set_model`, then applies mode and effort as today. A pending answer is passed back, so the caller can say the change waits. Each `backend.toml` gains `[seed] reserve_tokens` (Claude 24,000, Codex 16,000, ACP presets 12,000, `api` 4,000) and optional `max_bytes`; the manifest parser reads them. Every backend with a `[seed]` table reports `takes_over = true` (routes spec 12, T3). The setting `routes/seed_fill` (number, default 0.8, 0.5 to 0.9) joins the built-in settings.
- **Tests:** `select` across providers calls `set_route` once and never `swap_backend`; a select on a busy thread answers pending and the Selection shows the pick; `takes_over` is true for every shipped backend; `[seed]` values parse and a missing table means `takes_over` from B4; `routes/seed_fill` outside its range is refused.
- **Depends on:** B6 (same `service.rs`), R5.
- **Parallel:** with B7, B8, B9, R6, R7.

### R9. Commands: `/model` and `/backend` across providers

- **Files:** `server/commands/src/catalog_cmds.rs`, `server/commands/tests/it/catalog_cmds.rs`.
- **Changes:** `/backend <id>` on a started thread is `catalog.select` of the provider (routes spec 12, T4); the new-thread path stays for `--new` and for a backend with no `[seed]`. `/model <model>` on another provider is a route change through `catalog.select` (T5). Replies say what happens: "Model: GPT-6.3 (Codex). Your next message also sends this thread's history, about 182k tokens." from `Thread.history_tokens`, and "Model: GPT-6.3 (Codex), after this turn." when the answer is pending.
- **Tests:** `/backend codex` on a started thread selects instead of swapping; `/backend codex --new` still opens a new thread; `/model` to another provider replies with the size; a busy thread replies "after this turn".
- **Depends on:** B5b, R8. Plan (a) A5.
- **Parallel:** with B7 to B12, R6, R7, R13, R14.

### R10. Accounts

- **Files:** `server/h7-server/src/programs.rs`, `server/threads/src/host.rs`, `server/backends/runtime/src/launch.rs`, `server/backends/contract/src/manifest.rs`, `server/backends/claude/backend.toml`, `server/backends/codex/backend.toml`, `server/backends/api/backend.toml`, `server/backends/api/src/engine.rs`, `server/services/impl/catalog/src/book.rs`, `docs/guide/config.md`, `server/h7-server/tests/it/accounts.rs` (new).
- **Changes:** Routes spec 6.4. Read `[backends.<id>.accounts.<name>]` (`label`, `env` for CLI backends, `key` for `api`) from `config.toml`. `backend.toml` gains `[accounts] env = [...]`, the allow-list of variables an account may set (Claude `CLAUDE_CONFIG_DIR`, Codex `CODEX_HOME`); other keys are refused with a config notice. The launcher adds the account's env to the CLI process. `api` reads the named vault key and refuses an OAuth or subscription token. The catalog fills `Provider.accounts`. `set_route` (R5) checks the account exists.
- **Tests:** an account's env reaches the launched process and nothing outside the allow-list does; `api` with an account uses that vault key and refuses a token that is not an API key; two accounts of one backend keep separate `native` entries and a move between them is `kind = session`; an unknown account is `h7/thread_route_unknown`.
- **Depends on:** R4, R8.
- **Parallel:** with B7 to B12, R7, R9, R13, R14.

### B7. `@h7/client`: thread, agent and transcript models

- **Files:** `sdk/ts/src/model/threads.ts`, `sdk/ts/src/model/agents.ts`, `sdk/ts/src/model/transcript.ts`, `sdk/ts/src/model/queue.ts`, `sdk/ts/src/model/send.ts` (all new), `sdk/ts/src/index.ts`, `sdk/ts/src/client/caps.ts`, `sdk/ts/src/client/client.ts`.
- **Changes:** `ThreadsModel`, `AgentsModel`, `TranscriptReducer` (through generated `KINDS`, unknown kinds give a `fallback` row and a warning), queue view, and `send` returning the server's `{ seq, queued }` with an idempotency key echoed in `LogEntry.cause`. Unset new props are read as spec 6.1 says (old string through the decoder, bools `false`, ordinal by start time). Subscriptions use `thread/*` and `thread/*/selection/*`, not `**`. `caps.ts` is fed from `AttachInfo.features` plus the live `plugins.Plugin.capability` props. Remove the thread mode and effort write helpers.
- **Routes:** route fields and rows come in R14, on top of these files.
- **Tests:** on `FakeGateway` with recorded fixtures: busy follows the record; an older server's tree without the new props; agents end with server `ended_ms`; streamed text deltas; unknown kind fallback; send correlation; capability gating from attach and from a plugin starting and stopping.
- **Depends on:** B6.
- **Parallel:** with B8, B9, R3 to R10.

### B8. `@h7/client`: presentation policy and command routing

- **Files:** `sdk/ts/src/model/presentation.ts`, `sdk/ts/src/model/commands.ts` (new), `sdk/ts/src/client/intents.ts`.
- **Changes:** `shownNow(mounts, window)` (respects `Mount.client`), dismissal, idle timer, and the toast queue from plan (a) joined with toast mounts. `runCommand(line, thread)` and `completions(prefix, thread)` as spec 6.5, using `CLIENT_COMMANDS`, the catalog rows and `arg_option`.
- **Tests:** a mount for another window is not shown; idle and dismissal; each `runCommand` outcome; `/mode <TAB>` completes from the Option.
- **Parallel:** with B7, B9, R14, R3 to R10.

### B9. `@h7/client`: pairing and key store

- **Files:** `sdk/ts/src/model/pairing.ts` (new), `sdk/ts/src/index.ts`.
- **Changes:** `KeyStore` and `Signer` interfaces and the pairing state machine moved from `clients/tui/src/connection/sdk/identity.ts`, storage-agnostic. A Node `FileKeyStore` stays in the TUI. `LOCAL_TOOLS` keeps `logs:read` and `server:stop` (spec 7.1).
- **Tests:** pairing state machine transitions with an in-memory store; signature round trip; the local window's tools still name `logs:read` and `server:stop`.
- **Parallel:** with B7, B8, R3 to R10.

### R14. `@h7/client`: routes in the thread and transcript models

- **Files:** `sdk/ts/src/model/threads.ts` (from B7), `sdk/ts/src/model/transcript.ts` (from B7), `sdk/ts/src/model/routes.ts` (new), `sdk/ts/src/index.ts`, `sdk/ts/test/model/routes.test.ts` (new), `sdk/ts/test/fixtures/routes/*.json` (new).
- **Changes:** Routes spec 11. `ThreadsModel` rows gain `route` and `pendingRoute` with catalog labels. `TranscriptReducer` rows for agent text and tools gain `origin` (from the entry, or for old entries from the latest `turn_started.route`, `route_changed`, `backend_swapped` or `created` before it). New rows: `route` ("Now on Codex, GPT-6.3"), `seed` (under the next user message, with turns and tokens), `summary` (collapsible; a summary turn's rows fold into it), and a pending line from `route_requested` until it applies or clears. `routes.ts` exports `routeLabel(route, catalog)` and `fitsWindow(historyTokens, model)` for pickers. Old clients' thread lists keep working from `Thread.backend` and `model`.
- **Tests:** on `FakeGateway`: a pending route shown, then applied; origin labels across a switch; an old thread with `backend_swapped` gets origins; the seed row numbers; a summary turn folds into one row; `fitsWindow` against a small and a large model.
- **Depends on:** B7, R1. Plan (a) A8.
- **Parallel:** with B8, B9, R6 to R10, R13.

### B10. TUI renders the SDK models

- **Files:** `clients/tui/src/state/app.ts`, `clients/tui/src/state/agents.ts`, `clients/tui/src/state/plugin_ui.ts`, `clients/tui/src/state/questions.ts`, `clients/tui/src/state/views.ts`, `clients/tui/src/connection/sdk/server.ts`, `clients/tui/src/connection/sdk/ports.ts`; deleted: `clients/tui/src/connection/sdk/model.ts`, `decode.ts`, `agents.ts`, `builtins.ts`, `identity.ts`, `clients/tui/src/model.ts`.
- **Changes:** `app.ts` reads `ThreadsModel`, `AgentsModel`, `TranscriptReducer`, `presentation` and `runCommand`, and keeps only layout, focus and key dispatch. `/clear`, `/resume` and `/quit` run locally from `runCommand`'s `{ local }` result (so the TUI stops sending `/quit` to the server). Delete the 0.5 event model, the 0.5 view pieces, `THREAD_COMMANDS`, `TUI_COMMANDS` and the no-op `onDelta`. `/rename`, `/pin`, `/fork` reach the plugins. `/model`, `/mode`, `/effort`, `/backend` reach the server built-ins (B5b) with their full argument forms. Mode risk comes from `Choice.risk`. The TUI port file keeps only spawn, connect and a pass-through adapter.
- **Routes:** deleting `builtins.ts` removes `IN_PLACE`. The TUI draws the R14 rows (route, seed, summary, pending line) and the origin label on agent turns, and the model picker lists every provider's models as one list with the applied and pending route marked.
- **Tests:** existing TUI tests updated to the SDK models; a test that `/rename` calls `commands.run`; `/quit` and `/clear` run locally; `/backend codex --new` reaches the server; `choice_lint` passes with the lists gone; a recorded switch draws the route row, the seed line and origin labels; the picker shows models of two providers in one list.
- **Depends on:** B7, B8, B9, R14.
- **Parallel:** none among B tasks; R3, R4, R6 to R13 may run beside it.

### B11. Conformance runner and generated ledger

- **Files:** `sdk/ts/conformance/` (new: `runner.ts`, `scenarios/*.json`), `devtools/qa/parity/client_parity.py`, `devtools/qa/parity/test_client_parity.py`, `clients/tui/parity.toml`, `clients/tui/src/conformance.test.ts` (new), `.github/workflows/ci.yml`.
- **Changes:** Scenario fixtures (recorded stream plus expected model outputs and intents) for busy, needs you, agent end, unknown kind, every intent kind, every `ViewKind`, every command outcome. A runner each client calls with its adapter and `IntentSurface`. The ledger is generated per property, enum value and intent kind; `supported` must name a scenario id; `gap: not triaged yet` fails the release check; allow-list entries carry an expiry date. `clients/desktop/parity.toml` is left out of the check and is never regenerated until Bressie10's proposal (B12) lands; it has open "not triaged" items and only he edits it.
- **Routes:** five more scenarios (routes spec 11): pending route shown then applied, route change row, origin labels, summary row, seed row. The ledger gains items for `Thread.route`, `pending_route` and the four new log kinds.
- **Tests:** runner self-tests; the parity check fails on a `supported` item with no scenario; the check skips the desktop ledger and does not write it; the TUI passes the five route scenarios.
- **Parallel:** none.

### B12. Desktop proposal PR (for Bressie10's review)

- **Files:** `docs/proposals/2026-12-30-desktop-contract.md` (new), on its own branch.
- **Changes:** One PR that describes spec 9.4 for `clients/desktop`: render the SDK models, implement `IntentSurface` for every `ViewKind`, drop `OWN`, `HERE`, `NOT_YET`, `THE_APPS`, `IN_PLACE`, `LOOSER`, `wire/lasting.rs`, read `Plugin.trust`, load `gate_policy.json`, follow the `ui` to `actions` id rename (plan c, C2a), set `0.6.0-dev`, add the conformance test, and bring `parity.toml` into the release check. It notes that the pairing tools `logs:read` and `server:stop` keep their names. It lists file by file what changes and links the scenarios. It does not touch `clients/desktop` code. Bressie10 decides; nobody else merges it.
- **Routes:** a section on thread routes (routes spec 11): read `Thread.route` and `pending_route`; call `catalog.select` instead of `swapBackend` (which stays as an alias through 0.6.x); draw origin labels and the route, seed and summary rows from the SDK; drop `IN_PLACE`; link the five route scenarios.
- **Tests:** none (document).
- **Parallel:** can open any time after B11.

### R11. Plugin hooks: `route.before_change` and `route.after_change` (S)

- **Files:** `server/services/schema/thread.toml`, `server/services/schema/local/hooks.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/threads/src/route.rs`, `server/threads/src/actor.rs`, `devtools/docs/types/services/*.d.luau` (regenerated), `server/h7-server/src/plugin_test/` (the hook drivers from v3 V1.2), `server/threads/tests/it/route_hooks.rs` (new).
- **Changes:** Routes spec 9. Declare `[hooks.before_route_change]` (`route.before_change`, strictest, pass ask deny, fail ask, scope `hooks:route`) with input `RouteCheck`, and `[hooks.after_route_change]` (`route.after_change`, sequence, pass add_context, fail pass, scope `hooks:rewrite`) with input `RouteChanged`. `local/hooks.toml` gains scope `route` (not sensitive, consent install, eager). `set_route` runs the before chain at request time (6.2 step 3): deny refuses with `h7/thread_route_denied` naming the plugin, ask sends an `ask confirm` intent to the caller and a no or no answer refuses with `h7/thread_route_declined`. Apply runs the after chain (6.3 step 5) and attaches its chips with `thread.attach_context`. Harness drivers for both points (v3 X12).
- **Tests:** deny refuses and names the plugin; ask reaches the caller's window and a yes applies; a lost guard counts as ask; no chain re-runs when a pending route applies; chips from the after chain ride the next message as chips; check refuses a handler without a declaration.
- **Depends on:** R7 (same `actor.rs`). Plan (a) A3. Plugin API v3 V1.1 and V1.2.
- **Parallel:** with R13 and any task that is not (S).

### R13. Trial: Claude Code session file from the H7 log (behind a flag)

- **Files:** `server/backends/claude/src/seedfile.rs` (new), `server/backends/claude/src/driver.rs`, `server/backends/claude/src/lib.rs`, `server/threads/src/seed/mod.rs`, `server/backends/claude/tests/it/seedfile.rs` (new), `server/backends/claude/tests/it/fixtures/seedfile/*` (new: two pinned CLI versions), `docs/proposals/2026-12-30-claude-session-file-trial.md` (new).
- **Changes:** Routes spec 7.8. With the hidden setting `routes/claude_session_file` on, a full seed to Claude is written as a new Claude Code session file in the CLI's projects folder for the thread's folder (Claude-origin tool calls as `tool_use` and `tool_result` pairs, others as text, thinking left out) and resumed with `--resume <new id>`; `seed_sent.kind = session_file`. Any error falls back to the text seed. It never edits a file the CLI wrote. The proposal doc records fidelity, token use and format stability across the two fixture versions, for the owner's decision. No follow-up task is planned until he decides.
- **Tests:** round trip of a recorded log through `seedfile.rs` against both fixture versions (the fixture CLI reads the file back); a write error falls back to a text seed; the flag off sends a text seed; no existing file is modified.
- **Depends on:** R7 (same `seed/mod.rs`).
- **Parallel:** with B10, B11, B12, R9, R10, R11, R14. Goes before R12.

### R12. Context sources in the seed

- **Files:** `server/threads/src/seed/render.rs`, `server/threads/src/seed/mod.rs`, `server/threads/src/actor.rs`, `server/threads/tests/it/seed.rs`, `server/threads/tests/it/golden/seed/*.txt`.
- **Changes:** Routes spec 7.6. When the target session has the H7 context tools, full and delta seeds end with a short block from `context.sources(thread)`: each source's id and `model_doc`. Fetched items stay in the history as `look` tool calls with their results.
- **Tests:** golden seed with two sources; no block when the target lacks the context tools; a fetched item appears once, as a tool result.
- **Depends on:** R13 (same `seed/mod.rs`), R11 (same `actor.rs`) if it is open. Plugin API v3 V5.1.
- **Parallel:** with any task that does not edit `seed/` or `actor.rs`.

### R15. Docs: moving a thread between models and backends

- **Files:** `docs/reference/backends.md`, `docs/guide/config.md`, `docs/guide/first-thread.md`, `docs/guide/plugins.md`.
- **Changes:** Replace the "switch backends" text: any thread can move to any enabled backend or model with `/model` or `/backend`; a move during a turn waits; the next message sends the history that fits the new model's window; when it does not fit, the model that is leaving writes a summary you can read; accounts and `routes/seed_fill`; costs of a cold first request. The plugin guide lists the two route hook points and their scopes.
- **Tests:** docs lint and link check in `ci`.
- **Depends on:** R7, R9, R10.
- **Parallel:** with anything that does not edit these docs.
