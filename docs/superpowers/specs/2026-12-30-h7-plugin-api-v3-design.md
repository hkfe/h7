# H7 Plugin API v3 and ecosystem: design

Date: 30 December 2026. Status: draft for review.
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
| Default features that are not authority, protocol or window state but live in client code | status line, approval logic, context from git, models list rebuilt in clients | none: each is a plugin in `plugins/` on the public API |
| Places a plugin can act before something happens | one, `ApprovalHooks`, fed only by declarative rules | a fixed list of hook points in the schema, each typed, ordered, timed and visible |
| Hook behaviour that depends on which agent CLI runs the thread | all of it (Claude hook callbacks only) | none: hook inputs use H7 thread, turn and tool ids; coverage per backend is published data |
| Plugin tools an agent can call | none (`NoRunner`) | every `[tools]` entry, on every backend that takes MCP |
| Time from saving a plugin file to seeing the change | restart the server | under 2 s with `h7 plugin dev` |
| What an update prompt shows | the whole grant | only what the update adds, and nothing at all when it adds nothing sensitive |
| Errors with a class that says who must act | 0 | every code, core and plugin; a CI lint fails a code without one |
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

## 5. How v3 sits on the contract

### 5.1 Which v3 part needs which contract part

The contract runs (a) intents, then (b) typed state, then (c) schema scopes, then (d) silent failures (contract decision 14). v3 work starts only where its contract part has merged.

| v3 part | Needs from the contract | Why |
|---|---|---|
| Error classes (7) | (c) C1 to C3, alongside (d) D4 | the generator must be stable before `[errors]` gains keys; D4 writes the reference the classes go into |
| Typed thread events (7.3, 8) | (b) B1 to B3, (c) C3 | typed enums, the log kind registry and the generated `.d.luau` |
| Hook points (8) | (c) C1 to C4, (d) D5 and D6 | hook scopes are default-deny scopes; hook faults use the loud-once books |
| Ask and picker (9) | (a) A1, A4, A8 | the `ask` intent, the caller and the SDK intent surface |
| Keys, commands, settings metadata (10) | (a) A6, (b) B4, (d) D8, D9 | catalog actions, one `catalog.Command`, namespaced ids and the `conflicts` prop |
| Settings layers (11) | (b) B6, (d) D8 | one owner for selection, namespaced setting ids |
| Lazy triggers (12) | (c) C4, C7 | `FORCED_EAGER` becomes scope data; check rejects dead triggers |
| Plugin-to-plugin APIs (13) | (c) C10, (d) D5 | harness production gates; cross-plugin faults in the plugin log |
| Model tools (14.1) | (c) C7, C12 | the parked status and `PARKED_REFUSES_FROM` that v3 lifts |
| Backends as data (14.4) | (b) B4, (c) C5 | provider facts in the catalog; consent from scope data |
| Dev loop, fork (16.1) | none | starts now |
| Shipped types, docs (16.2, 16.4) | (c) C3, C11 | committed service `.d.luau`, generated reference |
| `health()` (16.3) | (d) D5, D6 | the fault book and refusal counts it reports with |
| Pin, rollback, permission diff (17.1, 17.2) | (c) C5, C6b | lock format with `consented`, incompatible builds |
| Trust card (17.3) | (b) B2b, (c) C6 | `Plugin.trust`, `trust` in `marketplace.json` |
| Revocation feed (17.4) | registry side: none; server side: (c) C6b | the index reader |
| Agent-written plugins (17.5) | v3 tools, dev loop, dry run, trust card | |
| Author dashboard (17.6) | v3 error classes and `health()` | |
| Team packs (17.7) | v3 folder settings, pin | |
| Registry quality, scan, compat, provenance (17.8) | none | starts now |

### 5.2 Backend-neutral keys

The coming restructure lets one thread move between backends and models freely. Every v3 surface uses only these keys:

| Key | What it is | Stable across a backend switch |
|---|---|---|
| thread | the H7 thread address, `h7://<owner>/thread/<id>` | yes |
| turn | the `seq` of the turn's `turn_started` log entry | yes |
| call | the `seq` of the `tool_call` log entry | yes |
| tool kind | `thread.ToolKind`, and the `ToolView` H7 derives | yes |
| tool name | the name the backend reported | no: information only |
| backend | the provider id that ran the turn | no: information only |

Rules:

