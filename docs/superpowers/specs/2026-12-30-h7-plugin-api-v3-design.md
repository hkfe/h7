# H7 Plugin API v3 and ecosystem: design

Date: 30 December 2026. Status: draft for review, revised after the review of 30 December 2026 (32 points, checked against `41dd3d938`, the contract spec and its four plans).
Based on the Plugin API v3 research of 30 December 2026 (`PROPOSAL.md` and its six notes, read against `staging` at `41dd3d938`) and the owner's decisions of 30 December 2026 (section 4).
Builds on `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` (cited here as "contract", with its sections as "contract 7.3" and its plan tasks as "contract C5"). This spec adds to the contract and never replaces it. Where the two disagree on anything the contract defines, the contract wins. Section 6 lists every place where this spec extends it.

Plan:

| Part | Plan |
|---|---|
| All layers (foundation, API core, agent plugin types, author tooling, ecosystem) | `docs/superpowers/plans/2026-12-30-plugin-api-v3.md` |

## 1. Goal

H7 should have the best plugin ecosystem of any agent tool. Three things must be true at once:

1. Authors can build anything the core team builds, with the same API.
2. People can trust what they install, at the moment they install it, and can undo it.
3. Authors get a fast loop and real feedback.

H7 already owns the hard parts: a Warden that checks every plugin call, one server that outlives clients, one UI tree drawn by every client, and several agent CLIs behind one event model. The contract fixes what lies under them: scopes and names owned by the schema, a way to reach the person who acted, typed state, and failures that show. This spec builds the plugin API and the ecosystem on that base.

"Plugin API v3" is the `PLUGIN_API` 3 line the contract opens (contract 7.7, decision 8). The contract ships 3.0. Everything in this spec is additive and ships as 3.x minor versions. No v3 feature needs a new `schema` number in `plugin.toml`.

### 1.1 Success criteria

| Measure | Today (`41dd3d938`) | After |
|---|---|---|
| Default features that are not authority, protocol or window state but live in client code | status line, approval logic, context from git rebuilt in clients | none: each is a plugin in `plugins/` on the public API (the models list is not one: the contract makes it catalog data behind the `/model` built-in) |
| Places a plugin can act before something happens | one, `ApprovalHooks`, fed only by declarative rules | a fixed list of hook points in the schema, each typed, ordered, timed and visible |
| Hook behaviour that depends on which agent CLI runs the thread | all of it (Claude hook callbacks only) | none: hook inputs use H7 thread, turn and tool ids; coverage per backend is published data |
| Plugin tools an agent can call | none (`NoRunner`) | every `[tools]` entry, on every backend: MCP for agent CLIs, native for `api` |
| Time from saving a plugin file to seeing the change | restart the server | under 2 s with `h7 plugin dev` |
| What an update prompt shows | the whole grant | only what the update adds, and nothing at all when it adds nothing sensitive |
| Errors with a class that says who must act | 0; clients guess from code text (`clients/tui/src/connection/sdk/errors.ts`) | every code: schema, Rust `BUILTIN`, miette, SDK, TUI and plugin; a Rust lint and a TS lint fail a code without one |
| A known bad plugin version on installed machines | stays until the person acts | stopped within 6 hours by the signed revocation feed |

## 2. Non-goals

- **Bridge plugins** (a phone, Telegram, Slack or Discord as a client). The owner builds those clients later. Nothing here adds a `bridge` plugin type.
- **Luau backends.** Backends as plugins are data only (rule 7).
- **Allow from a plugin.** No plugin may answer allow on an approval, ever (rule 2). There is no verdict for it.
- **Open middleware.** Hooks are a fixed, schema-versioned list (rule 1). There is no generic "wrap any call" API.
- **Undecided features**, designed for but not planned (section 18): the import bridge for Claude Code plugins, skills and MCP, and away mode.
- **Desktop app code.** `clients/desktop` is Bressie10's. Every client-facing change lands in the schema and `@h7/client`; the desktop follows on his schedule (contract 9.4).
- **A new transport or state model.** Everything here uses the state tree, intents, the catalog and the Warden as the contract leaves them.

## 3. Principles

These add to contract section 3 and never weaken it.

