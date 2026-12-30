# H7 Plugin API v3 and ecosystem: plan

**Goal:** Ship Plugin API v3 as additive 3.x releases on top of the contract redesign: error classes, typed events, fixed hook points, one ask primitive, rich metadata, layered settings, lazy triggers, plugin interfaces, model tools, approval policies, backends as data, a fast author loop, a trusted ecosystem, and five plugin services (Hooks, Context, Models, Schedule, Editor).

**Spec:** `docs/superpowers/specs/2026-12-30-h7-plugin-api-v3-design.md`. Where this plan and the spec disagree, the spec wins. Where the spec and the contract spec (`docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md`) disagree, the contract wins.

**Rules:**

- Each task is one PR to `staging`, merge commits only. The owner merges.
- Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds, no devbox for automated tests.
- No task edits `clients/desktop`. Client work lands in `@h7/client` (`sdk/ts`) and the TUI.
- A task marked **(S)** edits `server/services/schema/`. It lists `server/services/schema/fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another (S) task, in this plan or a contract plan. Every field added to an existing message is `T?`, a list or a map.
- Two tasks that edit the same file never run in parallel, even when neither is (S). Where a "Parallel" line would pair them, the task says which goes first.
- Every new extension point lands with its harness driver in the same task (spec 16.6).
- Every new error code is declared with `class` and `retry` (spec 7), from V0.1 on.
- A file marked "(new)" does not exist on `staging` at `41dd3d938`. A file marked "(from contract X)" is created by that contract task. Every other file exists today.
- Contract task ids (A1 to D13) refer to the contract plans `docs/superpowers/plans/2026-12-30-contract-{a,b,c,d}-*.md`.

**Starts now** (no contract dependency): V3.1, V3.2a (author dev loop), V4.1, V4.2, V4.3, V4.4, V4.5, V4.14 (registry and site side). Everything else waits for the contract tasks it names.

## Layers and order

```
Layer 0 (foundation, inside contract parts)
  after D4:        V0.1 -> { V0.2a(S) -> V0.2b(S) -> V0.2c(S), V0.2d } -> V0.2e
  after D10, B8:   V0.3                (after V0.2a to V0.2d)
  after C3:        V0.4 -> V0.5        (after V0.1; V0.2e waits for V0.4: same validate.rs)
  after B3:        V0.6(S)
  after C8:        V0.7 -> V0.9(S)     (V0.9 also after V0.3 and A4)
  after C10:       V0.8

Layer 1 (API v3 core)
  hooks:      V1.1(S) -> V1.2 -> V1.3 -> V1.4 -> { V1.5a(S) -> V1.5b, V1.6 -> V1.7 }
  rules:      V1.1(S) -> V1.21(S)
  events:     V1.8 -> V1.19
  asks:       V1.9a(S) -> { V1.9b, V1.10(S) } -> { V1.11(S), V1.18 }
  keys:       V1.12(S)
  settings:   V1.9a(S) -> V1.13(S) -> V1.14(S)
  lazy:       V1.15
  exports:    { V1.16, V1.17 } -> V1.18
  lints:      V1.20

Layer 2 (agent plugin types)
  tools:      V2.1(S) -> V2.2 -> V2.3(S) -> V2.3b -> V2.4    (V2.2b only if V2.3b needs it)
  context:    moved to Layer 5 (V5.1 to V5.4)
  policy:     V2.7
  backends:   V2.8

Layer 3 (author tooling)
  now:        V3.1, V3.2a
  later:      V3.2b(S) -> V3.3; V3.4, V3.5(S), V3.6, V3.7, V3.8, V3.9

Layer 4 (ecosystem)
  now:        { V4.1, V4.2, V4.3, V4.4, V4.5, V4.14 }
  later:      V4.6, V4.7(S) -> V4.8(S), V4.9 -> V4.10(S), V4.11a -> V4.11b(S), V4.12, V4.13(S)

Layer 5 (services; Hooks is V0.4, V1.1 to V1.7, V1.21)
  context:    V5.1(S) -> { V5.2, V5.3, V5.4 }
  models:     V5.5(S) -> { V5.6, V5.7(S) }
  schedule:   V5.8(S) -> V5.9
  editor:     V5.10(S) -> V5.11
