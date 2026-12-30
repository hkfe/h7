# H7 Plugin API v3 and ecosystem: plan

**Goal:** Ship Plugin API v3 as additive 3.x releases on top of the contract redesign: error classes, typed events, fixed hook points, one ask primitive, rich metadata, layered settings, lazy triggers, plugin interfaces, model tools, context providers, approval policies, backends as data, a fast author loop, and a trusted ecosystem.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-plugin-api-v3-design.md`. Where this plan and the spec disagree, the spec wins. Where the spec and the contract spec (`docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md`) disagree, the contract wins.

**Rules:**

- Each task is one PR to `staging`, merge commits only. The owner merges.
- Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds, no devbox for automated tests.
- No task edits `clients/desktop`. Client work lands in `@h7/client` (`sdk/ts`) and the TUI.
- A task marked **(S)** edits `server/services/schema/`. It lists `server/services/schema/fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another (S) task, in this plan or a contract plan. Every field added to an existing message is `T?`, a list or a map.
- Every new extension point lands with its harness driver in the same task (spec 16.6).
- Every new error code is declared with `class` and `retry` (spec 7), from V0.1 on.
- Contract task ids (A1 to D13) refer to the contract plans `docs/superpowers/plans/2026-12-30-contract-{a,b,c,d}-*.md`.

**Starts now** (no contract dependency): V3.1, V3.2, V3.3 (author dev loop), V4.1, V4.2, V4.3, V4.4, V4.5, V4.14 (registry and site side). Everything else waits for the contract tasks it names.

## Layers and order

```
Layer 0 (foundation, inside contract parts)
  after D4:   V0.1 -> V0.2(S) -> V0.3 -> V0.9(S)
  after C3:   V0.4 -> V0.5            (after V0.1: same generator files)
  after B3:   V0.6(S)
  after C8:   V0.7
  after C10:  V0.8

Layer 1 (API v3 core)
  hooks:      V1.1(S) -> V1.2 -> V1.3 -> { V1.4 -> V1.5(S), V1.6 -> V1.7 }
  events:     V1.8 -> V1.19
  asks:       V1.9(S) -> V1.10(S) -> { V1.11(S), V1.18 }
  keys:       V1.12(S)
  settings:   V1.13(S) -> V1.14(S)
  lazy:       V1.15
  exports:    { V1.16, V1.17 } -> V1.18
  lints:      V1.20

Layer 2 (agent plugin types)
  tools:      V2.1(S) -> V2.2 -> V2.3(S) -> V2.4
  context:    V2.5(S) -> V2.6
  policy:     V2.7
  backends:   V2.8

Layer 3 (author tooling)
  now:        { V3.1, V3.2 } -> V3.3
  later:      V3.4, V3.5(S), V3.6, V3.7, V3.8, V3.9

Layer 4 (ecosystem)
  now:        { V4.1, V4.2, V4.3, V4.4, V4.5, V4.14 }
  later:      V4.6, V4.7 -> V4.8, V4.9 -> V4.10(S) -> V4.11(S), V4.12, V4.13
```

## Layer 0. Foundation inside the contract parts

These ride with the contract. If they slip, v3 sits on sand.

### V0.1. Generator and registry: error `class` and `retry`

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/gen/src/emit/rust_luau.rs`, `server/services/gen/src/emit/docs.rs`, `server/errors/src/registry.rs`, `server/errors/src/error.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Change:** `[errors.<name>]` accepts `class` (`user`, `config`, `policy`, `author`, `environment`, `h7`) and `retry` (`no`, `yes`, `backoff`). `ErrorSpec` gains `class: ErrorClass` and `retry: Retry`; `H7Error` exposes both through its spec. The TS `ERRORS` table and the Luau error table carry both. `docs/errors.md` (contract D4) groups codes by class; `h7 explain` prints the class and its meaning. In this task a missing key is a generator warning, so the schema still builds.
- **Tests:** generator round trip with both keys; an unknown class is refused; golden for `ERRORS` in Rust and TS; `h7 explain h7/denied` shows its class once V0.2 lands (until then "unclassified").
- **Depends on:** contract D4 (same files: `emit/docs.rs`, `registry.rs`).
- **Parallel:** with V0.6, V0.7, V0.8.

### V0.2. Classify every existing code (S)

- **Files:** every `server/services/schema/*.toml` with `[errors]` (25 files), `server/errors/src/registry.rs` (`BUILTIN`), `server/backends/contract/src/codes.rs`, `server/backends/runtime/src/codes.rs`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `devtools/lints/` (the `h7-lints` crate: the rule that every `h7/...` code has a spec).
- **Change:** Give every code a `class` and a `retry`, by the table in spec 7.2. The PR body lists each code with its class for review. The generator warning of V0.1 becomes an error. `h7-lints` now also refuses a Rust `ErrorSpec` without a class.
- **Tests:** the generator runs clean; a golden snapshot of every code with its class; a fixture code without `class` fails the generator; the lint fails on a fixture `ErrorSpec` without one.
- **Depends on:** V0.1.
- **Parallel:** with V0.4 (generator code only, no schema edit). Not with any other (S) task.

### V0.3. Route errors by class in the SDK, the TUI and the runtime

- **Files:** `sdk/ts/src/client/errors.ts` (new), `sdk/ts/src/client/intents.ts`, `sdk/ts/src/model/presentation.ts`, `clients/tui/src/state/app.ts`, `server/plugins/runtime/src/faults.rs`, `server/plugins/runtime/src/bridge.rs`, `server/plugins/runtime/types/Global.d.luau`, `server/services/impl/tools/src/lib.rs` (a `model_text(&H7Error)` helper used later by V2.1), `docs/plugins/guide/errors.md` (new).
- **Change:** `@h7/client` exports `classOf(code)` and `presentError(err)`, which pick tone and placement from the class (spec 7.3). The TUI stops choosing tone from code text. Luau errors raised from service calls become tables with `Code`, `Class`, `Retry`, `Message`, `Next`; `pcall` keeps them. `model_text` words an error for a model by class. The guide page explains classes to authors.
- **Tests:** SDK unit tests for each class; a TUI test that a `policy` error renders as normal tone; a runtime test that `pcall(Git.Push, ...)` returns a table with `Class = "policy"` on a denial; `model_text` goldens per class.
- **Depends on:** V0.2, contract D10 (the warnings sink).
- **Parallel:** with V0.4, V0.5, V0.6, V0.7, V0.8.

### V0.9. Plugin-declared error codes (S)

