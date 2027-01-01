# H7 0.6 contract plan (c): schema-owned scopes; check = start = test

**Goal:** Scopes, sensitivity and consent live in the service schema. One generated table and one grant calculator serve `plugin check`, `plugin start` and `plugin test`. Grants are default-deny. `PLUGIN_API` is 3.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 7, and 9.1 to 9.3. Where this plan and the spec disagree, the spec wins.

**Fixes:** A1, A2, A4, A5, A9 (shared half), B7 (registry half), C5, D1, D4, D5, E5, E7 (static half).

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`. A task that edits `server/services/schema/` lists `fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another schema task.

**Depends on:** plan (b) merged. C1, C2a and C2 touch only the generator and the schema, so starting them while (b) runs would save time. That needs the owner's approval first (decision 14); without it they start after (b).

## Order

```
C1 -> C2a -> C2 -> C3 -> { C4, C5, C6, C6b } -> C7 -> C8 -> { C9, C10, C11 } -> C12
```

C2a runs before C2 so that `ui` is free before `local/ui.toml` exists. C4, C5, C6 and C6b run in parallel. C9, C10 and C11 run in parallel.

## Tasks

### C1. Generator: `[scopes]`, `[params]`, call `status`, local services

- **Files:** `server/services/gen/src/model.rs`, `server/services/gen/src/load.rs`, `server/services/gen/src/validate.rs`, `server/services/gen/src/emit/mod.rs`, `server/services/gen/src/emit/rust.rs`, `server/services/gen/src/emit/rust_traits.rs`, `server/services/gen/src/emit/rust_luau.rs`, `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/ts.rs`, `server/services/gen/src/emit/proto.rs`, `server/plugins/host/build.rs`, `server/services/schema/schema.json`, `server/services/schema/README.md`.
- **Changes:** Parse `[scopes.<name>]` (`doc`, `basic`, `implies`, `grantable`, `sensitive`, `consent`, `eager`, `tiers`), `[params.<name>]` (`kind`, `required`, `values`, `token_tiers`), call `status = "served" | "parked"`, and `[service] local = true`. `load.rs` reads `local/*.toml` as well as the top-level files. The wire emitters (Rust services, TS, protobuf) and `server/plugins/host/build.rs` skip `local = true` services, so they never enter `SERVICES` or the wire output. Validation: every `requires.tool` is `<key>:<scope>`, where `<key>` is a schema service and `<scope>` a scope it declares (a call may require another service's scope, as `plugins.reply` requires `prompt:reply`); the only exceptions are the generator's `LEGACY_TOOLS` list, `logs:read` and `server:stop`, both not grantable (spec 7.1); two services may not share a key, local or not; a basic scope may hold no `workspace = "write"` call and no `isolation` below `I4`; a sensitive scope defaults to `consent = "install"`; a scope that holds a write call has consent; a local service has no calls, events, remotes or nodes. Document all keys and the legacy list in the README.
- **Tests:** one refusal test per rule; a valid file with every key round-trips; a local service is absent from the TS and protobuf output and from `SERVICES`; a duplicate key across `local/` and the top level is refused.
- **Parallel:** none.

### C2a. Rename the client action registry `ui` to `actions`

- **Files:** `server/services/schema/ui.toml` renamed to `server/services/schema/actions.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `sdk/ts/src/client/actions.ts`, `clients/tui/src/state/keys.ts`, `clients/tui/parity.toml`, `docs/guide/keys.md`.
- **Changes:** Moved here from C8, so that the key `ui` is free before C2 adds `local/ui.toml`. Service `Actions`, key `actions`, ids `actions.*` (`actions.send`, `actions.threads`, `actions.plan`, and so on). Regenerate and update the TUI key map and its ledger. The desktop ledger and code are not touched; the id rename is listed in the desktop proposal (plan b, B12).
- **Tests:** generator goldens; the TUI key map binds every `actions.*` id; no `ui.*` action id is left outside `clients/desktop`.
- **Parallel:** none.

### C2. Schema: scopes for every service; local service files

- **Files:** every `server/services/schema/*.toml` that has calls or remotes, `server/services/schema/local/ui.toml`, `input.toml`, `settings.toml`, `tasks.toml`, `theme.toml`, `log.toml` (new), `server/services/schema/fields.lock`, `server/plugins/runtime/types/Log.d.luau` (generated; replaces a hand-written file if plan (d) D3 started early with the owner's approval).
- **Changes:** Declare scopes for every tool, as in the table below. Every tool in today's `NEVER_GRANTED` (`server/plugins/host/src/catalog.rs`) is `grantable = false`. `logs:read` and `server:stop` keep their names in `LEGACY_TOOLS` (spec 7.1); `prompt:reply` and `prompt:answer` keep their names as scopes `reply` and `answer` of `prompt.toml`. A new `git:remote` scope holds `git.fetch` and any other call that reaches a remote. Local service files declare version `3.0.0`; `UI` declares scope `broadcast`; `local/log.toml` generates `Log.d.luau`. Mark `tools.invoke` and `tools.register` `status = "parked"`. If the generator refuses a scope marked basic below (a write call, or an isolation below `I4`), the scope moves to "listed" and the PR says so.

  | Service | Basic (granted on declaring the service) | Listed, no consent | Sensitive (consent) | Not grantable |
  |---|---|---|---|---|
  | `activity` | `read` | `set` | | |
  | `approvals` | `read` | | `write` (install) | |
  | `backends` | `read` | `complete` | | |
  | `catalog` | | | `select`, `set` (install; a mode can be `bypass`) | `plugin` (the host publishes plugin actions) |
  | `commands` | `list` (deprecated) | `run` | | `logs:read`, `server:stop` (legacy names) |
  | `config` | `read` | | `write` (install) | |
  | `debug` | | | | `tap` |
  | `exec` | | | `run` (install; params `programs`) | |
  | `files` | `read` | | `write` (install; params `read`, `write` paths) | |
  | `gateway` | | | | `attach`, `read`, `presence`, `deliver` |
  | `git` | `read` | | `write` (install), `remote` (first use) | |
  | `history` | `read`, `usage` | | | |
  | `net` | | | `request` (install; params `hosts`) | |
  | `notices` | `read` | `raise`, `clear` | | |
  | `notify` | | `send` | | |
  | `plugin` | | `command`, `key`, `ui`, `invoke`, `exports` | | |
  | `plugins` | `read` | | | `manage` |
  | `prompt` | | | | `reply`, `answer` |
  | `search` | `query` | | `admin` (install) | |
  | `secrets` | | `redact` | | `read`, `write` |
  | `storage` | `read` | `write` (the plugin's own store) | | |
  | `thread` | | `edit`, `fork` | `send`, `control` (install) | `approve`, `init`, `spawn`, `close` |
  | `threads` | `read` | | `create` (install) | |
  | `tools` | `read` | `invoke`, `register` (parked) | | |
  | `usage` | `read` | | | |
  | `workspace` | `read` | | `open` (install) | |
  | `ui` (local) | the rest of `UI` | `broadcast` | | |
  | `input`, `settings`, `tasks`, `theme`, `log` (local) | all | | | |

- **Tests:** the generator runs clean on the real schema; a snapshot of the full scope table for review; a golden of the not-grantable list that holds every entry of today's `NEVER_GRANTED` (`plugins:manage`, `logs:read`, `server:stop`, `debug:tap`, `secrets:read`, `secrets:write`, `thread:approve`, `thread:init`, `thread:spawn`, `thread:close`) and fails if one leaves it; every tool in the schema appears in exactly one column.
- **Parallel:** none.

### C3. Generator: emit `GRANTS`, `METHODS.status`, `grants.json`, `gate_policy.json`, service `.d.luau`

- **Files:** `server/services/gen/src/emit/rust_grants.rs` (new), `server/services/gen/src/emit/rust_registry.rs`, `server/services/gen/src/emit/mod.rs`, `server/services/gen/src/emit/docs.rs`, `server/services/gen/src/emit/dluau.rs`, `server/services/api/build.rs`, `server/services/schema/gen/grants.json` and `server/services/schema/gen/gate_policy.json` (new, generated, committed), `devtools/docs/types/services/*.d.luau` (new, generated, committed), `.github/workflows/ci.yml`.
- **Changes:** Emit `registry::GRANTS` (spec 7.2 shapes; `ScopeDef.methods` lists the `<service>.<call>` names a scope holds), add `status` to `METHODS`, write `grants.json` (same data), `gate_policy.json` (method allow-list with field numbers for embedded-web clients) and one `.d.luau` per service. The committed files live at the paths above, like `sdk/ts/src/gen`. The generator's regen run writes them and its `--check` CI job fails when any is stale. Add a Permissions section per service doc page listing scopes and what they allow.
- **Tests:** golden outputs; `--check` fails on a stale `grants.json`, `gate_policy.json` or `.d.luau`.
- **Parallel:** none.

### C4. Host: grant calculator on `GRANTS`; delete hand tables

- **Files:** `server/plugins/host/src/catalog.rs`, `server/plugins/host/src/workspaces.rs`, `server/plugins/host/src/manifest/check/api.rs`, `server/plugins/host/src/manifest/parse/services.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/services.rs`, `server/services/host/src/hosted.rs`, `server/services/host/src/lib.rs`, `server/services/host/tests/it/requires.rs`; deleted: `server/plugins/host/src/manifest/gen/services.rs`.
- **Changes:** `catalog::uses(manifest, &GRANTS)` computes default-deny as spec 7.3. `<key>:subscribe` comes with the basic scopes of a service that has events, as today. Parameter tools come from `[params]` under their scope: `exec:<program>` for each declared program when `exec:run` is held, `net:<host>` for each declared host when `net:request` is held. Delete `NEVER_GRANTED`, `FORCED_EAGER`, `LOCAL_KEYS`, `PLUGIN_WRITES`, `MEMBERS`, `SIGNALS`; read events from `registry::EVENTS`. Delete `I1_WITH_CONSENT` from `server/services/host/src/hosted.rs` and its export in `lib.rs`; service admission and `workspaces.rs` admit a call at I1 when the caller holds a consented scope that holds it, from `GRANTS`; the test in `requires.rs` checks that rule over `GRANTS`. `scopes = [...]` is allowed for every 0.6 key. A listed scope that is unknown, ungrantable or not open to the tier is a manifest error naming the choices. Add a CI test (`server/plugins/host/tests/no_hand_tables.rs`) that greps `server/plugins/host` and `server/services/host` for the deleted names.
- **Tests:** table tests for basic, listed, implied, ungrantable and tier-limited scopes; `git` with no scopes gets `git:read` and `git:subscribe` only; `exec` with `scopes = ["run"]` and two programs gets `exec:run` and both `exec:<program>` tools; `net` hosts likewise; a tool with no scope is never granted; every former `NEVER_GRANTED` tool is refused when listed; I1 admission with and without consent.
- **Parallel:** with C5, C6, C6b.

### C5. Consent from scope metadata; re-consent at every start

- **Files:** `server/plugins/host/src/consent.rs`, `server/plugins/host/src/first_use.rs`, `server/plugins/host/src/workspaces.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/packages/plugins_lock.rs`, `server/plugins/host/src/packages/lockfile.rs`.
- **Changes:** Install asks for every `consent = "install"` scope; defaults ask on first use for `first_use` scopes; write consent is first-class. Default plugins, installed by `plugin defaults` with no install prompt, ask their `install` scopes on first use too (the `worktrees` plugin's `files:write`). Replace the `Leave::Exec` and `Leave::Git` special cases. The lock records, per plugin and per sensitive scope, the methods consented to (`consented = { "git:write" = ["git.add_worktree", ...] }`). At every start, the host computes `Uses` from the current `GRANTS` and compares each sensitive scope's methods with the lock, so a method added by a plugin update or by an H7 update is noticed. A new method under a sensitive scope asks again; until the answer, calls to it wait as first-use calls do, and the consented methods keep working. New methods under other scopes are granted and listed in the update notice. Show each manifest `why` and the scope `doc` in the prompt.
- **Tests:** install prompt lists the right scopes; a default plugin asks its `install` scope on first use, before the first write (the `worktrees` order); a new method in an already consented sensitive scope prompts, from a plugin update and from a changed `GRANTS` with the same plugin; a new basic method does not prompt; lock round trip, including a lock written before this change (no `consented` table means every sensitive scope is asked).
- **Parallel:** with C4, C6, C6b.

### C6. Registry: gates from `grants.json`; six plugins incompatible; trust

- **Files:** `devtools/registry/gates.py`, `devtools/registry/build_index.py`, `devtools/registry/test_plugin_gates.py`, `devtools/registry/test_registry_index.py`, `plugins/registry.toml`, `docs/guide/plugins.md`, `.github/workflows/plugins.yml`.
- **Changes:** Gates read the committed `server/services/schema/gen/grants.json`; drop `POWERFUL`, `TIERED` and the `apis/` reader. Add `incompatible = "0.6.0"` with a reason to `agents`, `backend`, `groups`, `models`, `status`, `thinking`. `build_index.py` writes `starts_on` and `trust` per plugin into `marketplace.json`. Release CI runs `plugin check --strict` on every registry plugin not marked incompatible. Remove the six from `docs/guide/plugins.md`.
- **Tests:** gate tests on the new json; index test for `starts_on`, `trust` and incompatible entries.
- **Parallel:** with C4, C5, C6b.

### C6b. Host and manager hide incompatible plugins

- **Files:** `server/plugins/host/src/packages/index.rs`, `server/plugins/host/src/packages/install.rs`, `plugins/manager/src/init.luau`, `plugins/manager/tests/*.spec.luau`.
- **Changes:** The package index reads `starts_on` and `incompatible` from `marketplace.json`. Search and listings leave out a plugin that does not start on this build. Installing one by name fails with a coded error that gives the registry's reason. The manager shows an installed incompatible plugin as "does not start on this H7" with the reason, and offers no start.
- **Tests:** an incompatible entry is not listed; install by name gives the reason; the manager row for an installed incompatible plugin.
- **Parallel:** with C4, C5, C6.

### C7. `plugin check`: method resolution, scope check, handler check, parked warning, type stage

- **Files:** `server/plugins/host/src/manifest/check/code.rs`, `server/plugins/host/src/manifest/check/mod.rs`, `server/plugins/host/src/manifest/check/strict.rs`, `server/h7-server/src/plugin_cmd/check.rs`, `server/h7-server/src/plugin_cmd/mod.rs`.
- **Changes:** Resolve every static `Handle:Method` in `METHODS`; check its tool against `catalog::uses`; the error names the scope to add. Match `Input:Command` and `Input:Key` names to `[commands]` and `[keys]` both ways. A parked method or a `[tools]` table gives a warning now; `PARKED_REFUSES_FROM = 0.7.0` turns it into an error. Reject `event:` triggers no 0.6 service fires. Run `luau-analyze` against the committed `devtools/docs/types/services/*.d.luau` (C3) again, with StyLua and selene.
- **Tests:** `Git:Statuss` fails; `Git:AddWorktree` with no `write` scope fails naming `write`; a declared command with no handler fails; `[tools]` warns; a version above 0.7.0 refuses; type stage catches a wrong argument type.
- **Parallel:** none.

### C8. `PLUGIN_API` 3, one version space, `migrate`

- **Files:** `server/plugins/host/src/host.rs`, `server/plugins/host/src/manifest/parse/v3.rs`, `server/plugins/host/src/manifest/set.rs`, `server/plugins/host/src/manifest/check/code.rs`, `server/plugins/host/src/packages/install.rs`, `server/h7-server/src/plugin_cmd/check.rs`, `server/h7-server/src/plugin_cmd/migrate.rs` (new), `server/h7-server/src/plugin_cmd/new.rs`, `server/h7-server/src/plugin_cmd/mod.rs`.
- **Changes:** `PLUGIN_API = 3.0.0`. A manifest is API 3 when it says `schema = 4`; `schema = 3` (API 2) fails `h7/plugin_api_old` with a `migrate` hint. No version range selects the API. Every `[h7] min` check uses `cmp_release` (`manifest/set.rs`), which ignores the prerelease part: `packages/install.rs` and `plugin_cmd/check.rs` switch to it, so a `0.6.0-dev` build accepts `min = "0.6.0"`. Local ranges must be `^3.0`; `storage = "^2.0"` and other 0.5 selectors fail with a `migrate` hint. `h7-server plugin migrate <dir>` sets `schema = 4`, rewrites `[h7] min`, local ranges and known 0.5 keys, and adds `scopes` for every tool the code calls. The scaffold emits only 0.6 keys and `schema = 4`.
- **Tests:** `migrate` on a fixture 0.5-shaped plugin passes `check --strict` after; an API 2 manifest is refused with the hint; a plugin with `min = "0.6.0"` installs and checks on a `0.6.0-dev` build; scaffold output passes strict check.
- **Parallel:** none.

### C9. Default plugins: scopes, `schema = 4`, `[h7] min = "0.6.0"`

- **Files:** `plugins/*/plugin.toml` for every plugin not marked incompatible, their `tests/*.spec.luau`.
- **Changes:** Run `migrate` and review its output by hand: add `scopes` (for example `git` gets `read` through its basic scope and `worktrees` lists `["write"]`), set `schema = 4` and `[h7] min = "0.6.0"`, local ranges `^3.0`, bump each plugin's version.
- **Tests:** every spec passes under the new harness (C10); `check --strict` passes on the `0.6.0-dev` build.
- **Parallel:** with C10, C11.

### C10. Harness: production gates and strict refusals

- **Files:** `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/node.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `plugins/git/tests/git.spec.luau`, `plugins/dispatch/tests/*.spec.luau`, `docs/plugins/api/testing.md`.
- **Changes:** Grants from `catalog::uses`; `h:Workspace(path, level)`; `h:Consent(scope, yes)` with "declined" as default; `h:LastRefusal()`; `h:ExpectRefusal(code, fn)`. A refusal against the plugin's own grant fails the spec. An unstubbed call fails with "unstubbed: <Service>:<Method>". Revert the spec edits of `48a3a2f81` to assert real behaviour.
- **Tests:** harness self-tests; `git.spec.luau` passes with `git:read` from basic scope and fails if the scope is removed.
- **Parallel:** with C9, C11.

### C11. Author reference generated from the schema

- **Files:** `server/services/gen/src/emit/docs.rs`, `docs/plugins/api/` (regenerated service pages), `docs/archive/plugins-0.5/` (moved 0.5 pages), `docs/plugins/guide/first-plugin.md`, `devtools/docs/types/h7.d.luau`, `server/h7-server/src/plugin_cmd/mod.rs`, `.github/workflows/ci.yml`.
- **Changes:** Generate one page per service (calls, scopes, consent, errors, parked marks) and per local service; the `commands` page names the two legacy tools. Move 0.5 pages to the archive. Rewrite `first-plugin.md` for API 3 with intents. One table of authoring verbs feeds both `gone()` texts and the docs. A CI job runs every Luau snippet in `docs/plugins/` through `check` and `test`.
- **Tests:** the snippet job; a generator golden for one page.
- **Parallel:** with C9, C10.

### C12. Property test: check equals start

- **Files:** `server/h7-server/tests/check_equals_start.rs` (new), `.github/workflows/plugins.yml`.
- **Changes:** For every in-repo plugin, run `check --strict`, then start it in the harness with a scripted session that calls each statically found method once. Fail if check passed and any call was refused against the plugin's own grant, or check failed and start succeeded with no refusal.
- **Tests:** the test itself, plus a fixture plugin that would pass the old check and fails now.
- **Parallel:** none.