```

## Layer 0. Foundation inside the contract parts

These ride with the contract. If they slip, v3 sits on sand.

### V0.1. Generator, registry and envelope: error `class` and `retry`

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/gen/src/emit/rust_luau.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/gen/src/emit/proto.rs`, `server/services/host/src/error.rs`, `server/gateway/src/codec.rs`, `server/errors/src/registry.rs`, `server/errors/src/error.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Change:** `[errors.<name>]` accepts `class` (`user`, `config`, `policy`, `author`, `environment`, `h7`) and `retry` (`no`, `yes`, `backoff`). `ErrorSpec` gains `class: ErrorClass` and `retry: Retry`; `H7Error` exposes both through its spec. The `ServiceError` envelope gains `class` (6) and `retry` (7); the server fills them from the spec wherever it builds a `ServiceError`. The TS `ERRORS` table and the Luau error table carry both. `docs/errors.md` (contract D4) groups codes by class; `h7 explain` prints the class and its meaning. In this task a missing key is a generator warning, so the schema still builds.
- **Tests:** generator round trip with both keys; an unknown class is refused; golden for `ERRORS` in Rust and TS; a `ServiceError` for a classified code carries both fields; an older client that ignores fields 6 and 7 still decodes it; `h7 explain h7/denied` shows its class once V0.2a lands (until then "unclassified").
- **Depends on:** contract D4 (same files: `emit/docs.rs`, `registry.rs`).
- **Parallel:** with V0.6, V0.7, V0.8.

### V0.2a, V0.2b, V0.2c. Classify the schema codes (S), by service group

One PR per group, run one after the other (all three are (S)). Each PR body lists each code with its class and retry for review.

- **V0.2a files:** `server/services/schema/{threads,thread,approvals,tools,backends,usage,history,commands}.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`.
- **V0.2b files:** `server/services/schema/{plugins,plugin,catalog,notices,notify,activity,config,gateway}.toml` (`gateway.Failure` also gains `class` and `retry`), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`.
- **V0.2c files:** `server/services/schema/{git,files,workspace,exec,net,secrets,storage,search}.toml`, `server/services/schema/local/client.toml` (new: errors only), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`.
- **Change:** Give every code in the group a `class` and a `retry`, by the table in spec 7.2. That covers the 24 schema files with `[errors]` today. V0.2c also declares the client codes that no schema has today, each with a class: `h7/sdk_timeout`, `h7/sdk_closed`, `h7/sdk_decode`, `h7/sdk_refused`, `h7/sdk_reconnected`, `h7/sdk_not_attached`, `h7/client_unpaired`, `h7/tui_unbound`, `h7/tui_no_address_of`, `h7/wire_busy`, `h7/wire_not_admitted`, `h7/conflict`, and the `h7/warden_` codes the TUI matches by prefix (each by its full name). Files a contract task adds later (`intents.toml`, `actions.toml`, `diagnostics.toml`) classify their own codes, by the rule of V0.1.
- **Tests:** the generator runs clean with no class warning for the group; a golden snapshot of the group's codes with their classes.
- **Depends on:** V0.1. V0.2b after V0.2a, V0.2c after V0.2b.
- **Parallel:** with V0.2d, V0.4 (generator code only, no schema edit). Not with any other (S) task.

### V0.2d. Classify the Rust and miette codes

- **Files:** `server/errors/src/registry.rs` (`BUILTIN`), `server/backends/contract/src/codes.rs`, `server/backends/runtime/src/codes.rs`, `server/services/gen/src/emit/docs.rs` (the D4 miette table gains a class column), `docs/errors.md` (from contract D4, generated).
- **Change:** Give every `ErrorSpec` in `BUILTIN` and the backend code tables (about 214 codes) a class and a retry. Classify each miette `h7::services::...` and `h7::gen::...` code in the table D4 generates from. The PR body lists each code with its class.
- **Tests:** a golden snapshot of every Rust and miette code with its class; `docs/errors.md` golden.
- **Depends on:** V0.1.
- **Parallel:** with V0.2a, V0.2b, V0.2c, V0.4, V0.6, V0.7, V0.8.

### V0.2e. Enforce a class on every code

- **Files:** `server/services/gen/src/validate.rs`, `devtools/lints/tests/it/codes_registered.rs`, `devtools/lints/tests/it/ts_codes.rs` (new), `devtools/lints/tests/it/main.rs`.
- **Change:** The generator warning of V0.1 becomes an error. `h7-lints` (checks live as tests in `devtools/lints/tests/it`) now also refuses a Rust `ErrorSpec` without a class. A new TS check fails on any `"h7/..."` string literal in `sdk/ts/src` or `clients/tui/src` (outside `sdk/ts/src/gen`) that names no declared code, which also catches prefix matches such as `"h7/warden_"`.
- **Tests:** a fixture schema code without `class` fails the generator; the Rust lint fails on a fixture `ErrorSpec` without one; the TS lint fails on an undeclared literal and on a prefix literal, and passes on a declared one.
- **Depends on:** V0.2a, V0.2b, V0.2c, V0.2d, V0.4 (same `validate.rs`).
- **Parallel:** with V0.3, V0.6, V0.7, V0.8.

### V0.3. Route errors by class in the SDK, the TUI and the runtime

- **Files:** `sdk/ts/src/errors.ts` (`H7Error` gains `class` and `retry` from the envelope), `sdk/ts/src/client/errors.ts` (new), `sdk/ts/src/client/rpc.ts`, `sdk/ts/src/client/intents.ts` (from contract A8), `sdk/ts/src/model/presentation.ts` (from contract B8), `clients/tui/src/connection/sdk/errors.ts`, `clients/tui/src/state/app.ts`, `server/plugins/runtime/src/bridge.rs`, `server/plugins/runtime/types/Core.d.luau`, `server/services/impl/tools/src/lib.rs` (a `model_text(&H7Error)` helper used later by V2.1), `docs/plugins/guide/errors.md` (new).
- **Change:** `@h7/client` exports `classOf(err)` and `presentError(err)`. `classOf` reads the envelope's class; for an older server it falls back to the generated `ERRORS` table, then to "unclassified" (V0.9 adds the catalog fallback for plugin codes). `presentError` picks tone and placement from the class (spec 7.3). `clients/tui/src/connection/sdk/errors.ts` drops its code-text rules (`_not_found`, `_invalid`, `_too_large`, the `h7/warden_` prefix and the code lists) and maps its `ErrorCode` from `class` and `retry`. The Luau `H7Error` table keeps lowercase `code`, `message`, `next`, `vars` and gains optional `class` and `retry`; `tostring` is unchanged. `model_text` words an error for a model by class. The guide page explains classes to authors.
- **Tests:** SDK unit tests for each class, and for the fallback with an envelope that has no class; a TUI test that a `policy` error renders as normal tone; a TUI test that no code-text rule is left (the file has no `endsWith` or `startsWith` on a code); a runtime test that `pcall(Git.Push, ...)` returns a table with `class = "policy"` on a denial and the same `code`, `message` and `tostring` as before; `model_text` goldens per class.
- **Depends on:** V0.2a, V0.2b, V0.2c, V0.2d, contract D10 (the warnings sink), contract B8 (`presentation.ts`).
- **Parallel:** with V0.2e, V0.4, V0.5, V0.6, V0.7, V0.8.

### V0.4. Generator: hook point keys

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/load.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/dluau.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Change:** Parse `[hooks.<name>]` with `name`, `doc`, `scope`, `input`, `verdicts`, `combine`, `deadline_ms`, `fail`, `fail_choices` (spec 8.1). Validate: `verdicts` is a subset of the file's `HookVerdict`; no enum value used as a verdict is named `allow`, `approve` or `accept`; a `strictest` point lists only `pass`, `ask`, `deny`; `fail` and `fail_choices` are in `verdicts`; on a `strictest` point neither `fail` nor `fail_choices` contains `pass`; `deadline_ms` at most 5,000; `scope` is a declared `<key>:<scope>`; the input type holds no type from `server/backends`. Emit `registry::HOOKS` (key, name, scope, verdicts, combine, deadline, fail rules), a Luau verdict union per point, and a docs section per point.
- **Tests:** one refusal test per rule, the `allow` refusal as a golden that must never change, and a refusal for `pass` in `fail` or `fail_choices` on a `strictest` point; a valid fixture round-trips; golden `HOOKS` and `.d.luau`.
- **Depends on:** contract C3; V0.1 (same generator files).
- **Parallel:** with V0.2a, V0.2b, V0.2c, V0.2d, V0.3, V0.6, V0.7, V0.8. Before V0.2e (same `validate.rs`).

### V0.5. Generator: `level`, `since`, `deprecated`

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/dluau.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/gen/src/emit/rust_grants.rs` (from contract C3), `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Change:** Calls, events and hook points accept `level = "stable" | "proposed" | "internal"` (default `stable`), `internal_for = [plugin names]`, `since = "3.x"` and `deprecated = { since, use, removal }`. `METHODS`, `EVENTS` and `HOOKS` carry them. The `.d.luau` emitter writes `@since`, `@deprecated` and `@proposed` doc tags. Docs mark each.
- **Tests:** round trip; `internal` without `internal_for` is refused; golden tags in `.d.luau`.
- **Depends on:** V0.4.
- **Parallel:** with V0.2a, V0.2b, V0.2c, V0.2d, V0.3, V0.6, V0.7, V0.8. Not with V0.2e (same `validate.rs`).

### V0.6. Thread event envelope; `Thread.turn` and `Thread.backend` props (S)

- **Files:** `server/services/schema/threads.toml`, `server/services/schema/tree.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/threads/src/derive.rs`, `server/threads/tests/it/derive.rs`.
- **Change:** Add `[types.ThreadEvent]` with `thread`, `seq`, `turn = u64?`, `kind`, `at_ms`, `backend = string?`, `body = bytes` (spec 8.5). The `Thread` node gains `turn = u64?` and `backend = string?`. Derivers stay pure functions of one entry: `turn_started` sets `turn` to its seq, `turn_ended` clears it, `thread.created` and `backend_swapped` set `backend`. If contract B1 already derives either prop, this task reuses it. No log entry changes shape. The host stamps events from these props in V1.8.
- **Tests:** a recorded thread with two turns and a backend swap between them: the node's `turn` and `backend` are right after each entry; each deriver reads only its own entry.
- **Depends on:** contract B3 (and B1 for the `Thread` props).
- **Parallel:** with V0.1, V0.2d, V0.3, V0.4, V0.5, V0.7, V0.8. Not with other (S) tasks.

### V0.7. Reserved manifest keys

- **Files:** `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/errors/src/registry.rs` (declares `h7/manifest_reserved` in `BUILTIN`).
- **Change:** `[triggers]`, `[shell_hooks]`, `[mcp_servers]`, `[import]` and `[bridge]` fail `plugin check` and install with `h7/manifest_reserved` (class `author`, retry `no`), naming the key and "not in this H7" (spec 18.3).
- **Tests:** each key is refused with the code; a manifest without them is unchanged.
- **Depends on:** contract C8.
- **Parallel:** with every other Layer 0 task except V0.9 (same `v3.rs` and `check/mod.rs`) and V0.2d (same `registry.rs`: whichever merges second rebases; the edits do not overlap).

### V0.8. Two-plugin harness with production gates

- **Files:** `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/node.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `server/h7-server/src/plugin_test/runner.luau`, `docs/plugins/api/testing.md`, `.github/workflows/plugins.yml`.
- **Change:** `H7Test.new({ Plugins = { "a", "b" } })` loads several plugins from the repo or fixtures, each with its own grant from `catalog::uses` (contract C10). `Plugins:Get` works across them with the real export path. CI runs a cross-plugin spec for every in-repo plugin with `[exports]` or `[dependencies]`.
- **Tests:** a fixture provider and consumer call across; a dependency version mismatch gives `h7/dep_missing`; a consumer without the dependency declared gets the coded refusal; a fixture that exports a `ReadValue` fails at load (today's behaviour, until V1.17).
- **Depends on:** contract C10.
- **Parallel:** with every other Layer 0 task.

### V0.9. Classify plugin error codes (S)

- **Files:** `server/plugins/host/src/manifest/parse/v2.rs` (the `[errors]` parser), `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/listing.rs`, `server/errors/src/code.rs`, `server/errors/src/error.rs`, `server/plugins/runtime/src/bridge.rs`, `server/plugins/runtime/src/ui/intent.rs` (from contract A4), `server/plugins/runtime/types/Global.d.luau`, `server/plugins/runtime/types/Core.d.luau`, `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `sdk/ts/src/client/errors.ts`, `server/h7-server/src/explain.rs` (from contract D4), `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** This classifies the plugin codes that exist; it adds no second error API. The existing `[errors.<code>]` (`level`, `message`, `help`) gains `class` and `retry`. `level` keeps setting the tone; `help` keeps filling `next`. `check` warns on a code without `class`; `check --strict` refuses it. `server/errors` gains a runtime-owned `PluginCode { plugin, name }`; `H7Error` carries either an `h7/` `Code` or a `PluginCode`, so a plugin failure reaches the `ServiceError` envelope with its class. `h7:Error(code, vars)` stays the one constructor and fills `class` and `retry` from the manifest; it refuses a code with a `/`. `inv:Fail` takes text (contract 5.4) or an `H7Error` (spec X14). An uncaught error with no code becomes `h7/plugin_error` (class `author`). A plugin may rethrow an `h7/` error it received, not make one. `plugins.Plugin` gains `errors = list<ErrorInfo>` with class and retry; `classOf` falls back to it; `h7 explain <plugin>/<name>` reads installed plugins.
- **Tests:** manifest parse with and without the new keys; an existing 3.0 manifest without them still loads; `inv:Fail(h7:Error(...))` reaches the caller with the plugin code and class on the envelope; an unclassified code shows as today and is not counted as `author`; uncaught error maps to `h7/plugin_error`; making a new `h7/` code from Luau fails; `h7 explain` for an installed plugin code; `classOf` for a plugin code from an older server; harness `h:Replies()` shows the code.
- **Depends on:** V0.3, V0.7 (same `v3.rs` and `check/mod.rs`), contract C8, A4.
- **Parallel:** with V0.4, V0.5, V0.8. Not with other (S) tasks.

## Layer 1. API v3 core

### V1.1. Schema: hook points, hook scopes, `hooked`, `run_hook` (S)

- **Files:** `server/services/schema/thread.toml`, `server/services/schema/local/hooks.toml` (new), `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `devtools/docs/types/services/*.d.luau` (regenerated, from contract C3).
- **Change:** In `thread.toml`: enum `HookVerdict`, enum `SendOrigin`, types `ToolCheck`, `BeforeSend`, `OnStop`, `OfferChoice { suppress, scopes? }`, `HookVerdictOut { verdict, reason?, text?, chip?, offer? }`, the three `[hooks.*]` points of spec 8.1, and the replicated log event `[events.hooked]` (`point`, `plugin`, `verdict`, `reason?`, `ms`, `code?`). `local/hooks.toml`: scopes `check` (sensitive: reads every tool input; consent install; eager), `rewrite` (sensitive, install, eager), `continue` (sensitive, install, eager), each `doc` worded for the trust card. `plugins.toml`: `[calls.run_hook]` (`I0`, scope `plugins:hooks`, `grantable = false`). Errors `h7/hook_fault`, `h7/hook_timeout`, `h7/hook_verdict_invalid` with class `author`, retry `yes`; `h7/hook_coverage` with class `config`.
- **Tests:** the generator runs clean; goldens for the hook docs and `.d.luau`; the scope table shows `hooks:check`, `hooks:rewrite`, `hooks:continue`, all install consent.
- **Depends on:** V0.4, V0.6.
- **Parallel:** with V1.8, V1.15, V1.16, V1.17 (non-schema).

### V1.2. Luau `Hooks:On`, manifest `[hooks]`, host handler registry

- **Files:** `server/plugins/runtime/src/hooks.rs` (new), `server/plugins/runtime/src/lib.rs`, `devtools/docs/types/services/hooks.d.luau` (new, generated by V1.1; this task only wires it), `server/plugins/host/src/hooks.rs` (new), `server/plugins/host/src/actor.rs`, `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/code.rs`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `Hooks:On(name, fn)` returns a handle; one handler per point per plugin. Manifest `[hooks.<key>]` (the schema key, `tool_check`) with `why`, `priority` (-100 to 100), `fail` (checked against the point's `fail_choices`). `catalog::uses` adds `hooks:<scope>` for each declared point, as it adds `exec:<program>`; a `hooks` entry in the plugin's service list is refused. The host keeps a registry of `(point, plugin, tier, priority)` with tiers `user` and `builtin`, and keeps a holder that stopped by faults as lost (spec 8.3) until the person fixes, disables or removes it. `plugin check` maps `Hooks:On` names to keys through `registry::HOOKS` and matches calls and declarations both ways. Harness driver `h:Hook(point, input)` returns the verdict.
- **Tests:** register and release on stop; a plugin stopped by faults stays registered as lost, a plugin the person disabled does not; `uses` grants `hooks:check` from the declaration alone; check refuses an undeclared `Hooks:On`, a declaration without a handler, an unknown point, a bad `fail` and a `hooks` service entry; `h:Hook` returns each verdict shape, the offer choice included.
- **Depends on:** V1.1.
- **Parallel:** with V1.8, V1.12, V1.17. Not with V1.15 or V1.16 (same `v3.rs`): V1.2 goes first.

### V1.3. Hook chain runner

- **Files:** `server/plugins/host/src/hooks.rs`, `server/plugins/host/src/service.rs`, `server/plugins/host/src/books.rs`, `server/threads/src/hooks.rs` (new: the thread actor's client), `server/threads/src/lib.rs`, `server/threads/tests/it/hooks.rs` (new).
- **Change:** `plugins.run_hook(point, input, deadline)` runs the chain of spec 8.3: tier, then priority, then name; one deadline; `strictest`, `sequence` and `first` combining; faults and lost holders count as the plugin's `fail` choice, faults counted loud-once in the books (contract D6) with full text in the plugin log (contract D5); rewrite and chip caps. The threads side skips the call when no plugin holds the point's scope (the host publishes a holder count per point, lost holders included). The thread actor writes `hooked` for every non-pass verdict and fault, and taints rewritten text with `taint::PLUGIN`. `h7 debug --kind hook` shows chains.
- **Tests:** ordering; deadline shared by the chain; each fault kind; a lost holder counts as its `fail` on every run; strictest stops at deny; sequence passes text along; first stops at continue; caps; no host call when nobody holds the scope; `hooked` entries.
- **Depends on:** V1.2, contract D5, D6.
- **Parallel:** with V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.4. `tool.check` over plugins in the approval gate; one decision per call

- **Files:** `server/threads/src/approval/gate.rs`, `server/threads/src/approval/plugins.rs` (new), `server/threads/src/actor.rs`, `server/h7-server/src/systems/threads.rs`, `server/threads/tests/it/approval.rs`.
- **Change:** `PluginHooks` implements `ApprovalHooks` over `run_hook("tool.check", ...)`. Each plugin answer maps to today's `(name, Narrow, OfferChoice)`, so a hook can suppress or narrow the "don't ask again" offer as today. Lost holders map to `Verdicts.lost`, so the request is never auto-allowed while a guard is lost. The gate composes `ApprovalRules` and `PluginHooks`: any deny wins, ask over pass, nothing allows. The gate keeps one decision per `(thread, call)`, keyed by the backend's tool use id until the call has a seq: a second request for the same call reuses the chain's verdict and never runs `tool.check` again (spec 8.6). The thread actor's default changes from `NoHooks` to the composed hooks. The existing 250 ms gate deadline holds the whole composition.
- **Tests:** a plugin deny stops a tool; a plugin ask opens the approval card; a plugin pass leaves the existing decision; a slow plugin counts as its `fail` choice; a lost guard makes a rule-covered request ask instead of auto-allow; a hook's `Offer = "none"` removes the offer and a scope list narrows it; a plugin cannot turn an ask from rules into an allow; a second request with the same tool use id runs the chain once; the existing approval tests still pass.
- **Depends on:** V1.3.
- **Parallel:** with V1.8, V1.12, V1.15, V1.16, V1.17. Before V1.6 (same `actor.rs`).

### V1.5a. Hook coverage per backend (S)

- **Files:** `server/backends/{claude,codex,acp,api}/backend.toml`, `server/backends/contract/src/manifest.rs`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/threads/src/approval/gate.rs`, `server/plugins/runtime/src/hooks.rs`, `server/threads/tests/it/coverage.rs` (new).
- **Change:** `backend.toml [hooks] tool_check = "all" | "asked"` (claude `all`, api `all`, codex `asked`, acp `asked`). `catalog.Provider` gains `hook_coverage = list<HookCoverage>`. `Hooks:Coverage(thread)` in Luau. When a held point's coverage for the thread drops below `all` (mode or backend change), one `h7/hook_coverage` notice per thread.
- **Tests:** coverage values in the catalog per backend; a swap from Claude to Codex keeps the chain and raises the coverage notice once; `Hooks:Coverage` values per backend.
- **Depends on:** V1.4.
- **Parallel:** with V1.6, V1.7, V1.8, V1.15, V1.16, V1.17. Not with other (S) tasks.

### V1.5b. Claude `PreToolUse` from the chain

- **Files:** `server/backends/claude/src/wire.rs`, `server/backends/claude/src/driver.rs`, `server/backends/claude/src/parse.rs`, `server/backends/claude/tests/it/hooks.rs` (new), `server/threads/tests/it/coverage.rs`.
- **Change:** Claude's `PreToolUse` callback runs the gate's plugin chain once for the call: deny answers a deny decision with the reason; ask answers "ask", so Claude sends `can_use_tool`, which already reaches H7's gate (`parse.rs`) and reuses the cached decision (V1.4); pass answers "no change". The other Claude callbacks keep answering "no change".
- **Tests:** the same guard plugin denies the same tool call on recorded Claude, Codex and ACP fixtures; on Claude, a `PreToolUse` ask then a `can_use_tool` for the same tool use id runs the chain once and shows one approval card; a pass leaves Claude's own flow unchanged.
- **Depends on:** V1.5a.
- **Parallel:** with V1.6, V1.7, V1.8, V1.15, V1.16, V1.17.

### V1.6. `turn.on_stop` with continue caps

- **Files:** `server/threads/src/actor.rs`, `server/threads/src/queue.rs`, `server/threads/src/hooks.rs`, `server/config/src/partial.rs` (global setting `hooks/max_continues`), `server/threads/tests/it/on_stop.rs` (new).
- **Change:** After `turn_ended` with a completed status, the actor runs `turn.on_stop`. A `continue` sends its message with `SendOrigin.continue`, counted against `hooks/max_continues` (default 3) per person's message, and never past the thread's spend limit. The `hooked` row says "continued by <plugin>".
- **Tests:** continue sends once and is recorded; the cap stops the fourth; a failed turn does not run the point; a spend limit stops it; a person's new message resets the count.
- **Depends on:** V1.3, V1.4 (same `actor.rs`).
- **Parallel:** with V1.5a, V1.5b, V1.8, V1.15, V1.16, V1.17. Not with V1.12 or V3.2a (same `partial.rs`): whichever merges second rebases.

### V1.7. `prompt.before_send`

- **Files:** `server/threads/src/actor.rs`, `server/threads/src/calls.rs`, `server/threads/src/queue.rs`, `server/threads/src/context.rs`, `server/threads/src/hooks.rs`, `server/threads/tests/it/before_send.rs` (new).
- **Change:** Before a message (sent, queued or continued) goes to the backend, the actor runs `prompt.before_send`. `rewrite` replaces the text (taint marked, `hooked` row with the plugin), `add_context` attaches chips through the existing context path, `block` holds the message back in the queue with the reason shown. Default fault is pass.
- **Tests:** each verdict; two rewriters in sequence; a block leaves the message queued and visible; a fault passes; the same plugin works on fixture threads for each backend; no hook call when nobody holds `hooks:rewrite`.
- **Depends on:** V1.6 (same actor paths).
- **Parallel:** with V1.5a, V1.5b, V1.8, V1.12, V1.15, V1.16, V1.17.

### V1.8. Typed thread events for plugins

- **Files:** `server/plugins/runtime/src/events.rs` (new), `server/plugins/runtime/src/bridge.rs`, `server/plugins/runtime/src/rt/signal.rs`, `server/plugins/host/src/service.rs`, `server/plugins/host/src/events.rs` (new), `devtools/docs/types/services/threads.d.luau` (from contract C3, regenerated), `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `server/plugins/runtime/tests/it/events.rs` (new).
- **Change:** `Threads.Events:Connect({ Kinds, Thread }, fn)` delivers `ThreadEvent` with the body decoded through `DESCRIPTORS` into a typed Luau table. The host stamps `turn` and `backend` from the `Thread` node's props (V0.6) as it delivers each entry, and filters by kind and thread before sending into a VM. A subscriber behind by 1,000 events is closed with `h7/svc_busy`, as `threads.toml` defines for `appended`; the connection's error callback gets the code and the last seq delivered, and the plugin may connect again. Reading bodies needs the scope `threads.transcript` needs. `Threads.Appended` is marked deprecated. Harness driver `h:Emit(thread, kind, body)`.
- **Tests:** a subscriber gets only its kinds; decoded bodies match the log; turn and backend fields across a swap; a slow subscriber is closed with `h7/svc_busy` and its last seq, and can connect again; missing scope is refused with the scope named; `h:Emit` drives a handler.
- **Depends on:** V0.6, contract C3.
- **Parallel:** with every Layer 1 task except V1.19, V1.3 and V1.17 (same host and runtime files: rebase on whichever merged first).

### V1.9a. Intents 1.1.0, server side: multi, groups, preview, pattern, who, `pack` (S)

- **Files:** `server/services/schema/intents.toml` (from contract A1), `server/services/schema/tree.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/runtime/src/ui/intent.rs` (from contract A4), `server/plugins/runtime/types/UI.d.luau`, `server/plugins/host/src/ui.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `AskForm.multi`, `AskChoice.group` and `keywords`, `Ask.preview`, `Ask.pattern`, `Ask.who`; field 12 of `Ask` reserved for `if_away`; `ViewKind.pack`. The runtime accepts the new `AskSpec` keys. The server checks `pattern` on the answer.
- **Tests:** runtime tests for each field; a pattern mismatch is refused server-side; a multi answer is a JSON list.
- **Depends on:** contract A8, A9.
- **Parallel:** with V1.2, V1.3, V1.4, V1.6, V1.7, V1.8, V1.15, V1.16, V1.17. Not with other (S) tasks.

### V1.9b. Intents 1.1.0, client side

- **Files:** `sdk/ts/src/client/intents.ts` (from contract A8), `clients/tui/src/ui/picker.ts`, `clients/tui/src/state/questions.ts`, `clients/tui/parity.toml`.
- **Change:** The SDK and TUI draw multi-select, groups, the preview mount and pattern errors. The TUI renders a `pack` view as a plain list until V1.13 fills it.
- **Tests:** SDK tests for each field; conformance scenarios for each new field; the TUI ledger names them.
- **Depends on:** V1.9a.
- **Parallel:** with every Layer 1 task that does not edit these files (not V1.10, V1.18).

### V1.10. Paged ask sources (S)

- **Files:** `server/services/schema/plugin.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/runtime/src/ui/intent.rs`, `server/plugins/host/src/ui.rs`, `server/gateway/src/session.rs`, `sdk/ts/src/client/intents.ts`, `clients/tui/src/ui/picker.ts`, `clients/tui/src/state/questions.ts`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `Ask.source` and `[calls.ask_page]` in `plugin.toml` (returns `AskPage { choices, more }`), stamped with the caller by the gateway. `AskSpec.Source` takes a Luau function `(query, page)`. Lists over 200 items without a source are refused at `UI:Ask` with a coded error naming `Source`.
- **Tests:** paging and query; a 5,000-item source keeps the `Prompt` node small; a large inline list is refused; the caller is stamped.
- **Depends on:** V1.9a, V1.9b (same client files).
- **Parallel:** with V1.2 to V1.8, V1.15, V1.16, V1.17.

### V1.11. Command args, aliases, category, hidden, completion (S)

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/plugin.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/listing.rs`, `server/services/impl/catalog/src/book.rs`, `server/plugins/runtime/src/ui/mod.rs`, `sdk/ts/src/model/commands.ts` (from contract B8), `clients/tui/src/input/composer.ts`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `[commands.<n>]` gains `category`, `aliases`, `hidden`, and `[commands.<n>.args.<a>]` with `kind`, `required`, `complete`, `doc`. `catalog.Command` gains `args`, `aliases`, `category`, `hidden`; `usage` is generated when absent. `plugin.complete(name, arg, partial, caller)` returns `list<AskChoice>`. `thread`, `path`, `model`, `option` complete in the SDK. Alias collisions go to `conflicts` (contract D9). Harness driver `h:Complete(command, arg, partial)`.
- **Tests:** manifest parse; generated usage; completion through a plugin and through the catalog; an alias collision is listed and dropped; the TUI completes `/review <TAB>`.
- **Depends on:** V1.10, contract B4, D9.
- **Parallel:** with V1.18 and non-schema Layer 1 tasks that do not edit `v3.rs`.

### V1.12. One reserved key list; the documented `[keys]` format; aliases (S)

- **Files:** `server/services/schema/actions.toml` (from contract C2a), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/manifest/keys.rs`, `server/config/src/partial.rs`, `server/services/impl/catalog/src/book.rs`, `sdk/ts/src/client/intents.ts` (contract A8's `keymap`), `clients/tui/src/input/keymap.ts`, `docs/guide/config.md`, `docs/guide/keys.md`.
- **Change:** `[reserved]` in `actions.toml` replaces `CORE_KEYS`, `INPUT_KEYS` and the TUI's derived list. `config.toml` `[keys]` is read in the format `docs/guide/config.md` already documents: `leader`, an action id to one chord or a list, `[]` to unbind. A folder `.h7/config.toml` `[keys]` may only unbind, as documented. `[aliases]` is new. The catalog applies them with `source = "user"` or `"folder"`; `keymap(actions, userBindings)` merges them. A user chord on a reserved key fails `h7/key_reserved` (class `config`). The guide's reserved key list is generated, and the guide notes that 0.6 before this task did not read `[keys]`.
- **Tests:** one generated list used by check and SDK; the documented examples parse (leader, list, `[]`); a folder file that binds a key is refused and one that unbinds works; a reserved chord refused; which-key shows user sources; a test greps for the deleted Rust constants.
- **Depends on:** contract A6, A8, D9.
- **Parallel:** with non-schema Layer 1 tasks. Not with V1.6 or V3.2a (same `partial.rs`): whichever merges second rebases.

### V1.13. Folder settings layer (S)

- **Files:** `server/plugins/host/src/settings.rs`, `server/plugins/runtime/src/settings.rs`, `server/plugins/runtime/types/Settings.d.luau`, `server/plugins/host/src/manifest/parse/setting.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/folders.rs` (new: watch and trust), `server/services/schema/local/settings.toml` (from contract C2), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `sdk/ts/src/model/pack.ts` (new), `clients/tui/src/ui/pack.ts` (new), `docs/guide/settings.md` (new), `docs/guide/config.md`.
- **Change:** Settings gain `folder`, `thread` and `loosens`. The host reads `<repo root>/.h7/config.toml` `[settings]` through the workspace service, watches it, and applies only `folder = true` keys that are not `loosens`, `secret` or `hosts`. Only `[settings]` and the pack tables are gated: until the person accepts the folder (a `pack` view listing each value), they are ignored. `[git]` and unbind-only `[keys]` keep their documented rules and need no acceptance. Acceptance is stored in `<home>/trusted-folders.toml` by a hash of the gated tables in canonical form; a change to them shows only the change. `Settings.Changed(key, layer, thread?)`. Bad values raise `h7/setting_invalid` (class `config`).
- **Tests:** layer order; a refused `loosens` key is shown greyed and not applied; a change to `[settings]` asks again with only the diff; an edit to `[git]`, `[keys]` or a comment does not ask; a bad value falls through and notifies; `Changed` fires within 1 s of a file edit.
- **Depends on:** contract D8, V1.9a.
- **Parallel:** with non-schema Layer 1 tasks that do not edit `check/mod.rs`.

### V1.14. Thread settings layer and provenance (S)

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/plugins/host/src/settings.rs`, `server/plugins/runtime/src/settings.rs`, `sdk/ts/src/model/settings.ts` (new), `clients/tui/src/ui/options.ts`.
- **Change:** `catalog.set` gains `layer` and `thread`. Thread values live in the thread's `Selection.options`. `catalog.Option` gains `origin` and `layers`. `Settings:Get(key, thread?)` and `Settings:For(thread)` resolve thread, folder, global, default. The form shows where each value comes from and offers "reset".
- **Tests:** a thread override wins only in that thread; it forks with the thread; provenance values; reset clears one layer.
- **Depends on:** V1.13, contract B6.
- **Parallel:** with non-schema Layer 1 tasks.

### V1.15. Lazy `folder:` and `file:` triggers; derived triggers; why loaded

- **Files:** `server/plugins/runtime/src/rt/lazy.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/service.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `devtools/registry/gates.py`, `server/h7-server/src/plugin_cmd/mod.rs`.
- **Change:** `folder:` and `file:` fire on thread open and folder change (walk capped at 2,000 entries) instead of making the plugin eager. With no `[load] on`, triggers come from commands, keys and tools, and any held scope with `eager = true` (hook scopes) loads at start. The registry warns on `eager = true` without `eager_why`. `/plugin` shows the load cause.
- **Tests:** a `folder:` plugin stays asleep until a matching thread opens; derived command trigger; a hook scope makes it eager; the registry warning.
- **Depends on:** contract C4, C7; after V1.2 (same `v3.rs`).
- **Parallel:** with Layer 1 tasks that do not edit `v3.rs`, `host.rs` or `service.rs`.

### V1.16. Named interfaces

- **Files:** `server/plugins/interfaces/picker/1.d.luau` (new), `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/actor.rs`, `server/plugins/runtime/src/exports.rs`, `server/services/impl/catalog/src/book.rs`, `docs/plugins/api/interfaces.md` (new).
- **Change:** `[provides] <name> = "<version>"` and `[uses] <name> = "<range>"`. For an export interface, `check` verifies the provider's export against the interface type. For a mount interface (`picker`), `check` verifies the provider declares the mount the interface names. The setting `interfaces/<name>` picks the winner when several provide one; losers go to `conflicts`. `Plugins:Interface(name)` returns the winner's proxy for export interfaces.
- **Tests:** two providers, the setting picks; a provider whose export misses a function fails check; a `picker` provider without a `picker` mount fails check; a user of a missing interface gets the coded refusal.
- **Depends on:** V0.8; after V1.2 (same `v3.rs`).
- **Parallel:** with Layer 1 tasks that do not edit `v3.rs`, `actor.rs` or `exports.rs` (not V1.17: V1.16 goes first).

### V1.17. Live values across plugins

- **Files:** `server/plugins/runtime/src/exports.rs`, `server/plugins/runtime/src/rt/signal.rs`, `server/plugins/host/src/actor.rs`, `server/plugins/runtime/tests/it/exports.rs`.
- **Change:** A provider may export a `ReadValue`; the consumer gets a mirror `ReadValue` fed by change messages, within the copy limits, coalesced to 30 a second. The test that asserts refusal (`exports.rs:79-86`) changes to assert mirroring.
- **Tests:** the mirror follows changes; limits apply; the provider stopping marks the mirror stale with a coded error; two-plugin harness spec.
- **Depends on:** V0.8, V1.16 (same `exports.rs` and `actor.rs`).
- **Parallel:** with Layer 1 tasks that do not edit those files.

### V1.18. Replaceable picker: the provider draws, the window answers

- **Files:** `sdk/ts/src/client/intents.ts`, `sdk/ts/src/model/picker.ts` (new), `clients/tui/src/ui/picker.ts`, `clients/tui/src/state/questions.ts`, `server/plugins/host/src/ui.rs`, `docs/plugins/api/interfaces.md`.
- **Change:** When the `ui/picker` winner is a plugin and the ask's form is `pick` or `multi`, the client opens the provider's `picker` mount and feeds it through `plugin.ui_event` (`ask_shown`, `ask_query`, `ask_highlight`); the SDK never calls a plugin export. The provider draws choice rows with their ids and has no way to answer. The person confirms in the window; the client checks each confirmed id against the ask's choices or source and sends it with `gateway.answer_prompt`; the reply line shows the label from the ask. `confirm`, `text`, consent, install, trust and `pack` asks always use the native picker. No draw within 500 ms, or a fault, falls back to the native picker and counts a fault (class `author`).
- **Tests:** a fixture provider draws a pick and the window's confirm answers it; a provider that draws an id not in the ask cannot get it sent; a `confirm` ask never routes to it; a slow provider falls back; consent asks never route to it.
- **Depends on:** V1.16, V1.10, V1.9b.
- **Parallel:** with V1.11, V1.12, V1.13, V1.14, V1.15, V1.17.

### V1.19. Status line as a plugin

- **Files:** `plugins/status/plugin.toml`, `plugins/status/src/init.luau`, `plugins/status/tests/status.spec.luau`, `plugins/registry.toml`, `clients/tui/src/ui/chrome.ts`.
- **Change:** Rewrite `status` on API 3: typed events (`usage`, `turn_ended`, `limits`) and the `status` slot. Remove its `incompatible` mark. The TUI's hard-coded status segments that the plugin now draws are deleted.
- **Tests:** harness spec with `h:Emit` for each event; `check --strict`; the TUI draws the plugin's slot.
- **Depends on:** V1.8.
- **Parallel:** with every Layer 1 task.

### V1.20. Lints: clients hard-code only `client` facts; defaults use stable API

- **Files:** `devtools/lints/tests/it/client_facts.rs` (new), `devtools/lints/tests/it/plugin_levels.rs` (new), `devtools/lints/tests/it/main.rs`, `.github/workflows/ci.yml`.
- **Change:** `h7-lints` keeps its checks as tests in `devtools/lints/tests/it` (`src/lib.rs` has no code). The client facts check loads three generated identifier sets the schema owns and does not mark `client`: built-in command names (as `/name`), action ids (`actions.*` and plugin action ids from the catalog), and the value names of each schema enum. It scans string literals in `clients/tui/src` and `sdk/ts/src` (not `sdk/ts/src/gen`) and fails on a literal equal to a command name or an action id, and on an array literal that holds three or more value names of one enum. A file may opt out of one finding with a comment that names the generated source it mirrors. The levels check fails when a default plugin calls a `proposed` or `internal` method it is not listed for.
- **Tests:** each check on fixture files, failing and passing; the enum check ignores a single common word such as `"run"`.
- **Depends on:** V0.5, contract B10.
- **Parallel:** with every Layer 1 task. Not with V0.2e (same `tests/it/main.rs`): rebase.

### V1.21. Neutral tool input and kind-keyed approval rules (S)

- **Files:** `server/services/schema/thread.toml`, `server/services/schema/approvals.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/backends/contract/src/tool_view.rs`, `server/backends/claude/src/parse.rs`, `server/backends/acp/src/map.rs`, `server/threads/src/approval/narrow.rs`, `server/threads/src/approval/rules.rs`, `server/threads/src/approval/kept.rs`, `plugins/approvals/plugin.toml`, `plugins/approvals/src/rules.luau`, `docs/guide/config.md`, `server/threads/tests/it/approval.rs`.
- **Change:** `ToolView` gains `command = string?` and `paths = list<string>`, filled by each backend's mapping (spec 5.2). Rules match `ToolKind` and those fields: `run(glob)` on `command`, `edit(glob)`, `create(glob)` and `look(glob)` on `paths`, a bare kind on every tool of it, and `<plugin>.<tool>` on H7 plugin tools (spec 14.3). Name-keyed rules are read through one mapping table in `narrow.rs` (`Bash` and `PowerShell` to `run`, `Write`, `Edit` and `MultiEdit` to `edit` plus `create`, `Read` to `look`, `mcp__h7__<plugin>_<tool>` to `<plugin>.<tool>`); any other raw name keeps matching only that name and raises `h7/rule_backend_bound` (class `config`) once. New kept rules are stored in the kind form. The `approvals` plugin's help text and the guide teach the kind form.
- **Tests:** `Bash(rm -rf *)` and `run(rm -rf *)` deny the same call on Claude and Codex fixtures; `Write(**/.env)` denies an edit on both; an unmappable name raises the notice once; a kept rule made on Claude applies after a swap to Codex; `ToolView.command` and `paths` per backend fixture.
- **Depends on:** V1.1 (same `thread.toml`).
- **Parallel:** with non-schema Layer 1 tasks that do not edit the approval files (not V1.4, V1.5a).

## Layer 2. Agent plugin types

### V2.1. Unpark tools; register at start; Luau tool runner (S)

- **Files:** `server/services/schema/tools.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/tools.rs` (new), `server/plugins/host/src/actor.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/h7-server/src/systems/services.rs`, `server/services/impl/tools/src/lib.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `tools.invoke` and `tools.register` become `status = "served"`; the parked warning for `[tools]` goes. The host registers `[tools]` at start (and lists lazy ones before load) and removes them on stop. `PluginToolRunner` replaces `NoRunner`: it posts to the plugin actor, runs the handler as a task with the tool's timeout, and words errors with `model_text` (V0.3). Manifest gains `model_doc` and `confirm`. Tool ids are `<plugin>.<tool>`. Harness driver `h:CallTool`.
- **Tests:** register and unregister; a call returns the handler's result; timeout; an `author` error is worded for a model; `h:CallTool`; `check` no longer warns on `[tools]`.
- **Depends on:** contract C12, V0.3.
- **Parallel:** with V2.7, V2.8 and Layer 3 non-schema tasks that do not edit the host's `actor.rs`.

