# H7 0.5.0 plan outline: plugin system v2

This is the implementation order for `2026-12-19-h7-050-design.md`, sized for subagent-driven development.

**What each task has:**
- It can be tested on its own, and its files and tests are named.
- It is one small, labelled PR with merge commits: **into `staging`** for Track R and M0, **into `v2`** for M1–M9.
- Its PR body carries `Parity:` lines when it covers ledger rows.

**Markers:**
- **[seq]**: must follow the task before it in the same milestone.
- **[par]**: may run in parallel with the other [par] tasks of its milestone, once the milestone's [seq] tasks are done.
- **[cargo]**: builds Rust. At most **2 [cargo] tasks at once** on the owner's PC (`cargo -j 4` locally). Prefer pushing and letting CI build: run only affected tests locally (`tools/test_affected.py`).
- **[lua]** / **[py]** / **[ts]**: no cargo build needed locally; run freely in parallel.

**Branches (decision D8): no feature flag.**
- `v2` is cut from `staging` after M0 (task M0.8).
- M1–M9 land as small PRs into `v2`, where v2 code replaces v1 code directly. `v2` must always build and start, because `nightly-v2` is built from it.
- `staging` is merged into `v2` at least weekly and after every 0.4.x point release. Merges only: never rebase or force-push `v2`.
- M10 is one `v2` → `staging` merge.

---

## Track R: 0.5.0 features outside plugins (from day one, parallel to M0–M9)