1. **H7 builds its own features on the public API.** A default feature uses only `stable` API. A client hard-codes only what the schema marks `client` (contract 6.5). Approval cards, the gate, transports and window state stay in core.
2. **Backend-neutral by construction.** Events, hooks, tools and context providers are keyed on H7's thread address, turn id and tool call id, never on one CLI's format. A thread can move from Claude to Codex mid-thread and every plugin keeps working with no code change.
3. **Fixed hook points, declared in the schema.** Each point names its input type, its allowed verdicts, its deadline, its fault rule and its scope. The generator refuses anything else.
4. **Narrow-only on approvals.** A gate hook may answer pass, ask or deny. Nothing more.
5. **Every failure has a code and a class.** The class says who must act: the person, the author, H7, or nobody because a rule worked as meant. The class, not string matching, decides where the failure shows.
6. **Every registration is a handle.** Commands, keys, hooks, subscriptions, mounts, timers and exports are tracked by the host and released on stop, so reload and uninstall leave nothing behind.
7. **Trust is shown where it is decided.** Install, update and the agent's install request all show one trust card built from checks, never from a form.
8. **Fakes come from the schema.** The harness, dry run and every new extension point's test double are generated or built on generated types. A hand-written fake of a schema fact is a bug.
9. **Code outside the sandbox is loud.** Anything that runs outside the Luau VM (an ACP preset's program, a future MCP server) is labelled on every screen that shows the plugin and asks again when its program changes.

## 4. Owner decisions (30 December 2026)

### 4.1 Approved ideas

| # | Idea | Where |
|---|---|---|
| I1 | H7's own features built on the public plugin API | 15 |
| I2 | Typed events plus before-hooks | 7, 8 |
| I3 | One picker and input primitive | 9 |
| I4 | Rich key, command and setting metadata, with conflicts | 10 |
| I5 | Layered settings: global, folder, thread | 11 |
| I6 | Lazy loading by trigger | 12 |
| I7 | Plugin-to-plugin versioned APIs | 13 |
| I8 | Agent plugin types: model tools, context providers, approval policies, backends | 14 |
| I9 | Author tooling: shipped Luau types, `h7 plugin dev` hot reload, `health()`, harness, docs from schema | 16 |
| I10 | Lockfile, pinning, rollback, permission diff | 17.1, 17.2 |

### 4.2 Approved rules

| # | Rule | Where |
|---|---|---|
| R1 | Hooks are a fixed list of hook points declared in the schema, run as an ordered chain | 8 |
| R2 | No plugin may ever answer allow on an approval; only pass, ask or deny | 8.3, 14.3 |
| R3 | Imported MCP servers may run outside the sandbox under a loud, clearly shown scope; shell hooks are off by default | 14.4, 18.1 |
| R4 | The agent may write and install plugins on probation, with the person's approval and a dry-run trace ("agentic code rebuilds your client as you go") | 17.5 |
| R5 | An opt-in hosted collector gives authors crash reports, Warden denials and health rates (author dashboard) | 17.6 |
| R6 | A cloned repo may propose folder settings and team packs, which the person accepts | 11.3, 17.7 |
| R7 | Backends as plugins are data only (ACP presets, model lists), never Luau backends | 14.4 |

### 4.3 Approved new ideas

| Idea | Where |
|---|---|
| Trust card on listing and install | 17.3 |
| Permission diff on update | 17.2 |
| Signed revocation feed | 17.4 |
| Agent-written plugins on probation | 17.5 |
| One guard for every agent CLI through H7 hook points | 8.6 |
| Author dashboard | 17.6 |

### 4.4 Scope limits

- Not in scope: bridge plugins.
- Undecided, designed for, not planned: the import bridge (Claude Code plugins, skills, MCP) and away mode (section 18).
- Upcoming restructure: threads will not be tied to one model or backend. This spec is written for that world (section 5.2).

### 4.5 The person's request on errors

The request that started this work asks for proper error codes and classification across the repo, for core and plugins alike. Section 7 does that. It extends contract 8.9 and task D4, and it is in the foundation layer so that every later task can use it.

### 4.6 Questions decided (30 December 2026)

The owner approved all four questions the review left open. Each is decided; none is open.

| # | Decision | Where |
|---|---|---|
| Q1 | The collector keeps a hash of the install id for 24 hours, in an expiring key, to allow one batch per install per day; never in the aggregates | 17.6 |
| Q2 | `hooks:check` needs consent at install, like the other hook scopes | 8.1 |
| Q3 | After "keep", an agent edit still needs the person's approval with the code diff; only the dry run becomes optional | 17.5 |
| Q4 | Name-keyed rules widen to the neutral kind form: `Bash(x)` reads as `run(x)` on every backend | 14.3 |

### 4.7 Approved services (30 December 2026)

| # | Service | Where |
|---|---|---|
| S1 | Hooks: the fixed hook points as one service | 23.2 |
| S2 | Context: pull-based context providers | 23.3 |
| S3 | Models: one-off model calls through the thread's backend | 23.4 |
| S4 | Schedule: server-owned timers and recurring jobs | 23.5 |
| S5 | Editor: open a file or a diff in the person's editor | 23.6 |

Later, not planned: Code and Review (23.7). The rule for adding a service is in 23.1.

## 5. How v3 sits on the contract

### 5.1 Which v3 part needs which contract part

The contract runs (a) intents, then (b) typed state, then (c) schema scopes, then (d) silent failures (contract decision 14). v3 work starts only where its contract part has merged.

| v3 part | Needs from the contract | Why |
|---|---|---|
| Error classes (7) | (c) C1 to C3, alongside (d) D4; (d) D10 for client routing | the generator must be stable before `[errors]` gains keys; D4 writes the reference the classes go into; D10 is the warnings sink the SDK routes through |
| Typed thread events (8.5) | (b) B1 to B3, (c) C3 | typed enums, the log kind registry and the generated `.d.luau` |
| Hook points (8) | (c) C1 to C4, (d) D5 and D6 | hook scopes are default-deny scopes; hook faults use the loud-once books |
| Ask and picker (9) | (a) A1, A4, A8 | the `ask` intent, the caller and the SDK intent surface |
| Keys, commands, settings metadata (10) | (a) A6, (b) B4, (d) D8, D9 | catalog actions, one `catalog.Command`, namespaced ids and the `conflicts` prop |
| Settings layers (11) | (b) B6, (d) D8 | one owner for selection, namespaced setting ids |
| Lazy triggers (12) | (c) C4, C7 | `FORCED_EAGER` becomes scope data; check rejects dead triggers |
| Plugin-to-plugin APIs (13) | (c) C10, (d) D5 | harness production gates; cross-plugin faults in the plugin log |
| Model tools (14.1) | (c) C7, C12 | the parked status and `PARKED_REFUSES_FROM` that v3 lifts |
| Backends as data (14.4) | (b) B4, (c) C5 | provider facts in the catalog; consent from scope data |
| Dev folders from config, reload leaves nothing behind (16.1) | none | starts now |
| `h7 plugin dev`, fork (16.1) | (c) C2 | new `plugins` calls need scopes in the contract's model |
| Shipped types, docs (16.2, 16.4) | (c) C3, C11 | committed service `.d.luau`, generated reference |
| `health()` (16.3) | (d) D5, D6 | the fault book and refusal counts it reports with |
| Pin, rollback, permission diff (17.1, 17.2) | (c) C5, C6b | lock format with `consented` (v3 adds lock format 3 on top), incompatible builds |
| Trust card (17.3) | (b) B2b, (c) C6 | `Plugin.trust`, `trust` in `marketplace.json` |
| Revocation feed (17.4) | registry side: none; server side: (c) C6b | the index reader |
| Agent-written plugins (17.5) | v3 tools, dev loop, dry run, trust card | |
| Author dashboard (17.6) | v3 error classes and `health()` | |
| Team packs (17.7) | v3 folder settings, pin, kind-keyed rules (14.3) | |
| Registry quality, scan, compat, provenance (17.8) | none | starts now |
| Hooks service (23.2) | as hook points | |
| Context service (23.3) | (c) C1 to C4; v3 MCP endpoint and native tools for the agent side | scopes, declaration grants, derived triggers |
| Models service (23.4) | (c) C1 to C3, (b) B4, B6 | scopes; provider facts and the selection owner |
| Schedule service (23.5) | (c) C1 to C4, (a) A1, A4, (d) D5, D6 | scopes and triggers; caller kind `schedule`; loud-once faults |
| Editor service (23.6) | (a) A1, A4, A8 | intents, the caller, the SDK intent surface |

### 5.2 Backend-neutral keys

The coming restructure lets one thread move between backends and models freely. Every v3 surface uses only these keys:

| Key | What it is | Stable across a backend switch |
|---|---|---|
| thread | the H7 thread address, `h7://<owner>/<node>/thread/<id>` | yes |
| turn | the `seq` of the turn's `turn_started` log entry | yes |
| call | the `seq` of the `tool_call` log entry | yes |
| tool kind | `thread.ToolKind`, and the `ToolView` H7 derives | yes |
| tool name | the name the backend reported | no: information only |
| backend | the provider id that ran the turn | no: information only |

Rules:

- A hook input, an event envelope, a tool call and a context request carry thread, turn and call. They may carry backend and tool name for display. The docs and the scaffold teach matching on tool kind and `ToolView`, never on a raw tool name like `Bash` or `shell`.
- `ToolView` gains two neutral input fields, filled by each backend's parser: `command = string?` (the command line of a `run` tool) and `paths = list<string>` (the files an `edit`, `create` or `look` tool names). A hook or rule reads these, never a backend's own input field. `input_json` stays for display and for tools H7 cannot normalize.
- Approval rules match the same keys (14.3), so a rule kept on Claude still holds after a swap to Codex.
- No v3 type carries a CLI's wire format. Backend parsers map CLI events into thread events before any plugin sees them (the existing `server/backends/contract/src/event.rs` path).
- Registrations are per plugin, not per backend. A swap (`thread.swap_backend`, `backend_swapped` event) never re-registers a hook or a tool. The host re-offers plugin tools to the new backend session (14.1) and re-reads hook coverage (8.6).
- H7-side hook points (`prompt.before_send`, `turn.on_stop`) run in the thread actor, so they work on every backend by construction.

## 6. Where this spec extends the contract

Each extension is additive and follows the `fields.lock` rule (contract 5.2): every new field on an existing message is `T?`, a list or a map.

| # | Contract part | Extension | Section |
|---|---|---|---|
| X1 | 8.9, D4 (`h7 explain`, `docs/errors.md`) | `[errors]` gains `class` and `retry` in the schema, Rust, miette and the new client code table; `ServiceError` and `gateway.Failure` carry them; the existing plugin `[errors]` and `H7Error` gain lowercase `class` and `retry` | 7 |
| X2 | 7.1 (schema keys), 7.3 (grant calculator) | `[hooks.<name>]` in service files; a local `hooks` service with scopes `check`, `rewrite`, `continue`, all install consent; a manifest `[hooks.<key>]` grants its scope | 8.1, 8.4 |
| X3 | 7.1 (schema keys) | `level` (`stable`, `proposed`, `internal`), `since` and `deprecated` on calls, events and hook points | 16.5 |
| X4 | 6.1, 6.4 (typed state, `kinds.ts`) | a `ThreadEvent` envelope with `turn` and `backend` for plugins, stamped by the host from two new `Thread` props | 8.5 |
| X5 | 5.2 (`intents.toml` 1.0.0) | intents 1.1.0: `multi` form, choice `group`, `preview`, `pattern`, `who`, paged sources; `ViewKind` gains `pack` | 9, 17.7 |
| X6 | 6.5 (`catalog.Command`) | typed `args`, `aliases`, `category`, `hidden`; `plugin.complete` | 10.1 |
| X7 | 5.7 (catalog actions), A8 (`keymap`) | one reserved key list in `actions.toml`; the documented `[keys]` format honoured again, plus `[aliases]` | 10.2 |
| X8 | 8.8 (namespaced settings) | folder and thread layers, `origin` and `layers` on `catalog.Option` | 11 |
| X9 | 6.1 (`Trust` enum) | `Trust` gains `agent = 4` | 17.5 |
| X10 | 7.4 (consent on new methods) | a full grant diff on update: scopes, hosts, programs, hooks, tools, outside-sandbox items | 17.2 |
| X11 | 7.6 (parked capabilities) | v3 unparks `tools.invoke` and `tools.register`; new reserved manifest keys are refused with a coded error | 14.1, 18.3 |
| X12 | 7.8 (harness) | harness drivers for hooks, events, tools, context, two plugins at once and dry run | 16.6 |
| X13 | 6.2 (backend facts) | `catalog.Provider` gains `hook_coverage` and `plugin_tools` | 8.6, 14.1 |
| X14 | 5.4 (`inv:Fail(text)`) | `inv:Fail` also takes an `H7Error` from `h7:Error`, so a reply carries a plugin code | 7.4 |
| X15 | 5.2 (`Reply.code`, "when tone is error") | `Reply.code` may be set at any tone: a `policy` code replies with tone `normal`, a `user` code with `warn` | 7.2 |
| X16 | none (`.h7/config.toml`, documented in `docs/guide/config.md`) | folder trust: `[settings]` and the pack tables of the existing folder file apply only after the person accepts; `[git]` and unbind-only `[keys]` keep their current rules | 11.3, 17.7 |
| X17 | 5.2 (`intents.toml`), 5.6 (allowed declines) | intents 1.2.0: `ViewKind` gains `editor = 9` and `diff = 10`; `View` gains `path?`, `line?`, `column?`, `diff?`; declines `not_local` and `no_editor` | 23.6 |
| X18 | none (`usage.toml`) | `usage.plugin_called` gains `thread?` and `purpose?` | 23.4 |
| X19 | 7.3 (grant calculator) | `[context.<source>]`, `[models]` and `[schedule.<name>]` declarations grant their scopes in `catalog::uses`, as `[hooks.<key>]` does; `backends.complete` becomes `level = "internal"` | 23 |

## 7. Error codes and classes (repo wide)

### 7.1 What exists

Codes are declared in four places today, and none of them says who must act:

| Where | What it holds |
|---|---|
| Schema `[errors.<name>]` in 24 service files today (25 once contract `intents.toml` lands) | `doc`, `message`, `next`, `fields`; generated into `ERRORS` tables and `ErrorSpec { code, title, next, doc }` (`server/errors/src/registry.rs`) |
| Rust `BUILTIN` in `server/errors/src/registry.rs`, `server/backends/contract/src/codes.rs`, `server/backends/runtime/src/codes.rs` | about 214 codes; `h7_errors::Code` accepts only `h7/` names as `&'static str` (`server/errors/src/code.rs`) |
| The miette `h7::services::...` and `h7::gen::...` codes | documented by contract D4, not classified |
| SDK and TUI literals in `sdk/ts/src/client` and `clients/tui/src` | about 13 codes declared nowhere: `h7/sdk_timeout`, `h7/sdk_closed`, `h7/sdk_decode`, `h7/sdk_refused`, `h7/sdk_reconnected`, `h7/sdk_not_attached`, `h7/client_unpaired`, `h7/tui_unbound`, `h7/tui_no_address_of`, `h7/wire_busy`, `h7/wire_not_admitted`, `h7/conflict`, and the `h7/warden_` prefix match |
| Plugin `[errors.<code>]` in `plugin.toml` | `level` (`info`, `warn`, `error`), `message`, `help` (`server/plugins/host/src/manifest/parse/v2.rs`, used by `v3.rs`); `h7:Error(code, vars)` returns an `H7Error` table `{ code, message, next?, vars? }` with code `"<plugin>/<code>"` (`types/Global.d.luau`, `types/Core.d.luau`) |

Clients pick the kind of an error by matching code text: `clients/tui/src/connection/sdk/errors.ts` maps `_not_found`, `_invalid`, `_too_large` and the `h7/warden_` prefix to a kind. The model gets the same text as the person. The contract adds `h7 explain` and one reference page (D4). This section adds the class, and extends what exists rather than adding a second error API.

### 7.2 The class and retry keys

Schema `[errors.<name>]` gains two keys. `ErrorSpec` gains two fields. The keys it has today (`doc`, `message`, `next`, `fields`) are unchanged.

```toml
[errors.hook_timeout]
doc = "A plugin's hook did not answer before the chain's deadline."
message = "{plugin} took longer than {ms} ms on {point}"
next = "tell the plugin's author, or turn the plugin off in /plugin"
class = "author"
retry = "yes"
fields = { plugin = { n = 1, type = "string" }, ms = { n = 2, type = "u64" }, point = { n = 3, type = "string" } }
```

| Class | Who must act | Examples | Shown |
|---|---|---|---|
| `user` | the person, now | bad argument, unknown command, consent declined | `reply` to the caller (contract 5.4), tone `warn` |
| `config` | the person, in a setting or file | bad setting value, bad `.h7/config.toml`, missing backend login | one notice with `next` until fixed |
| `policy` | nobody: a rule, scope or approval worked as meant | `h7/denied`, a hook deny, a revoked plugin | `reply` or row, tone `normal`; never "error" |
| `author` | the plugin's author | manifest fault, a Luau error, a hook timeout, a refusal against its own grant | plugin log, `/plugin`, one notice per version (contract 8.1); counted for the author dashboard (17.6) |
| `environment` | the world outside H7 | network down, program missing, disk full, rate limit | `reply` or notice with `next`; retry by `retry` |
| `h7` | the H7 team | `h7/internal`, a broken invariant | `server.log` in full, a short notice that points at `h7 bug` |

`retry` is `no`, `yes` (safe to try again now) or `backoff` (try again later; the SDK and runtime back off).

Every code gets both keys, wherever it is declared:

- **Schema codes:** in the service file. The generator refuses a code without both keys once the classification tasks land (plan V0.2e).
- **Rust `BUILTIN` and backend codes:** in their `ErrorSpec` entries. `h7-lints` refuses a new `h7/...` code in Rust without a spec, as today, and now also without a class.
- **Miette codes:** the D4 reference gains a class column; each `h7::services::...` and `h7::gen::...` code is classified in the table D4 generates from.
- **SDK and TUI codes:** declared in a new errors-only schema file, `server/services/schema/local/client.toml`, with a class each, so they reach the generated `ERRORS` table like every other code. A TS lint (in `devtools/lints/tests/it`) fails on an `h7/` string literal in `sdk/ts/src` or `clients/tui/src` that names no declared code. A prefix match such as `"h7/warden_"` names no code, so it fails too.

### 7.3 Routing by class

- **The class travels with the error.** The `ServiceError` envelope (emitted by `server/services/gen/src/emit/proto.rs`) gains `class` (6) and `retry` (7), and `gateway.Failure` gains the same. The server fills them from the spec of the code it raises, plugin codes included. Clients never look a class up to route an error.
- `@h7/client` `classOf(err)` reads the wire field. Only when an older server leaves it unset does it fall back to the generated `ERRORS` table, then to the catalog's `plugins.Plugin.errors` for a plugin code, then to "unclassified" (shown as today). `presentError(err)` picks tone and placement from the class. No client matches on code text: `clients/tui/src/connection/sdk/errors.ts` loses its suffix and prefix rules and maps from `class` and `retry`.
- **Rust.** `server/errors` gains a runtime-owned plugin code (`PluginCode { plugin, name }`, owned strings, checked against the plugin's declared codes when the host loads the manifest). `H7Error` carries either an `h7/` `Code` or a `PluginCode`, so a plugin failure is an `H7Error` like any other and reaches the envelope with its class.
- **Luau.** The `H7Error` table a plugin gets today keeps its shape: lowercase `code`, `message`, `next` and `vars`. It gains two optional fields, lowercase `class` and `retry`. Nothing is renamed or removed, and `tostring(err)` gives the same text as today, so a 3.0 plugin that reads `pcall` results keeps working (section 19).
- Tool errors returned to a model (14.1) are worded by class. `policy` says "the person's rules do not allow this; do not retry". `environment` with `retry = "backoff"` says "try again later". `author` says "this tool is broken; tell the person". The model never sees `next` text written for people.
- The author dashboard counts only `author` and `h7` classes.
- `docs/errors.md` groups codes by class. `h7 explain` prints the class and what it means.

### 7.4 Plugin codes: classify what exists

Plugins already declare codes in `plugin.toml` and raise them with `h7:Error`. v3 keeps that API and adds two keys:

```toml
[errors.rate_limited]
level = "warn"
message = "GitHub said to wait {seconds} s"
help = "try again in a minute"
class = "environment"
retry = "backoff"
```

```luau
return inv:Fail(h7:Error("rate_limited", { seconds = 30 }))
```

- **The keys.** `class` and `retry` take the values of 7.2. `level` stays and keeps its meaning: the tone the error is drawn in where its class puts it (`info`, `warn`, `error`). `class` decides who must act and where it shows. `help` stays the plugin key for the next step and fills `next` on the wire and in the `H7Error` table, as today.
- **Unclassified codes.** A plugin code without `class` keeps working. `plugin check` warns; `check --strict` and the registry refuse it. At run time it is shown as today and is not counted for the author dashboard.
- **The code** is `<plugin>/<name>`, here `github/rate_limited`, as `h7:Error` makes it today. A declared name is lowercase letters, digits and `_` (as today), so it cannot name `h7/` or another plugin.
- **Raising.** `h7:Error(code, vars)` stays the one way to make a plugin error. `inv:Fail` takes either the text of contract 5.4 or an `H7Error` (extension X14). `error(h7:Error(...))` raises it. Per-plugin types (16.2) type the `code` argument as the union of the plugin's declared codes.
- A plugin may rethrow an `h7/` error it received unchanged. It may not make a new one: `h7:Error` refuses a code with a `/`.
- An uncaught Luau error with no code becomes `h7/plugin_error`, class `author`, with the traceback in the plugin log (contract 8.2).
- Plugin codes go into the catalog (`plugins.Plugin.errors = list<ErrorInfo>`, with class and retry), so `h7 explain github/rate_limited` works offline for installed plugins, and `classOf` can fall back to it.

## 8. Typed events and hook points

### 8.1 Hook points in the schema

A hook point is declared in the service file of the thing it guards. v3.1 declares three, all in `thread.toml`:

```toml
[hooks.tool_check]
name = "tool.check"
doc = "Before a tool runs: a plugin may stop it or make H7 ask the person first."
scope = "hooks:check"
input = "ToolCheck"
verdicts = ["pass", "ask", "deny"]
combine = "strictest"
deadline_ms = 250
fail = "ask"
fail_choices = ["ask", "deny"]

[hooks.before_send]
name = "prompt.before_send"
doc = "Before a message goes to the agent: a plugin may rewrite it, add context, or hold it back."
scope = "hooks:rewrite"
input = "BeforeSend"
verdicts = ["pass", "rewrite", "add_context", "block"]
combine = "sequence"
deadline_ms = 1000
fail = "pass"
fail_choices = ["pass", "block"]

[hooks.on_stop]
name = "turn.on_stop"
doc = "After a turn ends: a plugin may ask the agent to keep going, with a new message."
scope = "hooks:continue"
input = "OnStop"
verdicts = ["pass", "continue"]
combine = "first"
deadline_ms = 2000
fail = "pass"
fail_choices = ["pass"]
```

| Key | Meaning |
|---|---|
| `name` | The point's public name in Luau and docs. Dotted, stable within a major API version. |
| `scope` | The scope a plugin must hold. Hook scopes live in `server/services/schema/local/hooks.toml` (a local service, contract 7.1). |
| `input` | A type in the same file. It may use only backend-neutral keys (5.2). |
| `verdicts` | A subset of `thread.HookVerdict`. |
| `combine` | `strictest` (deny over ask over pass; stop at the first deny), `sequence` (each hook sees the last one's output), or `first` (the first non-pass verdict wins). |
| `deadline_ms` | One deadline for the whole chain, at most 5,000. |
| `fail` | What a fault (error, timeout, bad verdict) or a lost holder (8.3) counts as, by default. |
| `fail_choices` | What a plugin may choose instead with `fail = ...` in its manifest. A security plugin can pick `deny` on `tool.check`. |

Generator rules (plan V0.4):

- `thread.HookVerdict` is `{ pass = 1, ask = 2, deny = 3, rewrite = 4, add_context = 5, block = 6, continue = 7 }`. A value named `allow`, `approve` or `accept` is refused, in any enum used as a hook verdict. A golden test keeps it that way.
- A `strictest` point may list only `pass`, `ask` and `deny`.
- `fail` and every `fail_choices` value must be in `verdicts`. On a `strictest` point neither may be `pass`, so a guard that faults, times out or is lost never lets a request through. This keeps today's gate rule: a request is auto-allowed only if every hook answered in time (`gate.rs`).
- The input type may not contain a field typed as a backend's own message.
- Each hook point generates its Luau types, its docs page and a harness driver.

Hook scopes (`local/hooks.toml`):

| Scope | Points | Sensitive | Consent | Eager |
|---|---|---|---|---|
| `check` | `tool.check` | yes: it can only narrow, but it reads every tool call's full input (commands, file contents, possibly secrets) | install | yes: a gate must never be missed by a lazy load |
| `rewrite` | `prompt.before_send` | yes: it changes what the agent reads | install | yes |
| `continue` | `turn.on_stop` | yes: it spends the person's money | install | yes |

The trust card (17.3) words `check` as "sees every command and file change the agent makes". It stays narrow-only: holding it never lets a plugin allow anything.

Later points are added the same way and are not planned here: `compact.before`, `model.before_request`, `tool.offer`. Adding a point is a minor version of `thread`; removing or changing one is a major version.

### 8.2 Inputs

```toml
[types.ToolCheck]
fields = { thread = { n = 1, type = "address" }, turn = { n = 2, type = "u64" }, call = { n = 3, type = "u64?" }, kind = { n = 4, type = "ToolKind" }, view = { n = 5, type = "ToolView?" }, tool = { n = 6, type = "string", doc = "As the backend named it. Display only." }, input_json = { n = 7, type = "string" }, backend = { n = 8, type = "string", doc = "Display only." }, mode = { n = 9, type = "string?" } }

[types.BeforeSend]
fields = { thread = { n = 1, type = "address" }, text = { n = 2, type = "string" }, images = { n = 3, type = "u32" }, context = { n = 4, type = "list<ContextChip>" }, origin = { n = 5, type = "SendOrigin" } }

[types.OnStop]
fields = { thread = { n = 1, type = "address" }, turn = { n = 2, type = "u64" }, status = { n = 3, type = "TurnStatus" }, last_text = { n = 4, type = "string", doc = "The last 4 KB of agent text." }, rounds = { n = 5, type = "u32", doc = "Continues already run for this person's message." } }
```

`SendOrigin` is `{ person = 1, plugin = 2, queue = 3, continue = 4 }`. `call` is unset when the backend asks before it logs the call. `view` carries the neutral `command` and `paths` (5.2); a handler reads those, not `input_json`, which stays for display.

### 8.3 Running the chain

The plugin host runs a chain when the thread actor calls `plugins.run_hook(point, input, deadline)`, a new internal call in `plugins.toml` (`I0`, scope `plugins:hooks`, `grantable = false`).

1. **Who runs.** Every plugin that holds the point's scope and registered a handler, in this order: tier first (`user`, then `builtin`), then the manifest `priority` (-100 to 100, default 0, higher first), then plugin name. `user` is anything the person installed, agent-written plugins and plugins a team pack installed included. `builtin` is a default plugin. A team pack's approval policy is not a plugin and has no tier: it loads as rules (14.3, 17.7).
2. **Deadline.** One deadline for the chain. Each hook gets what is left. A hook that overruns is a fault.
3. **Faults.** An error, a timeout, a verdict the point does not allow, or a rewrite larger than the point's cap counts as the plugin's `fail` choice. Each fault raises `h7/hook_fault` or `h7/hook_timeout` (class `author`) loud-once through the contract's books (contract 8.1): counted per `(plugin, point)`, one notice per plugin version, a row in `/plugin`.
4. **Lost holders.** A plugin that holds a hook scope and was stopped by faults or crashed stays in the chain as lost. It counts as its `fail` choice on every run until the person fixes, disables or removes it. This is today's `Verdicts.lost` rule (`server/threads/src/approval/gate.rs`) applied to every point: a crashed guard's deny does not vanish. A plugin the person stopped or disabled leaves the chain at once.
5. **No allow.** A `strictest` chain ends at pass, ask or deny. Pass means "the gate goes on as it would without plugins". The approval gate's own rules, the mode and the person decide the rest. This is the 0.6 narrow-only rule (`server/threads/src/approval/gate.rs:1-11`) applied to every plugin.
6. **Record.** Every verdict other than pass, and every fault, is logged as a new replicated event `thread.hooked { point, plugin, verdict, reason?, ms, code? }`. Clients draw it as a small row: "edited by autotitle", "held back by guard: tests are red". A rewritten message carries `taint = plugin:<name>` (the existing `taint::PLUGIN` mark).
7. **Caps.** A rewrite may not grow the text past 64 KB. `add_context` follows the existing chip limits (8 chips, 64 KB each). `continue` runs at most `hooks/max_continues` times per person's message (default 3, a global setting) and stops early when the thread hits its spend limit.
8. **Trace.** `h7 debug --kind hook` shows each chain: points, plugins, verdicts, times (contract 8.5 tap).

### 8.4 Luau API

```luau
local Hooks = h7.Hooks

local handle = Hooks:On("tool.check", function(req: Hooks.ToolCheck): Hooks.CheckVerdict
    local command = req.View and req.View.Command or ""
    if req.Kind == "run" and string.find(command, "git push", 1, true) then
        return { Deny = "tests are red" }
    end
    return "pass"
end)
```

- `Hooks:On(name, fn)` returns a handle (principle 6). One handler per point per plugin.
- `req.Kind` is a `thread.ToolKind` value (`run`, `look`, `edit`, `create`, `web`, `agent`, `plan`, `mcp`, `other`). `req.View.Command` and `req.View.Paths` are the neutral input (5.2).
- Verdicts are `"pass"`, `"ask"`, `{ Ask = reason }`, `{ Deny = reason }`, `{ Rewrite = text }`, `{ AddContext = chip }`, `{ Block = reason }` and `{ Continue = message }`, typed per point by the generated `.d.luau`.
- **The "don't ask again" offer.** On `tool.check`, a `pass` or `ask` verdict may also shape the offer the approval card makes, as hooks can today (`OfferChoice { suppress, scopes }` in `gate.rs`): `{ Pass = true, Offer = "none" }` removes it, `{ Ask = reason, Offer = { "thread" } }` keeps only the scopes listed (`RuleScope` names). A hook can only remove the offer or remove scopes from it, never add one. In the schema this is `HookVerdictOut.offer = OfferChoice?`.
- The handler runs as a task in the plugin's VM under its budget. It may call other services within the deadline.
- `Hooks:Coverage(thread)` returns the current backend's coverage of each point (8.6).

The manifest declares each point it uses, with a reason shown at install:

```toml
[hooks.tool_check]
why = "Stops git push while the test plugin says tests fail."
priority = 0
fail = "deny"
```

**One rule for the scope.** The manifest names a point by its schema key (`[hooks.tool_check]`); Luau names it by its dotted `name` (`"tool.check"`); `registry::HOOKS` maps one to the other. A `[hooks.<key>]` declaration is what grants the point's scope: the grant calculator (`catalog::uses`, contract 7.3) adds `hooks:<scope>` for each declared point, as it adds `exec:<program>` for each declared program, and consent follows the scope (`install` for all three). No other entry is needed, and a `hooks` entry in the plugin's service list is refused as a second way to say it.

`plugin check` refuses a `Hooks:On` without a declaration, a declaration without a handler, an unknown point, a `fail` not in `fail_choices`, and a `hooks` service entry. The same `catalog::uses` runs at check and at start, so check and the host agree (contract C12).

### 8.5 Typed thread events for plugins

Plugins today get `Threads.Appended(thread, seq, kind)` and decode transcript JSON themselves. v3 gives them the decoded event.

```luau
local sub = h7.Threads.Events:Connect({ Kinds = { "tool_result", "turn_ended" }, Thread = nil }, function(ev)
    -- ev.Thread, ev.Seq, ev.Turn, ev.Kind, ev.AtMs, ev.Backend, ev.Body (typed by Kind)
end)
```

- The envelope is `threads.ThreadEvent { thread, seq, turn, kind, at_ms, backend, body }` (extension X4). `body` is the event's own schema type, decoded by the runtime through `DESCRIPTORS` and typed by a generated Luau union over the log kinds (contract B3 `KINDS`).
- `turn` and `backend` are stamped by the plugin host when it delivers the event, not by a deriver. Derivers stay pure functions of one entry (`server/threads/src/derive.rs`). They write two props on the `Thread` node, each from one entry: `turn` (set by `turn_started` to its seq, cleared by `turn_ended`) and `backend` (set by `thread.created` and `backend_swapped`). The host reads both from the node as it delivers each entry. Outside a turn, `turn` is unset.
- The host filters by kind and thread before it sends anything into a VM. A subscriber that falls behind by more than 1,000 events is closed with `h7/svc_busy` and may subscribe again, as `threads.toml` already defines for `appended`. The connection's error callback gets the code and the last seq it delivered, so the plugin can read what it missed with `threads.transcript`. There is no gap marker.
- Reading event bodies needs the scope that `threads.transcript` needs today. No new trust.
- `Threads.Appended` stays through 3.x, marked `deprecated` (16.5), and is removed at the next major.
- After-the-fact observation (`tool.after` in the research) is this event stream (`tool_result`), not a hook point.

### 8.6 One guard for every agent CLI

`tool.check` runs inside H7's approval gate, which every backend's tool request passes through. Each backend says how much it lets H7 see, in `backend.toml`:

```toml
[hooks]
tool_check = "all"     # all | asked
```

| Backend | `tool_check` | How |
|---|---|---|
| `claude` | `all` | the `PreToolUse` callback H7 already registers for every tool (`server/backends/claude/src/wire.rs`) runs the chain once and answers from it: deny becomes a deny decision with the reason, ask makes Claude send `can_use_tool`, which H7 already routes into its approval gate (`server/backends/claude/src/parse.rs`), pass answers "no change" as today |
| `api` | `all` | H7 runs the tools itself (`ApiTool`, `server/backends/api/src/engine.rs`) and gates each call |
| `codex` | `asked` | only tool requests Codex sends for approval reach the gate |
| `acp` | `asked` | only `session/request_permission` reaches the gate |

**One decision per call.** A tool call can reach H7 more than once: Claude's `PreToolUse` and then its `can_use_tool` for the same call, or a plugin tool's MCP call after the backend already asked about it (14.1). The gate keeps one decision per `(thread, call)`, keyed by the backend's tool use id until the `tool_call` entry gives a seq. The chain runs once per call. A second request for the same call reuses the chain's verdict and goes straight to the approval card or the stored answer; it never runs `tool.check` again and never shows a second card. The cache entry ends when the call's `tool_result` is logged.

- `catalog.Provider` gains `hook_coverage = list<HookCoverage>` (extension X13). `prompt.before_send` and `turn.on_stop` are `all` on every backend, because H7 runs them.
- When a thread's mode or backend makes coverage of a held point less than `all`, the person sees one notice per thread (`h7/hook_coverage`, class `config`): "guard cannot see tools Codex runs without asking in this mode". A guard plugin can read `Hooks:Coverage` and report it in `health()`.
- On a backend swap mid-thread, coverage is read again from the new provider and the same chain keeps running. Nothing re-registers.
- The other Claude callbacks H7 registers (`UserPromptSubmit`, `Stop` and so on) keep answering "no change". H7's own points run in the thread actor instead, so a guard written once works on every backend.

## 9. One picker and input primitive

The contract gives every plugin `inv:Ask` and `UI:Ask` with forms `confirm`, `pick` and `text` (contract 5.4). v3 makes it the one primitive for every choice.

### 9.1 Intents 1.1.0 (extension X5)

`intents.toml` goes to 1.1.0, an additive minor bump:

- `AskForm` gains `multi = 4`. The answer's `Value` is a JSON list of ids.
- `AskChoice` gains `group = string?` and `keywords = list<string>`.
- `Ask` gains `preview = View?` (a mount of the asking plugin, redrawn as the highlight moves; the client sends the highlighted id through `plugin.ui_event`), `pattern = string?` (a regex the client checks before it sends a text answer; the server checks it again) and `who = AskWho?` (`any = 1`, `caller = 2`; unset means `any`). Field number 12 on `Ask` is reserved for away mode's `if_away` (18.2).
- `Ask` gains `source = string?`. When set, the choices are not in the node. The client pages them with a new call `plugin.ask_page(prompt, query, page) -> AskPage { choices, more }`, stamped with the caller by the gateway. Lists over 200 items must use a source. The `Prompt` node stays small and replicated.
- `ViewKind` gains `pack = 8` for the team pack consent view (17.7).

Luau:

```luau
local answer = inv:Ask({
    Form = "pick",
    Question = "Open which worktree?",
    Source = function(query: string, page: number): { Choices: { UI.Choice }, More: boolean }
        return list_worktrees(query, page)
    end,
    Preview = "preview",
})
```

### 9.2 One item shape everywhere

`AskChoice` is the item shape for pickers, command argument completion (10.1), `@` context sources (14.2) and the replaceable picker (9.3). A client draws one picker component for all of them.

### 9.3 A replaceable picker

A picker provider only draws. It never answers. Answering a prompt is the window's alone: `prompt:answer` is a client tool and not grantable (contract 7.1), and the answer always goes through `gateway.answer_prompt` from the window.

- H7 defines a named interface `picker` 1.0 (13.2). It is a mount contract, not an export: a provider declares `[provides] picker = "1.0"` and a mount named `picker`. `check` verifies the mount exists.
- A plugin that provides it is offered in the setting `ui/picker` (default: the client's own picker). The person picks the winner.
- **Client to provider.** The client opens the provider's `picker` mount for the ask and feeds it with `plugin.ui_event`, the path every mount already uses: `ask_shown { prompt, form, question, choices or source }`, `ask_query { text }` and `ask_highlight { id }`. Exports are plugin-to-plugin only, so the SDK never calls a plugin export.
- **Provider to client.** The provider draws a UI tree. Each choice row carries its choice id. It has no call that answers.
- **The answer.** The person moves and confirms in the window. The client sends the confirmed id (or ids, for `multi`) with `gateway.answer_prompt`, after checking each id is one of the ask's choices or came from the ask's `source`. The reply line shows the label from the ask itself, not from the provider's drawing.
- **Forms.** A provider draws only `pick` and `multi`. `confirm` and `text` asks are always native, so no plugin draws another plugin's yes or no, destructive confirms included. Consent, install, trust card and `pack` asks are always native.
- When the provider faults or does not draw within 500 ms of the ask, the client draws its own picker and the fault is counted (class `author`).

## 10. Keys, commands and settings metadata

### 10.1 Commands (extension X6)

The contract gives `catalog.Command` `usage`, `needs_thread`, `takes_args`, `arg_option` and `shadowed_by` (contract 6.5). v3 adds:

```toml
[commands.review]
description = "Review the current diff"
category = "git"
aliases = ["rv"]
hidden = false

[commands.review.args.target]
kind = "choice"        # text | choice | thread | path | model | option
required = false
complete = true
doc = "A branch or commit"
```

- `catalog.Command` gains `args = list<CommandArg>`, `aliases = list<string>`, `category = string?`, `hidden = bool?`. `usage` is generated from `args` when the manifest gives none.
- `complete = true` makes the client call `plugin.complete(name, arg, partial, caller) -> list<AskChoice>` (new, in `plugin.toml`). `thread`, `path`, `model` and `option` kinds complete in the SDK from the catalog with no plugin call.
- Aliases follow the contract's precedence and collision rules (contract 6.5, 8.8). An alias that collides is dropped and listed in `conflicts`.

### 10.2 Keys (extension X7)

- One reserved key list, as data, in `actions.toml` `[reserved]`. It replaces `CORE_KEYS` and `INPUT_KEYS` in `server/plugins/host/src/manifest/keys.rs` and the TUI's derived list in `clients/tui/src/input/keymap.ts`. `plugin check` and `@h7/client` `keymap` both read the generated list.
- **The user layer keeps the documented format.** `docs/guide/config.md` (Keys) already documents `[keys]` in `config.toml`: `leader`, an action id mapped to one chord or a list of chords, `[]` to unbind, and a folder `.h7/config.toml` `[keys]` that may only unbind. That format is the user layer. v3 adds nothing to it except `[aliases]` for commands:

```toml
[keys]
leader = "ctrl+g"
"git.status" = ["ctrl+b", "<leader>g s"]
"agents.plan" = []                  # unbind

[aliases]
"r" = "review"
```

- **What 0.6 honours today.** Nothing: the page describes the 0.5 behaviour. `server/config/src/partial.rs` knows only `[limits]` and `[isolation]`, and the TUI builds its keymap from the action registry and plugin bindings with no user layer. v3 brings the documented format back, and the guide says so until it lands.
- `server/config/src/partial.rs` learns `[keys]` and `[aliases]`, and the folder layer reads `[keys]` from `.h7/config.toml` with the documented unbind-only rule. The catalog applies them with `source = "user"` or `source = "folder"`. `@h7/client` `keymap(actions, userBindings)` (contract A8, in `sdk/ts/src/client/intents.ts`) merges them. A user chord that hits a reserved key is refused with `h7/key_reserved` (class `config`). The reserved list in the guide is generated from `[reserved]`.
- Which-key and help in every client come from catalog `actions` with their `doc`, `mode` and `source`.
- Not planned: `when` expressions on keys.

### 10.3 Settings metadata

Setting metadata is already rich (`server/plugins/host/src/manifest/parse/setting.rs`). v3 adds `folder`, `thread` and `loosens` (11.1) and nothing else.

## 11. Layered settings: global, folder, thread

### 11.1 One rule

A plugin setting resolves thread, then folder, then global, then the manifest default. Each setting says which layers may set it:

```toml
[settings.model]
type = "string"
default = "haiku"
folder = true
thread = true
```

- `loosens = true` marks a setting that widens what the plugin does (an allow list, a host list, "run without asking"). A folder file may never set a `loosens` setting, a `secret`, or a `hosts` value. `plugin check` requires `loosens` on settings whose name or doc says allow, skip or bypass, as a warning the author can silence with `loosens = false`.
- Core settings follow the same order. Approvals keep their own rule: a folder can only narrow (contract leaves approvals unchanged).

### 11.2 Where each layer lives

| Layer | Stored in | Set by |
|---|---|---|
| global | `<home>/plugins/<name>/settings.toml` as today, under namespaced ids (contract 8.8) | `/settings`, `catalog.set` |
| folder | `<repo root>/.h7/config.toml`, `[settings]` table, namespaced ids (`"autotitle/model" = "sonnet"`) | the repo, accepted by the person |
| thread | the thread's `catalog.Selection.options`, as model, mode and effort are today | `catalog.set(id, value, layer = thread, thread)` |

- `catalog.set` gains `layer = SettingLayer?` (`global = 1`, `folder = 2`, `thread = 3`; unset means global) and `thread = address?`. The folder layer is never written by H7; it is the repo's file.
- `catalog.Option` gains `origin = SettingLayer?` and `layers = list<LayerValue>` (extension X8). The settings form shows "set by this repo" and "set for this chat", with "reset to global".
- The host reads the folder file through the workspace service and watches it. A change fires `Settings.Changed(key, layer, thread?)` in Luau within 1 s.
- A bad value in any layer keeps the next layer down and raises `h7/setting_invalid` (class `config`) once, shown to the person, not only the plugin log.

### 11.3 Repo trust (rule R6)

A repo's `.h7/config.toml` is untrusted input that came with a clone. The file already exists as a folder file: `docs/guide/config.md` documents `[git] coauthor` and unbind-only `[keys]` in it, applied with no acceptance.

- **Which tables are gated.** Only the tables v3 adds: `[settings]` and the pack tables (17.7, the approval rules and the reference to `.h7/plugins.lock`). The existing keys keep their current rules: `[git] coauthor` and unbind-only `[keys]` apply with no acceptance, as documented, because each can only turn something off.
- The first time a thread opens in a folder whose file sets gated tables, H7 shows one consent view (the `pack` view, 17.7) listing each value and its plugin. Until the person accepts, the gated tables are ignored.
- Acceptance is stored in `<home>/trusted-folders.toml` by a hash of the gated tables only, in a canonical form (keys sorted, comments and whitespace dropped), plus the hash of `.h7/plugins.lock`. An edit to `[git]`, `[keys]` or a comment does not ask again. A change to a gated table asks again, showing only what changed.
- Refused keys (`loosens`, `secret`, `hosts`, unknown ids) are shown greyed with the reason and never applied.

## 12. Lazy loading by trigger

The planner, causes and pre-load command listing exist (`server/plugins/runtime/src/rt/lazy.rs`). v3 finishes the trigger kinds and makes most of them implicit.

- `folder:<glob>` and `file:<glob>` fire when a thread opens or its working folder changes and the glob matches (files checked against the repo root, at most 2,000 entries walked). Today they make the plugin eager (`server/plugins/host/src/host.rs`).
- `tool:<name>` fires on the first call to one of the plugin's tools (14.1).
- `row:` stays parsed and eager. Row renderers are not in this spec.
- **Derived triggers.** With no `[load] on`, the host derives triggers from what the plugin declares: each command, key and tool is a trigger, and a hook scope or any scope with `eager = true` loads it at start. Most authors write no `[load]` table.
- `eager = true` without `eager_why` is a registry warning.
- `/plugin` and `h7 plugin dev` show why a plugin loaded (`cause`, already on the `Plugin` node).

## 13. Plugin-to-plugin APIs

### 13.1 What stays

`[exports] version`, `[dependencies]` with semver, `Plugins:Export` and `Plugins:Get`, calls as tasks in the provider under its budget, the cycle limit (`server/plugins/runtime/src/exports.rs`). The only shipped live export (`groups` to `agents`) cannot work by the code; both plugins are marked incompatible by the contract (contract 9.3), so v3 does not fix it in place. It adds the tests that would have caught it.

### 13.2 What v3 adds

- **A two-plugin harness.** `H7Test.new({ Plugins = { "provider", "consumer" } })` loads both with production gates. Every official plugin with `[exports]` or `[dependencies]` has a spec that crosses the boundary.
- **Live values.** A provider may export a `ReadValue`. The consumer gets a mirror `ReadValue` fed by change messages over the same invoke channel. Values follow the existing copy limits (1 MiB, 65,536 items, depth 32). Changes are coalesced to at most 30 a second.
- **Types.** `types_gen` (`server/plugins/host/src/manifest/types_gen.rs`) runs in `plugin check` and writes `Exports_<dep>` types (16.2).
- **Named interfaces.** A plugin may provide or use an interface by name and version:

```toml
[provides]
picker = "1.0"
```

  H7 defines the interfaces it calls (`picker`) in `server/plugins/interfaces/<name>/<major>.d.luau`. An interface is either an export interface (`check` verifies the provider's export matches the interface type) or a mount interface (`picker`: `check` verifies the provider declares the mount, 9.3). When two plugins provide the same interface, the setting `interfaces/<name>` picks the winner (default: the first installed, then by name), and the other is listed in `conflicts`.

## 14. Agent plugin types

### 14.1 Model tools

The manifest `[tools.<name>]`, the tools service and the approval rules for H7 tool names exist. The runner fails every call (`NoRunner` in `server/h7-server/src/systems/services.rs`), and no agent is offered the tools. v3:

1. **Unpark.** `tools.invoke` and `tools.register` become `status = "served"` (extension X11). The check warning of contract 7.6 goes away for `[tools]`. `PARKED_REFUSES_FROM` stays for any other parked call.
2. **Register at start.** The host registers a plugin's `[tools]` with `svc/tools` when the plugin starts (or, for a lazy plugin, when the catalog lists it before load) and removes them when it stops.
3. **Runner.** `PluginToolRunner` (`server/plugins/host/src/tools.rs`, new) posts the call to the plugin actor, which runs the Luau handler as a task with the tool's timeout. The result is cut at 256 KiB as today.
4. **How each backend gets the tools.** `backend.toml` declares `[tools] plugin_tools = "mcp" | "native" | "none"`; `catalog.Provider.plugin_tools` publishes it (extension X13).
   - `native`: the `api` backend runs tools itself through `ApiTool` (`server/backends/api/src/engine.rs`) and takes no MCP. It gets the thread's `svc/tools` entries as `ApiTool`s directly. It is the first adapter, because it needs no transport.
   - `mcp`: one MCP endpoint per thread, `server/h7-server/src/mcp/` (new), serves the tools of every plugin running for that thread. The transport is streamable HTTP on `127.0.0.1`, on a port the server picks, with a per-session bearer token in the MCP config H7 hands the CLI. There is no shim process, so nothing can open a console window. Claude gets it with `--mcp-config`, Codex with its `mcp_servers` config at session start, ACP in `session/new` `mcpServers` when the agent declares HTTP MCP support.
   - A CLI that takes only stdio MCP gets `h7-mcp-shim`, a separate small binary built for the Windows GUI subsystem (`windows_subsystem = "windows"`). The agent CLI spawns it, not H7, so H7 cannot pass `CREATE_NO_WINDOW`; a GUI-subsystem binary never gets a console whoever spawns it. CI reads the PE header of the release binary and checks the subsystem. `backend.toml` `[tools] transport = "http" | "stdio"` says which a backend needs.
   - `none`: a thread on such a backend shows its plugin tools as "not available on this agent".
5. **Neutral names.** A tool is `<plugin>.<tool>` in H7. Each backend adapter maps it to that CLI's form (`mcp__h7__<plugin>_<tool>` for Claude), and `ToolView` maps it back, so the transcript, the approval card and the hook inputs show the H7 name on every backend.
6. **Approval, once.** A plugin tool call goes through the gate like any tool, `tool.check` included, and is decided once per call (8.6). On a backend whose `tool_check` coverage is `all` (Claude, `api`), the backend's own request already reached the gate, so the MCP endpoint does not gate `mcp__h7__*` calls again. On a backend whose coverage is `asked` (Codex, ACP), the CLI may run an MCP tool without asking, so the endpoint gates the call itself; if the CLI did ask first, the cached decision for that call is reused. "Always allow this tool" is stored as an approval rule with the H7 name, so it survives a backend switch.
7. **Model wording.** Tool errors reach the model worded by class (7.3).
8. **Manifest additions:** `model_doc` (what the model reads, separate from the person's `description`) and `confirm` (a short text for the approval card, with `{field}` holes from the input).
9. **Lazy.** `tool:<name>` triggers and derived tool triggers fire on the first call (12).
10. **Backend switch.** The new backend session gets the same endpoint, or the same native tools for `api`. Tool names and approval rules do not change.

### 14.2 Context providers

Context providers are the `Context` service (23.3). It replaces the `context` export interface this section first described, because many providers must coexist and an interface has one winner (13.2).

- The agent pulls from a source when it needs to; the person still picks one with `@source:`, which resolves to a chip through `thread.attach_context` (unchanged: 8 chips, 64 KB, kinds text, diff, log).
- `prompt.before_send` may `add_context` the same chips, for providers that add context by rule ("when the message names a file, add its diff").
- The `git` default plugin becomes the first provider (`@diff`, `@branch`).
- A provider kind `skill` is reserved for the import bridge (18.1).

### 14.3 Approval policies

An approval policy is a `tool.check` handler. There is no separate type.

- The gate runs declarative rules first (`ApprovalRules`, `server/threads/src/approval/narrow.rs`), then the plugin chain, under the existing 250 ms gate deadline. Any deny wins. Ask wins over pass. Nothing allows.
- The default `approvals` plugin keeps its lists as rules and gains a handler for logic the lists cannot express (deny `git push` while the last test run failed).
- `Approvals:Narrow` from 0.5 is not brought back. `Hooks:On("tool.check", ...)` replaces it.

**Rules match neutral keys.** Today a rule globs the raw tool name (`narrow.rs`: `Bash`, `mcp__h7__*`), and the `approvals` plugin's lists use the same form (`Bash(rm -rf *)`, `Write(**/.env)`). After a swap from Claude to Codex those rules stop matching. v3 keys rules on `ToolKind` and the neutral `ToolView` fields (5.2):

| Rule | Matches |
|---|---|
| `run(git push*)` | a `run` tool whose `ToolView.command` matches the glob |
| `edit(**/.env)`, `create(**/.env)` | an `edit` or `create` tool with a path in `ToolView.paths` that matches |
| `look(**/secrets/**)` | a `look` tool with a matching path |
| `web`, `agent`, `plan`, `mcp`, `other` | every tool of that kind |
| `github.create_issue`, `github.*` | an H7 plugin tool by its H7 name (14.1) |

Migration of name-keyed rules, done when the rules are read (config, kept rules and plugin lists), never by rewriting the person's file:

- `Bash(x)` and `PowerShell(x)` read as `run(x)`. `Write(x)`, `Edit(x)` and `MultiEdit(x)` read as `edit(x)` plus `create(x)`. `Read(x)` reads as `look(x)`. `mcp__h7__<plugin>_<tool>` reads as `<plugin>.<tool>`. The mapping is one table in `narrow.rs`.
- Any other raw name keeps matching that name only, and raises `h7/rule_backend_bound` (class `config`) once: "this rule only matches on <backend>; write it as a kind rule".
- New kept rules ("don't ask again") are stored in the kind form. The `approvals` plugin docs and help text teach the kind form.

**Team pack rules are rules.** A team pack's approval policy (17.7) is declarative deny and ask rules. They load as folder `ApprovalRules` and run with the other rules, before the plugin chain. They are not a plugin and have no tier.

### 14.4 Backends as data (rule R7)

A plugin may ship backend data, never backend code:

- `backends/<id>.toml`: an ACP preset in the same format as `server/backends/acp/presets/*.toml` (id, program, args, capabilities, install hint). The ACP driver loads it like a compiled-in preset.
- `models/<backend>.toml`: extra `[[models]]` entries for an existing backend, validated by the same parser as `backend.toml`.
- An ACP preset starts a program outside the Luau sandbox. It needs the new scope `backends:preset` (sensitive, consent install) and is labelled "runs outside the sandbox: <program>" on the trust card (principle 9). The consent records the program path and args hash; a change asks again.
- Model lists need no scope beyond `backends` basic.
- The catalog lists plugin-provided providers and models with `source = "plugin:<name>"`.

Rule R3 for imported MCP servers uses the same label and consent pattern under a scope `mcp:run`. It is defined with the import bridge and not planned here (18.1).

## 15. H7's own features as plugins

The contract already makes `/model`, `/mode`, `/effort` and `/backend` server built-ins backed by the catalog, returns `/rename`, `/pin` and `/fork` to the `chats` and `fork` plugins, and keeps the threads list and plan as client actions (contract 5.7, 6.5). The models list belongs to `/model`: it is catalog data (contract 6.2), not a plugin. v3 does not move those again. It moves the rest:

| Feature | Today | v3 |
|---|---|---|
| Status line | client code; `plugins/status` incompatible (0.5 API) | `plugins/status` rebuilt on typed events (8.5) and the `status` slot; incompatible mark removed |
| Approval logic beyond lists | none | `approvals` plugin `tool.check` handler (14.3) |
| Git context | `git` pushes a chip | `git` as a `Context` provider (23.3) |
| Thinking rows | `plugins/thinking` incompatible | stays out: row renderers are not in this spec |

Rules that hold this line:

- A lint fails CI when a default plugin uses a `proposed` or `internal` API (16.5), so built-ins prove the stable API.
- `/plugin` shows "view source" for every default plugin.
- The contract's rule "a client may only hard-code what the schema marks `client`" gets a CI lint over `clients/tui` and `sdk/ts` (plan V1.20).

## 16. Author tooling

### 16.1 Dev loop (starts now)

- **Dev folders.** `config.toml` gains `[plugins] dev = ["~/code/my-plugin"]`. The host already has a `dev: Vec<PathBuf>` field that nothing fills (`server/h7-server/src/systems/plugins.rs`, marked "owner question 12"); this fills it, and answers that question. This half needs no schema change and starts now.
- **`h7 plugin dev <dir>`** adds a folder for the life of the server without editing config. It needs two new calls in `plugins.toml`: `plugins.dev_add(dir)` and `plugins.dev_remove(dir)`, under a scope `plugins:dev`, `grantable = false`, held only by the CLI's pairing. Log lines stream through the existing `plugins.log` call. Because new calls need scopes in the contract's model, this half waits for contract C2.
- **Watch and reload.** The server watches each dev folder and calls the existing `plugins.reload` on change, debounced by 200 ms. `h7 plugin dev` stays attached and prints, per reload: check results, load cause, the plugin log, faults and refusals.
- **Nothing left behind.** A stop releases every handle the plugin holds: commands, keys, hooks, subscriptions, mounts, prompts, timers, tools, exports and catalog rows. A test loads, registers one of each, reloads, and checks the host holds none of the old ones.
- **Storage survives reload.** VM state does not. This is the documented contract.
- **Fork.** `h7 plugin fork <name> [dir]` copies the installed build into a dev folder (added with `plugins.dev_add`), records the upstream (`.h7-fork.toml`: name, version, repository) and stops the installed copy while the fork is active. Forks run as dev origin: no secrets (as today), trust `dev`, grants asked again.

### 16.2 Shipped Luau types

- The contract commits one `.d.luau` per service (contract C3). v3 adds per-plugin types: `h7 plugin types <dir>` writes `types/plugin.d.luau` with the plugin's settings, stores, dependency exports, hook verdicts and the union of its declared error codes (the `code` argument of `h7:Error`).
- The scaffold writes `.luaurc` and a luau-lsp settings file that point at the shipped types.
- Release archives include the types under `share/h7/types/`, so authors outside this repo get them.
- `plugin check` runs the type stage (contract C7) with the per-plugin file.

### 16.3 `health()`

- A plugin may export `health` from `src/health.luau`, returning a list of `{ Level = "ok" | "info" | "warn" | "error", Text = string, Next = string?, Code = string? }`. `Code` is one of the plugin's declared codes (7.4) or an `h7/` code it received, and gives the item its class. Most `error` items will be the world, not the plugin (offline, a missing login), so they carry a `config` or `environment` code.
- The host calls it through a new `plugin.health()` call in `plugin.toml`, the service every plugin actor answers (23.1), after load, on `/plugin`, on `h7 plugin health` and every 10 minutes while the plugin runs, with a 1 s deadline. A timeout is an `error` item of class `author`.
- The `Plugin` node gains `health = list<HealthItem>` (with `code?` and `class?`) and `health_ms = time?`. `/plugin` shows it next to the refusal counts (contract 8.1).
- Only some red health after an update triggers the automatic rollback (17.1): the health timeout, or an `error` item whose class is `author` or `h7`. An `error` item with another class, or with no code, never rolls back.

### 16.4 Docs from the schema

- The generated reference (contract C11) gains a page per hook point, the event envelope and kinds, interfaces, and error classes.
- An `llms.txt` at the docs root lists every page as plain text, so a person can ask their agent to write a plugin.
- `h7 plugin new --type tool | context | policy | panel | theme | command` writes a plugin of that type with a passing harness spec.

### 16.5 API levels and deprecation

- Calls, events and hook points gain `level = "stable" | "proposed" | "internal"` (default `stable`), `since = "3.x"` and `deprecated = { since, use, removal }` (extension X3).
- `proposed` works only for dev-origin plugins; `check` warns and the registry refuses it. `internal` works only for plugins the schema lists by name.
- `check` refuses a call whose `since` is newer than the plugin's `[h7] min` release.
- A Luau `deprecate(name, use, removal)` helper lets plugins deprecate their own exports the same way.

### 16.6 Harness drivers and dry run

Every new extension point lands with its harness driver in the same task (principle 8):

| Driver | Does |
|---|---|
| `h:Hook(point, input)` | runs the plugin's handler for a hook point and returns its verdict |
| `h:Emit(thread, kind, body)` | delivers a typed thread event |
| `h:CallTool(name, args)` | runs a model tool as the runner would |
| `h:Complete(command, arg, partial)` | runs argument completion |
| `H7Test.new({ Plugins = {...} })` | loads several plugins with production gates |
| `h:Effects()` | the dry-run trace (below) |

**Dry run.** The Warden gains a dry mode per plugin. Calls whose method is a read (no `workspace = "write"`, no sensitive scope) go through. Every other call returns a schema-shaped empty success and is recorded as `DryEffect { method, args_summary, at_ms }`. Dry run is used by the agent-written plugin flow (17.5), `h7 plugin dry-run <dir>` and the harness. It is evidence of what a plugin tries, not proof of what it will do.

## 17. Ecosystem

### 17.1 Pin, rollback, automatic rollback

- `plugins.pin(name, version?)` and `plugins.unpin(name)` write the pin into `lock.json`. `/plugin` and `h7 plugin pin` use them.
- **Lock format 3.** Today `pinned` is a bool, and it is one of `OF_THE_FILES`, so replacing a plugin's files clears it (`server/plugins/host/src/packages/lockfile.rs`). A rollback replaces files, so it would erase the pin. Lock version 3 makes `pinned = "<version>"` (the version held) and moves it out of `OF_THE_FILES`, so it survives a file replace. A version 2 lock upgrades `pinned = true` to the version installed at upgrade time. `update` skips a pinned entry, as today.
- Builds are kept by hash in `<home>/plugins/.builds/<name>/<sha256>/`, the last three per plugin. `plugins.rollback(name)` moves to the previous kept build. The resolver goes to an older version only through rollback or an explicit `install name@version`.
- If a new version fails to load, or its `health()` times out or reports an `author` or `h7` class `error` (16.3) within 10 minutes of the update, the host rolls back once and raises `h7/plugin_rolled_back` (class `author`) with the reason. A second failure of the same version pins the old version (`pinned = "<old>"`) until the person unpins.

### 17.2 Permission diff on update (extension X10)

The contract asks again when a sensitive scope gains methods (contract 7.4). v3 computes the whole difference between the installed and the new grant, from `catalog::uses` on both manifests:

`GrantDiff { added_scopes, removed_scopes, added_hosts, added_programs, added_paths, added_hooks, added_tools, outside_sandbox, sensitive }`

- An update whose diff adds nothing sensitive installs without a prompt and lists what changed in the update notice.
- An update that adds anything sensitive shows only the additions, in plain words from scope `doc`s: "adds: send requests to api.github.com; rewrite your messages before they are sent".
- Removed items are listed, never asked.
- The registry runs the same diff at publish (`devtools/registry/gates.py` `additions()`, now on `grants.json`) and requires the version bump the diff implies.

### 17.3 Trust card

One card on every listing, install, update and agent install request. The host builds it (`plugins.TrustCard`, new type in `plugins.toml`) from the manifest, the grant and the index entry. The registry builds the same card into `marketplace.json` for the site.

| Line | From |
|---|---|
| What it can do | each granted scope's `doc` |
| Network | declared `net` hosts |
| Programs | declared `exec` programs and ACP preset programs |
| Outside the sandbox | ACP presets (and, later, MCP servers), with program and args |
| Hooks | each hook point held, with the manifest `why` |
| Model tools | each tool's `description` |
| Context sources | each `[context.<source>]` with its `doc` (23.3) |
| Model use | `[models]` with its `why` and `daily_tokens` (23.4) |
| Jobs | each `[schedule.<name>]` with its `why` (23.5) |
| Since your version | the `GrantDiff` (17.2) |
| Author | verified when the index entry is signed by the official key or the author's repository matches a verified publisher |
| Checks | scan result, quality tier, compat result (17.8) |
| Labels | `sandboxed` (nothing outside the sandbox), `agent-written`, `dev`, `revoked` |

Every badge is computed by a check. None comes from a form the author fills in.

### 17.4 Signed revocation feed

- The registry publishes `revoked.json` next to `marketplace.json` on the `plugin-index` branch, signed with the same keys the index uses (`server/plugins/host/src/packages/keys.toml`).
- The feed carries `seq` (a number that only grows, one per published feed) and `expires` (a time, 7 days after publishing). Entry: `{ name, versions (a semver range), floor (the first safe version, optional), reason, action = "disable" | "warn", since }`.
- **Freshness.** The server keeps the last accepted feed and its `seq`. A validly signed feed with a lower `seq` is refused, so an attacker or a stale mirror cannot serve an older feed to hide a new revocation. The publish job republishes the feed at least every 3 days, so a current feed never expires. A feed past `expires` stays in force, and `h7 plugin health` and `/plugin` report it as stale.
- The server checks the feed at start and every 6 hours. A disabled plugin is stopped, marked `broken` with the reason, and raises `h7/plugin_revoked` (class `policy`) once. It is never deleted. If a `floor` exists, the notice offers that update. `warn` entries show on the trust card and in `/plugin` only.
- A dev-origin plugin is never stopped by the feed; it is warned.
- A feed that fails its signature is ignored, and `h7 plugin health` says so.

### 17.5 Agent-written plugins on probation (rule R4)

The agent can build the person's client as they work. It writes a plugin, proves it in a dry run, and asks to install it. The person decides.

**Agent tools.** Core serves five tools to every backend through the same MCP endpoint as plugin tools (14.1). They are core, not a plugin, because installing is an authority:

| Tool | Does |
|---|---|
| `h7.plugin_new` | scaffolds a plugin by type into `<home>/plugins/dev/agent/<name>/` |
| `h7.plugin_check` | runs `plugin check --strict` and returns coded results |
| `h7.plugin_test` | runs the harness specs |
| `h7.plugin_dry_run` | runs the plugin in dry mode on a scratch thread and returns the trace |
| `h7.plugin_request_install` | asks the person to install it |

All five pass the approval gate like any tool. File writes into the dev folder use the agent's normal file tools and approvals.

**The install request.** The server, never the agent, draws an `ask` to the person's window with the trust card (17.3), the full source (a `View` of the plugin's files), the scopes with one switch each, and the dry-run trace. Rules:

- Sensitive scopes (all three hook scopes among them), `exec`, `net` hosts and anything outside the sandbox start switched off. The person turns each on by hand.
- Only a window answers. No agent tool answers prompts (contract: `prompt:answer` is a client tool, not grantable).
- The answer is recorded in the thread as a notice entry: "you installed agent-written plugin X with scopes Y".

**Probation.**

- `Plugin.trust` is `agent` (extension X9). The card and `/plugin` show "agent-written" for as long as it is installed.
- It runs as dev origin: no secrets.
- **Every agent edit is a new request.** When the agent changes any file of an agent-written plugin, the server does not reload it. The running build stays as it was. The change goes live only through a new install request that shows the code diff against the running build, the `GrantDiff` (17.2), and a new dry-run trace. The person approves or refuses it in a window, as for the first install. This holds whether or not the grant grows, because a granted `rewrite` or `continue` hook can turn hostile with no new scope (open risk 4).
- **"Keep" ends probation, not approval.** The person ends probation with "keep" in `/plugin`. After that, an agent edit still needs an install request with the code diff and the person's approval; only the dry-run trace becomes optional (the request offers "run dry run" instead of running it first). Nothing ever lets an agent edit go live without the person.
- Edits the person makes by hand in their editor reload as for any dev plugin. The server tells the two apart by who wrote the file: agent file tools in a thread mark the plugin "edited by the agent", and the mark clears only when a request is answered.
- Publishing to the registry is a separate human step (`h7 plugin publish`), and the registry shows the agent-written label.

### 17.6 Author dashboard (rule R5)

- **Opt-in.** A setting `telemetry/plugin_reports`, off by default, asked once by the `telemetry` plugin's existing consent flow, separate from the token count.
- **Which plugins.** Only plugins installed from the registry and listed in its signed index. Dev, fork and agent-written plugins, and anything installed from a path or a private source, are never reported. The client never builds a report for them, and the collector refuses a name the index does not list.
- **What is sent**, per plugin and day: counts of error codes of class `author` and `h7`; stack frames as plugin-relative `file:line` and function names only; Warden refusal counts by tool; `health()` error rate; hook fault and timeout counts by point; H7 version, OS, plugin version. Never message text, prompts, file contents, paths outside the plugin, setting values or thread ids.
- **Redaction** runs before anything is queued, with the same redactor as the plugin log (contract 8.2), and then drops every free-text field.
- **Collector.** `site/api/plugin-reports.mjs`, a Vercel function next to `site/api/tokens.mjs`, on the same Upstash store. It accepts one batch per install per day and keeps daily aggregates per plugin and version for 90 days. To refuse a second batch from one install on one day it keeps a hash of the install id for 24 hours, in a key that expires, and never in the aggregates. This is the pattern `/api/tokens` already uses (`site/api/_lib/tokens.mjs` keeps a hash of each install id for its rate window and "never stores an install id"). It stores no install id, IP or user agent. The owner approved the 24 hour hash (4.6, Q1).
- **Dashboard.** A public page per plugin under `h7.adam.lol/plugins/<name>/health` with the aggregates. Because only registry-listed plugins are reported, stack frames name only public plugin code, so no login is needed.
- **No plugin analytics.** Registry policy refuses `net` hosts on a list of analytics services, and the scan flags calls that send install ids.

### 17.7 Team packs (rule R6)

A repo can propose a pack:

- `.h7/plugins.lock`: plugins with exact versions and build hashes.
- `.h7/config.toml`: folder settings (11) and an approval policy of deny and ask rules only.

When a thread opens in a folder with a pack the person has not accepted, H7 sends one `open { kind = pack }` intent to the caller. The view shows each plugin with its trust card, each setting, each rule, and what is already installed. The person accepts all, some or none. H7 never installs anything without that answer.

- Accepted packs are recorded in `<home>/trusted-folders.toml` by the hash of the gated tables and of `.h7/plugins.lock` (11.3). A changed pack shows only the change.
- A pack's approval policy loads as folder `ApprovalRules` (14.3), deny and ask only, and runs with the other rules before the plugin chain. It can only narrow. An allow rule in a pack is refused.
- Pack plugins install through the normal install path with the normal consent.
- Not planned: org-wide required and blocked lists.

### 17.8 Registry side (starts now)

These touch only `devtools/registry`, `devtools/plugins`, `.github/workflows` and `site/`, and need no server change:

- **Provenance.** Every published build gets a GitHub build attestation, and the index records its id. The trust card shows "built by H7 CI from <commit>".
- **Scan every version.** `plugins-publish.yml` runs `plugin check --strict`, a secret scanner, an obfuscation check (long encoded strings, `loadstring`) and the analytics host list on every build before signing.
- **Quality ladder.** `build_index.py` computes a tier per version from checks only: harness specs pass, `health()` present, typed exports, minimal scopes (no scope the static calls do not need), docs present, compat matrix green. Tiers are bronze, silver and gold.
- **Compat matrix.** A weekly job runs each registry plugin's specs against the last three H7 releases and the current staging build, and writes `works_with` into the index.
- **Revocation tooling.** A script that adds an entry to `revoked.json` and signs it in the publish job.

## 18. Designed for, not planned

### 18.1 Import bridge (undecided)

If the owner approves it later, `h7 plugin import <path or url>` would wrap a foreign package as an H7 plugin. v3 leaves these seams:

| Foreign part | Maps to | Seam left by v3 |
|---|---|---|
| MCP server | a subprocess under scope `mcp:run`, labelled outside the sandbox, consent by program hash (rule R3) | the outside-sandbox label and consent pattern (14.4), the per-thread MCP endpoint (14.1) |
| Skill | a `context` provider of kind `skill` | the `context` interface and reserved kind (14.2) |
| Command | a plugin command | `[commands]` with args (10.1) |
| Hook | an H7 hook point; shell hooks in a `[shell_hooks]` tier, off by default (rule R3) | fixed hook points (8.1); reserved key (18.3) |
| MCP elicitation | an `ask` | the ask primitive (9) |

### 18.2 Away mode (undecided)

Durable triggers and staged effects would need: a `[triggers]` manifest table (reserved, 18.3), `CallerKind.schedule` (exists in the contract), `if_away` on `Ask` (field number reserved, 9.1) and stricter approval rules while no window is active. The Schedule service (23.5) is the base it would build on: today a scheduled run may not start a turn or ask, and lifting that is away mode's question. v3 adds nothing else.

### 18.3 Reserved manifest keys

`plugin check` refuses these with `h7/manifest_reserved` (class `author`) and a next step that says the feature is not in this H7: `[triggers]`, `[shell_hooks]`, `[mcp_servers]`, `[import]`, `[bridge]`. This keeps the names free and stops a plugin from shipping a key that silently does nothing (contract principle 9).

### 18.4 Later, not planned

Row renderers as data, thread-attached plugin state, an orchestration API, cost per plugin, a browser playground, session replays on listings, install links, a plugin jam and wanted board, an `@plugins` tool for the agent, staged rollout by share of installs, graduation of community plugins. Each needs its own decision.

## 19. Migration and compatibility

- Every v3 change to an existing service is an additive minor bump. Unchanged clients, the desktop included, still attach (contract 5.2).
- Plugins written for 3.0 keep working on every 3.x. A plugin that uses a 3.x feature sets `[h7] min` to the release that has it; `check` enforces it from `since` (16.5).
- `Threads.Appended` and `Approvals:Narrow` (already gone) are the only behaviours v3 deprecates. `Appended` stays through 3.x.
- The plugin error API does not change shape: `[errors.<code>]` keeps `level`, `message` and `help`, `h7:Error` keeps its signature, and the `H7Error` table only gains optional `class` and `retry` (7.3, 7.4).
- Name-keyed approval rules keep working: they are read as kind rules where a mapping exists, and keep matching their name otherwise (14.3).
- `hooks:check` is install-consented (8.1). No 3.0 plugin holds it, so nothing already installed asks again.
- The lock moves to format 3 (17.1). The reader upgrades a format 2 lock in place. An older H7 keeps keys it does not know (`lockfile.rs`), but reads a string `pinned` as not pinned, so going back to an older H7 loses pins in effect; the release notes say so.
- Folder settings are ignored until the person accepts the folder (11.3), so no repo changes a plugin's behaviour on upgrade.
- Hook points add work on the hot path only when a plugin holds a hook scope. With none, the thread actor skips the call.

## 20. Testing

Follow `docs/contributing/testing.md`. The gate is GitHub `ci` on Linux and Windows. No devbox, no local cargo builds.

- **Generator rules:** an `allow` verdict is refused; a `strictest` point with `rewrite` is refused; a `strictest` point with `pass` in `fail` or `fail_choices` is refused; `fail` outside `fail_choices`; an error without `class` or `retry` (after V0.2e); a hook input with a backend message type. Goldens for the generated hook types, docs and `ERRORS` with classes.
- **Error routing:** the TS lint fails on an undeclared `h7/` literal and on a prefix match; `ServiceError` carries class and retry for an `h7/` code and a plugin code; `classOf` falls back to `ERRORS`, then to `Plugin.errors`; a 3.0 plugin's `pcall` result keeps its fields and string form.
- **Hook chain** (`server/threads`): ordering by tier, priority and name; a lost `check` holder counts as its `fail` until the person acts; a hook's offer choice suppresses or narrows the "don't ask again" offer; one deadline for the chain; each fault kind maps to the point's `fail`; strictest stops at the first deny; sequence passes rewrites along; first stops at the first continue; caps on rewrite size and continue rounds; the `hooked` record; a thread with no hook holders makes no host call.
- **One guard:** the same `tool.check` plugin, run against recorded Claude, Codex and ACP fixtures in the backends' fake runtimes, denies the same tool call on each, and a mid-thread swap keeps it denying. On Claude, a `PreToolUse` ask followed by `can_use_tool` for the same call runs the chain once and shows one card.
- **Rules:** `Bash(rm -rf *)` and `run(rm -rf *)` deny the same call on Claude and Codex fixtures; an unmappable name raises `h7/rule_backend_bound` once.
- **Tools:** a fake backend session calls a plugin tool through the MCP endpoint; the call passes the gate once; the `api` engine calls the same tool natively; an error comes back worded by class; a swap keeps the tool and its "always allow" rule; the stdio shim's PE header says GUI subsystem.
- **Settings:** each layer order; a folder file with a `loosens` key; a change to a gated table re-asks; an edit to `[git]` or a comment does not; bad values fall through and notify.
- **Ecosystem:** grant diff tables; auto-rollback on load failure and on `author` class red health, none on `environment` class red health; a pin survives a rollback; the revocation feed with a bad signature, a lower `seq`, an expired feed, a disable entry and a floor; the agent install request with every risky switch off by default; an agent edit with no grant change does not reload without a new request, before and after "keep"; a pack never installs without an answer; the collector refuses a plugin the index does not list.
- **Harness:** every driver in 16.6 has self-tests; every default plugin's spec runs with production gates (contract C10).
- **Registry:** tests in `devtools/registry` for tiers, scans, the revocation signer and the trust card JSON.
- **Services:** each service in section 23 lists its own tests.

## 21. Order of work

```
Layer 0: foundation, inside the contract parts
   error classes (with contract D4), client routing (after D10), hook and level keys in the generator (after C3),
   event envelope (after B3), reserved keys (after C8), two-plugin harness (after C10)
Layer 1: API v3 core
   hooks -> tool.check -> coverage | on_stop | before_send
   typed events | ask 1.1 -> paged sources -> picker provider | command args | keys
   folder settings -> thread settings | lazy triggers | interfaces, live values
Layer 2: agent plugin types
   tools -> api native | MCP endpoint -> backend adapters -> tool triggers | context | kind rules -> approvals policy | backends as data
Layer 3: author tooling
   dev folders (now) -> h7 plugin dev -> fork | types | health | docs | scaffold | levels | dry run
Layer 4: ecosystem
   registry side (now) | pin -> rollback | grant diff -> trust card -> agent-written | revocation | packs | dashboard
Layer 5: services (Hooks is Layer 1)
   context -> composer | agent pull | git provider
   models -> codex and api helpers | default plugins move
   schedule -> schedule in plugins
   editor -> SDK and TUI
```

The plan gives each task, its dependencies and what runs in parallel. Tasks marked "starts now" need no contract part: reload cleanup and dev folders from config (16.1), the registry side (17.8, the revocation feed's registry half) and the collector (17.6). Every other task waits for its contract part (5.1).

## 22. Open risks

1. **Hook latency.** `tool.check` and `prompt.before_send` sit in front of every tool call and message. One chain deadline, skip when nobody holds the scope, and visible timings in `h7 debug`. If p95 chain time passes 50 ms on the benchmark threads, the point's deadline is reviewed.
2. **Coverage gaps.** Codex and ACP only show H7 the tools they ask about. A guard cannot see the rest. The coverage notice says so; it cannot fix it.
3. **Review throughput.** Agent-written plugins will flood the registry first. Automated scans and tiers from day one; human review only for featured or flagged plugins.
4. **Prompt injection into agent-written plugins.** A hostile page can steer the agent to write a hostile plugin, or to rewrite a trusted one. Mitigations: the server draws the request, risky switches start off, a dry-run trace is shown, and every agent edit needs a new request with the code diff and the person's approval, before and after "keep" (17.5).
5. **Client parity.** Pickers, previews, `pack` views and hook rows need TUI and desktop work. Text fallbacks always work; the SDK owns the logic; the desktop follows on Bressie10's schedule.
6. **Fake drift.** Drivers and dry run read generated types. A CI test fails if a schema hook point has no driver.
7. **Collector privacy.** Even counts can identify a person with a rare plugin. Daily aggregates only, registry-listed plugins only, opt-in, and no install id kept past a 24 hour rate-limit hash (17.6).
8. **Folder trust fatigue.** Every new clone that sets gated tables asks once. Packs show only changes after the first answer, and edits outside the gated tables never ask (11.3).
9. **Local MCP port.** The HTTP MCP endpoint listens on `127.0.0.1`. Any local process could try it, so each session gets its own bearer token, the endpoint serves only that thread's tools, and every call still passes the gate.
10. **Rule migration.** Reading `Bash(...)` as `run(...)` widens a rule to every shell on every backend. That is the intent of a rule written for one CLI, and it is what lets a rule survive a swap. `/approvals` shows each migrated rule in its kind form, so the person sees what it now matches. The owner approved this widening (4.6, Q4).

## 23. Plugin services

The owner approved five services on 30 December 2026 (4.7). Hooks and Context were already in this spec as features (8, 14.2); this section makes each a first-class service and is where each service's surface is defined.

### 23.1 When H7 adds a service

Add a service only when no natural home exists. These have homes and get no service:

| Need | Home |
|---|---|
| Layered settings | `config` (written through `catalog.set`, 11) |
| Typed events | `threads` (8.5) |
| Trust, pin and rollback | `plugins` (17.1 to 17.3) |
| `health()` | `plugin`, the service every plugin actor answers (16.3) |

Each service below says why it has no other home. Every service:

- declares its scopes in its schema file (contract 7.1); a manifest declaration is what grants a declared-use scope, through `catalog::uses`, as `[hooks.<key>]` does (8.4, extension X19);
- keys every input on H7's thread address, turn and call (5.2), never on a backend's ids;
- registers through handles (principle 6), released on stop;
- declares every error with `class` and `retry` (7.2);
- lands each extension point with its harness driver (16.6);
- shows each declaration on the trust card (17.3).

### 23.2 Hooks

**Purpose.** Let a plugin act before or after fixed moments of a turn, as an ordered chain, on every backend. Plugins may modify or block; no plugin ever answers allow on an approval (rule R2). Keyed on H7's thread and turn, so it is backend-neutral. No other home: hook points are schema data with their own scopes and runner. The design is section 8; this is its service card.

**Service.** `Hooks`, local (`server/services/schema/local/hooks.toml`), Luau `h7.Hooks`.

| Call | Args | Returns |
|---|---|---|
| `Hooks:On(point, fn)` | a point's dotted name; a handler typed by the point | `Handle` |
| `Hooks:Coverage(thread)` | thread address | `list<HookCoverage>` (point, `all` or `asked`) |

| Owner's name | Point | Verdicts | Scope |
|---|---|---|---|
| before send | `prompt.before_send` | pass, rewrite, add_context, block | `hooks:rewrite` |
| before tool, before approval | `tool.check`: one point, run inside the approval gate before any card or stored answer | pass, ask, deny | `hooks:check` |
| after turn | `turn.on_stop` | pass, continue | `hooks:continue` |
| later, not planned | `compact.before`, `model.before_request`, `tool.offer` | | |

- **Scopes.** `check`, `rewrite`, `continue`: all sensitive, consent install, eager (8.1; Q2 in 4.6).
- **Contract phase.** (c) C1 to C4; (d) D5, D6; (b) B3.
- **Limits.** One deadline per chain, at most 5 s; rewrite 64 KB; 8 chips; `hooks/max_continues` 3; a lost holder counts as its `fail` (8.3).
- **Tested.** Section 20, hook chain and one guard.
- **Plan.** V0.4, V1.1 to V1.7, V1.21. No new tasks.

### 23.3 Context

**Purpose.** Pull-based context. A provider offers sources (files, tickets, docs, the current diff). The agent asks a source when it needs something; the person can still pick one with `@`. Today context is push only: chips attached before a message. No other home: a source is not a thread fact, and a plugin interface has one winner (13.2) while many providers must coexist. This replaces the `context` interface 14.2 first described.

**Service.** `Context`, key `context`, wire (`server/services/schema/context.toml`), so clients and the agent tools reach it.

| Call | Args | Returns |
|---|---|---|
| `context.sources(thread)` | thread | `list<ContextSource { id, plugin, name, doc, model_doc, kinds }>` |
| `context.search(thread, source, query, limit?)` | `limit` at most 50 | `list<AskChoice>` (9.2) |
| `context.fetch(thread, source, id)` | | `ContextItem { source, id, kind, title, text, truncated }` |

Provider side:

```toml
[context.tickets]
doc = "Open tickets for this repo"
model_doc = "Search open tickets by title or id; fetch one for its full text."
kinds = ["text"]
```

```luau
local handle = h7.Context:Provide("tickets", {
    Search = function(query: string, thread: string): { UI.Choice } return find(query) end,
    Fetch = function(id: string, thread: string): Context.Item return ticket(id) end,
})
```

- **Agent side.** Core serves `h7.context_sources`, `h7.context_search` and `h7.context_fetch` to every backend through the MCP endpoint and the `api` native list (14.1). They are core because they read across plugins. Each is a `look` tool and passes the approval gate like any tool, `tool.check` included.
- **Person side.** The composer's `@source:` completion calls `context.search`; picking calls `context.fetch` and attaches the item as a chip through `thread.attach_context` (unchanged).

| Scope | Holds | Sensitive | Consent |
|---|---|---|---|
| `context:provide` | being a provider; granted by a `[context.<source>]` declaration | yes: the agent reads what it returns | install |
| `context:read` | `sources`, `search`, `fetch` | yes for a plugin: it reads every provider's data | install; windows and the core agent tools hold it |

- **Contract phase.** (c) C1 to C4 (scopes, the declaration grant, the derived trigger `context:<source>` that wakes a lazy provider); (a) A8 for the composer.
- **Limits.** `search` 1 s and 50 results; `fetch` 5 s and 64 KB per item, `truncated` when cut; the agent fetches at most 16 items and 256 KB per turn (setting `context/max_per_turn`); fetched text is logged with `taint = plugin:<name>`; a provider reads files or the network only through its own scopes; a provider fault returns an empty list and counts as `author`. Kind `skill` stays reserved (18.1).
- **Errors.** `h7/context_unknown_source` (`user`, `no`), `h7/context_timeout` (`author`, `yes`), `h7/context_turn_cap` (`policy`, `no`).
- **Tested.** Drivers `h:Search(source, query)` and `h:Fetch(source, id)`; two providers coexist; a fake backend session pulls through the MCP endpoint and the `api` engine, each call gated once; the per-turn cap; the taint mark; the composer completes `@tickets:`.
- **Plan.** V5.1 to V5.4 (V2.5 and V2.6 move there).

### 23.4 Models

**Purpose.** A plugin makes one short model call (a commit message, a thread summary, a branch name) through whichever backend the thread uses, as MCP sampling lets a server borrow its client's model. `backends.complete` does this today but takes a backend id and a model id, which the coming model-agnostic thread restructure (4.4) takes away from plugins. No other home: `backends` describes backends, and a plugin must never name one.

**Service.** `Models`, key `models`, wire (`server/services/schema/models.toml`). It runs on the existing helper path (`server/backends/runtime/src/helper.rs`, the helper queue): headless, no tools, nothing saved, outside the thread's session and transcript.

| Call | Args | Returns |
|---|---|---|
| `models.complete(request)` | `ModelRequest { thread?, purpose, system?, prompt, max_tokens?, size? }` | `ModelAnswer { text, backend, model, input_tokens, output_tokens, cost_usd? }` |
| `models.allowance()` | | `Allowance { tokens_today, tokens_cap }` for the calling plugin |

- **Neutral.** With `thread`, the call runs on that thread's current selection, read from the catalog at call time; without it, on the person's default selection for new threads. The plugin never names a backend or a model. `size` is `small` (default: the backend's `[helper] small` model in `backend.toml`) or `same` (the thread's model), a hint mapped by backend data. `backend` and `model` in the answer are display only (5.2). When the restructure changes what a selection is, only the catalog lookup changes.
- **No fallback.** A backend with `[helper] supported = false` fails `h7/models_unavailable`. H7 never moves a call to another provider than the person chose.
- `backends.complete` becomes `level = "internal"` (16.5), for the server's own helpers.

```toml
[models]
why = "Writes commit messages from the staged diff."
daily_tokens = 20000
```

- **Scope.** `models:complete`: sensitive (it spends the person's money and sends text to a model provider), consent install (first use for a default plugin), `tokens = true`. Granted by the `[models]` declaration. The trust card says "uses your model: up to 20k tokens a day, for commit messages".
- **Cost.** Each call writes the replicated `usage.plugin_called` row, which gains `thread?` and `purpose?` (X18), so the thread shows what a plugin spent. A call with `thread` counts against that thread's spend limit.
- **Contract phase.** (c) C1 to C3; (b) B4, B6.
- **Limits.** Prompt and system at most 64 KB together; `max_tokens` at most 4,096 (default 1,024); one call in flight per plugin; the existing helper queue (32 waiting, 30 s timeout); a daily cap per plugin of the lower of `daily_tokens` and the setting `models/daily_tokens` (default 50,000), which the person may lower per plugin; not callable from a hook handler, whose deadline cannot hold a model call.
- **Errors.** `h7/models_allowance` (`policy`, `backoff`), `h7/models_unavailable` (`environment`, `no`), `h7/models_too_large` (`author`, `no`), `h7/models_in_hook` (`author`, `no`).
- **Tested.** A fake `HelperCli` per backend; the selection follows a backend swap; the cap and allowance; the usage row with thread and purpose; the hook refusal; driver `h:ModelAnswers({ ... })` scripts answers, so plugin specs never call a model.
- **Plan.** V5.5 to V5.7.

### 23.5 Schedule

**Purpose.** Timers and recurring jobs owned by the server, so they survive a restart and a reload. Today a plugin has only VM timers, which die with the VM. No other home: a job is not a setting, an event or a plugin fact. It is the base a later away mode would build on; away mode stays undecided (18.2) and is not planned here.

**Service.** `Schedule`, key `schedule`, wire (`server/services/schema/schedule.toml`). Jobs are a log per plugin, `svc/schedule/<plugin>`, like `storage`.

| Call | Args | Returns |
|---|---|---|
| `schedule.set(name, spec)` | a declared name; `JobSpec { at?, every_ms?, cron?, payload?, catch_up? }`, exactly one of `at`, `every_ms`, `cron` | `Job { name, next_ms, last_ms?, runs }` |
| `schedule.cancel(name)` | | `bool` |
| `schedule.list()` | | `list<Job>`, the caller's own |
| event `schedule.fired` (server-only) | `{ plugin, name, due_ms, late_ms, missed, payload }` | delivered to the owning plugin |

Luau: `Schedule:Set`, `Schedule:Cancel`, `Schedule:List`, and `Schedule:On(name, fn)`, which returns a handle.

```toml
[schedule.refresh]
why = "Refreshes the ticket list every hour."
```

- Only declared names may be set. Each declaration is a derived trigger (12), so a firing wakes a lazy plugin.
- A run's caller kind is `schedule` (contract 5); its intents go to the person's most recently active window. A run may notify, read and write within its scopes. It may not start a turn, send to an agent or open an `ask`: those fail `h7/schedule_no_person`. Lifting that is away mode's question.
- `catch_up` is `once` (default: one run after start, `missed` counting the runs lost while the server was down) or `skip`. A job whose last run is still going skips the next one. A stopped, disabled or revoked plugin keeps its jobs and they do not fire; uninstall deletes them.
- **Scope.** `schedule:jobs`: not sensitive, consent none, granted by a `[schedule.<name>]` declaration. The trust card lists each job with its `why`; `/plugin` shows next and last run.
- **Contract phase.** (c) C1 to C4; (a) A1, A4 for caller kind `schedule`; (d) D5, D6.
- **Limits.** 16 jobs per plugin, 256 per server; a period of at least 60 s (5 s for dev origin); `at` at most 366 days ahead; a run's handler deadline 30 s, under the plugin's budget; jitter up to 10 % of the period, at most 60 s; payload at most 16 KB.
- **Errors.** `h7/schedule_undeclared` (`author`, `no`), `h7/schedule_limit` (`author`, `no`), `h7/schedule_bad_spec` (`author`, `no`), `h7/schedule_no_person` (`policy`, `no`).
- **Tested.** A fake clock in the service; a job fires after a restart from the log; catch-up `once` and `skip`; no overlap; jitter bounds; a firing wakes a lazy plugin; a run is refused a turn and an ask; driver `h:Advance(ms)` fires due jobs.
- **Plan.** V5.8, V5.9.

### 23.6 Editor

**Purpose.** Open a file at a line in the person's own editor, and show a diff for review. No other home: `files` reads and writes on the server, and an intent alone cannot check a path or compute a diff. The server checks; the window opens, because the editor is the person's and a background server must never open windows.

**Service.** `Editor`, key `editor`, wire (`server/services/schema/editor.toml`).

| Call | Args | Returns |
|---|---|---|
| `editor.open(path, line?, column?, thread?)` | a path inside a workspace | `EditorOutcome { done, declined? }` |
| `editor.diff(thread?, paths, base?, title?)` | `paths` empty means every changed file; `base` a git ref, default `HEAD` | `EditorOutcome` |

- The service checks the path against the caller's workspace access, computes a diff through `git`, and sends one intent to the caller's window: `open { kind = editor }` or `open { kind = diff }` (X17).
- The window runs the setting `editor/command` (e.g. `code -g {path}:{line}:{column}`), else `$VISUAL`, else `$EDITOR`, and `editor/diff_command` for diffs (e.g. `code --diff {left} {right}`). With no diff command, or on a window that is not on the server's machine, it shows the diff in its own view. A remote window declines `editor` with `not_local`; a window with no editor declines with `no_editor`. GUI editors start detached with no console window; a terminal editor suspends the TUI and resumes it.
- Only a person's action opens anything: the caller must be a window or a key. A scheduled run, an event handler or another plugin fails `h7/editor_no_person`, so a background plugin never takes focus.
- **Scope.** `editor:open`: not sensitive, consent none, `workspace = "read"`. Not basic: it changes nothing, but it opens windows.
- **Contract phase.** (a) A1, A4, A8 and conformance (contract 10: every client does every `ViewKind`); intents 1.2.0, after v3's 1.1.0.
- **Limits.** One open per window per second; a diff in the intent at most 1 MiB and 200 files, the rest counted and named in the view; paths outside every workspace refused.
- **Errors.** `h7/editor_no_person` (`policy`, `no`), `h7/editor_outside` (`user`, `no`), `h7/editor_no_editor` (`config`, `no`).
- **Tested.** Path checks; the caller rule; the intent shape; conformance scenarios for `editor` and `diff`, done and declined `not_local`; command building with quoted holes per platform; the TUI's diff view.
- **Plan.** V5.10, V5.11.

### 23.7 Later, not planned

- **Code**: LSP symbols and diagnostics, for plugins and the agent.
- **Review**: comments on lines of a diff, shown in the diff view.

Each needs its own decision.