### V2.2. One MCP endpoint per thread, over local HTTP

- **Files:** `server/h7-server/src/mcp/mod.rs` (new), `server/h7-server/src/mcp/server.rs` (new), `server/h7-server/src/mcp/auth.rs` (new), `server/h7-server/src/main.rs`, `server/h7-server/src/systems/threads.rs`, `server/h7-server/tests/it/mcp.rs` (new).
- **Change:** A streamable HTTP MCP server on `127.0.0.1`, on a port the server picks, serves per thread the tools of plugins running for it and invokes them through `svc/tools`. Each backend session gets its own bearer token; a request without it, or for another thread's tools, is refused. There is no shim process. On a backend whose `tool_check` coverage is `asked`, every call passes the approval gate as a tool call of the thread, reusing a cached decision when the CLI asked first (V1.4). On a backend whose coverage is `all`, the backend's own request already reached the gate, so the endpoint does not gate the call again.
- **Tests:** a fake MCP client lists and calls a tool; a wrong or missing token is refused; on an `asked` backend fixture the gate sees the call once; on an `all` backend fixture the gate sees it once (from the backend), not twice.
- **Depends on:** V2.1, V1.4, V1.5a.
- **Parallel:** with V2.7, V2.8.

### V2.2b. Stdio shim as a GUI-subsystem binary (only if needed)

