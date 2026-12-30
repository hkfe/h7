# H7 0.6 contract plan (c): schema-owned scopes; check = start = test

**Goal:** Scopes, sensitivity and consent live in the service schema. One generated table and one grant calculator serve `plugin check`, `plugin start` and `plugin test`. Grants are default-deny. `PLUGIN_API` is 3.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 7, and 9.1 to 9.3. Where this plan and the spec disagree, the spec wins.

**Fixes:** A1, A2, A4, A5, A9 (shared half), B7 (registry half), C5, D1, D4, D5, E5, E7 (static half).

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`.

**Depends on:** plan (b) merged. C1 and C2 may start while (b) runs, since they touch only the schema `[scopes]` sections and the generator; they merge after (b).

## Order

```
C1 -> C2 -> C3 -> { C4, C5, C6 } -> C7 -> C8 -> { C9, C10, C11 } -> C12
```

C4, C5 and C6 run in parallel. C9, C10 and C11 run in parallel.

## Tasks

### C1. Generator: `[scopes]`, `[params]`, call `status`, local services

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/load.rs`, `server/services/gen/src/validate.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Changes:** Parse `[scopes.<name>]` (`doc`, `basic`, `implies`, `grantable`, `sensitive`, `consent`, `eager`, `tiers`), `[params.<name>]` (`kind`, `required`, `values`, `token_tiers`), call `status = "served" | "parked"`, and `[service] local = true`. Validation: every `requires.tool` is `<key>:<scope>` with a declared scope; a basic scope may hold no `workspace = "write"` call and no `isolation` below `I4`; a sensitive scope defaults to `consent = "install"`; a scope that holds a write call has consent; a local service has no calls, events, remotes or nodes. Document all keys in the README.
- **Tests:** one refusal test per rule; a valid file with every key round-trips.
- **Parallel:** none.

### C2. Schema: scopes for every service; tool renames; local service files

- **Files:** every `server/services/schema/*.toml` with plugin-grantable calls, `server/services/schema/local/ui.toml`, `input.toml`, `settings.toml`, `tasks.toml`, `theme.toml`, `log.toml` (new), `server/services/schema/fields.lock`.
- **Changes:** Declare scopes per service. Basic read scopes: `git:read`, `threads:read`, `files:read`, `notices:read`, `history:read`, `usage:read`, `storage:read`, `tools:read`, `search:query`, `plugins:read`. Sensitive: `git:write` (install), a new `git:remote` scope for `git.fetch` and any other call that reaches a remote (first use), `files:write` (install), `exec:run` (install), `net:request` (install), `secrets:read` (install), `thread:control`, `thread:send`, `thread:spawn` (install). Rename `logs:read` to `commands:log` and `server:stop` to `commands:stop`, with the Warden's grant names updated. Not grantable: `prompt:reply`, `debug:tap`, `commands:log`, `commands:stop`, and every `gateway` tool. Local service files declare versions `3.0.0` and `UI` scope `broadcast`. Mark `tools.invoke` and `tools.register` `status = "parked"`.
- **Tests:** generator runs clean on the real schema; a snapshot of the scope table for review.
- **Parallel:** none.

### C3. Generator: emit `GRANTS`, `METHODS.status`, `grants.json`, `gate_policy.json`

- **Files:** `server/services/gen/src/emit/rust_grants.rs` (new), `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/mod.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/api/build.rs`.
- **Changes:** Emit `registry::GRANTS` (spec 7.2 shapes), add `status` to `METHODS`, write `grants.json` (same data) and `gate_policy.json` (method allow-list with field numbers for embedded-web clients). Add a Permissions section per service doc page listing scopes and what they allow. `--check` covers the new files.
- **Tests:** golden outputs; `--check` fails on a stale `grants.json`.
- **Parallel:** none.

### C4. Host: grant calculator on `GRANTS`; delete hand tables

- **Files:** `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/workspaces.rs`, `server/plugins/host/src/manifest/check/api.rs`, `server/plugins/host/src/manifest/parse/services.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/services.rs`; deleted: `server/plugins/host/src/manifest/gen/services.rs`.
- **Changes:** `catalog::uses(manifest, &GRANTS)` computes default-deny as spec 7.3. Delete `NEVER_GRANTED`, `FORCED_EAGER`, `LOCAL_KEYS`, `PLUGIN_WRITES`, `I1_WITH_CONSENT`, `MEMBERS`, `SIGNALS`; read events from `registry::EVENTS`. `scopes = [...]` is allowed for every 0.6 key. A listed scope that is unknown, ungrantable or not open to the tier is a manifest error naming the choices. Add a CI test (`server/plugins/host/tests/no_hand_tables.rs`) that greps the crate for the deleted names.
- **Tests:** table tests for basic, listed, implied, ungrantable and tier-limited scopes; `git` with no scopes gets `git:read` only; a tool with no scope is never granted.
- **Parallel:** with C5, C6.

### C5. Consent from scope metadata; re-consent on update

- **Files:** `server/plugins/host/src/consent.rs`, `server/plugins/host/src/workspaces.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/lock.rs`.
- **Changes:** Install asks for every `consent = "install"` scope; defaults ask on first use for `first_use` scopes; write consent is first-class. Replace the `Leave::Exec` and `Leave::Git` special cases. The lock records `consented` tools per plugin. Update computes the new `Uses` and asks again only for new tools under sensitive scopes; others are listed in the update notice. Show each manifest `why` and the scope `doc` in the prompt.
- **Tests:** install prompt lists the right scopes; first-use prompt before the first write (the `worktrees` order); update with a new sensitive tool prompts, with a new basic tool does not; lock round trip.
- **Parallel:** with C4, C6.

### C6. Registry: gates from `grants.json`; six plugins incompatible; trust

- **Files:** `devtools/registry/gates.py`, `devtools/registry/build_index.py`, `devtools/registry/test_plugin_gates.py`, `devtools/registry/test_registry_index.py`, `plugins/registry.toml`, `docs/guide/plugins.md`, `.github/workflows/plugins.yml`.
- **Changes:** Gates read `grants.json`; drop `POWERFUL`, `TIERED` and the `apis/` reader. Add `incompatible = "0.6.0"` with a reason to `agents`, `backend`, `groups`, `models`, `status`, `thinking`. `build_index.py` writes `starts_on` and `trust` per plugin into `marketplace.json`. Release CI runs `plugin check --strict` on every registry plugin not marked incompatible. Remove the six from `docs/guide/plugins.md`.
- **Tests:** gate tests on the new json; index test for `starts_on`, `trust` and incompatible entries.
- **Parallel:** with C4, C5.

### C7. `plugin check`: method resolution, scope check, handler check, parked warning, type stage

- **Files:** `server/plugins/host/src/manifest/check/code.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/manifest/check/strict.rs`, `server/h7-server/src/plugin_cmd/check.rs`, `server/h7-server/src/plugin_cmd/mod.rs`, `devtools/docs/types/services/` (new, generated `.d.luau`).
- **Changes:** Resolve every static `Handle:Method` in `METHODS`; check its tool against `catalog::uses`; the error names the scope to add. Match `Input:Command` and `Input:Key` names to `[commands]` and `[keys]` both ways. A parked method or a `[tools]` table gives a warning now; `PARKED_REFUSES_FROM = 0.7.0` turns it into an error. Reject `event:` triggers no 0.6 service fires. Commit the generated `.d.luau` and run `luau-analyze` against them again, with StyLua and selene.
- **Tests:** `Git:Statuss` fails; `Git:AddWorktree` with no `write` scope fails naming `write`; a declared command with no handler fails; `[tools]` warns; a version above 0.7.0 refuses; type stage catches a wrong argument type.
- **Parallel:** none.

### C8. `PLUGIN_API` 3, one version space, `migrate`

- **Files:** `server/plugins/host/src/host.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/check/code.rs`, `server/h7-server/src/plugin_cmd/migrate.rs` (new), `server/h7-server/src/plugin_cmd/new.rs`, `server/h7-server/src/plugin_cmd/mod.rs`, `server/services/schema/ui.toml` renamed to `server/services/schema/actions.toml`, `sdk/ts/src/client/actions.ts`, `clients/tui/src/state/keys.ts`, `clients/tui/parity.toml`.
- **Changes:** `PLUGIN_API = 3.0.0`. A manifest with `[h7] min` below `0.6.0` fails `h7/plugin_api_old`. Local ranges must be `^3.0`; `storage = "^2.0"` and other 0.5 selectors fail with a `migrate` hint. `h7-server plugin migrate <dir>` rewrites `[h7] min`, local ranges, known 0.5 keys, and adds `scopes` for every tool the code calls. The scaffold emits only 0.6 keys. Rename the action registry to `actions` (ids `actions.*`); regenerate and update the TUI key map and ledger.
- **Tests:** `migrate` on a fixture 0.5-shaped plugin passes `check --strict` after; API 2 manifest refused with the hint; scaffold output passes strict check.
- **Parallel:** none.

### C9. Default plugins: scopes and `[h7] min = "0.6.0"`

- **Files:** `plugins/*/plugin.toml` for every plugin not marked incompatible, their `tests/*.spec.luau`.
- **Changes:** Run `migrate` output by hand review: add `scopes` (for example `git` gets `scopes = ["read"]` implicitly through basic and `worktrees` gets `["write"]`), set `[h7] min = "0.6.0"`, local ranges `^3.0`, bump each plugin's version.
- **Tests:** every spec passes under the new harness (C10); `check --strict` passes.
- **Parallel:** with C10, C11.

### C10. Harness: production gates and strict refusals

- **Files:** `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/node.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `plugins/git/tests/git.spec.luau`, `plugins/dispatch/tests/*.spec.luau`, `docs/plugins/api/testing.md`.
- **Changes:** Grants from `catalog::uses`; `h:Workspace(path, level)`; `h:Consent(scope, yes)` with "declined" as default; `h:LastRefusal()`; `h:ExpectRefusal(code, fn)`. A refusal against the plugin's own grant fails the spec. An unstubbed call fails with "unstubbed: <Service>:<Method>". Revert the spec edits of `48a3a2f81` to assert real behaviour.
- **Tests:** harness self-tests; `git.spec.luau` passes with `git:read` from basic scope and fails if the scope is removed.
- **Parallel:** with C9, C11.

### C11. Author reference generated from the schema

- **Files:** `server/services/gen/src/emit/docs.rs`, `docs/plugins/api/` (regenerated service pages), `docs/archive/plugins-0.5/` (moved 0.5 pages), `docs/plugins/guide/first-plugin.md`, `devtools/docs/types/h7.d.luau`, `server/h7-server/src/plugin_cmd/mod.rs`, `.github/workflows/ci.yml`.
- **Changes:** Generate one page per service (calls, scopes, consent, errors, parked marks) and per local service. Move 0.5 pages to the archive. Rewrite `first-plugin.md` for API 3 with intents. One table of authoring verbs feeds both `gone()` texts and the docs. A CI job runs every Luau snippet in `docs/plugins/` through `check` and `test`.
- **Tests:** the snippet job; a generator golden for one page.
- **Parallel:** with C9, C10.

### C12. Property test: check equals start

- **Files:** `server/h7-server/tests/check_equals_start.rs` (new), `.github/workflows/plugins.yml`.
- **Changes:** For every in-repo plugin, run `check --strict`, then start it in the harness with a scripted session that calls each statically found method once. Fail if check passed and any call was refused against the plugin's own grant, or check failed and start succeeded with no refusal.
- **Tests:** the test itself, plus a fixture plugin that would pass the old check and fails now.
- **Parallel:** none.