- A hook input, an event envelope, a tool call and a context request carry thread, turn and call. They may carry backend and tool name for display. The docs and the scaffold teach matching on tool kind and `ToolView`, never on a raw tool name like `Bash` or `shell`.
- No v3 type carries a CLI's wire format. Backend parsers map CLI events into thread events before any plugin sees them (the existing `server/backends/contract/src/event.rs` path).
- Registrations are per plugin, not per backend. A swap (`thread.swap_backend`, `backend_swapped` event) never re-registers a hook or a tool. The host re-offers plugin tools to the new backend session (14.1) and re-reads hook coverage (8.6).
- H7-side hook points (`prompt.before_send`, `turn.on_stop`) run in the thread actor, so they work on every backend by construction.

## 6. Where this spec extends the contract

Each extension is additive and follows the `fields.lock` rule (contract 5.2): every new field on an existing message is `T?`, a list or a map.

| # | Contract part | Extension | Section |
|---|---|---|---|
| X1 | 8.9, D4 (`h7 explain`, `docs/errors.md`) | `[errors]` gains `class` and `retry`; plugins declare their own codes under their own namespace | 7 |
| X2 | 7.1 (schema keys) | `[hooks.<name>]` in service files; a local `hooks` service with scopes `check`, `rewrite`, `continue` | 8.1 |
| X3 | 7.1 (schema keys) | `level` (`stable`, `proposed`, `internal`), `since` and `deprecated` on calls, events and hook points | 16.5 |
| X4 | 6.1, 6.4 (typed state, `kinds.ts`) | a `ThreadEvent` envelope with `turn` and `backend` for plugins | 7.3 |
| X5 | 5.2 (`intents.toml` 1.0.0) | intents 1.1.0: `multi` form, choice `group`, `preview`, `pattern`, `who`, paged sources; `ViewKind` gains `pack` | 9, 17.7 |
| X6 | 6.5 (`catalog.Command`) | typed `args`, `aliases`, `category`, `hidden`; `plugin.complete` | 10.1 |
| X7 | 5.7 (catalog actions) | one reserved key list in `actions.toml`; a user `[keys]` and `[aliases]` layer | 10.2 |
| X8 | 8.8 (namespaced settings) | folder and thread layers, `origin` and `layers` on `catalog.Option` | 11 |
| X9 | 6.1 (`Trust` enum) | `Trust` gains `agent = 4` | 17.5 |
| X10 | 7.4 (consent on new methods) | a full grant diff on update: scopes, hosts, programs, hooks, tools, outside-sandbox items | 17.2 |
| X11 | 7.6 (parked capabilities) | v3 unparks `tools.invoke` and `tools.register`; new reserved manifest keys are refused with a coded error | 14.1, 18.3 |
| X12 | 7.8 (harness) | harness drivers for hooks, events, tools, context, two plugins at once and dry run | 16.6 |
| X13 | 6.2 (backend facts) | `catalog.Provider` gains `hook_coverage` and `mcp` | 8.6, 14.1 |

## 7. Error codes and classes (repo wide)

### 7.1 What exists

Every code is declared once (`server/errors/src/registry.rs` `ErrorSpec { code, title, next, doc }`, schema `[errors.<name>]` in 25 files, generated `ERRORS` tables). The contract adds `h7 explain` and one reference page (D4). What nothing says is who must act. Clients guess tone from the code text, plugins raise plain strings, and the model gets the same text as the person.

### 7.2 The class and retry keys

`[errors.<name>]` gains two keys. `ErrorSpec` gains two fields.

