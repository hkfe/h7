# H7 0.6 contract plan (d): silent failures

**Goal:** Every failure reaches the person who can fix it, once. Plugin output and errors land in the plugin log. Ports never fake success. `h7 debug` decodes what 0.6 sends and keeps 10 minutes of history. Builds say `0.6.0-dev` with their commit. Names have owners.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 8. Where this plan and the spec disagree, the spec wins.

**Fixes:** D3, E1, E2, E3, E4, E6, E7 (runtime half), E9, E10, F1, F2 (collisions).

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`. A task that edits `server/services/schema/` lists `fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another schema task. Every field added to an existing message is `T?`, a list or a map (spec 5.2).

**Depends on:** plan (c) merged, except D1.

## Order

```
starts at once:  D1
after (c):       { D2, D3, D4, D6, D7, D8 } -> D5 -> D9 -> D10 -> D11 -> { D12, D13 }
```

D1 starts now, because decision 8 says "now". D2, D3 and D4 have no code dependency on plans (a) to (c), so starting them early would save time; each needs the owner's approval first (decision 14). Without it they start after (c). D2, D3, D4, D6, D7 and D8 run in parallel (D6 is the only schema task among them). D5 builds on D3's redaction. D9 and D10 both change the schema, so they run one after the other. D12 and D13 run in parallel.

## Tasks

### D1. Version `0.6.0-dev`, commit and channel in `--version` (starts at once)

- **Files:** `Cargo.toml`, `clients/tui/package.json`, `sdk/ts/package.json`, `sdk/ts/src/client/client.ts`, `server/h7-server/build.rs`, `server/h7-server/src/main.rs`, `server/h7-server/src/systems/plugins.rs`, `server/h7-server/src/bug.rs`, `.github/workflows/build.yml`, `devtools/version_lint.py` (new), `.github/workflows/ci.yml`.
- **Changes:** Set every version source except `clients/desktop` to `0.6.0-dev`; `SDK_VERSION` reads `package.json`. `build.rs` embeds `H7_COMMIT` and `H7_CHANNEL` from CI env with `git rev-parse --short HEAD` as fallback; CI stops forcing the bare base. `--version` prints `h7 0.6.0-dev (1a2b3c4, nightly)`. `channel()` reads `H7_CHANNEL`. `version_lint.py` fails CI when sources disagree (the desktop file is checked once the desktop proposal lands). Plugin `[h7] min` checks keep working on the prerelease build only after plan (c) C8 moves them to `cmp_release`; until then the default plugins keep their current `min`.
- **Tests:** a unit test for the version string format; the lint on a fixture with a mismatch.
- **Parallel:** none.

### D2. Debugging docs and the right log path

- **Files:** `docs/guide/debugging.md` (new), `docs/guide/troubleshooting.md`, `docs/plugins/guide/first-plugin.md`.
- **Changes:** One page of symptom-to-command recipes: `/plugin log`, `h7 debug --kind plugin`, `h7 debug --since`, `h7 bug`, reading refusal notices. Fix the log path to `~/.h7/logs/server.log`. Link from troubleshooting and the plugin guide. Commands that land later in this plan are marked with the version they need.
- **Tests:** the docs link checker in CI.
- **Parallel:** with D3, D4, D6, D7, D8.

### D3. Plugin `print`, `warn` and `Log` to the plugin log, redacted from the start

- **Files:** `server/plugins/runtime/src/stdlib.rs` (where the runtime sets its globals), `server/plugins/runtime/src/log.rs` (new), `server/plugins/runtime/types/Global.d.luau`, `server/plugins/host/src/books.rs`, `server/plugins/host/src/redact.rs` (new), `server/services/impl/secrets/src/redact.rs`.
- **Changes:** Override `print` (info) and `warn` (warn) to write plugin log lines; add the local `Log` service with `Info`, `Warn`, `Error`. Its types come from the `Log.d.luau` that plan (c) C2 generates from `local/log.toml`; this task writes no hand-made `Log.d.luau`. Cap 2 KB per line and 200 lines a minute, then one "dropped N lines" line. Before a line is stored, it passes through redaction: every known vault value (through `secrets:redact`) and every `SECRET_FIELDS` value become `[secret]`. No line is stored unredacted at any point (decision 11).
- **Tests:** `print` reaches `plugins.log`; a vault value printed by a plugin is stored as `[secret]`; the rate cap and dropped-line count; `Log:Error` level.
- **Parallel:** with D2, D4, D6, D7, D8.

### D4. `h7 explain` and a generated code reference