Each item is a PR into `staging` and ships as a 0.4.x point release when merged; it reaches `v2` through the regular staging → v2 merges. These are independent of v2, except where noted. An item that touches a file `v2` has rewritten (the hub, `state/app.ts`) may land in `v2` instead; the PR says which.

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| R8 | Launch hygiene: strip `CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_PID`, `CLAUDE_EFFORT`; probe `--forward-subagent-text` | `server/h7-claude/src/launch.rs` (or the spawn site), `server/h7-claude/src/probe.rs` | unit: env built without those keys; probe fixture | [par][cargo] |
| R9 | Stop timeout: force-stop 5 s after an interrupt with no TurnEnded; defer while an ask is pending | `server/h7-core/src/session.rs`, `server/h7-claude/src/backend.rs` | fake-claude scenario "ignores interrupt" → process stopped, next send resumes | [par][cargo] |
| R10 | Disk-full safe atomic writes for every H7 file; a health signal | `server/h7-core/src/atomic.rs` (new, shared), `server/h7-server/src/store_writer.rs`, `kept.rs`, `crash.rs` | unit with an injected ENOSPC writer: the old file is intact, memory is kept, one notice | [par][cargo] |
| R3a | `h7 update` self-test: `--version`, then a sandboxed serve that must listen, before swapping | `tools/h7up/core.py`, `server/h7-server/src/main.rs` (`--self-test`) | `tools/test_release.py`: a broken binary is refused and the old one kept | [par][py] (+ a small cargo change) |
| R3b | Updates wait for idle: stage, list running turns and approvals, switch when idle, `--now`; TUI "update ready" line | `tools/h7up/core.py`, `server/h7-server/src/requests.rs`, `clients/tui/src/update.ts` | e2e: an update during a turn switches after TurnEnded | [seq after R3a][cargo] |
| R1a | Per-thread drafts (text, cursor, images, scroll); a failed send returns to its thread | `clients/tui/src/state/app.ts`, `input/composer.ts` | TUI unit tests: switch thread, draft kept; failed send restored | [par][ts] |
| R1b | `/clear` and new chats use the thread's folder (`app.ts:847`, `:1338`) | `clients/tui/src/state/app.ts` | unit: window started in A, thread in B, `/clear` → B | [par][ts] |
| R1c | Shadowed commands: run the row picked; `/claude:review` names (#684) | `clients/tui/src/state/menu.ts`, `server/h7-server/src/commands.rs` | unit + e2e | [par][ts][cargo] |
| R2a | Persistent server-side queue (id, rev, edit, withdraw, move, send now; survives restart) | `server/h7-core/src/queue.rs` (new), `session.rs`, `protocol/rust/src/message.rs` | core unit; restart e2e | [seq][cargo] |
| R2b | Esc means stop: interrupt or failure pauses the queue | `server/h7-core/src/session.rs` | fake-claude: Esc with queued items → nothing sent | [seq after R2a][cargo] |
| R2c | Queue UI above the composer, editable from any window; Enter queues while a turn runs | `clients/tui/src/ui/composer.ts`, `state/app.ts` | TUI snapshots | [seq after R2a][ts] |
| R2d | Steer: record a real-CLI fixture; flip `Caps.steer` behind a probe; `ctrl+enter` and "send now" steer (D10) | `server/h7-claude/src/backend.rs`, `devtools/drift/` | fixture replay; drift job | [seq after R2a][cargo] |
| R4 | One pager for approval input, ctrl+o output and diffs; cut markers; refuse approvals that cannot be shown in full | `clients/tui/src/ui/pager.ts` (new), `ui/cards.ts`, `view/tools.ts` | TUI snapshots; a 420-line output keeps line 420 | [par][ts] |
| R5 | Durable send ids; interrupted threads marked after a crash; unstarted forks saved; crash-ordered fork/rename/move with settle on start | `server/h7-core/src/session.rs`, `server/h7-server/src/hub.rs`, `kept.rs` | e2e: kill the server mid-turn → "interrupted" + continue; no double send | [seq][cargo] |
| R6 | Environment per thread (PATH, venv, Node, allowlist, `.h7/env.toml`), shown in `/info`, kept on resume | `server/h7-core/src/env.rs` (new), `server/h7-server/src/requests.rs` | unit: two shells, two envs; resume keeps it | [par][cargo] |
| R7a | Parse `rate_limit_event` into an Event and the `Limits` state | `server/h7-claude/src/parse/*`, `server/h7-backend/src/event.rs` | parser fixture (today's dropped test, `parse/tests.rs:361`, inverted) | [par][cargo] |
| R7b | "Resume at" verb, on by default with a notice (D5): continue after the reset, backoff, stop after 3 failures | `server/h7-core/src/resume.rs` (new) | fake clock unit tests | [seq after R7a][cargo] |
| R12a | Co-author hook: `<home>/git-hooks/` wrappers (`prepare-commit-msg` adds the h7-agent trailer through `git interpret-trailers --if-exists addIfDifferent`; every wrapper chains to the repo's own hook); `GIT_CONFIG_*` `core.hooksPath` in the thread environment; `[git] coauthor` (default true) and `coauthor_trailer` | `server/h7-core/src/env.rs`, `server/h7-server/src/git_hooks.rs` (new), `server/h7-server/assets/git-hooks/*` | integration on temp repos: trailer once; repo hook (husky style) still runs; `--no-verify` keeps it; amend does not duplicate; off → none; a plain shell → none; Windows (Git for Windows sh) | [seq after R6][cargo] |
| R12b | Maintainer process: the h7-agent App's id in the trailer; `CLAUDE.md`/`AGENTS.md` and the PR template say every agent commit and PR carries it; a CI warning for agent PRs missing it | `CLAUDE.md`, `.github/pull_request_template.md`, `.github/scripts/coauthor_check.py` | `tools/test_coauthor_check.py` | [par][py] (needs the App created by the owner) |
| R11 | Lock-hold timing per call site in `h7 debug stats` | `server/h7-server/src/lock_timing.rs` (new), `debug_stats.rs` | unit: the wrapper records wait and hold | [par][cargo] |

---

## M0: Decoupling prerequisites (before any v2 plugin code)

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M0.1 | Parity ledger and coverage gate: `qa/parity/ledger.toml` with every row of spec §22.1; `coverage.py`; a CI job reading `Parity:` lines | `qa/parity/*`, `.github/workflows/ci.yml`, `.github/scripts/changes.py` | `tools/test_parity.py` | [par][py] |
| M0.2 | Golden capture harness: `h7-qa` scenarios writing `qa/golden/v1/**` (pieces, events and text renders) for the scenarios in §22.2; capture them now from v1 | `devtools/h7-qa/src/golden.rs`, `qa/golden/**` | the captures are reproducible twice in a row | [par][cargo] |
| M0.3 | Delete the unbacked hook permissions `context`, `prompt`, `alter`, `steer` | `server/h7-manifest/src/lib.rs`, `qa/fixtures/manifest/*`, `docs/plugins/contract.md` | manifest fixtures refuse them | [par][cargo] |
| M0.4 | h7-core depends only on h7-backend: `BackendFactory` in h7-server; `QUESTION_TOOL` into caps; imports from h7_backend | `server/h7-core/src/{backends,session,lib}.rs`, `server/h7-server/src/backends.rs` (new), `server/h7-backend/src/caps.rs`, `devtools/check-deps.py` (R10) | check-deps R10; existing core tests | [par][cargo] |
| M0.5 | Provider-neutral Presence: `PresenceProvider`; drop h7-lua → h7-discord; the AppId comes from the plugin | `server/h7-lua/{Cargo.toml,src/lib.rs}`, `server/h7-server/src/presence.rs`, `server/h7-discord/src/lib.rs`, check-deps (R11) | a fake provider test; R11 | [par][cargo] (≤2 cargo: run after M0.4 if needed) |
| M0.6 | Canonical ToolView `{kind, verb, target, summary}` in h7-backend; claude, codex and acp map to it; on the wire; delete `agents.rs:406-430`; the TUI renders ToolView | `server/h7-backend/src/tool_view.rs` (new), the drivers' `map.rs`, `protocol/rust/src/event.rs`, `clients/tui/src/view/tools.ts` | golden capture diff = 0 for the transcript scenarios | [seq after M0.2][cargo][ts] |
| M0.7 | One generated service/scope registry (a temporary hand-written table until M1.3 generates it); delete the three permission lists | `server/h7-manifest/src/services.rs`, `server/h7-lua/src/lib.rs:570`, `server/h7-server/src/main.rs:358` | registry = manifest keys = server allow list | [seq after M0.3][cargo] |
| M0.8 | Cut the `v2` branch from `staging`; protect it like `staging` (required checks, no force-push); `ci.yml` runs on PRs into `v2`; `nightly.yml` builds `nightly-v2` from `v2`; `h7 update --channel nightly-v2`; a scheduled weekly reminder PR "Merge staging into v2" | `.github/workflows/{ci,nightly}.yml`, `tools/h7up/core.py`, branch protection settings | a dry-run PR into `v2` runs CI; the nightly job produces `nightly-v2` | [seq after M0.1–M0.7][py] |

---

## M1: `apis/` and code generation

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M1.1 | Land `apis/` from the spec's sketch: `apis.toml`, `_shared`, `_test`, 27 service folders; add CHANGELOGs | `apis/**` | `luau-analyze` on the bundle (concatenated) in CI | [seq][lua] |
| M1.2 | `devtools/apigen`: the `.d.luau` subset parser (extends `gen_plugin_docs.py`), the `service.toml` reader, `--check`, `semver --base` | `devtools/apigen/{gen.py,luau_subset.py,semver.py,tests/}` | `devtools/apigen/tests` (pytest-free unittest) on fixtures | [seq][py] |
| M1.3 | Generators: registry.rs, the manifest services.rs (replacing M0.7's table), the author bundle `h7.d.luau` and `h7-test.d.luau`, `components.json`/`.ts`, the docs markdown | `devtools/apigen/emit_*.py`; outputs under `server/h7-api/`, `server/h7-manifest/src/gen/`, `protocol/rust/src/view/`, `clients/tui/src/view/`, `docs/plugins/api/` | `apigen --check` clean; golden outputs | [seq][py] |
| M1.4 | The `server/h7-api` crate skeleton: zone rules, `ServiceRegistry`, `trait <Svc>Host` generation for Tasks, Log and Notify; mlua glue with scope checks | `server/h7-api/{Cargo.toml,src/lib.rs,src/gen/*}`, `devtools/check-deps.py` (A1, A2, members) | the generalised method-set test (`types.rs`); a scope-denied test | [seq][cargo] |
| M1.5 | CI wiring: the `apis` group in `changes.py`; the semver gate on PRs; check-deps zone and PUBLIC_PATHS | `.github/workflows/ci.yml`, `.github/scripts/changes.py` | a dry run on a PR touching `apis/` | [par][py] |

---

## M2: Authoring core (needed to test everything after)

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M2.1 | Manifest schema 3: `[services]` with scopes and params, `[load] on/eager/memory`, `[keys.<action>]`, `[tools.<name>]`, `[storage.stores.*]`, `[exports] version`, `folder = true` settings; refuse schemas 1 and 2 (on `v2`) | `server/h7-manifest/src/{parse.rs → parse/*.rs split}`, `qa/fixtures/manifest/v3-*` | fixtures valid/invalid at a key | [seq][cargo] |
| M2.2 | Layout check plus H7 lints (raw colours, undeclared or unused services, scope use, settings getter types, store migrations, declared commands/keys/tools) | `server/h7-manifest/src/check/*.rs` | fixtures per lint | [seq after M2.1][cargo] |
| M2.3 | Per-plugin type generation (Settings keys, store types, `Exports_<dep>`) into `<home>/types/plugins/<name>/` | `server/h7-manifest/src/types_gen.rs` | the samples' generated types snapshot | [par][cargo] |
| M2.4 | Toolchain fetcher (download on first use into `~/.h7/tools`, D6): luau-analyze, StyLua, selene, luau-lsp at pinned versions with SHA-256s; an offline install path; H7's `stylua.toml` and `selene` std `h7.yml` | `server/h7-server/src/toolchain.rs`, `tools/plugin-toolchain.toml` | an offline test with a fake download server; a hash mismatch is refused | [par][cargo] |
| M2.5 | `h7 plugin new` and `h7 plugin check` (manifest, layout, types, style, lint, docs) | `clients/tui/src/args.ts` → `h7-server plugin` subcommands, `server/h7-server/src/plugin_cmd.rs` | e2e: `new` then `check` passes; each lint fails on a bad fixture | [seq after M2.2][cargo] |
| M2.6 | Test harness: describe/it/expect, snapshots, `H7Test.new()` with mocks generated from the registry, fake clock and windows (text render), `Fire`, `Restart`; `h7 plugin test` | `server/h7-lua/src/testkit.rs` → `server/h7-api/src/testkit/*.rs` | the three samples' specs pass (after M4/M5 provide hosts; until then against mock-only services) | [seq][cargo] |

---

## M3: Runtime

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M3.1 | One VM per plugin: worker pool, VM pinned per worker, frozen shared base env, per-VM heap limit (Luau allocator), budgets per VM | `server/h7-api/src/rt/{vm,worker,budget}.rs`; `server/h7-server/src/plugins.rs` (replaced on `v2`) | `server/h7-api/tests/isolation.rs`: an infinite loop / OOM / error in A leaves B running | [seq][cargo] |
| M3.2 | Signals runtime (`Connect`, `Once`, `Wait`, `Disconnect`; deferred delivery; unload drops) | `server/h7-api/src/rt/signal.rs` | unit + Luau specs | [seq][cargo] |
| M3.3 | Reactive graph: Value, Computed(use, scope), ForValues, ForPairs, Observer, Scope cleanup, batching per entry; core-owned values with proxies | `server/h7-api/src/rt/reactive.rs` | property tests: random graphs, changes, consistent results, no leaks after Destroy | [seq][cargo] |
| M3.4 | Cross-VM exports: Futures for calls, value mirrors, deep copy, cycle detection, semver | `server/h7-api/src/rt/exports.rs` | `tests/exports.rs` | [par][cargo] |
| M3.5 | Lazy triggers: command, key (action), event, file, folder, row, tool; lasting rules; forced eager for `approvals.narrow` | `server/h7-api/src/rt/lazy.rs` (from `h7-lua/src/lazy.rs`) | `tests/lazy.rs` per trigger | [par][cargo] |
| M3.6 | Faults and reporting: the fault book per VM, OOM reload once, auto-disable notice, problems rate limit, the log ring | `server/h7-api/src/rt/faults.rs` (from `budget.rs`, `problems.rs`, `stats.rs`) | `tests/faults.rs` | [par][cargo] |
| M3.7 | Delete folder runtimes and `.h7/scripts` loading; a one-time notice | `server/h7-server/src/plugins.rs` | e2e: a folder with `.h7/scripts` → notice, nothing loads | [par][cargo] |
| M3.8 | Profiling per VM (load, trigger, entries p95/max, heap, recomputes) and the startup budget in CI | `server/h7-api/src/rt/profile.rs`, `devtools/h7-qa` perf job | the CI perf budget job (S2's harness) | [par][cargo] |

At most 2 of the [par] cargo tasks M3.4–M3.8 run at once on the owner's PC. The others can run as CI-only PRs.

---

## M4: Services (three waves; within a wave, every task is [par])

Each task:
- implements `<Svc>Host` in `server/h7-server/src/services/<svc>.rs`;
- adds Luau specs in `server/h7-api/tests/services/<svc>.spec.luau`;
- adds a Rust test for each scope and parameter.

| Wave | ID | Service(s) | Notes | Marks |
|---|---|---|---|---|
| 1 | M4.1 | Tasks, Log | from `task.rs`, `stats.rs`, `problems.rs` | [par][cargo] |
| 1 | M4.2 | Settings (+ folder overlay), Storage (stores, records, schema, scopes, migrations, quota; disk-full safe) | `store.rs` → typed; the v1 import migration (version 0) | [par][cargo] |
| 1 | M4.3 | Net, Exec (thread env from R6), Fs (paths, write), Secrets | from `http.rs`, `job.rs`, `secret.rs`, `scrub.rs` | [par][cargo] |
| 1 | M4.4 | Theme, Notify, Clipboard (protocol request) | Clipboard needs a small TUI change | [par][cargo][ts] |
| 2 | M4.5 | Sessions (values from snapshot revs; signals; drive and bypass), Windows | needs the hub split D3: **M4.5a** registry/windows/delivery split first [seq], then M4.5b the services | [seq][cargo] |
| 2 | M4.6 | Chat (transcript via the per-backend history port), History (usage, read, plugin usage ledger); delete search/index/purge and **h7-search** | D6 | [par][cargo] |
| 2 | M4.7 | Agents (ToolView-based), Approvals (observe, narrow, Seen) | the gate tests extended | [par][cargo] |
| 2 | M4.8 | Model (+ the per-plugin usage ledger), Backends (Caps, labels, Hook) | after M0.4 | [par][cargo] |
| 2 | M4.9 | Workspace, Git (the per-repo watcher: porcelain v2, fs events, debounce, after-turn refresh) | Git watcher unit tests against temp repos | [par][cargo] |
| 2 | M4.10 | Presence (on `PresenceProvider`), Plugins (exports; manage reads) | manage writes come in M6 | [par][cargo] |
| 3 | — | Tools and Prompt | see M7 | — |

---

## M5: UI

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M5.1 | Protocol 8 view messages: the generic Node, ops, rev, resync, events, caps; ts-rs to the TUI; conformance TOMLs | `protocol/rust/src/view/{mod,ops}.rs`, `protocol/conformance/view-*.toml`, `protocol/CHANGES.md` | conformance; ts staleness test | [seq][cargo] |
| M5.2 | Server-side tree and differ: per (surface, window) trees, keyed child diff (LIS), prop diff, recompute limits | `server/h7-api/src/rt/view.rs` | property tests: mutate → diff → apply = target | [seq][cargo] |
| M5.3 | Generic TUI node renderer: layout (Row/Column/Stack/Box), Text styles by token, fallbacks, events back | `clients/tui/src/view/node.ts` (new), `clients/tui/src/view/layout.ts` (new) | TUI unit + snapshot tests per component | [par][ts] |
| M5.4 | Components wave A: Text, Row, Column, Stack, Box, Spacer, Badge, KeyHint, Time, Spinner, Progress | the TUI renderer modules; server prop validation from `components.json` | the gallery snapshot | [par][ts] |
| M5.5 | Components wave B: List, Table (from `ui/list.ts`), Tree, Tabs | `clients/tui/src/view/collections.ts` | snapshots; keyboard nav tests | [par][ts] |
| M5.6 | Components wave C: Markdown, Code, Diff (reuse renderers), Form, TextField, NumberField, Toggle, Select (from `ui/form.ts`) | `clients/tui/src/view/content.ts`, `forms.ts` | snapshots; two-way field tests | [par][ts] |
| M5.7 | Surfaces: segments in bars (top, status, composer edges, winbar) | `clients/tui/src/ui/chrome.ts`, `ui/composer.ts`, server surface manager | e2e with a test plugin | [seq after M5.3][ts][cargo] |
| M5.8 | Surfaces: row decorations (replace on any row for any UI plugin, below, label, gutter; conflicts; refused on rows with a pending approval), custom rows; transcript mode (row cursor, Enter activates) | `clients/tui/src/view/transcript.ts`, `state/app.ts` | snapshots; activate e2e | [seq after M5.7][ts][cargo] |
| M5.9 | Surfaces: splits (ctrl+w), floats (stacking, focus, never over cards), screens; the approval-card invariant test across every surface (spec §9.5) | `clients/tui/src/ui/window.tsx`, `ui/screen.ts` | snapshots; focus tests | [seq after M5.7][ts] |
| M5.10 | Input keymap registry: modes, leader, chords, which-key float, conflicts, `[keys]` overrides, folder unbinds; help generated; replace `description === "threads"` | `server/h7-api/src/rt/keymap.rs`, `clients/tui/src/input/keymap.ts` (new), `ui/chrome.ts:152`, `state/app.ts:29-43` | unit: conflicts, overrides; TUI which-key snapshot | [par][cargo][ts] |
| M5.11 | Split `App` (state/app.ts) and remove the state→ui runtime imports | `clients/tui/src/state/*` | the existing TUI tests | [par][ts] |
| M5.12 | Protocol-7 fallback: core chrome plus "plugin UI needs an update" | `server/h7-server/src/conn.rs` | conformance with a v7 client | [par][cargo] |

---

## M6: Manager, package manager and authoring CLI completion

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M6.1 | Package install, update, remove and verify in Rust (fetch the index, hash, ed25519 signature, tier check, dependency resolution, live `Job`) | `server/h7-server/src/pkg/*.rs` (replacing the `pkg.rs` → Python path) | unit with a local fake index; a bad signature is refused | [seq][cargo] |
| M6.2 | Install and update prompts from the registry (sensitivity, params, why, diff since version, read-only tools offer) | `server/h7-server/src/pkg/prompt.rs`, TUI prompt card | snapshot tests of prompt text | [seq after M6.1][cargo][ts] |
| M6.3 | `Plugins` manage writes (Install, Update, Remove, Enable, Reload, Costs, Log, Health) | `server/h7-server/src/services/plugins.rs` | Luau spec | [seq after M6.1][cargo] |
| M6.4 | `h7 plugin dev` (hot reload, inline check errors) and `h7 plugin play` (sandbox home, fake-claude scenarios, `--record`) | `server/h7-server/src/plugin_cmd.rs`, `devtools/fake-claude/scenarios/*` | e2e: edit a file → reload; play renders a scenario | [par][cargo] |
| M6.5 | `h7 plugin migrate` codemod | `server/h7-server/src/migrate/*.rs` (Luau AST via full-moon or luau's parser) | run on all 24 v1 plugins: parses; stable TODO counts | [par][cargo] |
| M6.6 | `h7 plugin pack` / `publish` | `server/h7-server/src/plugin_cmd.rs` | pack hash reproducible; publish dry run writes the index file | [par][cargo] |

---

## M7: Tools over MCP, and Prompt

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M7.1 | Record a real `claude -p` + MCP server fixture (tools/list, a call, a permission prompt for an MCP tool, `ENABLE_TOOL_SEARCH`) | `devtools/drift/fixtures/mcp-*.jsonl` | the fixture replays in fake-claude | [seq][manual + py] |
| M7.2 | `h7-server mcp` stdio shim (JSON-RPC: initialize, tools/list, tools/call) | `server/h7-server/src/mcp/shim.rs` | unit: protocol round trips | [seq][cargo] |
| M7.3 | `--mcp-config` generation per launch (0600, temp), the token, the env; hub tool registry; auth binds a connection to a thread | `server/h7-claude/src/launch.rs`, `server/h7-server/src/mcp/{config,registry,auth}.rs` | unit: a token for thread A is refused for B | [seq][cargo] |
| M7.4 | Tools service host: Register, lazy `tool:` triggers, handler budget, output limits, the Called signal | `server/h7-server/src/services/tools.rs` | Luau spec + e2e through fake-claude | [seq][cargo] |
| M7.5 | Gate for `mcp__h7__*`: typed rules; the read-only install rules (`by = "install:<plugin>"`); narrowers apply; revoke on remove | `server/h7-core/src/rules.rs`, `gate.rs`, `server/h7-server/src/pkg/prompt.rs` | the gate suite extended: never allowed without a user rule | [seq][cargo] |
| M7.6 | Codex and ACP MCP plumbing (behind experimental) | `server/h7-codex/src/launch.rs`, `server/h7-acp/src/session.rs` | fixture tests | [par][cargo] |
| M7.7 | Prompt service: chips in the session's pending-send state, protocol, TUI chip row (tab, open in pager, x), `<context>` on send, transcript tags | `server/h7-core/src/session.rs`, `server/h7-server/src/services/prompt.rs`, `clients/tui/src/ui/chips.ts` (new) | e2e: attach → shows in two windows → send includes it → chip goes | [par][cargo][ts] |

---

## M8: Port the kept defaults (each a [lua] task; tests in the plugin plus ledger rows)

**Shared rules for every port:**
- Run `h7 plugin migrate`, then finish by hand.
- Fixed layout; `h7 plugin check` clean.
- Specs cover every ledger row of the plugin.
- A golden capture comparison, where a v1 capture exists.
- README, CHANGELOG and screenshots (`h7 plugin play --record`).
- The folder moves to `plugins/<name>/`.

The order is fixed by the proof set. Within a group, tasks are [par].

| ID | Plugin(s) | Depends on | Ledger rows | Marks |
|---|---|---|---|---|
| M8.1 | agents (threads list, plan, **subagent cards** from `samples/agents-cards`) + status (incl. limits and queue parts) | M4.5, M4.7, M5.5, M5.8, M5.9, R7a | P-AGENTS-*, P-STATUS-* | [seq: proof 1][lua] |
| M8.2 | approvals + git (segment from `samples/git`; the PR follower unless vetoed: M8.2b) | M4.7, M4.9, M5.7, M7.7 (for the follower) | P-APPROVALS-*, P-GIT-* | [par with M8.3][lua] |
| M8.3 | discord + notifications | M4.10, M4.4, M4.5 | P-DISCORD-*, P-NOTIFY-* | [par with M8.2][lua] |
| M8.4 | dispatch (split into modules) | M4.3, M4.7, M4.9, M4.8 | P-DISPATCH-* | [seq after M8.1–M8.3][lua] |
| M8.5 | chats, models, manager (the full `/plugins`, spec §15), themes (+ `warn`, + "ash"), motion (+ sparkle's effects as `sparkle_text`/`sparkle_star`/`twinkle` presets, D3) | M6.3, M5.5, M5.6, M4.4, M4.8 | P-CHATS-*, P-MODELS-*, P-MANAGER-*, P-THEMES-*, P-MOTION-* (incl. P-MOTION-03) | [par][lua] (manager is the largest: split M8.5a list/tabs, M8.5b detail page, M8.5c profile/logs/dev) |
| M8.6 | worktrees, fork, groups | M4.9, M4.6, M3.4 | P-WT-*, P-FORK-*, P-GROUPS-* | [par][lua] |
| M8.7 | usage (Plugins and Limits tabs), autotitle (from `samples/autotitle`), thinking | M4.6, M4.8, M4.2, M5.8 | P-USAGE-*, P-AUTOTITLE-*, P-THINKING-* | [par][lua] |
| M8.8 | working, saver | M4.4, M5.9, M8.5 (motion presets) | P-WORKING-*, P-SAVER-* | [par][lua] |
| M8.9 | Delete search, timeline and celebrate (+ their Rust tests), and sparkle's folder once motion carries its presets; purge the index on first start | M4.6 | — | [par][cargo] |
| M8.10 | First-start migration of a 0.4 home (`scripts.v1/`, edited-default notice, chat meta and stores import, `trusted.json` cleanup) | M4.2, M8.1–M8.8 | migration e2e on a fixture home | [seq][cargo] |

---

## M9: Registry and docs

| ID | Task | Files | Tests | Marks |
|---|---|---|---|---|
| M9.1 | In the monorepo (D7): rename `plugin-registry/` → `plugins/` (keeping the frozen v1 `plugin-registry/index.json` and `index.v2.json` at their old paths); `plugins/registry.toml` (tier, verified, default, yanked); `index.json` generation from the folders | `plugins/registry.toml`, `devtools/registry/build_index.py`, `server/h7-server/build.rs` | schema tests; the embedded defaults still build | [par][py] |
| M9.2 | Publish gates on `plugins/**` only: a `plugins` group in `changes.py` (plugin-only PRs skip Rust/TUI/e2e); check, test, docs and screenshots, semver and changelog per changed plugin; `needs-review` on first publish and on a new service or scope; per-plugin CODEOWNERS | `.github/workflows/plugins.yml` (new), `.github/scripts/changes.py`, `.github/CODEOWNERS` | dry runs on good and bad fixture plugins; a plugin-only PR runs only the gates | [seq after M9.1][py] |
| M9.3 | Signing and publishing: the `plugins-publish` environment (CI key, on `staging` only) signs changed plugins and publishes `index.json` to h7.dev; offline Official counter-signing script; "waits for H7 x.y" holding; H7 verifies (M6.1) | `tools/sign_plugin.py`, `.github/workflows/plugins.yml` | a round trip with test keys; a plugin needing an unreleased service version is held | [seq after M9.2][py] |
| M9.4 | h7.dev/plugins site from `index.json` (search, categories, badges, screenshots, README, services in plain words) | `site/plugins/*`, `.github/workflows/site.yml` | site build test; a link check | [par][ts] |
| M9.5 | h7.dev/docs/plugins: reference per service from apigen, the components gallery (text renders), guides (first plugin, reactive UI, testing, publishing, editors, migrating) | `docs/plugins/guide/*.md`, `devtools/docs/build.py` | examples type-check in CI; a link check | [par][py] |
| M9.6 | Publish the 20 Official plugins | `plugins/registry.toml`, the generated `index.json` | the `plugins/**` gates green | [seq after M8, M9.3][py] |

---

## M10: Cutover and release

| ID | Task | Marks |
|---|---|---|
| M10.1 | On `v2`: final clean-up (any v1 runtime left, `UiPiece`, v1 types and docs, the Python package path); a last staging → v2 merge; then **one `v2` → `staging` merge PR** (a merge commit, never a squash); bump to `0.5.0-pre.1` on `staging`; delete `v2` and the `nightly-v2` channel afterwards | [seq][cargo] |
| M10.2 | Gates check (spec §21.2): parity coverage 100% for the kept plugins, the perf job, the migration e2e on Windows and macOS homes, the gate suite | [seq][CI] |
| M10.3 | `0.5.0-pre.N` on the pre channel for at least a week; fix forward | [seq] |
| M10.4 | CHANGELOG and docs (`/document-release`); 0.5.0 stable from staging to master | [seq] |

---

## Critical path and parallelism at a glance

```
Track R ───────────────────────────────────────────────────────────────── (parallel throughout)
M0 ──► M0.8 (cut v2) ──► M1 ──► M2 ──► M3 ──► M4 wave1 ──► M4 wave2 ──► M8.1 ─► M8.2|M8.3 ─► M8.4 ─► M8.5–8.8 ─► M8.10 ─► M10
                      │                 └──► M7 (after M4.5/4.7) ─────────┘ (git follower)
                      └──► M5 (after M3.3) ──────────────► (M5 needed by M8.1)
                                         M6 (after M4.10) ─► M8.5 (manager)
                                         M9.1–9.5 can start after M1 (docs) / M6.1 (signing) ─► M9.6 ─► M10
```

**At most 2 [cargo] tasks locally at any time.** Good pairings, one heavy and one light:
- M3.x with M5.3–M5.6 ([ts]);
- M4.x with M8 ports ([lua]);
- M7.x with M9 ([py]/[ts]).