- **Files:** `server/mcp-shim/Cargo.toml` (new), `server/mcp-shim/src/main.rs` (new), `Cargo.toml`, `.github/workflows/build.yml`, `devtools/release/check_subsystem.py` (new).
- **Change:** Only if V2.3b finds a CLI that takes stdio MCP and not HTTP. `h7-mcp-shim` bridges stdio to the V2.2 endpoint and exits when either side closes. It is built with `windows_subsystem = "windows"`, so no console window opens whatever program spawns it (the agent CLI spawns it, not H7, so H7 cannot pass `CREATE_NO_WINDOW`).
- **Tests:** a bridge round trip on Linux and Windows CI; `check_subsystem.py` reads the PE header of the Windows release binary and fails unless the subsystem is GUI.
- **Depends on:** V2.2.
- **Parallel:** with V2.3, V2.4, V2.7, V2.8.

### V2.3. Plugin tool data; `api` native tools (S)

- **Files:** `server/backends/{claude,codex,acp,api}/backend.toml`, `server/backends/contract/src/manifest.rs`, `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/catalog/src/book.rs`, `server/backends/api/src/engine.rs`, `server/backends/api/src/backend.rs`, `server/backends/api/tests/it/plugin_tools.rs` (new).
- **Change:** `backend.toml [tools] plugin_tools = "mcp" | "native" | "none"` and `transport = "http" | "stdio"`; `catalog.Provider.plugin_tools`. The `api` backend is the first adapter: it feeds the thread's `svc/tools` entries to its engine as `ApiTool`s, calls them natively and gates each call. A backend with `none` shows plugin tools as "not available on this agent".
- **Tests:** an `api` fixture session calls a plugin tool and the transcript and approval card show the H7 name; an error comes back worded by class; `none` shows the unavailable state.
- **Depends on:** V2.2, V1.5a (both edit `catalog.Provider`; run one after the other), V1.21.
- **Parallel:** with V2.7, V2.8 and non-schema tasks.