```toml
[errors.hook_timeout]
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

`retry` is `no`, `yes` (safe to try again now) or `backoff` (try again later; the SDK and runtime back off). The generator refuses a code without both keys once the classification task lands (plan V0.2). `h7-lints` refuses a new `h7/...` code in Rust without a spec, as today, and now also without a class.

### 7.3 Routing by class

- `@h7/client` reads `class` from the generated `ERRORS` table and picks tone and placement from it. No client matches on code text.
- The plugin runtime raises errors into Luau as a table with `Code`, `Class`, `Retry`, `Message` and `Next`. `pcall` results keep the class.
- Tool errors returned to a model (14.1) are worded by class. `policy` says "the person's rules do not allow this; do not retry". `environment` with `retry = "backoff"` says "try again later". `author` says "this tool is broken; tell the person". The model never sees `next` text written for people.
- The author dashboard counts only `author` and `h7` classes.
- `docs/errors.md` groups codes by class. `h7 explain` prints the class and what it means.

### 7.4 Plugin codes

A plugin declares its own codes. They live under its name.

```toml
[errors.rate_limited]
message = "GitHub said to wait {seconds} s"
next = "try again in a minute"
class = "environment"
retry = "backoff"
```

- The code is `<plugin>/<name>`, here `github/rate_limited`. `h7/` is H7's alone; `plugin check` refuses a plugin code that starts with `h7/` or with another plugin's name.
- In Luau: `inv:Fail({ Code = "rate_limited", Fields = { seconds = 30 } })` or `error(Errors.rate_limited({ seconds = 30 }))`, with a generated `Errors` table per plugin (16.2).
- A plugin may rethrow an `h7/` error it received unchanged. It may not make a new one.
- An uncaught Luau error with no code becomes `h7/plugin_error`, class `author`, with the traceback in the plugin log (contract 8.2).
- Plugin codes go into the catalog (`plugins.Plugin.errors = list<ErrorInfo>`), so `h7 explain github/rate_limited` works offline for installed plugins.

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
| `fail` | What a fault (error, timeout, bad verdict) counts as, by default. |
| `fail_choices` | What a plugin may choose instead with `fail = ...` in its manifest. A security plugin can pick `deny` on `tool.check`. |

Generator rules (plan V0.4):

- `thread.HookVerdict` is `{ pass = 1, ask = 2, deny = 3, rewrite = 4, add_context = 5, block = 6, continue = 7 }`. A value named `allow`, `approve` or `accept` is refused, in any enum used as a hook verdict. A golden test keeps it that way.
- A `strictest` point may list only `pass`, `ask` and `deny`.
- `fail` and every `fail_choices` value must be in `verdicts`, except `pass`, which is always allowed.
- The input type may not contain a field typed as a backend's own message.
- Each hook point generates its Luau types, its docs page and a harness driver.

Hook scopes (`local/hooks.toml`):

| Scope | Points | Sensitive | Consent | Eager |
|---|---|---|---|---|
| `check` | `tool.check` | no (it can only narrow) | none | yes: a gate must never be missed by a lazy load |
| `rewrite` | `prompt.before_send` | yes: it changes what the agent reads | install | yes |
| `continue` | `turn.on_stop` | yes: it spends the person's money | install | yes |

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

`SendOrigin` is `{ person = 1, plugin = 2, queue = 3, continue = 4 }`. `call` is unset when the backend asks before it logs the call.

### 8.3 Running the chain

The plugin host runs a chain when the thread actor calls `plugins.run_hook(point, input, deadline)`, a new internal call in `plugins.toml` (`I0`, scope `plugins:hooks`, `grantable = false`).

1. **Who runs.** Every running plugin that holds the point's scope and registered a handler, in this order: tier first (`policy`, then `user`, then `builtin`), then the manifest `priority` (-100 to 100, default 0, higher first), then plugin name. `policy` is a team pack's approval policy the person accepted (17.7). `user` is anything the person installed, agent-written plugins included. `builtin` is a default plugin.
2. **Deadline.** One deadline for the chain. Each hook gets what is left. A hook that overruns is a fault.
3. **Faults.** An error, a timeout, a verdict the point does not allow, or a rewrite larger than the point's cap counts as the plugin's `fail` choice. Each fault raises `h7/hook_fault` or `h7/hook_timeout` (class `author`) loud-once through the contract's books (contract 8.1): counted per `(plugin, point)`, one notice per plugin version, a row in `/plugin`.
4. **No allow.** A `strictest` chain ends at pass, ask or deny. Pass means "the gate goes on as it would without plugins". The approval gate's own rules, the mode and the person decide the rest. This is the 0.6 narrow-only rule (`server/threads/src/approval/gate.rs:1-11`) applied to every plugin.
5. **Record.** Every verdict other than pass, and every fault, is logged as a new replicated event `thread.hooked { point, plugin, verdict, reason?, ms, code? }`. Clients draw it as a small row: "edited by autotitle", "held back by guard: tests are red". A rewritten message carries `taint = plugin:<name>` (the existing `taint::PLUGIN` mark).
6. **Caps.** A rewrite may not grow the text past 64 KB. `add_context` follows the existing chip limits (8 chips, 64 KB each). `continue` runs at most `hooks/max_continues` times per person's message (default 3, a global setting) and stops early when the thread hits its spend limit.
7. **Trace.** `h7 debug --kind hook` shows each chain: points, plugins, verdicts, times (contract 8.5 tap).

### 8.4 Luau API

```luau
local Hooks = h7.Hooks