- **Files:** `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/listing.rs`, `server/plugins/runtime/src/faults.rs`, `server/plugins/runtime/src/bridge.rs`, `server/plugins/host/src/manifest/types_gen.rs`, `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/h7-server/src/explain.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `[errors.<name>]` in `plugin.toml` with `message`, `next`, `class`, `retry`, `fields`. Codes are `<plugin>/<name>`; `check` refuses `h7/` and another plugin's prefix. `inv:Fail({ Code, Fields })` and a generated `Errors` table per plugin. An uncaught error with no code becomes `h7/plugin_error` (class `author`). A plugin may rethrow an `h7/` error it received, not make one. `plugins.Plugin` gains `errors = list<ErrorInfo>`; `h7 explain <plugin>/<name>` reads installed plugins.
- **Tests:** manifest parse and refusals; `inv:Fail` reaches the caller with the plugin code and class; uncaught error maps to `h7/plugin_error`; making a new `h7/` code from Luau fails; `h7 explain` for an installed plugin code; harness `h:Replies()` shows the code.
- **Depends on:** V0.3, contract C8.
- **Parallel:** with V0.4, V0.5, V0.7, V0.8.

### V0.4. Generator: hook point keys

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/load.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/dluau.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Change:** Parse `[hooks.<name>]` with `name`, `doc`, `scope`, `input`, `verdicts`, `combine`, `deadline_ms`, `fail`, `fail_choices` (spec 8.1). Validate: `verdicts` is a subset of the file's `HookVerdict`; no enum value used as a verdict is named `allow`, `approve` or `accept`; a `strictest` point lists only `pass`, `ask`, `deny`; `fail` and `fail_choices` are in `verdicts` or `pass`; `deadline_ms` at most 5,000; `scope` is a declared `<key>:<scope>`; the input type holds no type from `server/backends`. Emit `registry::HOOKS` (name, scope, verdicts, combine, deadline, fail rules), a Luau verdict union per point, and a docs section per point.
- **Tests:** one refusal test per rule, the `allow` refusal as a golden that must never change; a valid fixture round-trips; golden `HOOKS` and `.d.luau`.
- **Depends on:** contract C3; V0.1 (same generator files).
- **Parallel:** with V0.2, V0.3, V0.6, V0.7, V0.8.

### V0.5. Generator: `level`, `since`, `deprecated`

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/dluau.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/gen/src/emit/rust_grants.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Change:** Calls, events and hook points accept `level = "stable" | "proposed" | "internal"` (default `stable`), `internal_for = [plugin names]`, `since = "3.x"` and `deprecated = { since, use, removal }`. `METHODS`, `EVENTS` and `HOOKS` carry them. The `.d.luau` emitter writes `@since`, `@deprecated` and `@proposed` doc tags. Docs mark each.
- **Tests:** round trip; `internal` without `internal_for` is refused; golden tags in `.d.luau`.
- **Depends on:** V0.4.
- **Parallel:** with V0.2, V0.3, V0.6, V0.7, V0.8.

### V0.6. Thread event envelope with turn and backend (S)

- **Files:** `server/services/schema/threads.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/threads/src/derive.rs`, `server/threads/src/kinds.rs`, `server/threads/tests/it/derive.rs`.
- **Change:** Add `[types.ThreadEvent]` with `thread`, `seq`, `turn = u64?`, `kind`, `at_ms`, `backend = string?`, `body = bytes` (spec 8.5). The deriver keeps the open turn's `turn_started` seq and the provider that ran it, so any entry can be stamped. No log entry changes shape.
- **Tests:** a recorded thread with two turns and a backend swap between them: each entry gets the right turn and backend; entries outside a turn have no turn.
- **Depends on:** contract B3.
- **Parallel:** with V0.1, V0.3, V0.4, V0.5, V0.7, V0.8. Not with other (S) tasks.

### V0.7. Reserved manifest keys

- **Files:** `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/errors/src/registry.rs` (declares `h7/manifest_reserved` in `BUILTIN`).
- **Change:** `[triggers]`, `[shell_hooks]`, `[mcp_servers]`, `[import]` and `[bridge]` fail `plugin check` and install with `h7/manifest_reserved` (class `author`, retry `no`), naming the key and "not in this H7" (spec 18.3).
- **Tests:** each key is refused with the code; a manifest without them is unchanged.
- **Depends on:** contract C8.
- **Parallel:** with every other Layer 0 task.

### V0.8. Two-plugin harness with production gates

- **Files:** `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/node.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `server/h7-server/src/plugin_test/runner.luau`, `docs/plugins/api/testing.md`, `.github/workflows/plugins.yml`.
- **Change:** `H7Test.new({ Plugins = { "a", "b" } })` loads several plugins from the repo or fixtures, each with its own grant from `catalog::uses` (contract C10). `Plugins:Get` works across them with the real export path. CI runs a cross-plugin spec for every in-repo plugin with `[exports]` or `[dependencies]`.
- **Tests:** a fixture provider and consumer call across; a dependency version mismatch gives `h7/dep_missing`; a consumer without the dependency declared gets the coded refusal; a fixture that exports a `ReadValue` fails at load (today's behaviour, until V1.17).
- **Depends on:** contract C10.
- **Parallel:** with every other Layer 0 task.

## Layer 1. API v3 core

### V1.1. Schema: hook points, hook scopes, `hooked`, `run_hook` (S)

- **Files:** `server/services/schema/thread.toml`, `server/services/schema/local/hooks.toml` (new), `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `devtools/docs/types/services/*.d.luau` (regenerated).
- **Change:** In `thread.toml`: enum `HookVerdict`, enum `SendOrigin`, types `ToolCheck`, `BeforeSend`, `OnStop`, `HookVerdictOut { verdict, reason?, text?, chip? }`, the three `[hooks.*]` points of spec 8.1, and the replicated log event `[events.hooked]` (`point`, `plugin`, `verdict`, `reason?`, `ms`, `code?`). `local/hooks.toml`: scopes `check` (eager), `rewrite` (sensitive, install, eager), `continue` (sensitive, install, eager). `plugins.toml`: `[calls.run_hook]` (`I0`, scope `plugins:hooks`, `grantable = false`). Errors `h7/hook_fault`, `h7/hook_timeout`, `h7/hook_verdict_invalid` with class `author`, retry `yes`; `h7/hook_coverage` with class `config`.
- **Tests:** the generator runs clean; goldens for the hook docs and `.d.luau`; the scope table shows `hooks:check`, `hooks:rewrite`, `hooks:continue`.
- **Depends on:** V0.4, V0.6.
- **Parallel:** with V1.8, V1.15, V1.16, V1.17 (non-schema).

### V1.2. Luau `Hooks:On`, manifest `[hooks]`, host handler registry

- **Files:** `server/plugins/runtime/src/hooks.rs` (new), `server/plugins/runtime/src/lib.rs`, `server/plugins/runtime/types/Hooks.d.luau` (generated by V1.1; this task only wires it), `server/plugins/host/src/hooks.rs` (new), `server/plugins/host/src/actor.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/code.rs`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `Hooks:On(name, fn)` returns a handle; one handler per point per plugin. Manifest `[hooks.<point>]` with `why`, `priority` (-100 to 100), `fail` (checked against the point's `fail_choices`). The host keeps a registry of `(point, plugin, tier, priority)` for running plugins and drops entries on stop. `plugin check` matches `Hooks:On` calls and declarations both ways. Harness driver `h:Hook(point, input)` returns the verdict.
- **Tests:** register and release on stop; check refuses an undeclared `Hooks:On`, a declaration without a handler, an unknown point and a bad `fail`; `h:Hook` returns each verdict shape.
- **Depends on:** V1.1.
- **Parallel:** with V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.3. Hook chain runner

- **Files:** `server/plugins/host/src/hooks.rs`, `server/plugins/host/src/service.rs`, `server/plugins/host/src/books.rs`, `server/threads/src/hooks.rs` (new: the thread actor's client), `server/threads/src/lib.rs`, `server/threads/tests/it/hooks.rs` (new).
- **Change:** `plugins.run_hook(point, input, deadline)` runs the chain of spec 8.3: tier, then priority, then name; one deadline; `strictest`, `sequence` and `first` combining; faults to the plugin's `fail` choice, counted loud-once in the books; rewrite and chip caps. The threads side skips the call when no running plugin holds the point's scope (the host publishes a holder count per point). The thread actor writes `hooked` for every non-pass verdict and fault, and taints rewritten text with `taint::PLUGIN`. `h7 debug --kind hook` shows chains.
- **Tests:** ordering; deadline shared by the chain; each fault kind; strictest stops at deny; sequence passes text along; first stops at continue; caps; no host call when nobody holds the scope; `hooked` entries.
- **Depends on:** V1.2.
- **Parallel:** with V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.4. `tool.check` over plugins in the approval gate

- **Files:** `server/threads/src/approval/gate.rs`, `server/threads/src/approval/plugins.rs` (new), `server/threads/src/actor.rs`, `server/h7-server/src/systems/threads.rs`, `server/threads/tests/it/approval.rs`.
- **Change:** `PluginHooks` implements `ApprovalHooks` over `run_hook("tool.check", ...)`. The gate composes `ApprovalRules` and `PluginHooks`: any deny wins, ask over pass, nothing allows. The thread actor's default changes from `NoHooks` to the composed hooks. The existing 250 ms gate deadline holds the whole composition.
- **Tests:** a plugin deny stops a tool; a plugin ask opens the approval card; a plugin pass leaves the existing decision; a slow plugin counts as its `fail` choice; a plugin cannot turn an ask from rules into an allow; the existing approval tests still pass.
- **Depends on:** V1.3.
- **Parallel:** with V1.6, V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.5. Hook coverage per backend; Claude `PreToolUse` from the gate (S)

- **Files:** `server/backends/{claude,codex,acp,api}/backend.toml`, `server/backends/contract/src/manifest.rs`, `server/backends/claude/src/wire.rs`, `server/backends/claude/src/driver.rs`, `server/backends/claude/src/parse.rs`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/threads/src/approval/gate.rs`, `server/plugins/runtime/src/hooks.rs`, `server/backends/claude/tests/it/hooks.rs` (new), `server/threads/tests/it/coverage.rs` (new).
- **Change:** `backend.toml [hooks] tool_check = "all" | "asked"` (claude `all`, api `all`, codex `asked`, acp `asked`). `catalog.Provider` gains `hook_coverage = list<HookCoverage>`. Claude's `PreToolUse` callback waits on the gate's plugin chain: deny answers a deny decision with the reason, ask routes into H7's approval card, pass answers "no change". `Hooks:Coverage(thread)` in Luau. When a held point's coverage for the thread drops below `all` (mode or backend change), one `h7/hook_coverage` notice per thread.
- **Tests:** the same guard plugin denies the same tool call on recorded Claude, Codex and ACP fixtures; a swap from Claude to Codex keeps the chain and raises the coverage notice once; `Hooks:Coverage` values per backend.
- **Depends on:** V1.4.
- **Parallel:** with V1.6, V1.7, V1.8, V1.15, V1.16, V1.17. Not with other (S) tasks.

### V1.6. `turn.on_stop` with continue caps

- **Files:** `server/threads/src/actor.rs`, `server/threads/src/queue.rs`, `server/threads/src/hooks.rs`, `server/config/src/partial.rs` (global setting `hooks/max_continues`), `server/threads/tests/it/on_stop.rs` (new).
- **Change:** After `turn_ended` with a completed status, the actor runs `turn.on_stop`. A `continue` sends its message with `SendOrigin.continue`, counted against `hooks/max_continues` (default 3) per person's message, and never past the thread's spend limit. The `hooked` row says "continued by <plugin>".
- **Tests:** continue sends once and is recorded; the cap stops the fourth; a failed turn does not run the point; a spend limit stops it; a person's new message resets the count.
- **Depends on:** V1.3.
- **Parallel:** with V1.4, V1.5, V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.7. `prompt.before_send`

- **Files:** `server/threads/src/actor.rs`, `server/threads/src/calls.rs`, `server/threads/src/queue.rs`, `server/threads/src/context.rs`, `server/threads/src/hooks.rs`, `server/threads/tests/it/before_send.rs` (new).
- **Change:** Before a message (sent, queued or continued) goes to the backend, the actor runs `prompt.before_send`. `rewrite` replaces the text (taint marked, `hooked` row with the plugin), `add_context` attaches chips through the existing context path, `block` holds the message back in the queue with the reason shown. Default fault is pass.
- **Tests:** each verdict; two rewriters in sequence; a block leaves the message queued and visible; a fault passes; the same plugin works on fixture threads for each backend; no hook call when nobody holds `hooks:rewrite`.
- **Depends on:** V1.6 (same actor paths).
- **Parallel:** with V1.4, V1.5, V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.8. Typed thread events for plugins

- **Files:** `server/plugins/runtime/src/events.rs` (new), `server/plugins/runtime/src/bridge.rs`, `server/plugins/runtime/src/rt/signal.rs`, `server/plugins/host/src/service.rs`, `server/plugins/host/src/events.rs` (new), `server/plugins/runtime/types/Threads.d.luau` (generated), `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `server/plugins/runtime/tests/it/events.rs` (new).
- **Change:** `Threads.Events:Connect({ Kinds, Thread }, fn)` delivers `ThreadEvent` with the body decoded through `DESCRIPTORS` into a typed Luau table. The host filters by kind and thread before sending into a VM. A subscriber behind by 1,000 events gets one `h7/svc_busy` and a gap marker. Reading bodies needs the scope `threads.transcript` needs. `Threads.Appended` is marked deprecated. Harness driver `h:Emit(thread, kind, body)`.
- **Tests:** a subscriber gets only its kinds; decoded bodies match the log; turn and backend fields across a swap; backpressure; missing scope is refused with the scope named; `h:Emit` drives a handler.
- **Depends on:** V0.6, contract C3.
- **Parallel:** with every Layer 1 task except V1.19.

### V1.9. Intents 1.1.0: multi, groups, preview, pattern, who, `pack` (S)

- **Files:** `server/services/schema/intents.toml`, `server/services/schema/tree.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/runtime/src/ui/intent.rs`, `server/plugins/runtime/types/UI.d.luau`, `server/plugins/host/src/ui.rs`, `sdk/ts/src/client/intents.ts`, `clients/tui/src/ui/picker.ts`, `clients/tui/src/state/questions.ts`, `clients/tui/parity.toml`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `AskForm.multi`, `AskChoice.group` and `keywords`, `Ask.preview`, `Ask.pattern`, `Ask.who`; field 12 of `Ask` reserved for `if_away`; `ViewKind.pack`. The runtime accepts the new `AskSpec` keys. The server checks `pattern` on the answer. The SDK and TUI draw multi-select, groups, the preview mount and pattern errors. The TUI renders a `pack` view as a plain list until V1.13 fills it.
- **Tests:** runtime and SDK tests for each field; a pattern mismatch is refused server-side; a multi answer is a JSON list; conformance scenarios for each new field; the TUI ledger names them.
- **Depends on:** contract A8, A9.
- **Parallel:** with V1.2, V1.3, V1.4, V1.6, V1.7, V1.8, V1.15, V1.16, V1.17. Not with other (S) tasks.

### V1.10. Paged ask sources (S)

- **Files:** `server/services/schema/plugin.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/runtime/src/ui/intent.rs`, `server/plugins/host/src/ui.rs`, `server/gateway/src/session.rs`, `sdk/ts/src/client/intents.ts`, `clients/tui/src/ui/picker.ts`, `clients/tui/src/state/questions.ts`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `Ask.source` and `[calls.ask_page]` in `plugin.toml` (returns `AskPage { choices, more }`), stamped with the caller by the gateway. `AskSpec.Source` takes a Luau function `(query, page)`. Lists over 200 items without a source are refused at `UI:Ask` with a coded error naming `Source`.
- **Tests:** paging and query; a 5,000-item source keeps the `Prompt` node small; a large inline list is refused; the caller is stamped.
- **Depends on:** V1.9.
- **Parallel:** with V1.2 to V1.8, V1.15, V1.16, V1.17.

### V1.11. Command args, aliases, category, hidden, completion (S)

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/plugin.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/listing.rs`, `server/services/impl/catalog/src/book.rs`, `server/plugins/runtime/src/ui/mod.rs`, `sdk/ts/src/model/commands.ts`, `clients/tui/src/input/composer.ts`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `[commands.<n>]` gains `category`, `aliases`, `hidden`, and `[commands.<n>.args.<a>]` with `kind`, `required`, `complete`, `doc`. `catalog.Command` gains `args`, `aliases`, `category`, `hidden`; `usage` is generated when absent. `plugin.complete(name, arg, partial, caller)` returns `list<AskChoice>`. `thread`, `path`, `model`, `option` complete in the SDK. Alias collisions go to `conflicts` (contract D9). Harness driver `h:Complete(command, arg, partial)`.
- **Tests:** manifest parse; generated usage; completion through a plugin and through the catalog; an alias collision is listed and dropped; the TUI completes `/review <TAB>`.
- **Depends on:** V1.10, contract B4, D9.
- **Parallel:** with V1.18 and non-schema Layer 1 tasks.

### V1.12. One reserved key list; user keys and aliases (S)

- **Files:** `server/services/schema/actions.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/manifest/keys.rs`, `server/config/src/partial.rs`, `server/services/impl/catalog/src/book.rs`, `sdk/ts/src/client/keymap.ts`, `clients/tui/src/input/keymap.ts`, `docs/guide/keys.md`.
- **Change:** `[reserved]` in `actions.toml` replaces `CORE_KEYS`, `INPUT_KEYS` and the TUI's derived list. `config.toml` learns `[keys]` (chord or `""` to unbind) and `[aliases]`. The catalog applies them with `source = "user"`. A user chord on a reserved key fails `h7/key_reserved` (class `config`).
- **Tests:** one generated list used by check and SDK; user rebind and unbind; a reserved chord refused; which-key shows user sources; a test greps for the deleted Rust constants.
- **Depends on:** contract A6, D9.
- **Parallel:** with non-schema Layer 1 tasks.

### V1.13. Folder settings layer (S)

- **Files:** `server/plugins/host/src/settings.rs`, `server/plugins/runtime/src/settings.rs`, `server/plugins/runtime/types/Settings.d.luau` (generated), `server/plugins/host/src/manifest/parse/setting.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/folders.rs` (new: watch and trust), `server/services/schema/local/settings.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `sdk/ts/src/model/pack.ts` (new), `clients/tui/src/ui/pack.ts` (new), `docs/guide/settings.md`.
- **Change:** Settings gain `folder`, `thread` and `loosens`. The host reads `<repo root>/.h7/config.toml` `[settings]` through the workspace service, watches it, and applies only `folder = true` keys that are not `loosens`, `secret` or `hosts`. Until the person accepts the folder (a `pack` view listing each value), the layer is ignored. Acceptance by file hash in `<home>/trusted-folders.toml`; a changed file shows only the change. `Settings.Changed(key, layer, thread?)`. Bad values raise `h7/setting_invalid` (class `config`).
- **Tests:** layer order; a refused `loosens` key is shown greyed and not applied; a changed file asks again with only the diff; a bad value falls through and notifies; `Changed` fires within 1 s of a file edit.
- **Depends on:** contract D8, V1.9.
- **Parallel:** with non-schema Layer 1 tasks.

### V1.14. Thread settings layer and provenance (S)

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/plugins/host/src/settings.rs`, `server/plugins/runtime/src/settings.rs`, `sdk/ts/src/model/settings.ts`, `clients/tui/src/ui/options.ts`.
- **Change:** `catalog.set` gains `layer` and `thread`. Thread values live in the thread's `Selection.options`. `catalog.Option` gains `origin` and `layers`. `Settings:Get(key, thread?)` and `Settings:For(thread)` resolve thread, folder, global, default. The form shows where each value comes from and offers "reset".
- **Tests:** a thread override wins only in that thread; it forks with the thread; provenance values; reset clears one layer.
- **Depends on:** V1.13, contract B6.
- **Parallel:** with non-schema Layer 1 tasks.

### V1.15. Lazy `folder:` and `file:` triggers; derived triggers; why loaded

- **Files:** `server/plugins/runtime/src/rt/lazy.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/service.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `devtools/registry/gates.py`, `server/h7-server/src/plugin_cmd/mod.rs`.
- **Change:** `folder:` and `file:` fire on thread open and folder change (walk capped at 2,000 entries) instead of making the plugin eager. With no `[load] on`, triggers come from commands, keys and tools, and any held scope with `eager = true` (hook scopes) loads at start. The registry warns on `eager = true` without `eager_why`. `/plugin` shows the load cause.
- **Tests:** a `folder:` plugin stays asleep until a matching thread opens; derived command trigger; a hook scope makes it eager; the registry warning.
- **Depends on:** contract C4, C7.
- **Parallel:** with every Layer 1 task.

### V1.16. Named interfaces

- **Files:** `server/plugins/interfaces/picker/1.d.luau` (new), `server/plugins/interfaces/context/1.d.luau` (new), `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/actor.rs`, `server/plugins/runtime/src/exports.rs`, `server/services/impl/catalog/src/book.rs`, `docs/plugins/api/interfaces.md` (new).
- **Change:** `[provides] <name> = "<version>"` and `[uses] <name> = "<range>"`. `check` verifies the provider's export against the interface type. The setting `interfaces/<name>` picks the winner when several provide one; losers go to `conflicts`. `Plugins:Interface(name)` returns the winner's proxy.
- **Tests:** two providers, the setting picks; a provider whose export misses a function fails check; a user of a missing interface gets the coded refusal.
- **Depends on:** V0.8.
- **Parallel:** with V1.17 and every Layer 1 task.

### V1.17. Live values across plugins

- **Files:** `server/plugins/runtime/src/exports.rs`, `server/plugins/runtime/src/rt/signal.rs`, `server/plugins/host/src/actor.rs`, `server/plugins/runtime/tests/it/exports.rs`.
- **Change:** A provider may export a `ReadValue`; the consumer gets a mirror `ReadValue` fed by change messages, within the copy limits, coalesced to 30 a second. The test that asserts refusal (`exports.rs:79-86`) changes to assert mirroring.
- **Tests:** the mirror follows changes; limits apply; the provider stopping marks the mirror stale with a coded error; two-plugin harness spec.
- **Depends on:** V0.8.
- **Parallel:** with V1.16 and every Layer 1 task.

### V1.18. Replaceable picker

- **Files:** `sdk/ts/src/client/intents.ts`, `sdk/ts/src/model/picker.ts` (new), `clients/tui/src/ui/picker.ts`, `clients/tui/src/state/questions.ts`, `server/plugins/host/src/ui.rs`, `docs/plugins/api/interfaces.md`.
- **Change:** When the `ui/picker` winner is a plugin, the SDK routes picks to its `Show` through the provider's mount. No answer within 500 ms, or a fault, falls back to the native picker and counts a fault (class `author`). Consent, install and trust asks always use the native picker.
- **Tests:** a fixture provider draws a pick; a slow provider falls back; consent asks never route to it.
- **Depends on:** V1.16, V1.10.
- **Parallel:** with V1.11, V1.12, V1.13, V1.14, V1.15, V1.17.

### V1.19. Status line as a plugin

- **Files:** `plugins/status/plugin.toml`, `plugins/status/src/init.luau`, `plugins/status/tests/status.spec.luau`, `plugins/registry.toml`, `clients/tui/src/ui/chrome.ts`.
- **Change:** Rewrite `status` on API 3: typed events (`usage`, `turn_ended`, `limits`) and the `status` slot. Remove its `incompatible` mark. The TUI's hard-coded status segments that the plugin now draws are deleted.
- **Tests:** harness spec with `h:Emit` for each event; `check --strict`; the TUI draws the plugin's slot.
- **Depends on:** V1.8.
- **Parallel:** with every Layer 1 task.

### V1.20. Lints: clients hard-code only `client` facts; defaults use stable API

- **Files:** `devtools/lints/src/client_facts.rs` (new), `devtools/lints/src/plugin_levels.rs` (new), `devtools/lints/src/lib.rs`, `.github/workflows/ci.yml`.
- **Change:** One lint fails CI when `clients/tui` or `sdk/ts` holds a literal list of command names, scope names, status values or action ids that the schema owns and does not mark `client` (contract 6.5). One lint fails CI when a default plugin calls a `proposed` or `internal` method it is not listed for.
- **Tests:** each lint on fixture files, failing and passing.
- **Depends on:** V0.5, contract B10.
- **Parallel:** with every Layer 1 task.

## Layer 2. Agent plugin types

### V2.1. Unpark tools; register at start; Luau tool runner (S)

- **Files:** `server/services/schema/tools.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/tools.rs` (new), `server/plugins/host/src/actor.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/h7-server/src/systems/services.rs`, `server/services/impl/tools/src/lib.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `tools.invoke` and `tools.register` become `status = "served"`; the parked warning for `[tools]` goes. The host registers `[tools]` at start (and lists lazy ones before load) and removes them on stop. `PluginToolRunner` replaces `NoRunner`: it posts to the plugin actor, runs the handler as a task with the tool's timeout, and words errors with `model_text` (V0.3). Manifest gains `model_doc` and `confirm`. Tool ids are `<plugin>.<tool>`. Harness driver `h:CallTool`.
- **Tests:** register and unregister; a call returns the handler's result; timeout; an `author` error is worded for a model; `h:CallTool`; `check` no longer warns on `[tools]`.
- **Depends on:** contract C12, V0.3.
- **Parallel:** with V2.7, V2.8 and Layer 3 non-schema tasks.

### V2.2. One MCP endpoint per thread

- **Files:** `server/h7-server/src/mcp/mod.rs` (new), `server/h7-server/src/mcp/server.rs` (new), `server/h7-server/src/mcp/shim.rs` (new), `server/h7-server/src/main.rs`, `server/h7-server/src/systems/threads.rs`, `server/h7-server/tests/it/mcp.rs` (new).
- **Change:** A local MCP server per thread lists the tools of plugins running for it and invokes them through `svc/tools`. `h7-server mcp-shim <socket>` bridges stdio to it, starts with no window on Windows (`CREATE_NO_WINDOW`), and exits when the socket closes. Every call passes the approval gate as a tool call of the thread.
- **Tests:** a fake MCP client lists and calls a tool; the gate sees the call; the shim exits with the socket; the shim opens no console window (process creation flags checked in the test).
- **Depends on:** V2.1.
- **Parallel:** with V2.5, V2.7, V2.8.

### V2.3. Backend adapters for plugin tools; neutral names (S)

- **Files:** `server/backends/{claude,codex,acp,api}/backend.toml`, `server/backends/contract/src/manifest.rs`, `server/backends/contract/src/tool_view.rs`, `server/backends/claude/src/driver.rs`, `server/backends/codex/src/driver.rs`, `server/backends/acp/src/driver.rs`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/threads/src/approval/rules.rs`, `server/backends/*/tests/it/mcp_tools.rs` (new).
- **Change:** `backend.toml mcp = true | false`; `catalog.Provider.mcp`. Claude gets the endpoint with `--mcp-config`, Codex through its `mcp_servers` config at session start, ACP in `session/new` `mcpServers`. `ToolView` maps each backend's form (`mcp__h7__<plugin>_<tool>`) back to `<plugin>.<tool>`. Approval rules match the H7 name. On a swap the new session gets the same endpoint. A backend without MCP shows plugin tools as "not available on this agent".
- **Tests:** per backend, a fixture session calls a plugin tool and the transcript and approval card show the H7 name; an "always allow" rule made on Claude still applies after a swap to Codex; `mcp = false` shows the unavailable state.
- **Depends on:** V2.2, V1.5 (both edit `catalog.Provider`; run one after the other).
- **Parallel:** with V2.7, V2.8 and non-schema tasks.

### V2.4. `tool:` triggers and "always allow" by H7 name

- **Files:** `server/plugins/runtime/src/rt/lazy.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/tools.rs`, `sdk/ts/src/model/approvals.ts`, `clients/tui/src/ui/cards.ts`.
- **Change:** `tool:` and derived tool triggers wake a lazy plugin on the first call. The approval card offers "always allow this tool", stored as a rule on the H7 name; the card shows the tool's `confirm` text with input fields filled.
- **Tests:** a lazy tool plugin loads on first call and answers it; the rule is stored once and applies on every backend; `confirm` holes are filled.
- **Depends on:** V2.3, V1.15.
- **Parallel:** with V2.5, V2.6, V2.7, V2.8.

### V2.5. Context providers and `@` sources (S)

- **Files:** `server/plugins/interfaces/context/1.d.luau`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/plugins/host/src/context.rs` (new), `sdk/ts/src/model/compose.ts`, `clients/tui/src/input/composer.ts`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** The `context` interface: `Sources`, `Complete`, `Resolve`. `catalog.context_sources` lists every provider's sources. The composer completes `@source:` from them; picking resolves to a chip through `thread.attach_context`. The kind `skill` is reserved and refused for plugins. Harness driver for `Complete` and `Resolve`.
- **Tests:** sources listed; completion and resolve to a chip; a `skill` kind is refused; a provider fault shows an empty list and counts a fault.
- **Depends on:** V1.16, V1.7, V1.9.
- **Parallel:** with V2.2, V2.4, V2.7, V2.8.

### V2.6. `git` as a context provider

- **Files:** `plugins/git/plugin.toml`, `plugins/git/src/init.luau`, `plugins/git/src/context.luau` (new), `plugins/git/tests/context.spec.luau` (new).
- **Change:** `git` provides `context` 1.0 with `@diff` and `@branch`, and keeps its push chip.
- **Tests:** harness spec for both sources; `check --strict`.
- **Depends on:** V2.5.
- **Parallel:** with V2.4, V2.7, V2.8.

### V2.7. `approvals` plugin as a `tool.check` policy

- **Files:** `plugins/approvals/plugin.toml`, `plugins/approvals/src/init.luau`, `plugins/approvals/src/policy.luau` (new), `plugins/approvals/tests/policy.spec.luau` (new).
- **Change:** The plugin keeps its lists as rules and adds a `tool.check` handler for one logic rule: deny `git push` while the last test run in this thread failed (read from typed `tool_result` events). Its setting turns the rule on, off by default.
- **Tests:** harness with `h:Emit` and `h:Hook`: a failing test run then a push is denied; a passing run then a push passes; the handler never returns anything but pass, ask or deny (type-checked).
- **Depends on:** V1.4, V1.8.
- **Parallel:** with every Layer 2 task.

### V2.8. Backends as data: ACP presets and model lists

- **Files:** `server/backends/acp/src/backend.rs`, `server/backends/acp/src/catalog.rs`, `server/backends/contract/src/manifest.rs`, `server/plugins/host/src/backends.rs` (new), `server/plugins/host/src/manifest/check/layout.rs`, `server/services/schema/backends.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/consent.rs`, `docs/plugins/api/backends.md`.
- **Change:** A plugin may ship `backends/<id>.toml` (ACP preset format) and `models/<backend>.toml` (`[[models]]`). Both use the compiled-in parsers. Presets need the new scope `backends:preset` (sensitive, consent install); consent records the program path and args hash and asks again on change. The catalog lists them with `source = "plugin:<name>"`. Any Luau file under `backends/` is refused by `check`. Marked (S) because it adds the scope.
- **Tests:** a preset loads and appears in the catalog; a changed program asks again; a model list adds models without consent; a Luau file in `backends/` is refused.
- **Depends on:** contract B4, C5.
- **Parallel:** with V2.2, V2.4, V2.6, V2.7 (non-schema). Not with other (S) tasks.

## Layer 3. Author tooling

### V3.1. Reload leaves nothing behind (starts now)

- **Files:** `server/plugins/host/src/actor.rs`, `server/plugins/host/src/host.rs`, `server/plugins/runtime/src/ui/mod.rs`, `server/plugins/runtime/src/rt/signal.rs`, `server/plugins/runtime/src/exports.rs`, `server/plugins/host/tests/it/reload.rs` (new).
- **Change:** Audit every registration the host and runtime keep for a plugin: commands, keys, subscriptions, mounts, prompts, timers, exports, catalog rows. Release each on stop. Fix any that survive.
- **Tests:** a fixture plugin registers one of each, reloads 10 times, and the host holds exactly one set; an open prompt of a stopped plugin is closed `cancelled`.
- **Depends on:** none.
- **Parallel:** with V3.2 and every contract task that does not edit `server/plugins/host/src/actor.rs` in the same week (coordinate with contract A4 and C5 by rebasing).

### V3.2. Dev folders and `h7 plugin dev` (starts now)

- **Files:** `server/config/src/partial.rs`, `server/h7-server/src/systems/plugins.rs`, `server/h7-server/src/plugin_cmd/mod.rs`, `server/h7-server/src/plugin_cmd/dev.rs` (new), `server/plugins/host/src/watch.rs` (new), `docs/plugins/guide/dev-loop.md` (new).
- **Change:** `config.toml [plugins] dev = [paths]`. `h7 plugin dev <dir>` adds a folder for the server's life, watches it, calls `plugins.reload` 200 ms after the last change, and prints check results, load cause, plugin log lines, faults and refusals. The `dev` verb is no longer refused. Dev plugins get no secrets, as today.
- **Tests:** a file change reloads within 2 s; a broken file prints the coded check error and keeps the old build stopped; config dev folders load at start; the command exits cleanly and removes its folder.
- **Depends on:** none.
- **Parallel:** with V3.1, V4.1 to V4.5, V4.14, and the contract plans (it touches `partial.rs`, which contract D8 may also touch: rebase, do not merge both in one day).

### V3.3. `h7 plugin fork` (starts now)

- **Files:** `server/h7-server/src/plugin_cmd/fork.rs` (new), `server/h7-server/src/plugin_cmd/mod.rs`, `server/plugins/host/src/packages/lockfile.rs`, `docs/plugins/guide/dev-loop.md`.
- **Change:** Copy an installed build to a folder, write `.h7-fork.toml` (name, version, repository), add it as a dev folder, stop the installed copy while the fork runs. Removing the fork starts the installed copy again.
- **Tests:** fork, edit, reload; the installed copy is stopped and restarted after; the fork runs with dev origin and asks for grants again.
- **Depends on:** V3.2.
- **Parallel:** with V3.1, Layer 4 registry tasks.

### V3.4. Per-plugin types, editor config, types in releases

- **Files:** `server/plugins/host/src/manifest/types_gen.rs`, `server/h7-server/src/plugin_cmd/types.rs` (new), `server/h7-server/src/plugin_cmd/new.rs`, `server/h7-server/src/plugin_cmd/check.rs`, `.github/workflows/build.yml` (adds `share/h7/types/` to each archive).
- **Change:** `h7 plugin types <dir>` writes `types/plugin.d.luau` (settings, stores, dependency exports, hook verdicts, `Errors`). `check` regenerates it before the type stage. The scaffold writes `.luaurc` and a luau-lsp settings file pointing at the shipped types. Release archives carry `share/h7/types/`.
- **Tests:** generated file golden for a fixture with every part; `check` catches a wrong argument to a dependency export; the scaffold passes `check --strict`; the release job lists the types folder.
- **Depends on:** contract C3, C7, V0.9.
- **Parallel:** with V3.5, V3.6, V3.8, V3.9.

### V3.5. `health()` (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/health.rs` (new), `server/plugins/host/src/actor.rs`, `server/plugins/host/src/manifest/check/layout.rs`, `server/h7-server/src/plugin_cmd/health.rs` (new), `server/h7-server/src/plugin_cmd/mod.rs`, `clients/tui/src/args.ts`, `plugins/manager/src/init.luau`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** Optional `src/health.luau` returning items. The host runs it after load, on `/plugin`, on `h7 plugin health` and every 10 minutes, with a 1 s deadline (timeout is an `error` item). `Plugin` gains `health` and `health_ms`. The manager shows it. Harness `h:Health()`.
- **Tests:** items reach the node; a timeout is an error item; `h7 plugin health` lists red plugins; the manager row.
- **Depends on:** contract D6.
- **Parallel:** with V3.4, V3.6, V3.8, V3.9. Not with other (S) tasks.

### V3.6. Docs from the schema; `llms.txt`

- **Files:** `server/services/gen/src/emit/docs.rs`, `docs/plugins/api/` (regenerated), `docs/plugins/api/hooks.md` (generated), `docs/plugins/api/events.md` (generated), `devtools/docs/build.py`, `devtools/docs/llms.py` (new), `.github/workflows/site.yml`.
- **Change:** Generated pages for hook points, the event envelope and kinds, interfaces and error classes. `llms.txt` at the docs root lists every plugin page as plain text.
- **Tests:** goldens for one hook page and `llms.txt`; the snippet job (contract C11) runs the new pages' Luau.
- **Depends on:** V1.3, contract C11.
- **Parallel:** with V3.4, V3.5, V3.8, V3.9.

### V3.7. Scaffold by plugin type

- **Files:** `server/h7-server/src/plugin_cmd/new.rs`, `server/h7-server/src/plugin_cmd/templates/{tool,context,policy,panel,theme,command}/` (new), `server/h7-server/tests/it/scaffold.rs` (new).
- **Change:** `h7 plugin new --type tool | context | policy | panel | theme | command`, each with a passing harness spec and the right manifest tables.
- **Tests:** each type scaffolds, passes `check --strict` and `test`.
- **Depends on:** V3.4, V2.1, V2.5, V1.4.
- **Parallel:** with Layer 4 tasks.

### V3.8. API levels enforced; `deprecate()`

- **Files:** `server/plugins/host/src/manifest/check/code.rs`, `server/plugins/host/src/host.rs`, `server/plugins/runtime/src/stdlib.rs`, `devtools/registry/gates.py`.
- **Change:** `proposed` calls work only in dev-origin plugins and warn in `check`; the registry refuses them. `internal` calls work only for listed plugins. `check` refuses a call whose `since` is newer than `[h7] min`. Luau `deprecate(name, use, removal)` logs once per caller.
- **Tests:** each level in each origin; the `since` refusal; the registry gate; `deprecate` logs once.
- **Depends on:** V0.5.
- **Parallel:** with V3.4, V3.5, V3.6, V3.9.

### V3.9. Dry run

- **Files:** `server/plugins/host/src/dry.rs` (new), `server/plugins/host/src/actor.rs`, `server/h7-server/src/plugin_cmd/dry_run.rs` (new), `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** A per-plugin dry mode in the Warden path: reads (no `workspace = "write"`, no sensitive scope) pass; other calls return a schema-shaped empty success and record a `DryEffect`. `h7 plugin dry-run <dir>` runs a plugin on a scratch thread and prints the trace. Harness `h:Effects()`.
- **Tests:** a write is recorded and not done; a read goes through; the trace lists every call in order; the empty success decodes as the method's return type.
- **Depends on:** contract C4.
- **Parallel:** with V3.4, V3.5, V3.6, V3.8.

## Layer 4. Ecosystem and registry

### V4.1. Build provenance (starts now)

- **Files:** `.github/workflows/plugins-publish.yml`, `devtools/plugins/sign_plugin.py`, `devtools/registry/build_index.py`, `devtools/registry/test_registry_index.py`.
- **Change:** Each published build gets a GitHub build attestation in the `pack` job. The index records the attestation id and commit per build.
- **Tests:** index test for the new fields; the workflow lints.
- **Depends on:** none.
- **Parallel:** with V4.2, V4.3, V4.4, V4.5, V4.14, V3.1, V3.2.

### V4.2. Scan every version (starts now)

- **Files:** `devtools/registry/scan.py` (new), `devtools/registry/analytics_hosts.txt` (new), `devtools/registry/test_scan.py` (new), `.github/workflows/plugins-publish.yml`, `.github/workflows/plugins.yml`.
- **Change:** Before signing, every build runs: a secret scan, an obfuscation check (long encoded strings, `loadstring`), the analytics host list against `net` hosts, and `plugin check --strict` (once contract C7 lands; until then the existing check). A failure stops that build and records the reason in the index as `scan = "failed: <reason>"`.
- **Tests:** fixture plugins for each failure; a clean fixture passes.
- **Depends on:** none.
- **Parallel:** with V4.1, V4.3, V4.4, V4.5, V4.14.

### V4.3. Quality ladder (starts now)

- **Files:** `devtools/registry/quality.py` (new), `devtools/registry/build_index.py`, `devtools/registry/test_quality.py` (new), `docs/plugins/guide/quality.md` (new).
- **Change:** Compute bronze, silver or gold per version from checks only: specs present and passing, `src/health.luau` present, typed exports, no scope beyond what static calls need, README and docs present, compat green (once V4.4 runs). Write `tier` into the index.
- **Tests:** fixtures for each tier.
- **Depends on:** none.
- **Parallel:** with V4.1, V4.2, V4.4, V4.5, V4.14.

### V4.4. Compat matrix (starts now)

- **Files:** `.github/workflows/plugins-compat.yml` (new), `devtools/registry/compat.py` (new), `devtools/registry/build_index.py`.
- **Change:** Weekly, run each registry plugin's specs against the last three H7 releases and the current staging build. Write `works_with` per version into the index.
- **Tests:** `compat.py` unit tests on recorded results; a dry run of the workflow on two plugins.
- **Depends on:** none.
- **Parallel:** with V4.1, V4.2, V4.3, V4.5, V4.14.

### V4.5. Revocation feed, registry half (starts now)

- **Files:** `devtools/registry/revoke.py` (new), `plugins/revoked.toml` (new, the source list), `devtools/plugins/sign_plugin.py`, `.github/workflows/plugins-publish.yml`, `devtools/registry/test_revoke.py` (new).
- **Change:** `plugins/revoked.toml` lists entries (`name`, `versions`, `floor`, `reason`, `action`, `since`). The publish job turns it into `revoked.json`, signs it with the index key, and pushes it next to `marketplace.json`.
- **Tests:** a range and floor round-trip; the signature verifies with the published public key; an invalid entry fails the job.
- **Depends on:** none.
- **Parallel:** with V4.1, V4.2, V4.3, V4.4, V4.14.

### V4.6. Server reads the revocation feed

- **Files:** `server/plugins/host/src/packages/revoked.rs` (new), `server/plugins/host/src/packages/fetch.rs`, `server/plugins/host/src/packages/keys.rs`, `server/plugins/host/src/host.rs`, `server/h7-server/src/plugin_cmd/health.rs`.
- **Change:** Fetch and verify `revoked.json` at start and every 6 hours. A `disable` entry stops a matching installed plugin, marks it `broken` with the reason and raises `h7/plugin_revoked` (class `policy`) once; a `floor` is offered as an update. `warn` entries show in `/plugin`. Dev plugins are only warned. A bad signature is ignored and reported by `h7 plugin health`.
- **Tests:** disable, warn, floor, dev origin, bad signature, offline (the last good feed is kept).
- **Depends on:** V4.5, contract C6b.
- **Parallel:** with V4.7, V4.9, V4.13.

### V4.7. Pin and unpin (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/packages/lockfile.rs`, `server/plugins/host/src/packages/install.rs`, `server/h7-server/src/plugin_cmd/mod.rs`, `plugins/manager/src/init.luau`.
- **Change:** `plugins.pin(name, version?)` and `plugins.unpin(name)` write the existing `pinned` field. `h7 plugin pin|unpin` and the manager call them. `update` already skips pinned entries.
- **Tests:** pin, update skips, unpin, update moves; the lock round trip keeps the field.
- **Depends on:** contract C5.
- **Parallel:** with V4.6, V4.9, V4.13 (non-schema). Not with other (S) tasks.

### V4.8. Kept builds, rollback, automatic rollback

- **Files:** `server/plugins/host/src/packages/install.rs`, `server/plugins/host/src/packages/resolve.rs`, `server/plugins/host/src/packages/builds.rs` (new), `server/plugins/host/src/health.rs`, `server/plugins/host/src/actor.rs`, `server/h7-server/src/plugin_cmd/mod.rs`.
- **Change:** Keep the last three builds per plugin under `<home>/plugins/.builds/<name>/<sha256>/`. `plugins.rollback(name)` moves to the previous build; the resolver goes older only through rollback or `install name@version`. A new version that fails to load, or reports health `error` within 10 minutes of the update, rolls back once with `h7/plugin_rolled_back` (class `author`); a second failure pins the old version.
- **Tests:** rollback by hand; automatic on load failure; automatic on red health; second failure pins; old builds pruned past three.
- **Depends on:** V4.7, V3.5.
- **Parallel:** with V4.6, V4.9, V4.12, V4.13.

### V4.9. Grant diff on update

- **Files:** `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/packages/install.rs`, `server/plugins/host/src/grant_diff.rs` (new), `server/plugins/host/src/consent.rs`, `devtools/registry/gates.py`.
- **Change:** `GrantDiff` from `catalog::uses` on the installed and new manifests (spec 17.2). No sensitive addition: install with no prompt and list changes in the update notice. Sensitive additions: prompt with only the additions, in scope `doc` words. Removed items are listed. The registry gate computes the same diff from `grants.json` and requires the implied version bump.
- **Tests:** table tests per diff field; a host-only addition prompts; a removed scope does not; the registry gate on fixtures.
- **Depends on:** contract C5.
- **Parallel:** with V4.6, V4.7, V4.8, V4.13.

### V4.10. Trust card (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/trust_card.rs` (new), `server/plugins/host/src/packages/index.rs`, `devtools/registry/build_index.py`, `sdk/ts/src/model/trust.ts` (new), `clients/tui/src/ui/trust.ts` (new), `plugins/manager/src/init.luau`, `site/plugins.js`.
- **Change:** `plugins.TrustCard` built by the host from manifest, grant, `GrantDiff` and index entry (spec 17.3). `build_index.py` writes the same card into `marketplace.json`; the site shows it. Install, update and the manager show it. Every badge comes from a check.
- **Tests:** a card golden for a sandboxed plugin, a plugin with an ACP preset, and a plugin with a diff; SDK model test; the site renders a fixture card.
- **Depends on:** V4.9, V4.1, V4.2, V4.3, contract B2b.
- **Parallel:** with V4.6, V4.8, V4.12, V4.13 (non-schema).

### V4.11. Agent-written plugins on probation (S)

- **Files:** `server/services/schema/plugins.toml` (`Trust.agent`), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/h7-server/src/mcp/core_tools.rs` (new), `server/plugins/host/src/probation.rs` (new), `server/plugins/host/src/consent.rs`, `server/plugins/host/src/actor.rs`, `sdk/ts/src/model/trust.ts`, `clients/tui/src/ui/trust.ts`, `docs/guide/agent-plugins.md` (new).
- **Change:** Core tools `h7.plugin_new`, `h7.plugin_check`, `h7.plugin_test`, `h7.plugin_dry_run`, `h7.plugin_request_install` on the MCP endpoint, each through the approval gate. The request is an `ask` drawn by the server with the trust card, source view, per-scope switches (sensitive, hook `rewrite` and `continue`, `exec`, `net`, outside-sandbox start off) and the dry-run trace. Installed with `trust = agent`, dev origin. Agent edits reload only when the grant does not grow; growth needs a new request with the diff. "Keep" in `/plugin` ends probation. A notice entry in the thread records the install.
- **Tests:** end to end on a fake backend: scaffold, check, dry run, request, a window answers, install with only the switched-on scopes; an agent edit that adds `net` does not reload and asks; no agent tool can answer the prompt; the label shows in the card.
- **Depends on:** V2.3, V3.2, V3.9, V4.10.
- **Parallel:** with V4.12, V4.13. Not with other (S) tasks.

### V4.12. Team packs

- **Files:** `server/plugins/host/src/packs.rs` (new), `server/plugins/host/src/folders.rs`, `server/threads/src/approval/rules.rs`, `server/plugins/host/src/hooks.rs`, `sdk/ts/src/model/pack.ts`, `clients/tui/src/ui/pack.ts`, `docs/guide/team-packs.md` (new).
- **Change:** `.h7/plugins.lock` (plugins, versions, hashes) and the folder's `.h7/config.toml` approval rules (deny and ask only). On thread open, an unaccepted pack sends `open { kind = pack }` to the caller with each plugin's trust card, each setting and each rule. The person accepts all, some or none; accepted plugins install through the normal path; the pack's rules run in the `policy` tier. Acceptance by hash in `<home>/trusted-folders.toml`; a changed file shows only the change. Nothing installs without an answer.
- **Tests:** a pack offers, partial accept installs only the chosen; a changed lock re-asks with the diff; an allow rule in a pack is refused; the policy tier runs first in the hook chain.
- **Depends on:** V1.13, V4.7, V4.10.
- **Parallel:** with V4.6, V4.8, V4.11, V4.13.

### V4.13. Plugin reports, client side

- **Files:** `server/plugins/host/src/reports.rs` (new), `server/plugins/host/src/books.rs`, `plugins/telemetry/plugin.toml`, `plugins/telemetry/src/init.luau`, `plugins/telemetry/tests/reports.spec.luau` (new), `docs/guide/privacy.md`.
- **Change:** The setting `telemetry/plugin_reports`, off by default, asked once by the `telemetry` plugin. When on, the host builds one batch per day: counts of `author` and `h7` codes per plugin and version, stack frames as plugin-relative `file:line` and function names, refusal counts by tool, health error rate, hook fault counts by point, H7 version, OS. Redaction then drops every free-text field. The `telemetry` plugin sends it to `/api/plugin-reports`. `docs/guide/privacy.md` lists every field.
- **Tests:** a batch golden from a fixture book; no message, path, setting value or thread id in any batch (property test over random fault text); nothing is built when the setting is off.
- **Depends on:** V0.2, V3.5, V4.14 (endpoint shape).
- **Parallel:** with V4.6 to V4.12.

### V4.14. Collector and author dashboard (starts now)

- **Files:** `site/api/plugin-reports.mjs` (new), `site/api/_lib/plugin_reports.mjs` (new), `site/api/README.md`, `site/plugins.js`, `site/api/test/plugin_reports.test.mjs` (new).
- **Change:** `POST /api/plugin-reports` accepts the batch format of spec 17.6 (schema 1, at most 64 KB, one per install per day by a hashed id kept for 24 hours), adds daily aggregates per plugin and version to the Upstash store used by `/api/tokens`, and keeps 90 days. `GET /api/plugin-reports/<name>` returns the aggregates. The plugins page shows a health tab per plugin. No install id, IP or user agent is stored.
- **Tests:** accepts a valid batch; refuses each malformed one with the right status; aggregates add; the rate limit; the GET shape.
- **Depends on:** none (the format is in the spec).
- **Parallel:** with V4.1 to V4.5, V3.1 to V3.3.

## What starts when

| When | Tasks |
|---|---|
| Now | V3.1, V3.2, V3.3, V4.1, V4.2, V4.3, V4.4, V4.5, V4.14 |
| After contract (b) B3 | V0.6 |
| After contract (c) C3 and (d) D4 | V0.1, then V0.2, V0.4, V0.5 |
| After contract (c) C8, C10 | V0.7, V0.8, V0.9 |
| After Layer 0 and the contract part each names | Layer 1 |
| After the Layer 1 tasks each names | Layer 2, the rest of Layer 3, the rest of Layer 4 |

## Out of this plan

Bridge plugins (not in scope). The import bridge and away mode (undecided; spec 18 leaves their seams and V0.7 reserves their keys). Row renderers, thread-attached plugin state, orchestration, cost per plugin, playground, replays, install links, jam, wanted board, `@plugins` tool, staged rollout, graduation (spec 18.4).