### V2.3b. MCP adapters for Claude, Codex and ACP

- **Files:** `server/backends/contract/src/tool_view.rs`, `server/backends/claude/src/driver.rs`, `server/backends/codex/src/driver.rs`, `server/backends/acp/src/driver.rs`, `server/backends/{claude,codex,acp}/tests/it/mcp_tools.rs` (new).
- **Change:** Claude gets the endpoint with `--mcp-config`, Codex through its `mcp_servers` config at session start, ACP in `session/new` `mcpServers` when the agent declares HTTP MCP. Each uses HTTP where its CLI takes it; the task records in each `backend.toml` which transport works, and starts V2.2b only if one needs stdio. `ToolView` maps each backend's form (`mcp__h7__<plugin>_<tool>`) back to `<plugin>.<tool>`. On a swap the new session gets the same endpoint.
- **Tests:** per backend, a fixture session calls a plugin tool and the transcript and approval card show the H7 name; an "always allow" rule made on Claude still applies after a swap to Codex; the call is decided once per backend.
- **Depends on:** V2.3.
- **Parallel:** with V2.7, V2.8.

### V2.4. `tool:` triggers and "always allow" by H7 name

- **Files:** `server/plugins/runtime/src/rt/lazy.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/tools.rs`, `sdk/ts/src/model/approvals.ts` (new), `clients/tui/src/ui/cards.ts`.
- **Change:** `tool:` and derived tool triggers wake a lazy plugin on the first call. The approval card offers "always allow this tool", stored as a rule on the H7 name; the card shows the tool's `confirm` text with input fields filled.
- **Tests:** a lazy tool plugin loads on first call and answers it; the rule is stored once and applies on every backend; `confirm` holes are filled.
- **Depends on:** V2.3b, V1.15.
- **Parallel:** with V2.7, V2.8.

### V2.5, V2.6. Moved

Context providers became the Context service (spec 23.3). Their tasks are V5.1 to V5.4.

### V2.7. `approvals` plugin as a `tool.check` policy

- **Files:** `plugins/approvals/plugin.toml`, `plugins/approvals/src/init.luau`, `plugins/approvals/src/policy.luau` (new), `plugins/approvals/tests/policy.spec.luau` (new).
- **Change:** The plugin keeps its lists as rules (in the kind form, V1.21) and adds a `tool.check` handler for one logic rule: deny a `run` tool whose `ToolView.command` starts `git push` while the last test run in this thread failed (read from typed `tool_result` events). Its setting turns the rule on, off by default.
- **Tests:** harness with `h:Emit` and `h:Hook`: a failing test run then a push is denied on Claude and Codex fixture inputs; a passing run then a push passes; the handler never returns anything but pass, ask or deny (type-checked).
- **Depends on:** V1.4, V1.8, V1.21.
- **Parallel:** with every Layer 2 task.

### V2.8. Backends as data: ACP presets and model lists (S)

- **Files:** `server/backends/acp/src/backend.rs`, `server/backends/acp/src/catalog.rs`, `server/backends/contract/src/manifest.rs`, `server/plugins/host/src/backends.rs` (new), `server/plugins/host/src/manifest/check/layout.rs`, `server/services/schema/backends.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/consent.rs`, `docs/plugins/api/backends.md` (new).
- **Change:** A plugin may ship `backends/<id>.toml` (ACP preset format) and `models/<backend>.toml` (`[[models]]`). Both use the compiled-in parsers. Presets need the new scope `backends:preset` (sensitive, consent install); consent records the program path and args hash and asks again on change. The catalog lists them with `source = "plugin:<name>"`. Any Luau file under `backends/` is refused by `check`. Marked (S) because it adds the scope.
- **Tests:** a preset loads and appears in the catalog; a changed program asks again; a model list adds models without consent; a Luau file in `backends/` is refused.
- **Depends on:** contract B4, C5.
- **Parallel:** with V2.2, V2.4, V2.7 (non-schema). Not with other (S) tasks, and not with V2.3 (same `contract/src/manifest.rs`).

## Layer 3. Author tooling

### V3.1. Reload leaves nothing behind (starts now)

- **Files:** `server/plugins/host/src/actor.rs`, `server/plugins/host/src/host.rs`, `server/plugins/runtime/src/ui/mod.rs`, `server/plugins/runtime/src/rt/signal.rs`, `server/plugins/runtime/src/exports.rs`, `server/plugins/host/tests/it/reload.rs` (new).
- **Change:** Audit every registration the host and runtime keep for a plugin: commands, keys, subscriptions, mounts, prompts, timers, exports, catalog rows. Release each on stop. Fix any that survive.
- **Tests:** a fixture plugin registers one of each, reloads 10 times, and the host holds exactly one set; an open prompt of a stopped plugin is closed `cancelled`.
- **Depends on:** none.
- **Parallel:** with V3.2a and every contract task that does not edit `server/plugins/host/src/actor.rs` in the same week (coordinate with contract A4 and C5 by rebasing).

### V3.2a. Dev folders from config, watch and reload (starts now)

- **Files:** `server/config/src/partial.rs`, `server/h7-server/src/systems/plugins.rs`, `server/plugins/host/src/watch.rs` (new), `docs/plugins/guide/dev-loop.md` (new).
- **Change:** `config.toml [plugins] dev = [paths]` fills the host's existing `dev: Vec<PathBuf>` field (`systems/plugins.rs`, today marked "owner question 12" and never filled), which answers that question. The server watches each dev folder and calls `plugins.reload` 200 ms after the last change. Dev plugins get no secrets, as today. No schema change.
- **Tests:** a file change reloads within 2 s; a broken file logs the coded check error and keeps the old build stopped; config dev folders load at start.
- **Depends on:** none.
- **Parallel:** with V3.1, V4.1 to V4.5, V4.14, and the contract plans. Not with V1.6 or V1.12 (same `partial.rs`): whichever merges second rebases.