local handle = Hooks:On("tool.check", function(req: Hooks.ToolCheck): Hooks.CheckVerdict
    if req.Kind == "shell" and string.find(req.Input.command or "", "git push", 1, true) then
        return { Deny = "tests are red" }
    end
    return "pass"
end)
```

- `Hooks:On(name, fn)` returns a handle (principle 6). One handler per point per plugin.
- Verdicts are `"pass"`, `"ask"`, `{ Ask = reason }`, `{ Deny = reason }`, `{ Rewrite = text }`, `{ AddContext = chip }`, `{ Block = reason }` and `{ Continue = message }`, typed per point by the generated `.d.luau`.
- The handler runs as a task in the plugin's VM under its budget. It may call other services within the deadline.
- `Hooks:Coverage(thread)` returns the current backend's coverage of each point (8.6).

The manifest declares each point it uses, with a reason shown at install:

```toml
[hooks.tool_check]
why = "Stops git push while the test plugin says tests fail."
priority = 0
fail = "deny"
```

`plugin check` refuses a `Hooks:On` without a declaration, a declaration without a handler, an unknown point, and a `fail` not in `fail_choices`.

### 8.5 Typed thread events for plugins

Plugins today get `Threads.Appended(thread, seq, kind)` and decode transcript JSON themselves. v3 gives them the decoded event.

```luau
local sub = h7.Threads.Events:Connect({ Kinds = { "tool_result", "turn_ended" }, Thread = nil }, function(ev)
    -- ev.Thread, ev.Seq, ev.Turn, ev.Kind, ev.AtMs, ev.Backend, ev.Body (typed by Kind)
end)
```

- The envelope is `threads.ThreadEvent { thread, seq, turn, kind, at_ms, backend, body }` (extension X4). `body` is the event's own schema type, decoded by the runtime through `DESCRIPTORS` and typed by a generated Luau union over the log kinds (contract B3 `KINDS`).
- `turn` is set by the thread deriver: the `seq` of the open turn's `turn_started`, or unset outside a turn.
- The host filters by kind and thread before it sends anything into a VM. A subscriber that falls behind by more than 1,000 events gets `h7/svc_busy` once and a gap marker, as `threads.toml` already defines for slow subscribers.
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
| `claude` | `all` | the `PreToolUse` callback H7 already registers for every tool (`server/backends/claude/src/wire.rs`) answers from the chain: deny becomes a deny decision with the reason, ask routes into H7's approval card, pass answers "no change" as today |
| `api` | `all` | H7 runs the tools itself |
| `codex` | `asked` | only tool requests Codex sends for approval reach the gate |
| `acp` | `asked` | only `session/request_permission` reaches the gate |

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

- H7 defines a named interface `picker` 1.0 (13.2): `Show(ask, caller) -> Answer`.
- A plugin that provides it is offered in the setting `ui/picker` (default: the client's own picker). The person picks the winner.
- When the provider faults or does not answer within 500 ms of the ask, the client draws its own picker and the fault is counted (class `author`).
- Asks that need a human answer from a window the person trusts (consent, install, trust cards) never go to a provider. They are drawn natively.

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
- A user layer in `config.toml`:

```toml
[keys]
"git.stage" = "ctrl+g s"
"usage.open" = ""          # unbind

[aliases]
"r" = "review"
```

- `server/config/src/partial.rs` learns `[keys]` and `[aliases]`. The catalog applies them with `source = "user"`. A user chord that hits a reserved key is refused with `h7/key_reserved` (class `config`).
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

A repo's `.h7/config.toml` is untrusted input that came with a clone.

- The first time a thread opens in a folder whose file sets plugin settings, H7 shows one consent view (the `pack` view, 17.7) listing each value and its plugin. Until the person accepts, the folder layer is ignored.
- Acceptance is stored by file hash in `<home>/trusted-folders.toml`. A changed file asks again, showing only what changed.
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

[uses]
context = "^1.0"
```

  H7 defines the interfaces it calls (`picker`, `context`) in `server/plugins/interfaces/<name>/<major>.d.luau`. `check` verifies a provider's export matches the interface type. When two plugins provide the same interface, the setting `interfaces/<name>` picks the winner (default: the first installed, then by name), and the other is listed in `conflicts`.