- **Replaced:** by the error codes plan (`2026-12-30-error-codes.md`): E-3 generates the code tables, E-4 the reference page `docs/errors.md` and E-5 `h7 explain`. Do not build D4; what follows is kept for its history.
- **Files:** `server/services/gen/src/emit/docs.rs`, `server/errors/src/registry.rs`, `server/h7-server/src/explain.rs` (new), `server/h7-server/src/main.rs`, `docs/errors.md` (generated).
- **Changes:** Generate `docs/errors.md` covering both `h7/<name>` and the miette `h7::services::...` codes, each with message, next step and doc. `h7 explain <code>` prints the same from `ErrorSpec`, offline.
- **Tests:** `h7 explain h7/plugin_stopped` output; unknown code gives a coded error; golden doc.
- **Parallel:** with D2, D3, D6, D7, D8.

### D5. Full errors in the plugin log

- **Files:** `server/plugins/runtime/src/faults.rs`, `server/plugins/host/src/books.rs`.
- **Changes:** The fault book keeps the full error text and Luau traceback. Raised errors, refused calls and unhandled failed calls all write a plugin log line through D3's redaction. `/plugin log` shows full text by default.
- **Tests:** a raised error with its message and traceback in the log; a vault value in an error message is redacted; a refused call is logged once.
- **Parallel:** none (after D3).

### D6. Loud-once refusals

- **Files:** `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/plugins/host/src/books.rs`, `server/h7-server/src/node.rs`, `server/errors/src/registry.rs`, `plugins/manager/src/init.luau`, `server/commands/src/builtin.rs`.
- **Changes:** `PluginInfo` and the `Plugin` node gain `refusals = list<Refusal>` (`tool`, `code`, `count`, `scope_hint`, `first_ms`, `last_ms`). The book counts by `(plugin, tool)`. Raise `h7/plugin_refused` once per plugin, tool and plugin version, with an author next step (the scope to add, from `GRANTS`) and a user next step. `server.log` gets the first refusal in full, then a summary line per `(plugin, tool)` every 5 minutes while the count grows. `/plugin` and the manager show the rows.
- **Error codes note (error codes plan E-2):** `h7/plugin_refused` is declared in the schema, not in `server/errors/src/registry.rs` (its `BUILTIN` is generated now): an `[errors.plugin_refused]` entry in `server/services/schema/errors/plugin.toml` with the class keys of error codes spec 18.3 (`grant`, `warn`, `author`, `no`), a `title`, a `doc`, the person's `next` and the author's `fix`; then `--write-lock` and the `regen` label.
- **Tests:** 300 refusals give one notice, one full log line, and a count of 300; a new plugin version raises the notice again; `scope_hint` names the right scope.
- **Parallel:** with D2, D3, D4, D7, D8.

### D7. Declared versus registered handlers at runtime

- **Files:** `server/plugins/host/src/host.rs`, `server/commands/src/plugin_command.rs`, `server/errors/src/registry.rs`.
- **Changes:** After load, compare declared commands and keys with registered handlers. A declared name with no handler, or a handler with no declaration, raises `h7/plugin_command_unhandled` once (plugin log, notice, `/plugin`). The code is already declared in `plugin.toml` by plan (a) A1. Running a declared command with no handler returns that code to the caller, replacing "did not answer".
- **Error codes note (error codes plan E-2):** `h7/plugin_command_unhandled` keeps the class keys of error codes spec 18.3 (`plugin`, `error`, `author`, `no`) it has in `plugin.toml`; `server/errors/src/registry.rs` gets no hand entry, since its `BUILTIN` is generated from the schema.
- **Tests:** each mismatch direction; the caller sees the code.
- **Parallel:** with D2, D3, D4, D6, D8.

### D8. Namespaced setting ids and config migration

- **Files:** `server/services/impl/catalog/src/book.rs`, `server/services/impl/catalog/src/service.rs`, `server/config/src/migrate.rs` (new or extended), `server/plugins/runtime/src/settings.rs`, `sdk/ts/src/client/catalog.ts`.
- **Changes:** Catalog setting ids become `<source>/<key>` for plugin settings in the merge, `catalog.set`, `Selection.options` and config files. Luau `Settings:Get("model")` keeps the local key. On first start, migrate `[plugins.<name>] model = ...` to the namespaced id and log what moved. `merged_settings` stops being first-wins. No schema change.
- **Tests:** `autotitle/model`, `dispatch/model`, `worktrees/model` all listed; `catalog.set("dispatch/model")` writes dispatch's file; config migration round trip.
- **Parallel:** with D2, D3, D4, D6, D7.