### V3.2b. `h7 plugin dev <dir>` (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/service.rs`, `server/h7-server/src/plugin_cmd/mod.rs`, `server/h7-server/src/plugin_cmd/dev.rs` (new), `clients/tui/src/args.ts`, `docs/plugins/guide/dev-loop.md`.
- **Change:** New calls `plugins.dev_add(dir)` and `plugins.dev_remove(dir)` under a scope `plugins:dev` (`grantable = false`, held by the CLI's pairing). `h7 plugin dev <dir>` adds the folder for the server's life, stays attached, and prints per reload: check results, load cause, plugin log lines (through the existing `plugins.log`), faults and refusals. `args.ts` stops refusing the `dev` verb.
- **Tests:** the command adds a folder and a change reloads it; it exits cleanly and removes its folder; a caller without `plugins:dev` is refused.
- **Depends on:** V3.2a, contract C2 (new calls need scopes).
- **Parallel:** with V3.1, Layer 4 registry tasks. Not with other (S) tasks.

### V3.3. `h7 plugin fork`

- **Files:** `server/h7-server/src/plugin_cmd/fork.rs` (new), `server/h7-server/src/plugin_cmd/mod.rs`, `server/plugins/host/src/packages/lockfile.rs`, `docs/plugins/guide/dev-loop.md`.
- **Change:** Copy an installed build to a folder, write `.h7-fork.toml` (name, version, repository), add it with `plugins.dev_add`, stop the installed copy while the fork runs. Removing the fork starts the installed copy again.
- **Tests:** fork, edit, reload; the installed copy is stopped and restarted after; the fork runs with dev origin and asks for grants again.
- **Depends on:** V3.2b.
- **Parallel:** with V3.1, Layer 4 registry tasks. Not with V4.7 or V4.8 (same `lockfile.rs`).

### V3.4. Per-plugin types, editor config, types in releases

- **Files:** `server/plugins/host/src/manifest/types_gen.rs`, `server/h7-server/src/plugin_cmd/types.rs` (new), `server/h7-server/src/plugin_cmd/new.rs`, `server/h7-server/src/plugin_cmd/check.rs`, `.github/workflows/build.yml` (adds `share/h7/types/` to each archive).
- **Change:** `h7 plugin types <dir>` writes `types/plugin.d.luau` (settings, stores, dependency exports, hook verdicts, and the union of declared error codes for `h7:Error`). `check` regenerates it before the type stage. The scaffold writes `.luaurc` and a luau-lsp settings file pointing at the shipped types. Release archives carry `share/h7/types/`.
- **Tests:** generated file golden for a fixture with every part; `check` catches a wrong argument to a dependency export and an undeclared error code; the scaffold passes `check --strict`; the release job lists the types folder.
- **Depends on:** contract C3, C7, V0.9.
- **Parallel:** with V3.5, V3.6, V3.8, V3.9.

### V3.5. `health()` (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/plugin.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/health.rs` (new), `server/plugins/host/src/actor.rs`, `server/plugins/host/src/manifest/check/layout.rs`, `server/h7-server/src/plugin_cmd/health.rs` (new), `server/h7-server/src/plugin_cmd/mod.rs`, `clients/tui/src/args.ts`, `plugins/manager/src/init.luau`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** Optional `src/health.luau` returning items with `Level`, `Text`, `Next?` and `Code?`. A new call `plugin.health()` in `plugin.toml` (spec 23.1: `health()` belongs to `plugin`) runs it; the host calls it after load, on `/plugin`, on `h7 plugin health` and every 10 minutes, with a 1 s deadline (timeout is an `error` item with class `author`). `Plugin` gains `health` (items with `code?` and `class?`) and `health_ms`. The manager shows it. Harness `h:Health()`.
- **Tests:** items reach the node with their class; a timeout is an `author` error item; an item with an undeclared code is refused by check; `h7 plugin health` lists red plugins; the manager row.
- **Depends on:** contract D6, V0.9.
- **Parallel:** with V3.4, V3.6, V3.8, V3.9. Not with other (S) tasks.

### V3.6. Docs from the schema; `llms.txt`

- **Files:** `server/services/gen/src/emit/docs.rs`, `docs/plugins/api/` (regenerated), `docs/plugins/api/hooks.md` (new, generated), `docs/plugins/api/events.md` (new, generated), `devtools/docs/build.py`, `devtools/docs/llms.py` (new), `.github/workflows/site.yml`.
- **Change:** Generated pages for hook points, the event envelope and kinds, interfaces and error classes. `llms.txt` at the docs root lists every plugin page as plain text.
- **Tests:** goldens for one hook page and `llms.txt`; the snippet job (contract C11) runs the new pages' Luau.
- **Depends on:** V1.3, contract C11.
- **Parallel:** with V3.4, V3.5, V3.8, V3.9.

### V3.7. Scaffold by plugin type

- **Files:** `server/h7-server/src/plugin_cmd/new.rs`, `server/h7-server/src/plugin_cmd/templates/{tool,context,policy,panel,theme,command}/` (new), `server/h7-server/tests/it/scaffold.rs` (new).
- **Change:** `h7 plugin new --type tool | context | policy | panel | theme | command`, each with a passing harness spec and the right manifest tables. The `policy` template matches on `ToolKind` and `ToolView`, never a raw tool name.
- **Tests:** each type scaffolds, passes `check --strict` and `test`.
- **Depends on:** V3.4, V2.1, V5.1, V1.4, V1.21.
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
- **Parallel:** with V3.4, V3.6, V3.8. Not with V3.5 (same host `actor.rs`): rebase.

## Layer 4. Ecosystem and registry

### V4.1. Build provenance (starts now)

- **Files:** `.github/workflows/plugins-publish.yml`, `devtools/plugins/sign_plugin.py`, `devtools/registry/build_index.py`, `devtools/registry/test_registry_index.py`.
- **Change:** Each published build gets a GitHub build attestation in the `pack` job. The index records the attestation id and commit per build.
- **Tests:** index test for the new fields; the workflow lints.
- **Depends on:** none.
- **Parallel:** with V4.2, V4.3, V4.4, V4.14, V3.1, V3.2a. Not with V4.5 (same `sign_plugin.py` and `plugins-publish.yml`): rebase.

### V4.2. Scan every version (starts now)

- **Files:** `devtools/registry/scan.py` (new), `devtools/registry/analytics_hosts.txt` (new), `devtools/registry/test_scan.py` (new), `.github/workflows/plugins-publish.yml`, `.github/workflows/plugins.yml`.
- **Change:** Before signing, every build runs: a secret scan, an obfuscation check (long encoded strings, `loadstring`), the analytics host list against `net` hosts, and `plugin check --strict` (once contract C7 lands; until then the existing check). A failure stops that build and records the reason in the index as `scan = "failed: <reason>"`.
- **Tests:** fixture plugins for each failure; a clean fixture passes.
- **Depends on:** none.
- **Parallel:** with V4.3, V4.4, V4.14. Not with V4.1 or V4.5 (same `plugins-publish.yml`): rebase.

### V4.3. Quality ladder (starts now)

- **Files:** `devtools/registry/quality.py` (new), `devtools/registry/build_index.py`, `devtools/registry/test_quality.py` (new), `docs/plugins/guide/quality.md` (new).
- **Change:** Compute bronze, silver or gold per version from checks only: specs present and passing, `src/health.luau` present, typed exports, no scope beyond what static calls need, README and docs present, compat green (once V4.4 runs). Write `tier` into the index.
- **Tests:** fixtures for each tier.
- **Depends on:** none.
- **Parallel:** with V4.2, V4.5, V4.14. Not with V4.1 or V4.4 (same `build_index.py`): rebase.

### V4.4. Compat matrix (starts now)

- **Files:** `.github/workflows/plugins-compat.yml` (new), `devtools/registry/compat.py` (new), `devtools/registry/build_index.py`.
- **Change:** Weekly, run each registry plugin's specs against the last three H7 releases and the current staging build. Write `works_with` per version into the index.
- **Tests:** `compat.py` unit tests on recorded results; a dry run of the workflow on two plugins.
- **Depends on:** none.
- **Parallel:** with V4.2, V4.5, V4.14.

### V4.5. Revocation feed, registry half (starts now)

- **Files:** `devtools/registry/revoke.py` (new), `plugins/revoked.toml` (new, the source list), `devtools/plugins/sign_plugin.py`, `.github/workflows/plugins-publish.yml`, `devtools/registry/test_revoke.py` (new).
- **Change:** `plugins/revoked.toml` lists entries (`name`, `versions`, `floor`, `reason`, `action`, `since`). The publish job turns it into `revoked.json` with a `seq` one higher than the last published feed and an `expires` 7 days out, signs it with the index key, and pushes it next to `marketplace.json`. A scheduled run republishes it every 3 days even with no change, so a current feed never expires.
- **Tests:** a range and floor round-trip; `seq` grows on each publish; `expires` is set; the signature verifies with the published public key; an invalid entry fails the job.
- **Depends on:** none.
- **Parallel:** with V4.3, V4.4, V4.14.

### V4.6. Server reads the revocation feed

- **Files:** `server/plugins/host/src/packages/revoked.rs` (new), `server/plugins/host/src/packages/fetch.rs`, `server/plugins/host/src/packages/keys.rs`, `server/plugins/host/src/host.rs`, `server/h7-server/src/plugin_cmd/health.rs`.
- **Change:** Fetch and verify `revoked.json` at start and every 6 hours. Keep the last accepted feed and its `seq`; refuse a validly signed feed with a lower `seq`. A `disable` entry stops a matching installed plugin, marks it `broken` with the reason and raises `h7/plugin_revoked` (class `policy`) once; a `floor` is offered as an update. `warn` entries show in `/plugin`. Dev plugins are only warned. A bad signature is ignored and reported by `h7 plugin health`. A feed past `expires` stays in force and is reported as stale.
- **Tests:** disable, warn, floor, dev origin, bad signature, a lower `seq` is refused, an expired feed is reported, offline (the last good feed is kept).
- **Depends on:** V4.5, contract C6b, V3.5 (`plugin_cmd/health.rs`).
- **Parallel:** with V4.9, V4.10.

### V4.7. Pin and unpin; lock format 3 (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/packages/lockfile.rs`, `server/plugins/host/src/packages/install.rs`, `server/h7-server/src/plugin_cmd/mod.rs`, `plugins/manager/src/init.luau`.
- **Change:** Lock version 3: `pinned = "<version>"` instead of a bool, and `pinned` leaves `OF_THE_FILES`, so replacing files keeps it. A version 2 lock upgrades `pinned = true` to the installed version. `plugins.pin(name, version?)` and `plugins.unpin(name)` write it. `h7 plugin pin|unpin` and the manager call them. `update` skips pinned entries.
- **Tests:** pin, update skips, unpin, update moves; the lock round trip keeps the field; a file replace keeps the pin; a version 2 lock with `pinned = true` upgrades to the installed version.
- **Depends on:** contract C5.
- **Parallel:** with V4.6, V4.9 (non-schema). Not with other (S) tasks.

### V4.8. Kept builds, rollback, automatic rollback (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/packages/install.rs`, `server/plugins/host/src/packages/resolve.rs`, `server/plugins/host/src/packages/lockfile.rs`, `server/plugins/host/src/packages/builds.rs` (new), `server/plugins/host/src/health.rs`, `server/plugins/host/src/actor.rs`, `server/h7-server/src/plugin_cmd/mod.rs`.
- **Change:** Keep the last three builds per plugin under `<home>/plugins/.builds/<name>/<sha256>/`. New call `plugins.rollback(name)` moves to the previous build; the resolver goes older only through rollback or `install name@version`. A new version that fails to load, times out on `health()`, or reports an `error` item of class `author` or `h7` within 10 minutes of the update, rolls back once with `h7/plugin_rolled_back` (class `author`). Other `error` items never roll back. A second failure of the same version pins the old version (`pinned = "<old>"`), and the pin survives the rollback's file replace.
- **Tests:** rollback by hand; automatic on load failure; automatic on an `author` class red item; no rollback on an `environment` class red item; second failure pins and the pin survives; old builds pruned past three.
- **Depends on:** V4.7, V3.5.
- **Parallel:** with V4.6, V4.9. Not with other (S) tasks.

### V4.9. Grant diff on update

- **Files:** `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/packages/install.rs`, `server/plugins/host/src/grant_diff.rs` (new), `server/plugins/host/src/consent.rs`, `devtools/registry/gates.py`.
- **Change:** `GrantDiff` from `catalog::uses` on the installed and new manifests (spec 17.2). No sensitive addition: install with no prompt and list changes in the update notice. Sensitive additions (hook scopes included): prompt with only the additions, in scope `doc` words. Removed items are listed. The registry gate computes the same diff from `grants.json` and requires the implied version bump.
- **Tests:** table tests per diff field; a host-only addition prompts; adding `[hooks.tool_check]` prompts; a removed scope does not; the registry gate on fixtures.
- **Depends on:** contract C5.
- **Parallel:** with V4.6, V4.7. Not with V4.8 (same `install.rs`): rebase.

### V4.10. Trust card (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/trust_card.rs` (new), `server/plugins/host/src/packages/index.rs`, `devtools/registry/build_index.py`, `sdk/ts/src/model/trust.ts` (new), `clients/tui/src/ui/trust.ts` (new), `plugins/manager/src/init.luau`, `site/plugins.js`.
- **Change:** `plugins.TrustCard` built by the host from manifest, grant, `GrantDiff` and index entry (spec 17.3). `build_index.py` writes the same card into `marketplace.json`, next to the `trust` field contract C6 adds; the site shows it. Install, update and the manager show it. Every badge comes from a check.
- **Tests:** a card golden for a sandboxed plugin, a plugin with an ACP preset, a plugin holding `hooks:check`, and a plugin with a diff; SDK model test; the site renders a fixture card.
- **Depends on:** V4.9, V4.1, V4.2, V4.3, contract B2b, C6.
- **Parallel:** with V4.6 (non-schema). Not with other (S) tasks.

### V4.11a. Agent plugin tools on the MCP endpoint

- **Files:** `server/h7-server/src/mcp/core_tools.rs` (new), `server/h7-server/src/mcp/server.rs`, `server/h7-server/tests/it/core_tools.rs` (new).
- **Change:** Core tools `h7.plugin_new`, `h7.plugin_check`, `h7.plugin_test` and `h7.plugin_dry_run` on the MCP endpoint and in the `api` native tool list, each through the approval gate. `plugin_new` scaffolds into `<home>/plugins/dev/agent/<name>/`.
- **Tests:** on a fake backend: scaffold, check with coded results, test, dry run with a trace; each call passes the gate once.
- **Depends on:** V2.2, V2.3, V3.2a, V3.9.
- **Parallel:** with V4.6, V4.9, V4.12.

### V4.11b. Agent install request and probation (S)

- **Files:** `server/services/schema/plugins.toml` (`Trust.agent`), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/h7-server/src/mcp/core_tools.rs`, `server/plugins/host/src/probation.rs` (new), `server/plugins/host/src/consent.rs`, `server/plugins/host/src/actor.rs`, `sdk/ts/src/model/trust.ts`, `clients/tui/src/ui/trust.ts`, `docs/guide/agent-plugins.md` (new).
- **Change:** Core tool `h7.plugin_request_install`. The request is an `ask` drawn by the server with the trust card, source view, per-scope switches (sensitive scopes, all hook scopes, `exec`, `net`, outside-sandbox start off) and the dry-run trace. Installed with `trust = agent`, dev origin. Every agent edit to an agent-written plugin leaves the running build as it was and needs a new install request with the code diff, the `GrantDiff` and a new dry-run trace, whether or not the grant grows. "Keep" in `/plugin` ends probation and only makes the dry run optional in later requests; approval is always needed. Edits the person makes by hand reload as for any dev plugin. A notice entry in the thread records each install.
- **Tests:** end to end on a fake backend: request, a window answers, install with only the switched-on scopes; an agent edit with no grant change does not reload and asks with the code diff and a trace; the same after "keep", without the trace run first; a hand edit reloads; no agent tool can answer the prompt; the label shows in the card.
- **Depends on:** V4.11a, V4.10.
- **Parallel:** with V4.12. Not with other (S) tasks.

### V4.12. Team packs

- **Files:** `server/plugins/host/src/packs.rs` (new), `server/plugins/host/src/folders.rs`, `server/threads/src/approval/rules.rs`, `sdk/ts/src/model/pack.ts`, `clients/tui/src/ui/pack.ts`, `docs/guide/team-packs.md` (new).
- **Change:** `.h7/plugins.lock` (plugins, versions, hashes) and the folder's `.h7/config.toml` approval rules (deny and ask only, in the kind form of V1.21). On thread open, an unaccepted pack sends `open { kind = pack }` to the caller with each plugin's trust card, each setting and each rule. The person accepts all, some or none; accepted plugins install through the normal path. Accepted rules load as folder `ApprovalRules` and run with the other rules before the plugin chain; there is no policy tier. Acceptance by hash of the gated tables and the lock in `<home>/trusted-folders.toml`; a changed pack shows only the change. Nothing installs without an answer.
- **Tests:** a pack offers, partial accept installs only the chosen; a changed lock re-asks with the diff; an allow rule in a pack is refused; a pack deny rule denies the same call on Claude and Codex fixtures; a pack rule does nothing before acceptance.
- **Depends on:** V1.13, V1.21, V4.7, V4.10.
- **Parallel:** with V4.6, V4.8, V4.11a, V4.11b, V4.13.

### V4.13. Plugin reports, client side (S)

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/plugins/host/src/reports.rs` (new), `server/plugins/host/src/service.rs`, `server/plugins/host/src/books.rs`, `plugins/telemetry/plugin.toml`, `plugins/telemetry/src/init.luau`, `plugins/telemetry/tests/reports.spec.luau` (new), `docs/guide/privacy.md`.
- **Change:** New call `plugins.reports() -> ReportBatch` under a scope `plugins:reports` (sensitive, consent first use, `level = "internal"`, `internal_for = ["telemetry"]`). The setting `telemetry/plugin_reports`, off by default, asked once by the `telemetry` plugin. When on, the host builds one batch per day for registry-listed plugins only (dev, fork, agent-written and path installs never): counts of `author` and `h7` codes per plugin and version, stack frames as plugin-relative `file:line` and function names, refusal counts by tool, health error rate, hook fault counts by point, H7 version, OS. Redaction then drops every free-text field. The `telemetry` plugin reads the batch through the call and sends it to `/api/plugin-reports`. `docs/guide/privacy.md` lists every field.
- **Tests:** a batch golden from a fixture book; a dev and an agent-written plugin never appear; no message, path, setting value or thread id in any batch (property test over random fault text); nothing is built when the setting is off; another plugin cannot call `plugins.reports`.
- **Depends on:** V0.2e, V0.5, V3.5, V4.14 (endpoint shape).
- **Parallel:** with V4.6, V4.9, V4.11a, V4.12. Not with other (S) tasks.

### V4.14. Collector and author dashboard (starts now)

- **Files:** `site/api/plugin-reports.mjs` (new), `site/api/_lib/plugin_reports.mjs` (new), `site/api/README.md`, `site/plugins.js`, `site/api/test/plugin_reports.test.mjs` (new).
- **Change:** `POST /api/plugin-reports` accepts the batch format of spec 17.6 (schema 1, at most 64 KB). It refuses a plugin name the signed registry index does not list. It accepts one batch per install per day, by the pattern `site/api/_lib/tokens.mjs` uses: a hash of the install id kept for 24 hours in an expiring key, never in the aggregates. It adds daily aggregates per plugin and version to the Upstash store used by `/api/tokens`, and keeps 90 days. `GET /api/plugin-reports/<name>` returns the aggregates. The plugins page shows a health tab per plugin. No install id, IP or user agent is stored. The owner approved the 24 hour hash (spec 4.6, Q1).
- **Tests:** accepts a valid batch; refuses each malformed one with the right status; refuses an unlisted plugin; aggregates add; the rate limit, and the hash key expires; the GET shape.
- **Depends on:** none (the format is in the spec).
- **Parallel:** with V4.1 to V4.5, V3.1, V3.2a.

## Layer 5. Services

The five services of spec 23. Hooks is already planned in Layer 0 and Layer 1 (V0.4, V1.1 to V1.7, V1.21) and gets no new task. The other four follow. Every new code is declared with `class` and `retry` (V0.1).

### V5.1. Context service and providers (S)

- **Files:** `server/services/schema/context.toml` (new), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/context/Cargo.toml` (new), `server/services/impl/context/src/lib.rs` (new), `Cargo.toml`, `server/h7-server/src/systems/services.rs`, `server/plugins/runtime/src/context.rs` (new), `server/plugins/runtime/src/lib.rs`, `server/plugins/host/src/context.rs` (new), `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/code.rs`, `server/plugins/runtime/src/rt/lazy.rs`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `context.sources`, `context.search`, `context.fetch`, their types, scopes `provide` and `read`, and errors (spec 23.3). Manifest `[context.<source>]` with `doc`, `model_doc` and `kinds`; `catalog::uses` grants `context:provide` from it. `Context:Provide(source, handlers)` returns a handle; the host keeps sources per plugin and runs `Search` and `Fetch` as tasks in the provider under the deadlines. Each declaration is a derived trigger `context:<source>`. `check` matches `Provide` calls and declarations both ways and refuses kind `skill`. Drivers `h:Search` and `h:Fetch`.
- **Tests:** two providers listed together; search and fetch; deadlines; a fault gives an empty list and counts as `author`; an item cut at 64 KB says `truncated`; a lazy provider wakes on the first search; each check refusal.
- **Depends on:** contract C3, C4, C7; V0.1; after V1.2 (same `v3.rs`, `catalog.rs`, `check/code.rs`).
- **Parallel:** with non-schema tasks that do not edit those files. Not with other (S) tasks.

### V5.2. `@` sources in the composer

- **Files:** `sdk/ts/src/client/context.ts` (new), `sdk/ts/src/model/compose.ts` (new), `clients/tui/src/input/composer.ts`, `clients/tui/src/ui/chips.ts`, `clients/tui/parity.toml`.
- **Change:** The composer completes `@source:` from `context.sources` and `context.search`; picking calls `context.fetch` and attaches the item through `thread.attach_context`.
- **Tests:** SDK tests for completion and attach; the TUI completes `@tickets:` against a fixture provider; a conformance scenario; the ledger names it.
- **Depends on:** V5.1, V1.9b.
- **Parallel:** with V5.3, V5.4 and every other Layer 5 task. Not with V1.11 (same `composer.ts`): rebase.

### V5.3. The agent pulls context

- **Files:** `server/h7-server/src/mcp/context_tools.rs` (new), `server/h7-server/src/mcp/server.rs`, `server/backends/api/src/engine.rs`, `server/threads/src/context.rs`, `server/h7-server/tests/it/context_tools.rs` (new).
- **Change:** Core tools `h7.context_sources`, `h7.context_search` and `h7.context_fetch` on the MCP endpoint and in the `api` native list, each a `look` tool through the approval gate. Tool descriptions carry each source's `model_doc`. The per-turn cap (16 items, 256 KB, setting `context/max_per_turn`) fails `h7/context_turn_cap`. Fetched text is logged with `taint = plugin:<name>`.
- **Tests:** a fake backend session pulls through the MCP endpoint and the `api` engine; the gate sees each call once; the cap; the taint mark; a backend swap keeps the tools.
- **Depends on:** V5.1, V2.2, V2.3.
- **Parallel:** with V5.2, V5.4 and every other Layer 5 task. Not with V4.11a (same `mcp/server.rs`): rebase.

### V5.4. `git` as the first provider

- **Files:** `plugins/git/plugin.toml`, `plugins/git/src/init.luau`, `plugins/git/src/context.luau` (new), `plugins/git/tests/context.spec.luau` (new).
- **Change:** `[context.diff]` (the current diff, staged and unstaged) and `[context.branch]`. The push chip stays.
- **Tests:** harness spec for both with `h:Search` and `h:Fetch`; `check --strict`.
- **Depends on:** V5.1.
- **Parallel:** with every Layer 5 task.

### V5.5. Models service (S)

- **Files:** `server/services/schema/models.toml` (new), `server/services/schema/usage.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/models/Cargo.toml` (new), `server/services/impl/models/src/lib.rs` (new), `Cargo.toml`, `server/h7-server/src/systems/services.rs`, `server/h7-server/src/systems/helpers.rs`, `server/backends/contract/src/manifest.rs` (the `[helper]` table), `server/backends/claude/backend.toml`, `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `models.complete`, `models.allowance`, their types, scope `complete` (sensitive, consent install, `tokens = true`) and errors (spec 23.4). The service reads the thread's current selection from the catalog at call time (or the default selection), maps `size` through `[helper] small`, and runs the existing helper queue. Claude is the first backend: it has `HelperCli` today. `[models]` with `why` and `daily_tokens` grants the scope; the daily cap per plugin and the setting `models/daily_tokens`; one call in flight per plugin; refused inside a hook handler. `usage.plugin_called` gains `thread?` and `purpose?`. Driver `h:ModelAnswers`.
- **Tests:** a fake `HelperCli`; the selection read at call time follows a swap; cap and allowance; the usage row; the hook refusal; a plugin without `[models]` is refused with the scope named; `h:ModelAnswers` scripts answers.
- **Depends on:** contract C3, B4, B6; V0.1; V1.3 (the hook handler check). After V5.1 (same `catalog.rs` and `v3.rs`).
- **Parallel:** with non-schema tasks that do not edit those files. Not with other (S) tasks, or with V2.3 or V2.8 (same `contract/src/manifest.rs`).

### V5.6. Headless helpers for Codex and `api`

- **Files:** `server/backends/codex/src/helper.rs` (new), `server/backends/codex/backend.toml`, `server/backends/api/src/helper.rs` (new), `server/backends/api/backend.toml`, `server/backends/acp/backend.toml`, `server/backends/codex/tests/it/helper.rs` (new), `server/backends/api/tests/it/helper.rs` (new).
- **Change:** `HelperCli` for Codex (`codex exec`, no tools, nothing saved) and a direct request for `api`. ACP declares `[helper] supported = false`. Every spawn uses the existing launch path, so no console window opens.
- **Tests:** recorded fixtures per backend; an ACP thread gets `h7/models_unavailable`; the process tree is stopped on timeout.
- **Depends on:** V5.5.
- **Parallel:** with V5.7 and every Layer 5 task that does not edit a `backend.toml`. Not with V1.5a or V2.3 (same `backend.toml` files): rebase.

### V5.7. Default plugins move to Models (S)

- **Files:** `server/services/schema/backends.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `plugins/autotitle/plugin.toml`, `plugins/autotitle/src/init.luau`, `plugins/autotitle/tests/models.spec.luau` (new), `plugins/dispatch/plugin.toml`, `plugins/dispatch/src/file.luau`, `plugins/dispatch/tests/models.spec.luau` (new).
- **Change:** `autotitle` and `dispatch` call `Models:Complete` with `thread` and a `purpose`, and declare `[models]`. `backends.complete` becomes `level = "internal"`, for the server's own helpers.
- **Tests:** harness specs with `h:ModelAnswers`; `check --strict`; a plugin that calls `backends.complete` is refused by `check`.
- **Depends on:** V5.5, V0.5, V3.8.
- **Parallel:** with V5.6. Not with other (S) tasks.

### V5.8. Schedule service (S)

- **Files:** `server/services/schema/schedule.toml` (new), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/schedule/Cargo.toml` (new), `server/services/impl/schedule/src/lib.rs` (new), `server/services/impl/schedule/src/store.rs` (new), `server/services/impl/schedule/src/clock.rs` (new), `server/services/impl/schedule/tests/it/main.rs` (new), `Cargo.toml`, `server/h7-server/src/systems/services.rs`.
- **Change:** `schedule.set`, `cancel`, `list`, the `fired` event, scope `jobs` and errors (spec 23.5). Jobs are a log per plugin, folded at start. A clock trait drives firing, with jitter, catch-up and no overlap, under the limits. Jobs of a stopped, disabled or revoked plugin are kept and do not fire; uninstall deletes them.
- **Tests:** a fake clock; a job fires after a restart from the log; catch-up `once` and `skip`; overlap skips; jitter bounds; each limit; a revoked plugin's job does not fire.
- **Depends on:** contract C3; V0.1.
- **Parallel:** with non-schema tasks. Not with other (S) tasks.

### V5.9. Schedule in plugins

- **Files:** `server/plugins/runtime/src/schedule.rs` (new), `server/plugins/runtime/src/lib.rs`, `server/plugins/host/src/schedule.rs` (new), `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/code.rs`, `server/plugins/runtime/src/rt/lazy.rs`, `server/plugins/runtime/src/ui/intent.rs` (from contract A4), `server/threads/src/calls.rs`, `plugins/manager/src/init.luau`, `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`.
- **Change:** `Schedule:Set`, `Cancel`, `List` and `On`. `[schedule.<name>]` with `why` grants `schedule:jobs`; only declared names may be set; each is a derived trigger. A run has caller kind `schedule`, a 30 s handler deadline, and is refused asks, turns and sends with `h7/schedule_no_person`. The manager shows next and last run. The trust card line for jobs is added by whichever of V4.10 and V5.9 lands second. Driver `h:Advance(ms)`.
- **Tests:** a firing wakes a lazy plugin and runs its handler; an undeclared name is refused; an ask and a send from a run are refused; the deadline; on stop the handle goes and the job stays; `h:Advance`.
- **Depends on:** V5.8, contract A4, C4; after V1.2 (same `v3.rs`).
- **Parallel:** with V5.6, V5.10, V5.11. Not with V5.1 or V5.5 (same `v3.rs` and `catalog.rs`): rebase.

### V5.10. Editor service; intents 1.2.0 (S)

- **Files:** `server/services/schema/editor.toml` (new), `server/services/schema/intents.toml` (from contract A1), `server/services/schema/fields.lock`, `sdk/ts/src/gen/*`, `server/services/impl/editor/Cargo.toml` (new), `server/services/impl/editor/src/lib.rs` (new), `server/services/impl/editor/tests/it/main.rs` (new), `Cargo.toml`, `server/h7-server/src/systems/services.rs`, `server/services/impl/catalog/src/book.rs` (settings `editor/command`, `editor/diff_command`).
- **Change:** `editor.open`, `editor.diff`, scope `open` and errors (spec 23.6). Intents 1.2.0: `ViewKind` gains `editor` and `diff`, `View` gains `path?`, `line?`, `column?`, `diff?`, and declines gain `not_local` and `no_editor` (spec X17). The service checks the path, computes the diff through `git`, refuses a caller that is not a window or a key, rate-limits per window, sends the intent to the caller's window and returns its outcome.
- **Tests:** a path inside and outside every workspace; the caller rule; the rate limit; the intent shape; the diff caps.
- **Depends on:** V1.9a (same `intents.toml`), contract A1, A4.
- **Parallel:** with non-schema tasks. Not with other (S) tasks.

### V5.11. Editor in the SDK and TUI

- **Files:** `sdk/ts/src/client/editor.ts` (new), `sdk/ts/src/client/intents.ts` (from contract A8), `sdk/ts/conformance/editor/` (new scenarios), `clients/tui/src/ui/diff.ts` (new), `clients/tui/src/ui/surfaces.ts`, `clients/tui/parity.toml`.
- **Change:** The SDK builds the command from `editor/command`, then `$VISUAL`, then `$EDITOR`, quoting `{path}`, `{line}` and `{column}` per platform. GUI editors start detached with no console window; a terminal editor suspends the TUI. Diffs go to temp files for `editor/diff_command`, else to the TUI's own diff view. A remote window declines `editor` with `not_local` and shows diffs itself.
- **Tests:** command building on Linux and Windows; conformance scenarios done and declined; a TUI diff view snapshot.
- **Depends on:** V5.10, contract A8.
- **Parallel:** with every Layer 5 task. Not with V1.18 (same `intents.ts`): rebase.

## What starts when

| When | Tasks |
|---|---|
| Now | V3.1, V3.2a, V4.1, V4.2, V4.3, V4.4, V4.5, V4.14 |
| After contract (b) B3 | V0.6 |
| After contract (c) C3 and (d) D4 | V0.1, then V0.2a to V0.2d, V0.4, V0.5, then V0.2e |
| After contract (d) D10 and (b) B8, and V0.2a to V0.2d | V0.3 |
| After contract (c) C8, C10 | V0.7, V0.8 |
| After V0.3, V0.7 and contract (a) A4 | V0.9 |
| After contract (c) C2 | V3.2b, then V3.3 |
| After Layer 0 and the contract part each names | Layer 1 |
| After the Layer 1 tasks each names | Layer 2, the rest of Layer 3, the rest of Layer 4 |
| After the tasks each names | Layer 5 (V5.1 to V5.11) |

## Out of this plan

Bridge plugins (not in scope). The import bridge and away mode (undecided; spec 18 leaves their seams and V0.7 reserves their keys). Row renderers, thread-attached plugin state, orchestration, cost per plugin, playground, replays, install links, jam, wanted board, `@plugins` tool, staged rollout, graduation (spec 18.4). The Code and Review services (spec 23.7).