## 14. Agent plugin types

### 14.1 Model tools

The manifest `[tools.<name>]`, the tools service and the approval rules for H7 tool names exist. The runner fails every call (`NoRunner` in `server/h7-server/src/systems/services.rs`), and no agent is offered the tools. v3:

1. **Unpark.** `tools.invoke` and `tools.register` become `status = "served"` (extension X11). The check warning of contract 7.6 goes away for `[tools]`. `PARKED_REFUSES_FROM` stays for any other parked call.
2. **Register at start.** The host registers a plugin's `[tools]` with `svc/tools` when the plugin starts (or, for a lazy plugin, when the catalog lists it before load) and removes them when it stops.
3. **Runner.** `PluginToolRunner` (`server/plugins/host/src/tools.rs`, new) posts the call to the plugin actor, which runs the Luau handler as a task with the tool's timeout. The result is cut at 256 KiB as today.
4. **One MCP endpoint per thread.** `server/h7-server/src/mcp/` (new) serves the tools of every plugin running for that thread as an MCP server on a local socket, through a small stdio shim (`h7-server mcp-shim <socket>`) that no window ever sees. Each backend that takes MCP gets it: Claude with `--mcp-config`, Codex with its `mcp_servers` config at session start, ACP in `session/new` `mcpServers`. `backend.toml` declares `mcp = true | false`; `catalog.Provider.mcp` publishes it. A thread on a backend without MCP shows its plugin tools as "not available on this agent".
5. **Neutral names.** A tool is `<plugin>.<tool>` in H7. Each backend adapter maps it to that CLI's form (`mcp__h7__<plugin>_<tool>` for Claude), and `ToolView` maps it back, so the transcript, the approval card and the hook inputs show the H7 name on every backend.
6. **Approval.** A plugin tool call goes through the gate like any tool, `tool.check` included. "Always allow this tool" is stored as an approval rule with the H7 name, so it survives a backend switch.
7. **Model wording.** Tool errors reach the model worded by class (7.3).
8. **Manifest additions:** `model_doc` (what the model reads, separate from the person's `description`) and `confirm` (a short text for the approval card, with `{field}` holes from the input).
9. **Lazy.** `tool:<name>` triggers and derived tool triggers fire on the first call (12).
10. **Backend switch.** The new backend session gets the same endpoint. Tool names and approval rules do not change.

### 14.2 Context providers

- An interface `context` 1.0: `Sources() -> list<Source>`, `Complete(source, query) -> list<AskChoice>`, `Resolve(source, id, thread) -> Chip`.
- The catalog lists every provider's sources (`catalog.context_sources`), so the composer offers `@source:` completion in every client from data.
- Picking a result resolves it into a chip through `thread.attach_context` (unchanged: 8 chips, 64 KB, kinds text, diff, log).
- `prompt.before_send` may `add_context` the same chips, for providers that add context by rule ("when the message names a file, add its diff").
- The `git` default plugin becomes the first provider (`@diff`, `@branch`).
- A provider kind `skill` is reserved for the import bridge (18.1).

### 14.3 Approval policies

An approval policy is a `tool.check` handler. There is no separate type.

- The gate runs declarative rules first (`ApprovalRules`, `server/threads/src/approval/narrow.rs`), then the plugin chain, under the existing 250 ms gate deadline. Any deny wins. Ask wins over pass. Nothing allows.
- The default `approvals` plugin keeps its lists as rules and gains a handler for logic the lists cannot express (deny `git push` while the last test run failed).
- `Approvals:Narrow` from 0.5 is not brought back. `Hooks:On("tool.check", ...)` replaces it.

### 14.4 Backends as data (rule R7)

A plugin may ship backend data, never backend code:

- `backends/<id>.toml`: an ACP preset in the same format as `server/backends/acp/presets/*.toml` (id, program, args, capabilities, install hint). The ACP driver loads it like a compiled-in preset.
- `models/<backend>.toml`: extra `[[models]]` entries for an existing backend, validated by the same parser as `backend.toml`.
- An ACP preset starts a program outside the Luau sandbox. It needs the new scope `backends:preset` (sensitive, consent install) and is labelled "runs outside the sandbox: <program>" on the trust card (principle 9). The consent records the program path and args hash; a change asks again.
- Model lists need no scope beyond `backends` basic.
- The catalog lists plugin-provided providers and models with `source = "plugin:<name>"`.

Rule R3 for imported MCP servers uses the same label and consent pattern under a scope `mcp:run`. It is defined with the import bridge and not planned here (18.1).

## 15. H7's own features as plugins

The contract already makes `/model`, `/mode`, `/effort` and `/backend` server built-ins backed by the catalog, returns `/rename`, `/pin` and `/fork` to the `chats` and `fork` plugins, and keeps the threads list and plan as client actions (contract 5.7, 6.5). v3 does not move those again. It moves the rest:

| Feature | Today | v3 |
|---|---|---|
| Status line | client code; `plugins/status` incompatible (0.5 API) | `plugins/status` rebuilt on typed events (8.5) and the `status` slot; incompatible mark removed |
| Approval logic beyond lists | none | `approvals` plugin `tool.check` handler (14.3) |
| Git context | `git` pushes a chip | `git` as a `context` provider (14.2) |
| Thinking rows | `plugins/thinking` incompatible | stays out: row renderers are not in this spec |

Rules that hold this line:

- A lint fails CI when a default plugin uses a `proposed` or `internal` API (16.5), so built-ins prove the stable API.
- `/plugin` shows "view source" for every default plugin.
- The contract's rule "a client may only hard-code what the schema marks `client`" gets a CI lint over `clients/tui` and `sdk/ts` (plan V1.20).

## 16. Author tooling

### 16.1 Dev loop (starts now)

- **Dev folders.** `config.toml` gains `[plugins] dev = ["~/code/my-plugin"]`. `h7 plugin dev <dir>` adds a folder for the life of the server without editing config.
- **Watch and reload.** The server watches each dev folder and calls the existing `plugins.reload` on change, debounced by 200 ms. `h7 plugin dev` stays attached and prints, per reload: check results, load cause, the plugin log, faults and refusals.
- **Nothing left behind.** A stop releases every handle the plugin holds: commands, keys, hooks, subscriptions, mounts, prompts, timers, tools, exports and catalog rows. A test loads, registers one of each, reloads, and checks the host holds none of the old ones.
- **Storage survives reload.** VM state does not. This is the documented contract.
- **Fork.** `h7 plugin fork <name> [dir]` copies the installed build into a dev folder, records the upstream (`.h7-fork.toml`: name, version, repository) and stops the installed copy while the fork is active. Forks run as dev origin: no secrets (as today), trust `dev`, grants asked again.

### 16.2 Shipped Luau types

- The contract commits one `.d.luau` per service (contract C3). v3 adds per-plugin types: `h7 plugin types <dir>` writes `types/plugin.d.luau` with the plugin's settings, stores, dependency exports, hook verdicts and `Errors`.
- The scaffold writes `.luaurc` and a luau-lsp settings file that point at the shipped types.
- Release archives include the types under `share/h7/types/`, so authors outside this repo get them.
- `plugin check` runs the type stage (contract C7) with the per-plugin file.

### 16.3 `health()`

- A plugin may export `health` from `src/health.luau`, returning a list of `{ Level = "ok" | "info" | "warn" | "error", Text = string, Next = string? }`.
- The host runs it after load, on `/plugin`, on `h7 plugin health` and every 10 minutes while the plugin runs, with a 1 s deadline. A timeout is an `error` item.
- The `Plugin` node gains `health = list<HealthItem>` and `health_ms = time?`. `/plugin` shows it next to the refusal counts (contract 8.1).
- Red health after an update triggers the automatic rollback (17.1).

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

- `plugins.pin(name, version?)` and `plugins.unpin(name)` write the existing `pinned` field in `lock.json`. `/plugin` and `h7 plugin pin` use them.
- Builds are kept by hash in `<home>/plugins/.builds/<name>/<sha256>/`, the last three per plugin. `plugins.rollback(name)` moves to the previous kept build. The resolver goes to an older version only through rollback or an explicit `install name@version`.
- If a new version fails to load, or its `health()` reports `error` within 10 minutes of the update, the host rolls back once and raises `h7/plugin_rolled_back` (class `author`) with the reason. A second failure of the same version pins the old one until the person unpins.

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
| Since your version | the `GrantDiff` (17.2) |
| Author | verified when the index entry is signed by the official key or the author's repository matches a verified publisher |
| Checks | scan result, quality tier, compat result (17.8) |
| Labels | `sandboxed` (nothing outside the sandbox), `agent-written`, `dev`, `revoked` |

Every badge is computed by a check. None comes from a form the author fills in.

### 17.4 Signed revocation feed

- The registry publishes `revoked.json` next to `marketplace.json` on the `plugin-index` branch, signed with the same keys the index uses (`server/plugins/host/src/packages/keys.toml`).
- Entry: `{ name, versions (a semver range), floor (the first safe version, optional), reason, action = "disable" | "warn", since }`.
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

- Sensitive scopes, hook scopes `rewrite` and `continue`, `exec`, `net` hosts and anything outside the sandbox start switched off. The person turns each on by hand.
- Only a window answers. No agent tool answers prompts (contract: `prompt:answer` is a client tool, not grantable).
- The answer is recorded in the thread as a notice entry: "you installed agent-written plugin X with scopes Y".

**Probation.**

- `Plugin.trust` is `agent` (extension X9). The card and `/plugin` show "agent-written" for as long as it is installed.
- It runs as dev origin: no secrets.
- When the agent edits it, the server reloads it only if the new grant is not larger. A larger grant needs a new install request with the diff.
- The person ends probation with "keep" in `/plugin`, after which edits by the agent need an install request every time.
- Publishing to the registry is a separate human step (`h7 plugin publish`), and the registry shows the agent-written label.

### 17.6 Author dashboard (rule R5)

- **Opt-in.** A setting `telemetry/plugin_reports`, off by default, asked once by the `telemetry` plugin's existing consent flow, separate from the token count.
- **What is sent**, per plugin and day: counts of error codes of class `author` and `h7`; stack frames as plugin-relative `file:line` and function names only; Warden refusal counts by tool; `health()` error rate; hook fault and timeout counts by point; H7 version, OS, plugin version. Never message text, prompts, file contents, paths outside the plugin, setting values or thread ids.
- **Redaction** runs before anything is queued, with the same redactor as the plugin log (contract 8.2), and then drops every free-text field.
- **Collector.** `site/api/plugin-reports.mjs`, a Vercel function next to `site/api/tokens.mjs`, on the same Upstash store. It accepts one batch per install per day, keeps daily aggregates per plugin and version for 90 days, and stores no install id, IP or user agent.
- **Dashboard.** A public page per plugin under `h7.adam.lol/plugins/<name>/health` with the aggregates. Stack frames name only public plugin code, so no login is needed.
- **No plugin analytics.** Registry policy refuses `net` hosts on a list of analytics services, and the scan flags calls that send install ids.

### 17.7 Team packs (rule R6)

A repo can propose a pack:

- `.h7/plugins.lock`: plugins with exact versions and build hashes.
- `.h7/config.toml`: folder settings (11) and an approval policy of deny and ask rules only.

When a thread opens in a folder with a pack the person has not accepted, H7 sends one `open { kind = pack }` intent to the caller. The view shows each plugin with its trust card, each setting, each rule, and what is already installed. The person accepts all, some or none. H7 never installs anything without that answer.

- Accepted packs are recorded by file hash in `<home>/trusted-folders.toml`. A changed file shows only the change.
- A pack's approval policy runs in the `policy` tier (8.3) and can only narrow.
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

Durable triggers and staged effects would need: a `[triggers]` manifest table (reserved, 18.3), `CallerKind.schedule` (exists in the contract), `if_away` on `Ask` (field number reserved, 9.1) and a stricter approval policy tier while no window is active. v3 adds nothing else.

### 18.3 Reserved manifest keys

`plugin check` refuses these with `h7/manifest_reserved` (class `author`) and a next step that says the feature is not in this H7: `[triggers]`, `[shell_hooks]`, `[mcp_servers]`, `[import]`, `[bridge]`. This keeps the names free and stops a plugin from shipping a key that silently does nothing (contract principle 9).

### 18.4 Later, not planned

Row renderers as data, thread-attached plugin state, an orchestration API, cost per plugin, a browser playground, session replays on listings, install links, a plugin jam and wanted board, an `@plugins` tool for the agent, staged rollout by share of installs, graduation of community plugins. Each needs its own decision.

## 19. Migration and compatibility

- Every v3 change to an existing service is an additive minor bump. Unchanged clients, the desktop included, still attach (contract 5.2).
- Plugins written for 3.0 keep working on every 3.x. A plugin that uses a 3.x feature sets `[h7] min` to the release that has it; `check` enforces it from `since` (16.5).
- `Threads.Appended` and `Approvals:Narrow` (already gone) are the only behaviours v3 deprecates. `Appended` stays through 3.x.
- Folder settings are ignored until the person accepts the folder (11.3), so no repo changes a plugin's behaviour on upgrade.
- Hook points add work on the hot path only when a plugin holds a hook scope. With none, the thread actor skips the call.

## 20. Testing

Follow `docs/contributing/testing.md`. The gate is GitHub `ci` on Linux and Windows. No devbox, no local cargo builds.

- **Generator rules:** an `allow` verdict is refused; a `strictest` point with `rewrite` is refused; `fail` outside `fail_choices`; an error without `class` or `retry` (after V0.2); a hook input with a backend message type. Goldens for the generated hook types, docs and `ERRORS` with classes.
- **Hook chain** (`server/threads`): ordering by tier, priority and name; one deadline for the chain; each fault kind maps to the point's `fail`; strictest stops at the first deny; sequence passes rewrites along; first stops at the first continue; caps on rewrite size and continue rounds; the `hooked` record; a thread with no hook holders makes no host call.
- **One guard:** the same `tool.check` plugin, run against recorded Claude, Codex and ACP fixtures in the backends' fake runtimes, denies the same tool call on each, and a mid-thread swap keeps it denying.
- **Tools:** a fake backend session calls a plugin tool through the MCP endpoint; the call passes the gate; an error comes back worded by class; a swap keeps the tool and its "always allow" rule.
- **Settings:** each layer order; a folder file with a `loosens` key; a changed folder file re-asks; bad values fall through and notify.
- **Ecosystem:** grant diff tables; auto-rollback on load failure and on red health; the revocation feed with a bad signature, a disable entry and a floor; the agent install request with every risky switch off by default; a pack never installs without an answer.
- **Harness:** every driver in 16.6 has self-tests; every default plugin's spec runs with production gates (contract C10).
- **Registry:** tests in `devtools/registry` for tiers, scans, the revocation signer and the trust card JSON.

## 21. Order of work

```
Layer 0: foundation, inside the contract parts
   error classes (with contract D4), hook and level keys in the generator (after C3),
   event envelope (after B3), reserved keys (after C8), two-plugin harness (after C10)
Layer 1: API v3 core
   hooks -> tool.check -> coverage | on_stop | before_send
   typed events | ask 1.1 -> paged sources -> picker provider | command args | keys
   folder settings -> thread settings | lazy triggers | interfaces, live values
Layer 2: agent plugin types
   tools -> MCP endpoint -> backend adapters -> tool triggers | context | approvals policy | backends as data
Layer 3: author tooling
   dev loop and fork (now) | types | health | docs | scaffold | levels | dry run
Layer 4: ecosystem
   registry side (now) | pin -> rollback | grant diff -> trust card -> agent-written | revocation | packs | dashboard
```

The plan gives each task, its dependencies and what runs in parallel. Tasks marked "starts now" need no contract part: the dev loop (16.1) and the registry side (17.8, the revocation feed's registry half). Every other task waits for its contract part (5.1).

## 22. Open risks

1. **Hook latency.** `tool.check` and `prompt.before_send` sit in front of every tool call and message. One chain deadline, skip when nobody holds the scope, and visible timings in `h7 debug`. If p95 chain time passes 50 ms on the benchmark threads, the point's deadline is reviewed.
2. **Coverage gaps.** Codex and ACP only show H7 the tools they ask about. A guard cannot see the rest. The coverage notice says so; it cannot fix it.
3. **Review throughput.** Agent-written plugins will flood the registry first. Automated scans and tiers from day one; human review only for featured or flagged plugins.
4. **Prompt injection into agent-written plugins.** A hostile page can steer the agent to write a hostile plugin. Mitigations: the server draws the request, risky switches start off, dry-run trace shown, probation grants cannot grow without a new request.
5. **Client parity.** Pickers, previews, `pack` views and hook rows need TUI and desktop work. Text fallbacks always work; the SDK owns the logic; the desktop follows on Bressie10's schedule.
6. **Fake drift.** Drivers and dry run read generated types. A CI test fails if a schema hook point has no driver.
7. **Collector privacy.** Even counts can identify a person with a rare plugin. Daily aggregates only, no install id, opt-in.
8. **Folder trust fatigue.** Every new clone asks once. Packs show only changes after the first answer.