### D9. Loud name collisions

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/services/impl/catalog/src/book.rs`, `server/plugins/host/src/manifest/check/strict.rs`, `server/errors/src/registry.rs`, `plugins/manager/src/init.luau`.
- **Changes:** `catalog/main` gains `conflicts = list<Conflict>` (`name`, `kind` command or setting or action or key, `winner`, `losers`). Any collision left after the plan (b) precedence is listed, raised once as `h7/name_collision`, and shown in `/plugin`. `plugin check --strict` checks names against built-ins, `CLIENT_COMMANDS` and every registry plugin.
- **Tests:** two plugins with one command name give one conflict row and one notice; check flags a plugin command named `clear`.
- **Parallel:** none (schema; before D10).

### D10. Ports never fake success; one warnings sink; `diagnostics.report`

- **Files:** `sdk/ts/src/client/client.ts`, `sdk/ts/src/client/ui.ts`, `sdk/ts/src/client/warnings.ts`, `clients/tui/src/connection/sdk/ports.ts`, `server/services/schema/diagnostics.toml` (new), `server/services/schema/threads.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/gateway/src/session.rs`, `server/plugins/host/src/books.rs`, `server/services/impl/threads/src/lib.rs`.
- **Changes:** Every port passes the server's answer through or throws `h7/unsupported`: `send` returns `{ seq, queued }`, `approve` keeps `always` and scope, `seen` and `detach` call the server, `env` and `media_type` are forwarded. Every decode site reports to `Warnings` with code, address and plugin. New remote `diagnostics.report` (client-to-server, `20/s`) writes a client's rejection of plugin output to that plugin's log. `threads.list` returns summary fields (title, state, updated, cwd, pinned, preview), each optional, so no client reads logs to list chats; an older server leaves them unset and the SDK falls back to what it reads today.
- **Tests:** a port test per method on `FakeGateway`; a refused UI tree reaches the plugin log through `diagnostics.report`; `threads.list` fields.
- **Parallel:** none (after D9).

### D11. `h7 debug`: typed chunks, readable payloads, the attach stream, internal traffic, correlation

- **Files:** `server/h7-server/src/systems/debug.rs`, `server/h7-server/src/wiredump.rs`, `server/gateway/src/session.rs`, `server/kernel/src/router.rs`, `server/kernel/src/envelope.rs`, `server/plugins/host/src/ui.rs`.
- **Changes:** Each gateway stream records its kind and pattern; the tap reads it so mid-stream chunks decode. `wiredump.rs` stops hiding the whole attach stream (`GRANT_CALLS`): it redacts only `AttachInfo.grant` and prints every other item, so intents and `failure` items show. Props print by name through `DESCRIPTORS`; plugin UI trees print decoded; redaction by `SECRET_FIELDS`. Tap the kernel router so plugin-to-service calls show under `--kind plugin`. The envelope already has `cause` (`server/kernel/src/envelope.rs`): set it from the client request and carry it through gateway, service, plugin and backend into `LogEntry.cause`; add `h7 debug --cause <id>`. Keep `client_version` from attach and print it.
- **Tests:** a tap opened mid-stream decodes a tree batch; an attach stream prints its intents and failures with the grant shown as `[secret]`; a plugin call and its refusal show; one request's cause id appears at every hop in a recorded run.
- **Parallel:** none.

### D12. Replay ring and `h7 bug`

- **Files:** `server/h7-server/src/systems/debug.rs`, `server/h7-server/src/debug_ring.rs` (new), `server/h7-server/src/bug.rs`, `server/services/schema/debug.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated).
- **Changes:** An in-memory ring of redacted debug records, 10 minutes, capped at 64 MB, on by default. `debug.since` call and `h7 debug --since <duration>`, which also says how far back the ring holds. `h7 bug` asks the live server when reachable and asks "Attach the last 10 minutes of debug records (redacted)? [y/N]" before attaching; no is the default.
- **Tests:** ring drops records older than 10 minutes on a test clock; the byte cap wins; `h7 bug` without consent attaches nothing.
- **Parallel:** with D13.

### D13. Debugging docs final pass

- **Files:** `docs/guide/debugging.md`, `docs/plugins/guide/first-plugin.md`.
- **Changes:** Remove the "needs version" marks from D2 now that `--since`, `--cause`, refusal rows and `h7 explain` (error codes plan E-5) exist; add a recipe for "my plugin's command does nothing" (refusal rows, `/plugin log`, `h7 debug --kind plugin --since 5m`).
- **Tests:** the docs link checker.
- **Parallel:** with D12.
