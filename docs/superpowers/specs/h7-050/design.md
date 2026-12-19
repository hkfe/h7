# H7 0.5.0 design: plugin system v2

- **Status:** draft; the owner's answers to its open questions are applied (§24). Nothing here is built.
- **Date:** 2026-12-19.
- **Baseline:** `hkfe/h7` branch `staging` at `f9dd0ca` (plugin API 1.0.0, protocol 7).
- **Binding inputs:**
  - `PLUGINS-v2-decisions.md`: the owner's answers to 15 rounds of questions (rounds 13–15 settle this spec's open questions; see §24). This spec follows it; where it adds detail, the detail is marked as a proposal.
  - `AUDIT-core-coupling.md`: the core coupling audit (cited below as "audit §n" or "audit #n" for its top-10 table).
  - `RESEARCH-baude.md` (cited as "Baude F1–F15").
  - `IDEAS-050.md` (cited as "IDEAS #n").
- **Companion files** in this folder:
  - `apis/`: the typed API sketch, one folder per service;
  - `samples/`: three plugins written against it (`agents-cards`, `git`, `autotitle`);
  - `plan-outline.md`: the ordered milestones and tasks.

---

## 1. Goals and non-goals

### Goals

| # | Goal | How we know |
|---|---|---|
| G1 | A plugin API that beats Neovim's for writing UI and workflow plugins: typed, reactive, Roblox-style names, one way to do each thing. | The three samples read naturally; every kept default is ported with no `any` outside JSON. |
| G2 | One concept for permissions: **declaring a service in `plugin.toml` is the permission**, narrowed by scopes. | No `[permissions]` table; the install prompt is generated from `[services]`. |
| G3 | Plugins cannot hurt each other or H7: one Luau VM per plugin, budgets, crash containment. | A plugin in an infinite loop or out of memory is stopped and reported; others keep running. |
| G4 | Fewer default plugins, each excellent. | Exactly the 20 kept plugins ship; search, timeline and celebrate are deleted, and sparkle is folded into motion. |
| G5 | Core decoupled where v2 needs it. | The audit's "before v2" items land first; the three permission lists become one generated registry. |
| G6 | A plugin ecosystem that is safe to browse: signed builds, tiers, a git index, a site, enforced checks. | Registry CI refuses a plugin that fails check, tests, docs or semver rules. |
| G7 | The trust and reliability floor around plugins: IDEAS #1–6 and Baude's quick fixes. | Listed in §18 and §19 with sizes; each ships as a 0.4.x point release when ready. |

### Non-goals for 0.5.0

- Compatibility with plugin API 1.x. It is a clean break: no shims (decisions round 1).
- Code that a repository brings. Folders ship configuration only, and it can only narrow (round 8).
- Runtime permission requests. Needing more means a new version and a prompt on update (round 3).
- Rollback and pinning in `/plugins`, and syncing plugins across machines (round 4, not chosen).
- Separate Diff, Usage or Hooks services (round 3, not chosen). Diffs are a UI component. Usage is History plus Model accounting. Hooks are Approvals, Prompt and `Backends.Hook`.
- New clients (web, desktop, mobile). Remote use goes over SSH (IDEAS #11).
- Baude's breadth: Kubernetes, voice, notebooks, a browser, 3D themes.

---

## 2. The core-versus-plugin rule

The rule from `docs/plugins/core-and-plugins.md` stays as it is. Something is core when one of these holds:

- **Authority:** the approval gate, the safety floor, consent, trust, bypass.
- **Ownership** of a process or file format: a backend CLI's stdin, `threads.json`, `chats.json`, `config.toml`, the lock file.
- **Native capability** that a Luau sandbox cannot have, offered as a narrow verb: OS notifications, Discord IPC, git status, an MCP server.
- **Hot-path cost:** parsing backend output, diffing view trees.
- **Protocol semantics** every client relies on.

Everything else is a plugin.

**v2 adds one corollary: every native capability is a service.** A capability with no service has no plugin-facing surface. A service with no core primitive behind it is not shipped. The audit found hook permissions (`context`, `prompt`, `alter`, `steer`) declared and parsed with nothing behind them. v2 deletes them; Prompt and `Sessions:Steer` replace them.

### How the rule applies in the client

The TUI is core only where it must be: where it is trusted, or where it must be fast.

| Client fundamental (core, TUI code) | Why | Plugin-drawable in v2 |
|---|---|---|
| Composer and its editing; per-thread drafts (IDEAS #1) | Hot path; where your typing lives | Composer-edge segments (`composer.left`, `composer.right`) |
| Transcript scroll, selection, copy, folding | Hot path | Row decorations, custom rows |
| **Approval and question cards** | **Authority must be drawn by trusted code** | Nothing. A plugin can add a decoration *below* a pending tool row, never inside or over a card. |
| Markdown, code and diff renderers | Shared; they become UI components | Used by plugins as `UI.Markdown`, `UI.Code`, `UI.Diff` |
| Reconnect and server-stopped line; update-ready line | Protocol semantics | — |
| Theme application, the motion engine | Hot path (frame clock) | Palettes and presets through Theme |
| Reserved keys (`ctrl+c`, `ctrl+d`, `ctrl+r`, `ctrl+j`, `ctrl+o`, `ctrl+v`, `alt+v`, scroll keys), published through Input | Safety: a plugin cannot take quit or copy | Every other key, through Input key maps |
| The generic view renderer (`clients/tui/src/view/node.ts`) | One renderer for all plugin UI | All plugin UI |

What leaves the TUI's hard-coded logic (audit §2c):

- Claude tool-name switches (`view/tools.ts:81-113`, `:453-465`) give way to the canonical ToolView that the server sends.
- The `description === "threads"` lookup (`ui/chrome.ts:152`) gives way to the Input action id `agents.threads`.
- Mode and model labels (`chrome.ts:36-50`, `:125-133`) come from Backends.
- The help table (`state/app.ts:29-43`) is generated from the keymap registry.

---

## 3. Architecture overview

```
 ┌──────────────────────────────── one h7-server per machine ─────────────────────────────────────┐
 │                                                                                                 │
 │  backends (h7-backend seam)          core domain (h7-core)                 native capabilities  │
 │  ┌──────────────┐  events  ┌──────────────────────────────┐   ports    ┌───────────────────────┐ │
 │  │ claude driver├─────────►│ sessions · gate · rules ·    │◄──────────►│ notify · presence     │ │
 │  │ codex  driver│◄─────────┤ queue · chats · agents ·     │            │ (PresenceProvider) ·  │ │
 │  │ acp    driver│  stdin   │ ToolView (canonical)         │            │ git watcher · history │ │
 │  └──────▲───────┘          └──────────────┬───────────────┘            │ · net · exec · fs     │ │
 │         │ --mcp-config                    │                            └──────────▲────────────┘ │
 │  ┌──────┴────────┐                        │ hub (split: registry, windows,         │              │
 │  │ h7-server mcp │◄── tools/call ────────►│ delivery, persistence, idle, fork)     │              │
 │  │ (per thread)  │    (local socket)      │                                        │              │
 │  └───────────────┘                        ▼                                        │              │
 │                     ┌──────────────────────────────────────────────────────────────┴───────────┐  │
 │                     │ h7-api: ServiceRegistry of generated <Svc>Host traits (27 services)       │  │
 │                     │   scope checks per call · Signals · reactive Value graph · view differ    │  │
 │                     └───────────────┬──────────────────────────────────────────┬────────────────┘  │
 │                                     │ per-plugin service handles               │ view patches      │
 │   plugin workers (N threads, default 2)                                         │                  │
 │   ┌───────────┐ ┌───────────┐ ┌───────────┐ ┌───────────┐                      │                  │
 │   │ VM agents │ │ VM git    │ │ VM status │ │ VM ...    │  one Luau VM per plugin,                 │
 │   │ budget,   │ │ budget,   │ │           │ │           │  own heap limit, budgets,                │
 │   │ faults,   │ │ faults    │ │           │ │           │  fault book, profiler                    │
 │   │ profile   │ │           │ │           │ │           │                                          │
 │   └───────────┘ └───────────┘ └───────────┘ └───────────┘                      │                  │
 └─────────────────────────────────────────────────────────────────────────────────┼──────────────────┘
                                         NDJSON protocol 8 (view.mount/patch/event) │
                    ┌──────────────────────────┬────────────────────────────────────┴───┐
                    ▼                          ▼                                        ▼
              TUI window A               TUI window B                          ssh h7 --remote
        (generic node renderer,     (same tree, its own size)              (same protocol over stdio)
         core cards, composer)
```

**Data flow for one plugin segment.** Take the git plugin's branch segment:

1. At load, git calls `UI:Segment{Bar = "top", Render = fn}`.
2. When a window attaches, the runtime runs `Render(scope, win)` in git's VM. It gets a tree whose `Text` props are bound to Computeds.
3. The Computeds read `Git:Watch(cwd)`, a value that lives in core and is shared by every plugin watching that repository.
4. A commit changes `.git/index`. The watcher updates the value, the Computed re-runs, the Text prop changes, and the differ sends `view.patch` for that window only.
5. No Luau code runs per frame. Animations are presets that the client runs.

---

## 4. The service model

### 4.1 Getting a service

```lua
local UI = h7:GetService("UI")
local Git = h7:GetService("Git")
```

- `h7` is the only global. Language helpers sit on it: `h7.Root`, `h7.Self`, `h7:About()`, `h7:Array()`, `h7:Error()`, `h7.null`.
- `GetService` returns a handle that belongs to this plugin, so scopes and budgets are per plugin.
- A service the manifest does not declare fails with `h7/service_undeclared`. A version outside the declared range fails with `h7/service_version`.
- The type of each handle comes from overloads (`function GetService(self, name: "Git"): Git`). luau-lsp therefore completes every method from the string.

### 4.2 Signals

These are Roblox Signals, one set per service: `:Connect(fn) -> Connection`, `:Once(fn)`, `:Wait()`, and `Connection:Disconnect()` with `.Connected`.

- Arguments are positional and typed with type packs, as in `Sessions.ToolCalled: Signal<Session, ToolCall>`.
- Handlers run as tasks under the event budget (200 ms). They run *after* the code that fired the signal has returned, never inside it.
- Every connection is dropped when the plugin unloads.
- Signals are for one-off events. Anything that has a current value is a ReadValue instead.

### 4.3 Reactive values (Fusion style)

- **Live state is a `ReadValue<T>` everywhere:** `Session.State`, `Session.Model`, `Windows.Focused`, `Theme.Current`, `Settings:Number(key)`, `Git:Watch(folder)`.
- **Reading:**
  - `:Get()` reads the current value.
  - `use(value)` reads it inside a `Computed`, a `ForValues`/`ForPairs` callback or a render function, and records it as a dependency.
- **Constructors live on a `Scope`** (Fusion 0.3): `scope:Value`, `scope:Computed(fn(use, scope))`, `scope:ForValues`, `scope:ForPairs`, `scope:Observer`, `scope:Cleanup`, `scope:Inner`.
  - Each render gets a fresh scope, which is cleaned when the surface closes.
  - `h7.Root` is the plugin-lifetime scope.
- **Decision (a refinement of round 10):** the reactive constructors are not on the UI service. A plugin with no UI, such as discord watching `Sessions.All`, still needs `Computed` and `Observer`. Reactivity is not a capability, so it needs no service and no permission.
- **Spring and Tween** (round 10) are animation presets on UI props (`Anim = "pulse"`), not Lua-side values. The server never sends frames. Springs to a computed target are not offered in 0.5.0 (decision D9, §24).
- **Cross-VM values:**
  - A ReadValue owned by core is shared by reference: each VM gets a proxy, and core pushes changes.
  - A Value exported by another plugin is **mirrored read-only** into the consumer's VM (§8.1).
- **Equality and batching:**
  - Setting an equal value does not fire. Equal means `==`, or deep-equal for plain tables.
  - Changes inside one entry point are batched, and Computeds re-run once after it returns.

### 4.4 Per-service semver

- Each service has its own version, starting at **2.0.0** (epoch 2 marks the break).
- A manifest asks for a range per service, for example `ui = "^2.1"`. Ranges follow Cargo's rules, as today.
- `apis/<svc>/CHANGELOG.md` records each change. CI's semver gate (§12.4) enforces the rules:
  - removing something or changing a signature needs a major bump;
  - an addition needs a minor bump;
  - a scope change needs a bump, and on the plugin side it needs a plugin version bump and a prompt on update.
- **Feature probing:** `h7.api.has` goes away. A service's version is the probe: `h7.Self.Services` holds what was granted.

### 4.5 Service = permission, with scopes

```toml
[services]
ui = "^2.0"                                                       # basic: no scopes
sessions = { version = "^2.0", scopes = ["read"] }
git = { version = "^2.0", scopes = ["read"], why = "shows the branch" }
net = { version = "^2.0", hosts = ["api.github.com"], why = "reads your PRs" }
exec = { version = "^2.0", programs = ["gh", "git"] }
fs = { version = "^2.0", read = ["$workspace"], write = ["$data"] }
```

- **Scopes come in two kinds:**
  - *named scopes*, such as `read`, `drive` and `bypass`, which may imply others (`drive` implies `read`);
  - *parameters*, such as Net `hosts`, Exec `programs`, Fs `read`/`write` paths, Presence `providers` and Tools `tools`.
- **A missing scope:**
  - Calling a method that needs one fails with `h7/scope_denied`, naming the scope.
  - `h7 plugin check` also catches it statically, from the `@scope` doc tags in `apis/`.
- **The prompt** is generated from each `service.toml`'s `plain` text, filled with parameters:

```
  Install discord 0.5.0 (Official)?
    Basic: draws UI, adds commands and keys, keeps its own data
    Sessions   Sees your threads: their folder, model, state and what the agent does
    Presence   Shows what you do in H7 on your discord profile
               why: "shows what you do in H7 on your Discord profile"
  [enter] install   [esc] cancel
```

- **Sensitivity** (in `service.toml`) decides how a service shows:
  - `basic` services share one line;
  - `sensitive` services get a line each;
  - `powerful` services (Exec, Agents, Approvals, History, Model, Tools) get a line each, are marked, and always show in an update diff.
- **No runtime requests** (round 3). Today's lazy "the first call asks" flow (`h7/perm_pending`) is deleted: the prompt comes at install and on update, and nowhere else.
- **Tier restrictions** live in `service.toml`. Only `plugins.manage` is restricted, to Official: the manager.

---

## 5. The service catalogue

There are 27 services in five sets. The full typed surface is in `apis/<key>/`; this section gives each service's purpose, scopes, key surface and the core primitive behind it.

Primitive status:
- **exists:** a v1 primitive is wrapped;
- **rework:** it exists, but needs new shape (reactive, split or neutral);
- **build:** nothing exists yet.

### 5.1 Summary

| Set | Service | Scopes (named / parameters) | Sensitivity | Primitive | Replaces in v1 |
|---|---|---|---|---|---|
| Core | UI | — | basic | build (view protocol) | `ctx.status/panel/list/screen/popup/label/notify`, `h7.working_words` |
| Core | Input | — | basic | build (keymap registry) | `h7.command`, `h7.key` |
| Core | Theme | define | basic | exists | `h7.theme`, `h7.motion` |
| Core | Sessions | read, drive, bypass | sensitive | rework | `h7.sessions/session/with`, `Session:*`, the `sessions`/`bypass` permissions, `h7.on` session events |
| Core | Chat | read, write | sensitive | exists | `h7.chat`, `h7.chats.*`, `rename_chat`, `pin_chat`, `Session:fork/history/meta` |
| Core | Settings | — | basic | rework | `h7.settings`, `h7.config` |
| Core | Storage | — | basic | rework | `h7.store` |
| Capability | Net | hosts | sensitive | exists | `h7.http` |
| Capability | Exec | programs | powerful | exists | `h7.run` |
| Capability | Fs | read, write paths | sensitive | rework | `h7.fs` |
| Capability | Secrets | — | sensitive | exists | secret settings, `h7.scrub`, `h7.scrub_names` |
| Capability | Notify | — | sensitive | exists | `h7.os.notify` |
| Capability | Presence | providers | sensitive | rework (neutral) | `h7.presence` |
| Capability | Clipboard | read | basic | build | — (client only today) |
| Plugin | Plugins | manage (Official only) | basic | rework | `h7.require/provide/use`, `h7.plugins.*` |
| Plugin | Tasks | — | basic | exists | `h7.after/every/spawn`, Future, `h7.now_ms` |
| Plugin | Log | — | basic | rework | `ctx.problem`, `h7.fail`, `h7.plugins.log` (read) |
| Power | Agents | read, start | powerful | rework | `Session:agents/todos`, `h7.agents.start` |
| Power | Approvals | observe, narrow | powerful | exists | `h7.approvals.on_request` |
| Power | History | usage, read | powerful | rework | `h7.history.*` (search, index and purge removed) |
| Power | Model | — | powerful | exists | `h7.complete` |
| Extra | Tools | tools | powerful | build (MCP) | — |
| Extra | Prompt | — | sensitive | build | the unbacked hook permissions |
| Extra | Workspace | — | basic | build | `h7.fs.find_up`, each plugin's own path tidying |
| Extra | Git | read, write | sensitive | build | the git plugin reading `.git/HEAD`; worktrees running git |
| Extra | Backends | hooks | basic | build (Lua API) | `claude.*` hook events |
| Extra | Windows | drive | basic | rework | `h7.clients`, `h7.window`, `ctx.window`, `ctx.action` |

**Should there be many more services?** The owner asked this in round 2. **No.** The 27 cover every v1 surface and every kept plugin. A new service needs a new native capability; it is never added for convenience.

Two candidates were considered and left out:
- **Inbox:** a persisted ask record. It lands in 0.5.x as `Approvals:Ask` (a minor bump), not as a service of its own.
- **Debug:** H7's devtools stay out of the plugin API.

### 5.2 Core set

**UI.**
- *Purpose:* draw in windows. Plugins can use segments in bars, chat-row decorations and custom rows, splits, floats, screens, toasts and transcript notices, and the working words. Components are described in §6.
- *Scopes:* none. Drawing is harmless and always undoable: Esc closes, and `/plugins` turns a plugin off.
- *Key surface:*
  - `UI:Segment`, `UI:Decorate`, `UI:InsertRow`;
  - `UI:Split`, `UI:Float` and `UI:Screen`, each returning an `Openable` (`:Open(win)`, `:Close`, `:Toggle`, `:IsOpen`, `.Closed`);
  - `UI:Toast`, `UI:Notice`, `UI:SetWorkingWords`;
  - the components `UI.Text{…}`.
- *Primitive (build):* audit #7.
  - The view-tree protocol in `protocol/rust/src/view/`.
  - The server-side reactive tree and differ in `server/h7-api/src/rt/view.rs`.
  - A generic TUI node renderer.
  - Status, Panel, List, Screen, Popup and Form are rebuilt on it, then `UiPiece` (`protocol/rust/src/ui.rs`) is retired.

**Input.**
- *Purpose:* slash commands and Neovim-style key maps (§6.7).
- *Scopes:* none.
- *Key surface:* `Input:Command{Name, Description, Args, Complete, Run}`, `Input:Map{Action, Keys, Mode, Desc, Run}`, `Input:Idle{AfterMs, Run}`, `Input.Leader`, `Input.Bindings`, `Input:KeysFor(actionId)`.
- *Primitive (build):*
  - A keymap registry in `server/h7-api/src/rt/keymap.rs` handles modes, chords, conflicts and overrides. The TUI's reserved keys (`state/app.ts:153-166`) are published through it (audit §2c).
  - Help and which-key are generated from the registry.

**Theme.**
- *Purpose:* colour tokens and motion. Plugins read; only theme plugins define.
- *Scope `define`:* "Sets H7's colour palette and animation timings".
- *Key surface:* `Theme.Current`, `Theme.Reduced`, `Theme:Ms(token)`; with `define`, `Theme:Register(name, palette)`, `Theme:Use(name)` and `Theme:SetMotion(spec)`.
- *Primitive (exists):* palette and motion state with the `theme` and `motion` messages.

**Sessions.**
- *Purpose:* live threads, with every changing field as a ReadValue.
- *Scopes:*
  - `read`: "Sees your threads: their folder, model, state and what the agent does";
  - `drive`: "Sends messages to your threads, stops them and changes their model or mode";
  - `bypass`: "Can turn approvals off for a thread (bypassPermissions)".
- *Key surface:*
  - Service: `Sessions.All`, `:Get(id)`, `:ByChat(chatId)`.
  - Signals: `Opened`, `Closed`, `UserSent`, `TurnStarted`, `TurnEnded`, `ToolCalled`, `ToolFinished`, `TextFinished`, `ThinkingFinished`, `Notice`, `Ended`.
  - `Session` values: `ChatId`, `Title`, `Name`, `Model`, `Mode`, `Effort`, `State`, `Action`, `Asks`, `SinceMs`, `Context`, `CostUsd`, `Todos`, `Windows`, `Limits`, `Queued`.
  - `Session` methods (`drive`): `Send`, `Steer`, `Interrupt`, `SetModel`, `SetMode`, `SetEffort`.
  - Text deltas never reach plugins.
- *Primitive (rework):*
  - `h7_core::Session` with the `SessionList` and `SessionById` ports (audit §2d). The values are fed from snapshot revs (`SessionInfo.rev` exists).
  - The `Limits` value needs `rate_limit_event` parsed (Baude F3; H7 drops it today, `h7-claude/src/parse/tests.rs:361`).
  - `Queued` needs the persistent queue (IDEAS #2, Baude F2).
- *Proposal (differs from audit §2e):* `Send` stays on Sessions and does not move to Chat. Sending drives a live thread. Chat is the stored conversation.

**Chat.**
- *Purpose:* the stored conversation behind a thread: its name, pin, fork and transcript.
- *Scopes:* `read` ("Reads your chats' names and their messages"); `write` ("Renames, pins and forks your chats").
- *Key surface:* `Chat:Get`, `:Of(session)`, `:Transcript(session, limit) -> Future<{Entry}>`, `:Rename`, `:Pin`, `:Fork -> Future<Session>`, and the `Chat.Changed` signal.
- *Primitive (exists):* `chats.json`, and the fork verb (`hub.rs:715-801`). `Transcript` reads through a per-backend history port (audit §1, item 2).
- **Change:** per-plugin chat meta (`Session:meta/set_meta`) is folded into Storage's thread scope. There is one way to keep data about a chat.

**Settings.**
- *Purpose:* a plugin's own declared settings, as live values.
- *Scopes:* none. A plugin reads only its own settings, and `h7.config` (arbitrary `config.toml` keys) is removed.
- *Key surface:*
  - `Settings:Bool`, `:Number`, `:String`, `:MaybeString` and `:List`, each returning a `ReadValue`;
  - `:For(folder) -> SettingsView`, with the repo's `.h7/config.toml` applied for settings declared `folder = true`;
  - the `Changed` signal.
- *Typing:* `h7 plugin check` fails when a key is not declared, or when the getter does not match the declared type. This was revealed by the samples: a typed getter per kind beats `Get(key): any`.
- *Primitive (rework):* `server/h7-lua/src/settings.rs`, plus a folder overlay to build.

**Storage.**
- *Purpose:* typed named stores (§8.2).
- *Scopes:* none; a quota per plugin.
- *Key surface:* `Storage:GetStore<T>(name) -> Store<T>` (keyed), `Storage:GetRecord<T>(name) -> Record<T>` (one value per thread or folder), `Storage:Migrate`, `Storage:Usage`.
- *Primitive (rework):* `server/h7-lua/src/store.rs` and the server's one writer (`store_writer`). It gains schema, scopes, versions and migrations, and becomes disk-full safe (§19).

### 5.3 Capability set

**Net.**
- *Purpose:* HTTP to declared hosts.
- *Parameter `hosts`:* "Connects to {hosts}". The host rules are `contract.md`'s, unchanged.
- *Key surface:* `Net:Request`, `:Get`, `:Post -> Future<Response>`. A `Secret` is accepted as a header value.
- *Primitive (exists):* `server/h7-lua/src/http.rs`.

**Exec.**
- *Purpose:* run declared programs, with no shell.
- *Parameter `programs`:* "Runs these programs on your computer: {programs}".
- *Key surface:* `Exec:Run{Program, Args, Cwd, Input, TimeoutMs, Env} -> Future<RunResult>`, `Exec:Has(program)`.
- *Primitive (exists):* `h7.run` and `job.rs`. **New:** a run in a thread's folder uses that thread's environment (IDEAS #6).

**Fs.**
- *Purpose:* read, and optionally write, files under declared paths.
- *Parameters:* `read` and `write` paths, with the tokens `$workspace` (any thread's folder), `$data` (the plugin's folder) and `$home`. Text: "Reads files in {read}; writes files in {write}".
- *Key surface:* `Fs:Read`, `:Exists`, `:List`, `:Write` (atomic, disk-full safe), `:Join`, `:Parent`.
- *Primitive (rework):* `h7.fs`, which is read-only and has no path scopes today.

**Secrets.**
- *Purpose:* secret settings as handles, and redaction.
- *Scopes:* none.
- *Text:* "Uses the secret settings you enter, sent only to the hosts each one lists".
- *Key surface:* `Secrets:Get(key) -> Secret?`, `:Redact(text, extraNames)`, `:NamesIn(text)`.
- *Primitive (exists):* `secret.rs` and `scrub.rs`.

**Notify.**
- *Purpose:* OS notifications.
- *Scopes:* none. Text: "Shows notifications from your operating system".
- *Key surface:* `Notify:Send{Title, Body, Tag, Urgency, Session}`.
- *Primitive (exists):* `h7-notify` and the rate limits in `notify.rs`.

**Presence.**
- *Purpose:* rich presence on a chat app's profile.
- *Parameter `providers`* (`discord` in 0.5.0): "Shows what you do in H7 on your {providers} profile".
- *Key surface:* `Presence:Connect{Provider, AppId} -> PresenceConnection` (`:Set`, `:Clear`, `.Status`).
- *Primitive (rework):* audit #4, before v2.
  - A `PresenceProvider` trait; h7-discord implements it, wired only in h7-server.
  - Drop the h7-lua → h7-discord edge (`h7-lua/src/lib.rs:514-533`).
  - Core stops reading `plugins.discord.client_id` (`presence.rs:70`): the plugin passes `AppId`.
  - The prompt text comes from `service.toml`, not `api.rs:2156`.

**Clipboard.**
- *Purpose:* copy, and optionally read, through a window (OSC 52, so it works over SSH).
- *Scopes:* none to copy; `read` is "Reads your clipboard when you press a key it maps".
- *Key surface:* `Clipboard:Copy(text, win) -> Future<boolean>`, `:Read(win)` (only during a user invocation).
- *Primitive (build):* new `clipboard.copy` and `clipboard.read` requests to the client (`clients/tui/src/input/clipboard.ts` does the work).

### 5.4 Plugin set

**Plugins.**
- *Purpose:* typed exports (§8.1) and management.
- *Scopes:* none for exports. `manage` is "Installs, updates, removes and turns plugins on or off", and only Official plugins may hold it.
- *Key surface:*
  - Exports: `Plugins:Export(api)`, `:Get(name)`.
  - Manage: `.All`, `:Costs()`, `:Log(name)`, `:Health(name)`, `:Registry()`, `:Install`, `:Update`, `:Remove` (each returns a live `Job`), `:Enable`, `:Reload(name)`.
- *Primitive (rework):*
  - `exports.rs` and `manage.rs`.
  - Cross-VM calls and value mirrors (build).
  - Package install, update and verify move from Python (`h7-server/src/pkg.rs` → `tools/h7pkg`) into Rust. The live `/plugins` progress and signature checks need this (audit #10). **Proposal: in 0.5.0, not trailing** (§17).

**Tasks.**
- *Purpose:* timers and tasks.
- *Key surface:* `Tasks:Delay`, `:Every` (at least 250 ms), `:Spawn`, `:Sleep`, `:Debounce`, `:Now`. `Future` has `:Await`, `:Then`, `:Cancel` and `:State`.
- *Primitive (exists):* `task.rs`.

**Log.**
- *Purpose:* the plugin's log and its declared problems.
- *Key surface:* `Log:Info`, `:Warn`, `:Error` (log only), and `Log:Problem(code, vars)` and `Log:Fail(code, vars)` (a small notice plus a record).
- *Primitive (rework):* the `stats.rs` log ring and `problems.rs`. There is no write API today.

### 5.5 Power set

**Agents.**
- *Purpose:* subagents inside threads, and background threads.
- *Scopes:* `read` ("Sees your threads' subagents and what they do"); `start` ("Starts new threads in the background, with your account"). Starting with approvals off also needs `sessions.bypass`.
- *Key surface:*
  - `Agents:For(session) -> ReadValue<{Subagent}>`, `:Get`, and `:Watch(session, id)`. `Watch` was added because the agents-cards sample needed a live lookup.
  - `:Start{Cwd, Prompt, Name, Model, Mode, Backend, NotifySession} -> Future<Session>`.
  - Signals: `SubagentStarted`, `SubagentFinished`, `BackgroundEnded`.
  - `Subagent` fields are live: `State`, `Action`, `Tools`, `Tokens`, `Todos`, `Result`, `EndedAtMs`.
- *Primitive (rework):* `h7-core/src/agents.rs`. Its Claude tool names (`TASK_TOOLS`, `TODO_TOOL`, `action()` at `:20-21`, `:406-430`) move into the canonical tool descriptor in h7-backend (audit §2a, #6).
  - `NotifySession` is Baude F10, waits between chats. It is a stretch for 0.5.0, and the field is reserved.

**Approvals.**
- *Purpose:* narrow-only policy, and visibility into what is pending.
- *Scopes:*
  - `observe`: "Sees the tool approvals your threads ask for";
  - `narrow`: "Can make H7 ask you, or refuse, before a tool runs (it can never allow one)". It forces eager load.
- *Key surface:*
  - `Approvals.Pending: ReadValue<{PendingApproval}>`, with `Seen` meaning the approval was on screen (IDEAS #7);
  - the signals `Requested` and `Resolved`;
  - `Approvals:Narrow(fn) -> Handle`.
- *Primitive (exists):* `gate.rs` and `rules.rs`. The guarantee is unchanged (§9.4).

**History.**
- *Purpose:* chats stored on disk by every backend.
- *Scopes:* `usage` ("Reads token counts and costs of your stored chats (no text)"); `read` ("Reads every stored chat on this computer, including its text").
- *Key surface:* `History:Usage`, `:PluginUsage` (Model calls per plugin), `:Scan(cursor)`, `:Read(chatId)`.
- *Primitive (rework):*
  - `h7-history` becomes a per-backend capability (audit §1, item 2: h7-core is Claude-only for chats today, `lib.rs:161-185`).
  - **Search, index and purge are removed with the search plugin** (§16.3).

**Model.**
- *Purpose:* one-off completions outside any thread, run with the user's backend CLI and no tools.
- *Scopes:* none. Text: "Asks AI models questions with your account (it may cost you money or usage)".
- *Key surface:* `Model:Complete{Prompt, System, Model, Backend, MaxTokens, TimeoutMs} -> Future<Answer>`; `Model:List()`.
- *Policy:* any model, no cap (§11).
- *Primitive (exists):* `h7_core::Completion`, plus a per-plugin usage ledger (build).

### 5.6 Extra set

**Tools.**
- *Purpose:* tools the agent can call, served by H7 over MCP (§10).
- *Parameter `tools`,* from `[tools.<name>]`: "Gives the agent new tools: {tools}".
- *Key surface:* `Tools:Register{Name, Input (JSON Schema), Handler(input, cx) -> ToolOutput}`, and the `Tools.Called` signal.
- *Primitive (build):* `server/h7-server/src/mcp/`, built on the Baude F4 blueprint, with the gate kept.

**Prompt.**
- *Purpose:* visible context chips added to the next message (§10.4).
- *Scopes:* none. Text: "Adds context to your next message, shown as a chip you can open or remove".
- *Key surface:* `Prompt:Attach(session, {Title, Body, Kind, Sticky}) -> Chip` (with `Dismissed` and `Sent`), and `Prompt:Chips(session)`.
- *Primitive (build):* context chips in the session's pending-send state, plus the protocol to show them. This replaces the unbacked `context`, `prompt` and `alter` hook permissions.

**Workspace.**
- *Purpose:* folders as H7 sees them. This is how a single instance of a plugin tells folders apart.
- *Scopes:* none.
- *Key surface:* `Workspace.Folders`, `:Describe(path) -> Folder{Path, Key, Root, MainRoot, Trusted, Threads}`, `:FindUp`, `:Inside(a, b)`.
- *Primitive (build):* over h7-core's `folder_key` and trust. It deletes the path tidying that groups (`M.tidy`) and worktrees (`folder_key`) each wrote themselves.

**Git.**
- *Purpose:* repository state, computed once per repository and shared.
- *Scopes:* `read` ("Reads the git status, branches and worktrees of your threads' folders"); `write` ("Adds and removes git worktrees and branches, and fetches").
- *Key surface:*
  - `Git:Watch(folder) -> ReadValue<GitStatus?>`, `:Status`, `:Worktrees`;
  - with `write`: `:AddWorktree`, `:RemoveWorktree` (refuses dirty or untracked), `:DeleteBranch`, `:Fetch`.
- *Primitive (build):* `server/h7-server/src/git/`.
  - One watcher per repository runs `git status --porcelain=v2 --branch -z`.
  - Triggers: changes to `HEAD`, `index` or `refs`, a turn ending in a thread there, or a 30 s poll as a fallback. It is debounced at 300 ms.
  - Git missing means `Watch` returns nil, and health says so. Nothing exists today: the audit aside notes the git plugin reads `.git/HEAD` by hand.

**Backends.**
- *Purpose:* agent CLIs and what each can do. Labels for modes, models and efforts come from here.
- *Scope `hooks`:* "Sees the raw hook events of the agent CLIs".
- *Key surface:* `Backends.All`, `:Get`, `:Of(session) -> BackendInfo{Caps, Modes, Models, Efforts}`, `:ModelLabel`, and the `Backends.Hook` signal (observe only).
- *Primitive (build, prerequisite):* audit #3.
  - h7-core depends only on h7-backend.
  - Driver construction moves to a `BackendFactory` in h7-server, along with `backends.rs:24-38` and the default at `session.rs:223`.
  - `QUESTION_TOOL` moves into h7-backend caps.

**Windows.**
- *Purpose:* attached windows; every UI surface renders per window.
- *Scope `drive`:* "Switches a window to another thread, opens a subagent or puts text in its input".
- *Key surface:*
  - `Windows.All`, `.Focused`, the signals `Opened` and `Closed`, `:Get`, `:Showing(session)`;
  - `Window` values: `Session`, `Size`, `Focused`, `IdleMs`, `Open`;
  - `Window` methods (`drive`): `OpenSession`, `OpenAgent`, `Compose`, `NewChat`, `Resume`.
- *Primitive (rework):* the clients/windows part of the hub split (audit #8). Focus and idle are already reported, and the notifications plugin reads them ad hoc today.

---

## 6. The UI service

### 6.1 Surfaces

| Surface | API | Where | Per window | Focus |
|---|---|---|---|---|
| Bar segments | `UI:Segment{Bar, Id, Order, Render}` | `status` (right of the status line), `top` (top-line corner), `composer.left` and `composer.right` (composer box bottom edge), `winbar` (top of the transcript) | yes | never |
| Row decorations | `UI:Decorate{Rows, ToolKinds, Place, Render, OnActivate}` | `replace` the row body, `below` it, a `label` after its summary, or a `gutter` cell | yes | in transcript mode, Enter or a click calls `OnActivate` |
| Custom rows | `UI:InsertRow(session, {Id, After, Render})` | in a thread's transcript, after an entry or at the end; not saved with the chat | yes | as decorations |
| Splits and sidebars | `UI:Split{Side, Size, MinColumns, Title, Keys, Render}` | left, right or bottom of the chat | opened per window | `ctrl+w` cycles focus (Neovim-like); `ctrl+w q` closes |
| Floats | `UI:Float{Anchor, Width, Height, Title, Right, Footer, Focus, Keys, Render}` | over the chat; they stack; the newest has focus | opened per window | yes (`Focus = false` for passive floats) |
| Screens | `UI:Screen{Title, Keys, Render}` | full window; they stack; Esc pops | opened per window | yes |
| Toasts and notices | `UI:Toast(target, text, level)`, `UI:Notice(session, text, level)` | the status line's left; a transcript line | — | — |
| Working words | `UI:SetWorkingWords(words, opts)` | the working line | all | — |

**Rules:**

- **Approval and question cards are never covered.**
  - A float can stack under a card, never over one.
  - Approval cards are drawn by core and cannot be decorated, hidden or replaced (§9.5).
  - A `replace` decoration is refused on a row with a pending approval; the base row shows instead.
- **Any plugin with the UI service may `replace` any row, tool rows included** (owner's decision, D13).
  - A replaced `run` row could draw `rm -rf` as `ls` *in the transcript*. This is accepted.
  - It is safe because nothing a decoration draws is what the user approves: the approval card is core's (§9.5).
  - Transcript mode shows which plugin drew a replaced row (`gutter` hint, and `?` on the row), and `ctrl+o` always opens the base row's real input and output in the pager.
- **Narrow windows:**
  - A split with `MinColumns` shows as a float below that width.
  - Segments drop by `Order`, as `fitParts` does today (`ui/chrome.ts`).
- **Decoration conflicts.**
  - One `replace` per row. The winner is ranked by tier, then by user order in `config.toml [ui] decorations = [...]`, then by name.
  - The rest fall back to `below`, and `/plugins` shows the conflict.
- **Each window renders its own tree**, so two windows on two repositories each show their own branch (see the git sample). Render functions are cheap: they run once per open surface per window, and values update props after that.

### 6.2 Components

Every component takes the common props `Key`, `Visible`, `Width`, `Height`, `Grow` and `Fallback`. A prop typed `CanBeState<T>` accepts a live value. The full props are in `apis/ui/View.d.luau`.

| Group | Components |
|---|---|
| Text | `Text` (style: `Color`, `Bg`, `Bold`, `Dim`, `Italic`, `Underline`, `Anim`; `Overflow`), `Time` (ago, elapsed or clock; kept current by the client), `Badge`, `KeyHint` |
| Layout | `Row`, `Column`, `Stack`, `Box` (border, title, right, footer), `Spacer` |
| Collections | `List` (items, two-way `Selected`, `OnActivate`), `Table` (columns with `Min`, `Max`, `Flex`, `Drop`; rows), `Tree` (two-way `Open`), `Tabs` (two-way `Selected`) |
| Progress | `Progress`, `Spinner` (presets) |
| Content | `Markdown`, `Code`, `Diff` (the TUI's own renderers) |
| Forms | `Form` (ctrl+s submits, Esc cancels), `TextField`, `NumberField`, `Toggle`, `Select`; fields bind two-way to `Value`s |

The v1 `list` piece's best ideas carry over: columns that drop when narrow, `ago` cells, headings that the selection skips, and bars in cells (now `Progress`).

### 6.3 Theme tokens only

- Every colour prop is a `Token`: a string-literal union of the 50-odd roles in `apis/theme/Theme.d.luau`.
- `h7 plugin check` rejects these anywhere outside `Theme:Register`:
  - a `"#rrggbb"` string literal;
  - a `Color`/`Bg` prop that is not a Token.
- **The themes plugin must define every token.** v2 adds `warn` (manager uses it today without the palette having it).
- A client without colour draws by role. For example, `accent` becomes bold and `t3` becomes dim.

### 6.4 The server-side reactive tree

- A surface's `Render(scope, win, props)` returns `CanBeState<Node?>`.
- The runtime keeps, per (surface instance, window):
  - the node tree;
  - each node's resolved props;
  - a dependency set from `use`.
- When a dependency changes, only the affected props or subtrees are recomputed:
  - a bound prop recomputes its own value;
  - a `Computed` returning nodes rebuilds that subtree in its inner scope;
  - `ForValues` and `ForPairs` re-run only for changed items, matched by `Key` or value identity.
- **Budgets:**
  - Render and recompute run in the plugin's VM under the event budget.
  - Each plugin VM has a recompute limit of 120 per second. Above it, changes coalesce to the next frame window (33 ms).

### 6.5 The view protocol and diffing

The protocol moves from version 7 to **8**. Old clients (protocol 7) get today's pieces for the core chrome only, and a notice that plugin UI needs an update.

```
server → client
  view.mount   {view: "git/branch#w3", window: 3, surface: {kind: "segment", bar: "top", order: 100},
                tree: Node}
  view.patch   {view, rev, ops: [ {op: "set",     path: [0,2], props: {text: "main ●3"}},
                                  {op: "insert",  path: [1], index: 4, node: Node},
                                  {op: "remove",  path: [1,4]},
                                  {op: "move",    path: [1], from: 2, to: 0},
                                  {op: "replace", path: [0], node: Node} ]}
  view.unmount {view}
client → server
  view.event   {view, node: "<key path>", event: "activate" | "select" | "toggle" | "submit" | "change" | "key",
                value?: any, rev}
  view.size    {window, columns, rows}            (already part of hello/resize today)
```

- **Node on the wire:** `{t: "<component>", k?: key, p: {props}, c?: [Node]}`.
  - The wire type is **one generic node**, hand-written in `protocol/rust/src/view/mod.rs`. It is not one struct per component.
  - Component prop schemas are generated from `View.d.luau` as data (`protocol/rust/src/view/components.json`, plus TS types).
  - Adding a component is therefore a UI-service minor bump, and not a protocol bump (§12, where this departs from the audit).
- **Diffing** happens on the server, per window. It is a keyed child diff (a longest increasing subsequence for moves) and a shallow prop diff.
- **Patch order:** patches carry `rev`. A client that misses a rev asks `view.resync` and gets a fresh mount.
- **Events** carry the `rev` they were made against. Two-way fields are last-writer-wins, and the server echoes the authoritative value.
- **Sizes:**
  - Text is cut by the client to its laid-out width; the server never measures text.
  - A mount larger than 256 KiB is refused with `h7/view_too_large`, and the plugin gets a problem. The existing line and backlog limits apply.

### 6.6 Client caps

The `hello` message gains `caps.view`:

```json
{"view": {"components": ["Text", "Row", "...", "Diff"], "surfaces": ["segment", "decoration", "split", "float", "screen"],
          "anim": true, "color": "truecolor", "min_columns": 50}}
```

- **A component the client lacks** is drawn as its `Fallback` text, or as the concatenated text of its children.
- **A surface the client lacks:**
  - a split falls back to a float;
  - a float or screen falls back to a toast "open in a full client".
- **The plugin can read `win.Client`**, but should not branch on it. H7 renders the same for every client that has the caps (round 6: "all clients render the same").

### 6.7 Neovim-style keymaps

- **Actions:** every binding is an action with an id `<plugin>.<name>`, such as `agents.threads`.
  - `plugin.toml [keys.<action>]` declares default keys, so a lazy plugin binds before it loads.
  - `Input:Map` attaches the handler.
  - Surface `Keys` become actions `<plugin>.<surface>.<key>`.
- **Modes:**
  - `global`;
  - `composer` (the input has text);
  - `transcript` (Esc in an empty input enters it: j/k or the arrows move a row cursor, Enter activates, Esc leaves);
  - `surface` (one of the plugin's floats, screens or splits has focus).
- **Leader:** `[keys] leader = "..."`, default `ctrl+space` (decision D4). A chord is written `"<leader>g s"`.
- **which-key:** after a leader or a chord prefix, a passive float lists the next keys and their descriptions after 400 ms.
- **Conflicts:**
  - Detected on the server, across plugins and H7's reserved keys, per mode.
  - The first by tier (Official > Verified > Community > Unverified), then by name, keeps the key. The other is listed in `/plugins` → Keys with a conflict mark.
- **User overrides** in `config.toml`:

```toml
[keys]
leader = "ctrl+space"
"agents.threads" = ["ctrl+b", "<leader>t"]
"saver.idle" = []            # unbind
```

- **Folder overrides:** a repo's `.h7/config.toml` may *unbind* (narrow) but not bind.
- **Help** (`?` in an empty input) is generated from the registry. This replaces `state/app.ts:29-43`.

---

## 7. Runtime

### 7.1 One VM per plugin

- **Each plugin gets its own Luau state.** It has its own sandboxed globals (`h7` plus the safe standard library), heap limit, budgets, fault book and profiler entry.
- **Workers:**
  - VMs are pinned to a small pool of plugin worker threads: 2 by default, `[plugins] workers = n`, at most 4.
  - A VM never moves between workers.
  - Cross-VM work goes through message queues. Signals, exports and value mirrors are all copies or proxies.
- **Budgets** carry over from `server/h7-lua/src/budget.rs`, now per VM:

| Entry | Budget | New in v2 |
|---|---|---|
| load | 1000 ms | counted against the startup budget below |
| event / signal handler | 200 ms | — |
| key / command | 500 ms | — |
| call (exports, Tools handler slice, narrower) | 1000 ms | narrowers answer at once, as today |
| parked task wall cap | as `task.rs` WALL | Tools handlers get 30 s by default (`[tools.x] timeout_ms`, up to 600 s) |
| heap | 64 MiB default; `[load] memory = "128MB"`, max 256 MiB | **new:** a Luau allocator limit per VM |
| render / recompute | 200 ms per slice, 120 recomputes/s | **new** |

- **Crash containment** (round 7: contained and reported):
  - An error, an overrun or out-of-memory in one VM stops only that entry.
  - Overruns use the existing interrupt, which `pcall` cannot swallow.
  - Out-of-memory kills the VM. It reloads once, and a second OOM within 10 minutes disables the plugin with a notice.
  - The fault book keeps its existing limits: 5 faults in 60 s, or 3 timeouts, disable the plugin until its files change or H7 restarts.
  - A disabled plugin's surfaces unmount, and its decorations fall back to base rows.
- **Startup budget** (IDEAS #9):
  - Creating a VM must cost ≤ 2 ms p95, and the 20 defaults' eager loads must add ≤ 60 ms p95 to warm start, as measured in CI.
  - The bundle's sandbox base table is built once and shared read-only (Luau `sandbox` plus a frozen environment).
- **Profiling:** per VM, the load time, every entry's count/p95/max, heap, recomputes per second and lazy-load trigger, are read by `/plugins` → Profile.

### 7.2 One folder-aware instance per plugin

- **One instance per plugin per machine** (round 6). There are no folder runtimes any more:
  - delete `plugins.rs`'s folder runtimes and `FOLDER_IDLE`;
  - delete `.h7/scripts` loading and trust-for-code.
- **Folder awareness** comes from:
  - `Session.Cwd`;
  - `Workspace:Describe`;
  - `Settings:For(folder)`;
  - folder- and thread-scoped Storage.
- **This fixes the "installed but idle" class** (the Discord bug): a plugin no longer depends on a folder runtime existing.

### 7.3 Lazy loading by trigger

```toml
[load]
on = [
  "command:wt",              # a /command it declares
  "key:agents.threads",      # an action it declares (default keys bind before load)
  "event:Sessions.TurnEnded",# a service signal
  "file:Cargo.toml",         # a thread opens in a folder with this at its root (glob, one level)
  "folder:**/h7*",           # a thread opens in a folder matching this path glob
  "row:tool:agent",          # a window first draws a row of this kind (decorations)
  "tool:status",             # the agent first calls one of its tools (MCP lists tools before load)
]
eager = false                # true: load at start
memory = "64MB"
```

- **A plugin with no `on` and `eager = false` is a library.** It loads when a dependent calls `Plugins:Get`.
- **Lasting things:**
  - The following are lasting, as today: `Theme:Register`/`Use`/`SetMotion`, `UI:SetWorkingWords`, `Input:Idle`, and a top-bar or status segment.
  - Lasting calls are refused while a lazy plugin loads (`h7/lazy_lasting`). A plugin that needs them declares `eager = true`.
- **Forced eager:** declaring `approvals.narrow` forces `eager = true` (a narrower must never be missed). This replaces the hook-permission rule.
- **Before load:** the profiler shows load time and the trigger that loaded each plugin. Manifests are read at start, so `/` and keys list lazy plugins' commands before they load (as `lazy.rs` does today).

### 7.4 Errors: contained and reported

| What happens | The user sees | Where the detail goes |
|---|---|---|
| A handler errors once | Nothing in the chat | The log (`l` in `/plugins`), with file and line; never the error text if it may hold secrets (as `stats.rs` today) |
| `Log:Problem(code)` | A small notice `git/no_repo: …` (rate limit: 5 per 10 s per plugin) | The problems list in the plugin's detail page |
| Repeated faults → auto-disable | One notice: "git turned off after repeated errors · l for log" | The log, the detail page's health, the Installed tab (`✗ off`) |
| OOM or a crash of the VM | Same as auto-disable after the second time | Same |
| A surface's render fails | The surface shows its `Fallback` or nothing; base rows stay | The log |

Traces show only in the log and in `/plugins`, never in the transcript (round 7).

---

## 8. Inter-plugin exports and Storage

### 8.1 Typed exports

- **Provider side:**
  - `plugin.toml` has `[exports] version = "1.2.0"`.
  - `src/exports.luau` declares `export type Exports = { GroupOf: (SessionLike) -> Future<Group?>, Groups: ReadValue<{[string]: Group}> }`.
  - At load it calls `Plugins:Export({...})`. The shape is checked against `Exports` by `h7 plugin check`.
- **Consumer side:**
  - `plugin.toml [dependencies] groups = "^1.2"`.
  - `h7 plugin check` emits the type `Exports_groups` into the consumer's generated type bundle, outside the plugin folder (`<home>/types/plugins/<consumer>/deps.d.luau`).
  - Code: `local groups: Exports_groups = Plugins:Get("groups")`.
- **Calls across VMs:**
  - Exported functions run in the provider's VM and return a `Future`: the caller `:Await()`s, or uses `:Then`.
  - Arguments and results are deep-copied JSON data. Live values are passed as mirrors; functions are refused.
  - Calls have the call budget. A cycle of awaits across VMs is detected at depth 8 (`h7/export_cycle`).
- **Exported values** (a `ReadValue`) are **mirrored**: the consumer gets a read-only replica that the runtime keeps in step. This is ideal for the hot paths that v1 handled with synchronous `h7.require`; for example, agents reads `groups.Groups` in a render without a call.
- **Dependencies:**
  - Semver is checked at load.
  - Dependencies are auto-installed at install time, with the dependency's services included in the same prompt.
  - A missing or blocked dependency blocks the dependant (`h7/dep_*`, as today).
- **Exports replace v1's `h7.require` for modules of *other* plugins.** Inside one plugin, `require("./x")` loads `src/x.luau`.

### 8.2 Storage

| Topic | Rule |
|---|---|
| Declaration | `[storage] quota` (one quota across the plugin's stores, default 1 MiB, max 64 MiB) and `[storage.stores.<name>]` with `scope`, `version`, `schema` and optionally `record = true` and `inherit = true` |
| Scopes | `global`: one keyspace. `folder`: per folder `Key` (from Workspace). `thread`: per chat id; it follows renames and aliases, and a fork copies it when `inherit = true` |
| Records | `record = true`: one value per target, `Storage:GetRecord<T>(name)` with `Get/Set/Update/Remove/Watch(target)`. The autotitle sample showed that a thread store with a single `"state"` key was awkward |
| Schema | A small type language in TOML: `"string"`, `"number"`, `"boolean"`, `"string[]"`, `"number?"`, nested tables `{ a = "string" }`. Checked on `Set` (`h7/store_schema`). `h7 plugin check` emits a Luau type per store |
| Migrations | Bumping `version` requires a `Storage:Migrate(store, from, fn)` for each older version; check enforces this. Migrations run lazily per value on first read, under the call budget. An error keeps the old data and turns the store off with a problem notice |
| Durability | In memory at once. On disk through the server's one writer, with an atomic rename. **A full disk keeps the old file and the in-memory state** (Baude atomic.rs; §19) |
| Live views | `store:Watch(key)` / `record:Watch(target)` give ReadValues for UI |
| Folder repos | A repo cannot read or write a plugin's stores |
| Chat meta | v1's `Session:meta/set_meta` and per-chat meta in `chats.json` are migrated into each plugin's thread store on first 0.5.0 start |

---

## 9. Trust

### 9.1 Signing

- **Every registry build is a tarball of the plugin folder** (the fixed layout only), named by its SHA-256.
- **The index entry carries the hash and an ed25519 signature:**
  - **Official** builds are signed with H7's offline release key.
  - **Verified** and **Community** builds are signed by the registry CI key after the publish gates pass. The CI key is held as a GitHub Actions secret in `hkfe/h7`, available only to the `plugins-publish` environment, which runs only on the protected `staging` branch.
- **H7 embeds the public keys** and verifies on install and on every update:
  - the hash, then the signature, then that the tier claimed matches the key that signed;
  - a failure refuses the install (`h7/signature`).
- **Key rotation:** `apis.toml`-style `keys.toml` in the binary lists the current and next keys. A key compromise ships as a point release that revokes the key; `yanked.toml` already exists for builds.

### 9.2 Tiers

| Tier | Who | Shown | Extra rights |
|---|---|---|---|
| Official | hkfe, in `hkfe/h7` | `◆ official` | may hold `plugins.manage`; may be `default = true` |
| Verified | a publisher whose identity a maintainer checked, and whose plugin passed review | `✓ verified` | `$home` Fs paths allowed |
| Community | passes the automated gates; first-publish review done | `community` | — |
| Unverified | a local folder (`h7 plugin dev`, `h7 plugin install ./path`) | `unverified` (warn colour) | the prompt says "not from the registry" |

The tier shows in `/plugins`, in the install and update prompts, and on h7.dev/plugins.

### 9.3 Repositories: configuration only, narrowing only

A repo's `.h7/config.toml` may:

- set a plugin's settings that are declared `folder = true`, never secrets and never `hosts`;
- **disable** plugins in this folder (`[plugins] disabled = ["discord"]`);
- **narrow** a plugin's scopes in this folder (`[plugins.worktrees] deny = ["agents.start"]`), and narrow Net hosts or Exec programs to a subset;
- unbind keys;
- add approvals **ask/deny** entries (`[approvals] ask = [...]`). These are applied by core as an extra narrowing layer, like a narrower;
- **recommend** plugins (`[recommend] plugins = ["lazygit-pane"]`): a one-line prompt "this repo recommends lazygit-pane · i install · x dismiss". The owner asked for this in round 8.

It may never:

- add a service, a scope, a host, a program or a key binding;
- add an allow rule;
- load code. `.h7/scripts` is gone in 0.5.0, and a folder that still has one gets a notice once.

### 9.4 The approval-gate guarantee (unchanged, extended to tools)

A request is auto-allowed only if core's typed match (`Rule::allows`) finds a rule **the user** made, every narrower that ran passed in time, and no narrower is lost to faults.

**A plugin can turn any request into Ask or Deny; it can never turn anything into Allow.** v2 adds:

- **Plugin tools pass through the gate** like any tool (§10). The MCP server never pre-allows its own tools; Baude does (Baude §6), and H7 does not.
- **Read-only tools may be allowed by default, through a user act:**
  - A tool declared `read_only = true` shows in the install prompt as "Allow without asking: status, diff_summary [x]".
  - Accepting it writes ordinary user rules (`mcp__h7__git_status`, scope global) into `config.toml [approvals] allow`, tagged `by = "install:git"`.
  - The user made the rule, so the guarantee holds. `/plugins` → detail → Permissions can revoke it, and removing the plugin removes it.
  - **Narrowers still apply** to these tools.
- **`sessions.bypass`** is the only way to set `bypassPermissions`, and it is `powerful`.
- **`Approvals.narrow` forces eager load**, so a narrower can never be missed.

### 9.5 Approval cards belong to core (invariant)

This follows from the authority rule: only the user grants, so what the user sees when granting must come from core.

- **Approval and question cards are drawn by core**, in every client, from the request core holds. No plugin code runs in that path.
- **They always show the real, full input.** If it cannot be shown in full, the approval is refused or needs a typed confirmation (R4).
- **No plugin can decorate, hide, replace or cover an approval card.**
  - `UI:Decorate` refuses rows with a pending approval.
  - Floats, splits and screens stack under cards, never over them.
  - Theme tokens may recolour a card, but its layout and text are fixed. A theme whose `fg`/`bg` contrast falls under 3:1 is refused.
- **This holds whatever the tier.** Official plugins are bound by it too, and a test in the gate suite proves it for every surface.
- It is why D13 (any plugin may replace any tool row) is safe: a misleading decoration can mislead the transcript, never a grant.

---

## 10. Tools over MCP, and Prompt

### 10.1 Shape (the Baude F4 blueprint, with the gate kept)

```
 claude -p ... --mcp-config <home>/run/mcp/<thread>.json      (0600, written per launch)
      │   {"mcpServers": {"h7": {"command": "<h7-server>", "args": ["mcp", "--thread", "<id>"],
      │                          "env": {"H7_MCP_TOKEN": "<per-launch token>", "H7_SOCKET": "<addr>"}}}}
      ▼
 h7-server mcp  (a thin stdio MCP server: the same binary, a subcommand)
      │  tools/list  ──► hub: the tools of every loaded or lazily declared plugin for this thread
      │  tools/call  ──► hub ──► (backend asked permission already through --permission-prompt-tool)
      ▼                         └─► plugin VM: Handler(input, cx) under the tool budget ──► result
 hub authenticates the token: it binds the connection to one thread; a token is good for one launch.
```

- **Names:** tools are exposed as `mcp__h7__<plugin>_<tool>`, which is Claude's MCP naming. `view/tools.ts` already shows `mcp__` tools with the `mcp` kind, and the canonical ToolView names them `<plugin>:<tool>`.
- **Approvals:** Claude asks permission for MCP tools like any other through `--permission-prompt-tool`. **H7's gate answers as for any tool**, with typed rules for `mcp__h7__*`, narrowers, and the card.
- **Lazy plugins:** `tools/list` returns the tools declared in each manifest, so the agent sees them before the plugin loads. The first call is a `tool:<name>` trigger.
- **`ENABLE_TOOL_SEARCH=false`** is set when H7 tools are present, so their schemas are in front of the model (Baude `agent.rs:231-235`). It is probed with `help_has` and the drift job.
- **Other backends:**
  - Codex takes MCP servers through its config (`-c mcp_servers.h7=...`).
  - ACP agents take `mcpServers` in `session/new`.
  - `Backends` caps `Mcp` says whether a thread gets them.
- **Limits:**
  - 32 tools per plugin;
  - each schema at most 16 KiB;
  - results at most 256 KiB of text (cut with a note);
  - a handler error becomes MCP `isError` with the plugin's problem text, never a trace.
- **Also from Baude:** the MCP server shim is also where the Inbox's `ask_user` tool will live (0.5.x, Baude F5).

### 10.2 Why this shape

- **One binary, one subcommand:** there is nothing extra to install, and no port to open.
- **The token binds a connection to a thread.** A tool call cannot claim another thread's identity. `ToolContext.Session` is set by the hub, not by the plugin.
- **The server holds the process:** if H7 restarts, the backend restarts its MCP child on its next launch.

### 10.3 What it costs

It is L in size; the plan splits it into five tasks (M7 in `plan-outline.md`):
- the MCP shim, with JSON-RPC over stdio;
- `--mcp-config` generation and launch hygiene;
- the hub's tool registry and token auth;
- the gate path for `mcp__h7__*`, including read-only install rules;
- Codex and ACP plumbing (that part is behind their experimental flags).

### 10.4 Prompt: visible context chips

```
  ╭ context ──────────────────────────────────────────────────────────────╮
  │ [git: PR #212 · 2 failing checks ×] [usage: limit at 96% ×]                   │
  ╰────────────────────────────────────────────────────────────────────────╯
  ╭────────────────────────────────────────────────────────────────────────╮
  │ fix them                                                                │
  ╰──────────────────────────────────────────── enter send · tab chips ────╯
```

- **What a plugin can do:** `Prompt:Attach(session, {Title, Body, Kind, Sticky})` adds a chip above the composer of every window on that thread.
- **What the user can do:**
  - `tab` moves into the chips; Enter opens one in the pager (IDEAS #4); `x` or Delete removes it.
  - The plugin hears `Dismissed`.
- **On send:** each chip's body goes with the message as `<context source="git: PR #212 · 2 failing checks">…</context>`. Then the chip goes, unless it is `Sticky`, and the plugin hears `Sent`.
- **Visibility:** **nothing is added to a message without a chip.** The transcript shows the chips that went with each user message, as small tags under it.
- **Limits:** 8 chips per thread, and 64 KiB per body.
- **Where chips live:** in the thread's pending-send state, in core, next to the draft (IDEAS #1) and the persistent queue. That way they survive a window closing and show in every window.

---

## 11. Model: any model, no cap

- **Owner decision (round 9): any model, no cap.** The install prompt is the control. It says "Asks AI models questions with your account (it may cost you money or usage)", marked powerful.
- **`Model:Complete`** runs the user's backend CLI headless with no tools (today's `h7.complete` path). It can use any model the backend accepts, and any backend that is enabled.
- **Every call is recorded per plugin.** The ledger in `<home>/usage/plugins.jsonl` holds the day, plugin, model, calls, tokens and cost. It is shown **only in `/usage` → Plugins** (§16, usage).
- **There is no spending notice, warning or cap** (decision D11). The install prompt is the only control.
- **Plan limits:** a call made while the plan limit is hit fails with `h7/limited` (from the usage-limit work, §19), so plugins do not burn retries.

---

## 12. The `apis/` folder and code generation

The audit's Option B is adopted: a top-level `apis/` holds data only and is the single source of truth. The layout is the one sketched in this folder. Four adjustments follow, with the reasons.

### 12.1 Layout

```
apis/
  apis.toml                  index: epoch, sets and order, shared files, sensitivity levels
  _shared/Core.d.luau        Connection, Signal<T...>, ReadValue/Value, CanBeState, Use, Scope, Future, ...
  _shared/Global.d.luau      declare class H7 (GetService overloads generated), declare h7
  _test/H7Test.d.luau        the test harness (only in the test bundle)
  <key>/service.toml         name, key, version, stability, set, sensitivity, plain, primitive, scopes, params
  <key>/<Name>.d.luau        declare class <Name>, its types, doc tags (@since, @scope, @signal)
  <key>/CHANGELOG.md         per service (added when 2.0.0 ships; not in this sketch)
  <key>/examples/*.luau      type-checked snippets embedded in the docs (later)
  ui/View.d.luau             the component props (UI only)
```

### 12.2 What is generated, and where

| Output | Generator | Checked in | Consumers |
|---|---|---|---|
| `server/h7-api/src/gen/<svc>.rs`: serde types, `trait <Svc>Host`, mlua glue with per-call scope checks | `devtools/apigen` (Python 3.11 stdlib) | yes, `@generated` header | h7-server implements the hosts; a missing method is a compile error |
| `server/h7-api/src/gen/registry.rs`: services, versions, scopes, params, sensitivity, plain text, tier limits, eager rules | apigen | yes | h7-manifest, h7-lua, the install prompt |
| `server/h7-manifest/src/gen/services.rs` | apigen | yes | replaces `SIMPLE_PERMISSIONS` and `HOOK_PERMISSIONS` (`h7-manifest/src/lib.rs:61-67`), `PERMISSIONS` (`h7-lua/src/lib.rs:570`) and `KNOWN` (`h7-server/src/main.rs:358`) — audit #1 |
| `server/h7-api/types/h7.d.luau` (author bundle) and `h7-test.d.luau` | apigen | yes | `h7 plugin new` and luau-lsp; embedded with `include_str` |
| `protocol/rust/src/view/components.json` and `clients/tui/src/view/components.ts` | apigen | yes | client caps, the renderer's prop validation |
| `docs/plugins/api/<svc>.md` → h7.dev/docs/plugins | apigen, then `devtools/docs/build.py` | yes | the docs site |
| **Per-plugin types**: `Settings` keys, store types, `Exports_<dep>` | **h7-manifest (Rust), at `h7 plugin check` time** | no (written under `<home>/types/plugins/<name>/`) | luau-lsp, `h7 plugin check` |

### 12.3 Where this departs from the audit, and why

1. **The view wire type is hand-written and generic, not generated per component.**
   - The audit generates `protocol/rust/src/view/gen.rs` node types from `View.d.luau`.
   - Instead, the protocol has one `Node {t, k, p, c}` and patch ops. Component prop schemas ship as data.
   - **Why:** adding a component, or a prop, must not change the protocol or need a protocol bump. Clients advertise components in caps, and the wire stays stable across UI-service minors.
2. **Per-plugin type generation is in Rust, not Python.**
   - `h7 plugin check` runs on users' machines, which have no Python. It must emit the settings, store and export types itself.
   - The repo-time apigen stays Python, to keep cargo builds Python-free. This matches `gen_plugin_docs.py`, as the audit says.
3. **The reactive runtime and Signals are hand-written** (`server/h7-api/src/rt/`).
   - The generated glue only binds methods to them.
   - **Why:** the audit lists generated glue per method but does not place the shared runtime. Value graphs, mirrors and the differ are not generatable.
4. **`apis/<svc>/README.md` is dropped.**
   - Guide prose lives in the docs site's own pages (`docs/plugins/guide/*.md`); doc comments are the reference.
   - **Why:** one less place to keep in step.

### 12.4 CI and drift checks

These are the audit's §3 list, kept:
- `apigen --check` runs in a new `apis` CI group.
- The Rust↔IDL method-set test generalises `h7-lua/tests/types.rs:84-100`.
- `luau-analyze --!strict` runs over `apis/**`, the examples, the samples and every plugin.
- `apigen semver --base origin/staging` is the semver gate.
- `check-deps.py` gains rules A1 and A2, the `apis` zone, `server/h7-api` in members, and `apis/apis.toml` in `PUBLIC_PATHS`.
- `changes.py` gains the `apis` group, which feeds the Rust, TUI, Luau, index and docs groups.

Added:
- **A3:** a sample or plugin that type-checks only with `any` casts outside JSON boundaries fails `h7 plugin check --strict-any` (registry CI turns it on for Official plugins).

---

## 13. Authoring

### 13.1 The fixed folder layout

```
myplugin/
  plugin.toml            required
  src/init.luau          required: the entry point
  src/*.luau             modules: require("./name"); one level, no subfolders
  src/exports.luau       only with [exports]: `export type Exports = {...}`
  tests/*.spec.luau      required: at least one spec
  tests/snapshots/*.txt  written by `h7 plugin test --update`
  README.md              required: what it does, settings, keys; images from assets/
  CHANGELOG.md           required: Keep-a-Changelog, an entry per version
  assets/*.png|*.gif     screenshots; at least one for a plugin that declares UI (2 MiB each, 8 MiB total)
```

- **Rejected:** `h7 plugin check` rejects any other file or folder.
- **Allowed but never packaged:** dotfiles for tools, namely `.luaurc`, `.vscode/`, `.gitignore`, `.stylua.toml` (must match H7's) and `selene.toml` (must match H7's).
- **Today's root `init.luau` layout is refused;** `h7 plugin migrate` moves it.

### 13.2 Strict checks: `h7 plugin check`

These run locally, on save in dev mode, and in registry CI. Failures are errors unless marked.

| Check | Rule |
|---|---|
| Manifest | schema 3; known keys only (`x-` keys free); semver; ranges valid; every `[services]` key known; scopes and parameters valid for the service; `why` at most 200 characters; hosts per contract.md; `default = true` only for Official |
| Layout | §13.1 |
| Types | every `.luau` starts with `--!strict`; `luau-analyze` against the bundle plus the plugin's generated types; zero errors |
| Style | `stylua --check` with H7's config (tabs, 120 columns, double quotes) |
| Lint | `selene` with H7's std (`h7.yml`): no globals but `h7`; no `os.execute`, `io`, `loadstring`, `debug`, `getfenv` or `setfenv` (they are absent from the sandbox anyway); no unused variables |
| H7 lints | no raw colour strings outside `Theme:Register`; `GetService` only with declared services; no declared service left unused (warning); `@scope` of every method called is declared; settings getters match declared types; store names and versions have migrations; commands, keys and tools used in code are declared in the manifest, and the reverse (`h7/lazy_undeclared`) |
| Docs | the README mentions every command, action and setting; CHANGELOG has the manifest's version |

### 13.3 `h7 plugin` commands

| Command | What it does |
|---|---|
| `h7 plugin new <name> [--with ui,tools,storage]` | Writes the fixed layout with a working `init.luau`, a spec, README and CHANGELOG, plus `.luaurc` and `.vscode/settings.json` pointing luau-lsp at `<home>/types` |
| `h7 plugin check [--fix] [dir...]` | §13.2. `--fix` runs StyLua and fixes manifest key order. It also writes the per-plugin types |
| `h7 plugin test [--watch] [--update] [-k pattern]` | Runs `tests/*.spec.luau` in the harness (§13.5): headless, with no network and no real CLI. Exit 1 on failure. **This is exactly what registry CI runs** |
| `h7 plugin play [dir]` | **The playground.** It starts a sandboxed `h7-server` (temp home, fake-claude backend with scripted scenarios: a turn with tools, a subagent batch, an approval, a long turn) and a TUI window on it, with the plugin loaded in dev mode and hot reload. `--scenario name` picks one, and `--record` writes a GIF to `assets/` for the publish gate |
| `h7 plugin dev <dir>` | Loads a local folder into the user's real H7 as Unverified, with hot reload on save and check errors inline in `/plugins` (dev mode, round 4) |
| `h7 plugin migrate [dir]` | The v1 → v2 codemod (§20) |
| `h7 plugin pack` / `publish` | Builds the tarball and its hash. `publish` opens the PR to `hkfe/h7` with `gh` (§14) |

**The Luau toolchain** (`luau-analyze`, StyLua, selene) (and luau-lsp, for `h7 plugin editor`) is downloaded on first use into `~/.h7/tools/` (`<home>/tools/`) at pinned versions, verified against SHA-256s embedded in H7 (decision D6). A mismatch is refused; it is never bundled in the binary. `h7 plugin tools --offline <dir>` installs from a local copy for machines without network.

### 13.4 Type defs and luau-lsp

- `h7-server` installs, at start and on update:
  - `<home>/types/h7.d.luau` (the bundle);
  - `<home>/types/h7-test.d.luau`;
  - per-plugin generated types.
- `h7 plugin new` writes `.vscode/settings.json` with `luau-lsp.types.definitionFiles` set to both, and `luau-lsp.require.mode = "relativeToFile"`.
- `.luaurc` sets `"languageMode": "strict"`.
- Zed and Neovim get the same settings in `docs/plugins/guide/editors.md`.

### 13.5 The test harness

These are the types in `apis/_test/H7Test.d.luau`; the samples show it in use.

- **Globals:** `describe`, `it`, `beforeEach` and `expect`, with `toBe`, `toEqual`, `toMatch`, `toContain`, `toBeNil`, `toBeTruthy`, `toThrow`, `toMatchSnapshot` and `.never`.
- **`H7Test.new()`** loads the plugin's `src/init.luau` in a fresh VM.
  - It gives a **mock for every declared service** and refuses undeclared ones, exactly as H7 does.
  - Mocks: fake sessions with settable values and subagents; fake windows that render bars, the transcript, the front surface or the whole screen to text, and take `Press`/`Command`/`FocusRow`; the clock (`Advance`); `Model:Reply`, `Exec:Stub`, `Net:Stub` and `Git:SetStatus`; settings; store contents; `Restart()` for persistence and migrations; logs, problems and notes.
- **`Fire("Service.Signal", ...)`** runs handlers and the tasks they start until everything is idle, so async code reads straight in tests.
- **Snapshots** go to `tests/snapshots/<spec>.<name>.txt`.
- **Implementation:** it extends `server/h7-lua/src/testkit.rs`. Its TODO list (session doubles, `http.stub`, `store()`, `grant`/`deny`, `bus()`) is done as part of this.

### 13.6 The docs site

- **h7.dev/docs/plugins** is generated from `apis/` by apigen, then `devtools/docs/build.py`, then the existing `site.yml`. It has:
  - a reference page per service (methods, signals, values, scopes, `@since`);
  - a components gallery with a text render of each component;
  - guides: first plugin, reactive UI, testing, publishing, editors, migrating from v1.
- **Every example is type-checked in CI.**
- **The docs site being up is a 0.5.0 release gate** (round 11).

---

## 14. The registry and library

### 14.1 The git index

**Everything stays in the `hkfe/h7` monorepo** (decision D7): every plugin's source, Official and community, and the index. There is no separate registry repository.

- **`plugin-registry/` is renamed `plugins/`** during the port, since every folder changes layout anyway.
  - `plugins/<name>/`: one folder per plugin, in the fixed layout. Its `plugin.toml` is the source of truth for its version, services, tier and categories.
  - `plugins/registry.toml`: per-plugin registry data that is not the author's to set: tier, `verified`, `default`, yanked versions.
  - `plugins/index.json`: **generated** by CI from the folders and `registry.toml`, carrying each build's hash and signature, and signed as a whole. It is the one file H7 fetches, served from h7.dev/plugins/index.json.
  - Defaults are still embedded at build time (`server/h7-server/build.rs`, from `default = true`).
- **0.4.x clients keep working:** the frozen v1 `plugin-registry/index.json` and `index.v2.json` stay at their old paths, unchanged, until 0.6.0.
- **Publishing is a PR to `hkfe/h7`** that adds or changes `plugins/<name>/`. `h7 plugin publish` forks, copies the folder and opens that PR with `gh`.
  - Community authors are listed in `.github/CODEOWNERS` for their own `plugins/<name>/`, so later updates need their approval and a maintainer's only where §14.2 says so.
  - **CI gates only the `plugins/**` paths.** `changes.py` gains a `plugins` group: a PR that touches only `plugins/` runs the publish gates (§14.2) and skips the Rust, TUI and e2e jobs. A PR that touches both runs both.
- **When a plugin update is published:** on merge to `staging`, the `plugins-publish` job builds and signs the changed plugins' tarballs and regenerates `index.json`. Plugin updates do not wait for an H7 release, with one exception: a plugin whose `[services]` versions the latest stable H7 cannot satisfy is held as "waits for H7 x.y" until that release.

### 14.2 Publish gates (all mandatory, round 7)

CI runs these on every PR that touches `plugins/<name>/`, for each changed plugin:

| Gate | Rule |
|---|---|
| Check | `h7 plugin check` passes (§13.2) |
| Tests | `h7 plugin test` passes headless, with at least one spec; the time limit is 120 s |
| Docs and screenshots | The README covers commands, actions and settings. A plugin with UI services needs at least one screenshot in `assets/` (`h7 plugin play --record` makes one) |
| Semver and changelog | The version is greater than the last; CHANGELOG has an entry for it. Any change to services, scopes or parameters needs at least a minor bump (a major one for a new `powerful` service), and the update prompt lists the diff |
| Review | A maintainer must approve (CODEOWNERS) **on first publish** and **on any new service or scope**. CI labels such PRs `needs-review` and blocks merge until a maintainer approves |
| Sign | After merge to `staging`, the `plugins-publish` job builds the tarball, signs it (the CI key; Official builds are counter-signed with the offline key at release) and regenerates `index.json` |

Verified status is granted by a maintainer through the `verified` field in `plugins/registry.toml`. It is reviewed again when the plugin adds a service or scope.

### 14.3 h7.dev/plugins

- **A static site generated from `index.json`** by `site.yml`. It has:
  - search, by name, description and keyword;
  - categories;
  - tier badges;
  - screenshots;
  - each plugin's README;
  - its services in plain words;
  - its versions and changelog;
  - the install line (`h7 plugin install <name>`, or `i` in `/plugins` → Browse).
- **It has no backend:** the site is `plugins/`, rendered by `site.yml`.

---

## 15. The `/plugins` manager

The manager is the Official `manager` plugin (`plugins.manage`). It is a full-screen manager in the style of lazy.nvim, built from UI components (`Tabs`, `Table`, `Markdown`, `Form`, `Progress`), so it is also the API's showcase.

### 15.1 Keys

| Key | Action | Where |
|---|---|---|
| `tab` / `shift+tab`, `1`–`5` | next or previous tab, or jump to a tab | everywhere |
| `j`/`k` or arrows, `enter` | move, open the detail page | lists |
| `/` | filter as you type | lists |
| `i` | install | Browse |
| `u` / `U` | update this one / update all | Installed, Updates |
| `x` | remove (asks once) | Installed |
| `d` | disable or enable | Installed |
| `r` | reload this plugin's VM | Installed |
| `c` | run check (health, and `h7 plugin check` for dev plugins) | Installed |
| `l` | log | everywhere a plugin is selected |
| `p` | profile this plugin | Installed |
| `s` | settings | Installed, detail |
| `?` | help | everywhere |
| `esc` / `q` | back / close | everywhere |

### 15.2 Installed

```
 h7 plugins   Installed (20)   Browse   Updates (2)   Profile   Logs                    ? help
 ──────────────────────────────────────────────────────────────────────────────────────────────
 / filter
   ● agents        0.5.0  ◆ official   loaded   4.1 ms   threads list, plan, subagent cards
   ● approvals     0.5.0  ◆ official   loaded   0.9 ms   deny and ask lists for approvals
 ▶ ● git           0.5.0  ◆ official   loaded   1.2 ms   branch, changes, ahead/behind
   ○ worktrees     0.5.0  ◆ official   lazy        —     /wt: threads in git worktrees
   ○ usage         0.5.0  ◆ official   lazy        —     /usage: tokens and costs
   ✗ my-weather    0.2.1  community    off      errors   repeated errors · l for log
   ● hello         dev    unverified   loaded   0.4 ms   ~/code/hello · hot reload
   – discord       0.5.0  ◆ official   disabled    —     Discord Rich Presence
 ──────────────────────────────────────────────────────────────────────────────────────────────
  installing lazygit-pane  ▰▰▰▰▱▱ verifying
  enter details  i install  u update  x remove  d on/off  r reload  c check  l log  / filter  q close
```

- **Sort order:** problems first, then loaded, lazy, disabled and dev.
- **Live progress:** the bottom band shows jobs (`Plugins:Install` → `Job.Step`).

### 15.3 Detail page (enter)

```
 h7 plugins › git 0.5.0  ◆ official                                             esc back
 ──────────────────────────────────────────────────────────────────────────────────────────────
  README                                       │ Permissions
  The folder's git branch at the right of the  │  Basic: draws UI, reads its own settings
  top line, for each window:                   │  Git (read)  Reads the git status, branches
    feature/login ●3 ↑2                         │              and worktrees of your threads'
  [screenshot: assets/dirty.png, as text]      │              folders
                                               │  since 0.4.0: + Git (read)   − fs (read files)
  Settings                                     │
   Count changed files      [x]                │ Health                           c to re-run
   Show ahead and behind    [x]                │  ✓ loaded in 1.2 ms (budget 1000)
                                               │  ✓ git found on PATH (2.47)
  Keys                                         │  ✓ 0 errors, 0 overruns since start
   (none)                                      │  heap 0.6 / 64 MiB · 3 recomputes/min
                                               │  events: Sessions.Opened 14
                                               │ Log (last 5)                     l for all
                                               │  12:01 watching /work/h7 (main)
 ──────────────────────────────────────────────────────────────────────────────────────────────
  s settings  u update  d off  r reload  l log  tab next pane  esc back
```

- **Screenshots:** a text terminal cannot draw PNGs, so the detail page shows the plugin's `assets/*.txt` captures if present. `h7 plugin play --record` writes both a GIF and a text capture. The PNG shows on the site.
- **The permissions diff** compares with the previous installed version.
- **The settings form** is a live `Form`: saving writes `config.toml` with today's rules (`h7/stale_form`, removing a default).
- **Keys** lists the plugin's actions, effective keys and conflicts. Enter rebinds an action and writes `[keys]`.

### 15.4 Browse

```
 h7 plugins   Installed   Browse (64)   Updates   Profile   Logs
 / git
   lazygit-pane  1.3.0  ✓ verified    lazygit-style status split
   git-stash     0.2.0  community     /stash: list, apply and drop stashes
   git-blame     0.4.2  community     blame for the file under the cursor in diffs
  enter details  i install  / filter  r refresh  q close
```

Enter opens the same detail page, built from the index: README, services, versions, and the install prompt on `i`.

### 15.5 Updates

```
 h7 plugins   Installed   Browse   Updates (2)   Profile   Logs
   agents      0.5.0 → 0.5.1   fix: cards flicker on resize
   discord     0.5.0 → 0.6.0   + Net (api.discord.com)        ← new permission: prompt on update
  enter notes  u update  U update all  q close
```

### 15.6 Profile

```
 h7 plugins   Installed   Browse   Updates   Profile   Logs          startup: 38 ms (eager 9)
   plugin      load    trigger              calls   p95     max     heap    recomp/s
   agents      4.1 ms  start (eager)        1 204   2.1 ms  11 ms   2.3 MB  4
   status      1.8 ms  start (eager)          860   0.4 ms   3 ms   0.5 MB  9
   usage       6.0 ms  command:/usage           3   9.8 ms  41 ms   1.1 MB  0
   saver       2.2 ms  key:saver.idle          58  14 ms    31 ms   4.0 MB  3
  o sort (load/total/p95/heap)  enter slowest handlers  q close
```

Enter lists a plugin's slowest handlers, by entry name.

### 15.7 Logs

These are all plugins' logs interleaved, newest first, filterable by plugin (`/agents`) and level (`e`, `w` or `i`). Enter on a line opens that plugin's detail page at its log.

### 15.8 Dev mode

- **Plugins loaded with `h7 plugin dev <dir>`** show with `dev` and `unverified`.
- **On save:**
  - the folder is re-checked;
  - check errors show inline in the detail page's Health pane, with file:line;
  - only that plugin's VM reloads (hot reload).
- **A dev plugin may hold any service**, after a prompt that says it is a local folder. It can never hold `plugins.manage`.

---

## 16. The 0.5.0 plugin list

**The round 12 KEEP list, less sparkle (folded into motion, decision D3): 20 plugins.** All are Official.

- Nineteen are `default = true`.
- `discord` stays opt-in, as today (decision D1), because it publishes to a third party.

Service abbreviations: `sessions:read` means the Sessions service with scope read.

### 16.1 Summary

| Plugin | Group | v2 services | Load |
|---|---|---|---|
| agents | proof | ui, input, sessions:read, agents:read, windows:drive, plugins (groups dep), theme | eager (segment) + `row:tool:agent` |
| status | proof | ui, sessions:read, agents:read, backends, settings | eager (status bar) |
| approvals | proof | approvals:narrow, settings, ui | eager (forced) |
| git | proof | ui, git:read, settings; follower: exec(gh), prompt, sessions:drive, notify, storage, tasks | `event:Sessions.Opened` |
| discord | proof | presence(discord), sessions:read, windows, settings | eager |
| notifications | proof | notify, sessions:read, approvals:observe, windows, settings, tasks | eager |
| dispatch | proof | input, ui, model, exec(gh, git), agents:start, sessions:bypass, git:write, workspace, secrets, storage, tasks, settings, log | `command:dispatch` + startup cleanup |
| chats | essential | input, chat:write, windows:drive | `command:*` |
| models | essential | input, ui, sessions:bypass, backends | `command:model`, `command:mode` |
| manager | essential | plugins:manage, ui, input, settings | `command:plugins` |
| themes | essential | theme:define | eager (lasting) |
| motion | essential | theme:define, settings | eager (lasting) |
| worktrees | workflow | input, ui, git:write, agents:start, windows:drive, workspace, settings | `command:wt` |
| fork | workflow | input, chat:write, windows:drive | `command:fork` |
| groups | workflow | input, workspace, git:read, storage, settings, plugins (exports) | library + `command:group`, `command:tag` |
| usage | insight | input, ui, history:usage, sessions:read, storage | `command:usage` + `event:Sessions.TurnEnded` |
| autotitle | insight | sessions:read, chat:write, model, settings, storage, tasks | `event:Sessions.UserSent` |
| thinking | insight | ui, sessions:read, model, settings | `event:Sessions.ThinkingFinished` |
| working | flair | ui, settings | eager (lasting) |
| saver | flair | ui, input, sessions:read, theme | eager (idle trigger is lasting) |

### 16.2 Each plugin

**agents** (a proof plugin).
- *v2:*
  - ctrl+b opens the threads list, and ctrl+t the plan.
  - **New: live subagent cards in the chat.** A `replace` decoration on `tool` rows of kind `agent` shows each subagent while it runs or waits: name, spinner or pulse, elapsed time, current action, tools, tokens and a todos meter. When it ends, the card folds to one line with its result. **Enter in transcript mode, or a click, opens the subagent's transcript.** See `samples/agents-cards`.
  - The v1 "6 Task · 3 Read" tally in `view/tools.ts:257-270` becomes the agents plugin's `label` decoration on folded batches.
- *Services:* ui, input, sessions:read, agents:read, windows:drive, theme, plus `Plugins:Get("groups")` (optional dependency).
- *Polish:*
  - The threads list and the plan become `Table` floats bound to `Sessions.All` and `Agents:For`. The 250 ms redraw timers and the `h7.on("*")` firehose go.
  - Group headings come from the mirrored `groups.Groups` value instead of a synchronous call per row.
  - ctrl+n "go to the oldest that needs you" is an action, `agents.next_waiting` (IDEAS #7), using `Approvals.Pending[].Seen`.
  - After answering, `agents.back` returns to where you were.

**status** (a proof plugin).
- *v2:* the status-bar segment shows the model and effort, the context meter, cost, tasks and agents, plus `✓ N done` fading out (motion's `twinkle` preset).
- *Services:* ui, sessions:read, agents:read, backends (model labels), settings.
- *Polish:*
  - The model label comes from `Backends:ModelLabel`, which deletes the plugin's own `short()` Claude-name parser.
  - **New usage-limit part:** `5h 82%` in `t2` from 80%, and in `warn` from 95%. When limited, it shows `limited · resets 14:05`. It is bound to `Session.Limits` (Baude F3).
  - The queue count `▤ 2 queued` comes from `Session.Queued` (IDEAS #2).
  - It is pure Computeds with no event handlers.

**approvals** (a proof plugin).
- *v2:* `deny`, `ask` and `offer_scopes` lists, narrowing only. It is unchanged in policy.
- *Services:* approvals:narrow, settings, ui.
- *Polish:*
  - It matches on the canonical `ToolCall.Kind/Target`, so patterns work for Codex and ACP tools as well as Claude's.
  - A `gutter` decoration marks rows it turned into Ask or Deny. Hovering, or Enter in transcript mode, shows which pattern matched.
  - Its settings form edits the lists.
  - The glob matcher is kept as is; it is well tested.

**git** (a proof plugin). *What it is like (the owner asked):*
- Today it is 88 lines that put the folder's branch at the right end of the top line, read from `.git/HEAD` by hand, and nothing else. Most people never notice it.
- **v2 makes it worth seeing:**
  - The **Git service** gives it real status, shared and live.
  - The segment shows `feature/login ●3 ↑2 ↓1`, as described below.
  - It renders **per window**, so two windows on two repositories each show their own.

  *Segment, `samples/git` (the sample omits the follower):*
  - branch, or `@3f9a2c1` when detached;
  - `●N` changed files (the dirty marker), in accent;
  - `↑N` to push, `↓N` to pull (in warn);
  - `rebasing`/`merging` while an operation is under way;
  - `!N` conflicts, in err.
  - Settings `show_counts` and `show_ahead_behind` are settable per repository.

  *Optional PR follower* (inspired by Baude F6; **lives in git, off by default**, decision D2):
  - **Setup:** `follow_pr = true` turns it on. While a thread's branch has an open PR (`gh pr view --json`), it polls every 2 minutes while a thread there is idle.
  - **What it reports:** a newly failing check, a merge conflict, or a new review comment.
  - **How:** it attaches a **context chip** (`git: PR #212 · 2 failing checks`) with the failing job's log tail or the comment, and sends a notification.
  - **Auto-send:** with `auto_send = true`, it sends the chip as a message between turns. It stops once the PR is merged or closed. Seen check runs and comment ids are kept per thread in Storage.
  - **Because permissions are manifest-only,** the follower's services (exec gh, prompt, sessions:drive, notify, storage, tasks) are in git's manifest and prompt even when it is off. The install prompt groups them under "PR follower (off until you turn it on)".

**discord** (a proof plugin).
- *v2:* one card for the whole machine, with the privacy settings as today.
- *Services:* presence (providers = ["discord"]), sessions:read, windows, settings.
- *Polish:*
  - It connects with `Presence:Connect{Provider = "discord", AppId = client_id}`, so core reads no plugin settings (audit #4).
  - Its activity is a `Computed` over `Sessions.All` with an `Observer` that sets it. The 16-event `HEARD` list goes.
  - The connection state shows in its detail page's Health from `PresenceConnection.Status`.
  - The "installed but idle" bug cannot recur (§7.2).

**notifications** (a proof plugin).
- *v2:* OS notifications for needs-you, long turns finished while away, and failures, with quiet hours and previews off by default.
- *Services:* notify, sessions:read, approvals:observe, windows, settings, tasks.
- *Polish:*
  - "Looking" uses `Window.Focused` and `IdleMs` instead of ad hoc client fields.
  - Needs-you uses `Approvals.Pending[].Seen` (seen means on screen, IDEAS #7).
  - It sends a usage-limit note at 95% and on reset (Baude F3).
  - A click opens the thread where the OS supports actions (`Note.Session`).

**dispatch** (a proof plugin).
- *v2:* `/dispatch <what went wrong>` files a scrubbed issue on hkfe/h7. A background agent in a fresh worktree then fixes it, pushes and watches CI. There are two toasts.
- *Services:* input, ui, model, exec(gh, git), agents:start, sessions:bypass, git:write, workspace, secrets (`Redact` replaces its own `sanitize.luau` where they overlap), storage, tasks, settings, log.
- *Polish:*
  - It splits its 1,118-line `init.luau` into `src/{gather,file,agent,clean,status}.luau`.
  - Worktree add and remove go through `Git:AddWorktree`/`RemoveWorktree`, not raw git.
  - `/dispatch status` becomes a `Table` float.
  - The run is a `NotifySession` agent when that lands.
  - It is the largest port; it goes last in the proof set.

**chats** (essential).
- *v2:* `/clear`, `/resume`, `/rename`, `/pin` and `/unpin`.
- *Services:* input, chat:write, windows:drive.
- *Polish:*
  - `/clear` uses `Window:NewChat()`, which starts **in the thread's folder** (IDEAS #1; the fix is core, `app.ts:847`).
  - `/rename` without arguments opens a `TextField` float.

**models** (essential).
- *v2:* `/model` (then effort) and `/mode`, with pickers.
- *Services:* input, ui, sessions:bypass, backends.
- *Polish:* the lists come from `Backends:Of(session).Models/Modes/Efforts`. This deletes the hard-coded Claude lists, and it works for Codex.

**manager** (essential). `/plugins` (§15).
- *Services:* plugins:manage, ui, input, settings.
- *Polish:* the whole of §15. Install, update and remove are live jobs in Rust; there is no compose-a-command round-trip.

**themes** (essential).
- *v2:* the ember palette, through `Theme:Register` and `Use`.
- *Services:* theme:define.
- *Polish:*
  - It defines every token, adding `warn`.
  - It adds a light palette, "ash", so `Theme.Current.Light` is real.
  - Its check is that every token is set.

**motion** (essential).
- *v2:* the timings, easings and presets for the client's frame clock, set through `Theme:SetMotion`.
- *Services:* theme:define, settings (`reduced`).
- *Polish:*
  - Other plugins stop calling `h7.require("motion")`. They name presets (`Anim = "pulse"`, `UI.Spinner{Preset = "spinner"}`), and the client runs them.
  - `motion.ease` and other helpers stay as an export for plugins that compute frames (saver).
  - **It absorbs sparkle** (decision D3): the `twinkle` and `pulse` text effects become motion presets, plus a `Sparkle` preset family (`sparkle_text`, `sparkle_star`). status's `✓ N done` and saver's caption use them as `Anim = "twinkle"`. sparkle's folder is deleted.

**worktrees** (workflow).
- *v2:* `/wt new <branch> [task]`, `/wt list`, `/wt rm` and `/wt prune`.
- *Services:* input, ui, git:write, agents:start, windows:drive, workspace, settings.
- *Polish:*
  - It uses Git service verbs, deleting its own porcelain parser and `folder_key`.
  - `/wt` is a `Table` float showing branch, dirty marker, ahead/behind and live thread.
  - It recreates a missing worktree on resume (Baude F13; S; core or here, decided in the plan).
  - `/wt review` (IDEAS #12) is 0.5.x.

**fork** (workflow).
- *v2:* `/fork [name]`.
- *Services:* input, chat:write, windows:drive.
- *Polish:* `/fork` in transcript mode on a focused row forks at that entry (`ForkOptions.AtEntry`).

**groups** (workflow).
- *v2:* `/group by repo|folder|tag|none` and `/tag`; the threads list groups by these.
- *Services:* input, workspace, git:read, storage, settings, plugins (exports `Groups` value and `GroupOf`).
- *Polish:*
  - The repository comes from `Workspace:Describe().MainRoot` and `Git` `Remote`, deleting its own path tidying and remote parsing.
  - Tags move to a thread-scoped record store.
  - It exports a live `Groups` map that agents mirrors.

**usage** (insight).
- *v2:* `/usage [days]` is a full screen with `Tabs`: Day · Model · Thread · **Plugins** · **Limits**.
- *Services:* input, ui, history:usage, sessions:read, storage.
- *Polish:*
  - **Plugins tab:** Model calls per plugin, from `History:PluginUsage` (the "observability, not a limit" from round 9).
  - **Limits tab:** 5-hour and weekly windows with reset times.
  - The per-turn cost record moves to a thread-scoped store.
  - Prices stay in `src/prices.luau`.

**autotitle** (insight).
- *v2:* titles after the first exchange, then **re-runs every N prompts or every N minutes, whichever comes first, and only after a new prompt.**
  - Settings: `model` (default haiku), `every_prompts` (default 6, 0 off), `every_minutes` (default 30, 0 off).
  - A name you give stops it for that chat.
  - Its state persists (thread record store), so a restart does not re-title.
  - See `samples/autotitle`.
- *Services:* sessions:read, chat:write, model, settings, storage, tasks.

**thinking** (insight).
- *v2:* "thought for 7s about parsing argv": a `label` decoration on thinking rows.
- *Services:* ui, sessions:read, model (only for `summary = "model"`), settings.
- *Polish:*
  - The label is a decoration bound to a per-row value, so it shows on reopened chats.
  - With `summary = "model"`, the request is debounced per thread.

**working** (flair).
- *v2:* playful working words, through `UI:SetWorkingWords`.
- *Services:* ui, settings.
- *Polish:* settings apply live; `reload = true` is no longer needed.

**saver** (flair).
- *v2:* the Game of Life screensaver after 5 idle minutes.
- *Services:* ui, input (`Input:Idle`), sessions:read (caption, with motion's `twinkle`), theme.
- *Polish:*
  - In its own VM it may simulate the full window rather than at most 120×40 (heap 64 MiB; budgeted).
  - Its colours come from tokens (`forge_1`–`forge_4`, `bg`) instead of hex constants.


### 16.3 Cut: search, timeline, celebrate

- **They are deleted from the repository and from the index** (round 12: "delete them"). They stay in git history. Their tests go with them: `server/h7-lua/tests/search_plugin.rs` and `timeline_plugin.rs`.
- **The full-text index is unused once search is gone.** Its only users are the search plugin and the server code that serves `h7.history.index/search/purge` (`h7-server/src/plugins.rs:639-664`). 0.5.0 therefore:
  - **deletes the `h7-search` crate** and its rusqlite dependency (unless something else uses rusqlite);
  - removes `index`, `search` and `purge` from History;
  - **purges the on-disk index** (`h7_search::purge` path) on the first 0.5.0 start, with one log line.
- **IDEAS #14** ("search that lands on the answer") is therefore void. If search returns later, it comes back as a registry plugin on a new History capability, not as a default.
- **Their keys and commands are freed:** `/search`, `/timeline` and `/celebrate`.
- **sparkle is folded into motion** (D3), not cut: its effects survive as motion presets (§16.2, motion), and its folder is deleted.

---

## 17. Decoupling prerequisites

These come from audit §4. Its verdict: "moderately coupled (medium)"; none of it blocks v2; two items *are* v2.

### 17.1 Before any v2 plugin code (milestone M0)

| # | Change | Audit | Size | Test that proves it |
|---|---|---|---|---|
| P1 | One generated service and scope registry. Delete the three permission lists (`h7-lua/src/lib.rs:570`, `h7-manifest/src/lib.rs:61-67`, `h7-server/src/main.rs:358`) and the two `manager-core` lists | #1 | S | a test that the registry, the manifest's known keys and the server's `plugin allow` list are one set |
| P2 | The `apis/` skeleton, `devtools/apigen`, `server/h7-api`, a `ServiceRegistry` replacing `Setup`'s 32 fields (`h7-lua/src/lib.rs:182-278`) for **2–3 services** (Tasks, Log, Notify), and splitting `api.rs` into a host module per service | #2 (skeleton) | M | `apigen --check`; the generalised method-set test |
| P3 | h7-core depends only on h7-backend: a `BackendFactory` in h7-server; `QUESTION_TOOL` into h7-backend caps; `Event` imported from h7-backend; core's re-exports through h7-claude removed (`h7-core/src/lib.rs:21-27`) | #3 | S–M | check-deps rule R10: h7-core may not depend on a driver crate |
| P4 | Provider-neutral Presence (`PresenceProvider`); drop the h7-lua → h7-discord edge; stop reading `plugins.discord.client_id` | #4 | S | check-deps R11: h7-lua may not depend on h7-discord; a fake provider in tests |
| P5 | Delete the unbacked hook permissions `context`, `prompt`, `alter` and `steer` (keep `guard` until the approvals port) | #10 (half) | S | manifest fixtures refuse them |
| P6 | **The canonical ToolView** `{kind, verb, target, summary}` in h7-backend; each driver maps its tool names; carried on the wire; delete `agents.rs:406-430` and the TUI's name switches | #6 | M | golden captures (§22.2) of the transcript render before and after are equal |
| P7 | **Golden captures and the parity ledger** set up (§22) | Baude §4 | S | the ledger's coverage script runs in CI |

P6 is "during" in the audit. **This spec moves it before**: chat-row decorations (agents cards) and approvals' backend-neutral matching both key on `ToolCall.Kind`, and the proof plugins depend on it.

### 17.2 During v2

| # | Change | Audit | Lands with |
|---|---|---|---|
| D1 | One VM per plugin: rework `h7-server/src/plugins.rs` and h7-lua `Scripts`; per-VM budgets, heap, faults, profiling and handles; lazy triggers | #5 | M3 runtime |
| D2 | The view-tree protocol, the differ and the generic TUI renderer; rebuild the pieces; retire `UiPiece` | #7 | M5 UI |
| D3 | Split `hub.rs` into registry, windows, delivery, persistence, idle and fork | #8 | M4 services (Sessions and Windows sit on these seams) |
| D4 | TUI: Input action ids instead of `description === "threads"`; labels from Backends; help from the keymap; split `App` and remove the state→ui imports | #9 | M5 UI |
| D5 | Package install, update and verify in Rust behind Plugins (live progress and signature checks need it) | #10 | M6 manager; **in 0.5.0** (the audit allowed it to trail; signatures make it required) |
| D6 | Delete `h7-search`; History becomes per-backend | §2b, 1.2 | M8 ports |
| D7 | Delete folder runtimes and `.h7/scripts` | — (v2 decision) | M3 runtime |

---

## 18. 0.5.0 features outside plugins

These are IDEAS-050's must-ship items 1–6, merged with Baude's top picks. None needs plugin v2: they run in parallel from day one, and **each ships as a 0.4.x point release as soon as it lands** (IDEAS cut line).

Size: S is one focused PR, M is a few PRs, L is large.

### 18.1 Must ship (the release waits for these)

| # | Feature | What | Core / plugin | Size | Source |
|---|---|---|---|---|---|
| R1 | **One destination for everything** | A draft per thread (text, cursor, images, scroll); a failed send returns to its own thread; `/clear` and new chats use the thread's folder (`app.ts:847`, `:1338`); a shadowed command runs the row you picked, with `/claude:review`-style names (#684) | core (TUI) | M | IDEAS #1 |
| R2 | **Esc means stop, plus a persistent, editable queue, plus steering** | An interrupt or a failed turn pauses the queue (today `session.rs` moves it on at every TurnEnded). The queue lives server-side in the thread's state: items with an id and rev, which can be edited, withdrawn, moved, sent now or resumed from any window, and which survive a restart. **Keys (D10): Enter while a turn runs queues; `ctrl+enter` steers**, as does "send now" on a queued item. Steering writes into the running turn where `Caps.steer` is true, after a recorded fixture proves `claude -p` accepts a user line mid-turn; elsewhere `ctrl+enter` queues at the front and says so | core | M (+S for steer) | IDEAS #2 + Baude F1, F2 |
| R3 | **Updates that wait for you, and test themselves** | `h7 update` downloads and stages at once, lists running turns and open approvals, and switches when idle (`--now` forces it; `h7up/core.py:540` stops the server today). **Before swapping, it self-tests the new binary:** `h7-server --version`, then a sandboxed `serve` in a temp home that must listen; only then does it flip `bin` | core + h7up | M | IDEAS #3 + Baude `release.rs` |
| R4 | **See exactly what you approve** | One pager (search, line numbers, copy) for approval input, ctrl+o output, diffs and context chips; it marks H7's cut apart from upstream truncation; an approval whose input cannot be shown in full is refused, or needs a typed confirmation | core (TUI) | M | IDEAS #4 |
| R5 | **Crash and restart with receipts** | A durable id per send (accepted / interrupted / delivery unknown on reconnect); threads running when the server died come back as "interrupted" with one key to continue; unstarted forks are saved; never send twice | core | M | IDEAS #5 |
| R6 | **An environment per thread** | A thread keeps PATH, venv, Node version and allowlisted variables from the shell that opened it, plus `.h7/env.toml`; shown in `/info`; kept on resume; Exec runs in it | core | M | IDEAS #6 |
| R7 | **Usage-limit warnings and auto-resume** | Parse `rate_limit_event` into an Event and a `Session.Limits` value (it is dropped today). status shows the meter, and notifications warns at 95% (5-hour and weekly). A core "resume at" verb sends "continue" after the reset, with backoff, stopping after 3 failed runs; **on by default (D5)** for threads that hit the limit mid-turn, always with a notice in the thread ("limit reached · resumes at 14:05 · esc cancels") and a note when it resumes | core event + verb; plugins for UI and policy | M | Baude F3 |
| R8 | **Launch hygiene** | Strip `CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_PID` and `CLAUDE_EFFORT` before spawning (`h7-claude` has no `env_remove` today); probe `--forward-subagent-text` and `initialize{perTaskStopAffordance:true}` with `help_has` | core | S | Baude §5.1 |
| R9 | **Stop timeout** | If a turn has not ended 5 s after an interrupt, force-stop the process; the next message restarts it with resume. Defer the interrupt while an ask is pending | core | S | Baude §5.2 |
| R10 | **Disk-full safety** | Every H7 write (threads.json, chats.json, stores, config edits) is atomic, and on ENOSPC keeps the old file and the in-memory state, says so once, and retries. Disk-full and memory-pressure health shows in the status line | core | S | Baude `atomic.rs`, `health.rs` |
| R11 | **The parity ledger** as engineering practice | §22.1 | process | S | Baude §4 |
| R12 | **H7 co-authors the commits made in its threads** | Commits made inside an H7 thread get `Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>`, like Claude Code's own co-author line but crediting H7. A setting, on by default (§18.2) | core + a setting | S–M | owner, round 14 |

**Budget:** R1–R6 are about 5–6 M, as IDEAS estimated. R7–R12 add about 1 M, 4 S and one S–M. This is the most that fits next to v2.

### 18.2 R12: co-authoring by h7-agent

**The identity.**
- The owner creates a GitHub App, **h7-agent**, used only for co-authoring. dispatch keeps its own `h7-dispatch[bot]`.
- Its bot user id fills the trailer: `Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>`. GitHub then shows the h7-agent avatar on the commit. `ID` is the bot user's numeric id (`gh api /users/h7-agent%5Bbot%5D --jq .id`), compiled into H7 as the default.

**Two uses** (round 14):
1. **The maintainers' own agents.** Every commit and PR they make for hkfe/h7 carries the trailer. This is process, not code: the repo's agent instructions (`CLAUDE.md`/`AGENTS.md`) and the PR template say so, and a CI check warns on PRs whose agent-made commits lack it. dispatch PRs are not changed.
2. **An H7 product feature.** Commits that Claude (or any backend) makes inside an H7 thread get the trailer automatically.
   - Setting: `[git] coauthor = true` by default, with `[git] coauthor_trailer` to change the text.
   - Folders may turn it off (`.h7/config.toml`), which is narrowing.

**The mechanism: a `prepare-commit-msg` hook injected through the thread's environment.** This is the robust option.

- **What core does:** when it builds a thread's process environment (R6), it adds `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n=core.hooksPath`/`GIT_CONFIG_VALUE_n=<home>/git-hooks`.
  - Git reads these variables (git ≥ 2.31) in every git process the backend starts, including those started by its shell tool.
  - Nothing is written to the user's repositories or global git config, and commits the user makes in their own terminal are untouched.
- **`<home>/git-hooks/`** holds a small wrapper for every hook name that H7 writes on start:
  - `prepare-commit-msg` adds the trailer with `git interpret-trailers --if-exists addIfDifferent --trailer "<trailer>"`, so amends, rebases and repeated runs never add it twice;
  - it skips merge commits and fixups, and does nothing when `H7_COAUTHOR=0`.
  - **Every wrapper then chains to the repository's own hook.** It finds the repo's real hooks path with the override removed (`env -u GIT_CONFIG_COUNT git config core.hooksPath`, else `$(git rev-parse --git-common-dir)/hooks`), and runs the same hook there with the same arguments and stdin. Husky, lefthook and pre-commit keep working.
- **Why `prepare-commit-msg`:** `git commit --no-verify` skips `pre-commit` and `commit-msg`, but not `prepare-commit-msg`. The trailer therefore survives agents that pass `--no-verify`.
- **Why not the other options:**
  - **A Prompt-service instruction** ("add this trailer") is advisory: the model forgets it, mangles it, or adds it to commits it did not make. It also costs context on every turn.
  - **Claude Code's own attribution setting** (passed per launch with `--settings`) only changes the text Claude is told to write. It is still a prompt, it covers Claude only and not Codex or ACP, and it would replace the user's own Claude attribution choice. H7 leaves that setting alone: Claude's line, if the user has it on, stays alongside H7's.
  - **A global or repo hook install** writes into places H7 does not own.
- **Limits, stated in the docs:**
  - Commits made through a git library that skips hooks (for example libgit2 or JGit) do not get the trailer.
  - A repository whose `core.hooksPath` is set in its *local* config is still chained correctly. A hook that itself sets `core.hooksPath` recursively is not supported.
- **Size S–M, core:** it lives in thread environment construction, which only core owns. Giving a plugin the power to inject environment variables into the backend process would be a new `powerful` capability with no other user, so it stays core plus a setting.
- **Tests:** a temp repo with a husky-style hook, then a commit from a thread's environment, gives the trailer exactly once and the repo hook ran; `--no-verify` still adds it; amend does not duplicate it; with `coauthor = false` there is no trailer; and a commit from a plain shell gets no trailer.

### 18.3 If the v2 schedule allows (in this order)

| # | Feature | Core / plugin | Size | Plugin v2 |
|---|---|---|---|---|
| S1 | The interruption round-trip: seen means on screen; ctrl+n to the oldest; one key back (IDEAS #7) | core (seen state) + agents and notifications | S–M | soft |
| S2 | A fast opening with a budget: an editable first frame, paged history, CI timing of cold start, warm start and first input (IDEAS #9). **Start early:** it guards the per-VM cost | core | M | soft |
| S3 | The first five minutes: `h7 "prompt"` (`args.ts:56` refuses it today), `--draft`, `--stdin`, first-run checks, `h7 doctor`, `docs/guide/first-thread.md` (IDEAS #10) | core (TUI) + docs | S | none |
| S4 | H7 from another machine: `h7 --remote host` over `ssh host h7-server --stdio`, a narrow layout from 50 columns, `h7 --waiting` (IDEAS #11; also Baude F12's first step) | core | M | none |
| S5 | Codex first: one backend resolver, a picker on new thread, certified in the drift job (IDEAS #8). It slips to 0.5.1 without blocking | core | L | soft (Backends reads the resolver) |
| S6 | `h7 run --json` headless oneshot with stable exit codes (Baude F7) | core | S–M | none |

0.5.x, after v2: `/changes` review (IDEAS #12, the UI service's flagship), `@` completion (IDEAS #13), docs for daily use (IDEAS #15), and the Inbox (Baude F5, §19).

---

## 19. Borrowed from Baude

The owner approved putting all of Baude's findings into the spec. The source is `RESEARCH-baude.md`, studying upstream `6a2f24f7` (2026-12-18). The owner's fork `hkfe/Baude` is 0 ahead and 1,495 behind, and upstream is now an all-Rust suite. **Copy behaviours, not code layout.**

### 19.1 Features

| # | Feature | Baude ref | Where it fits in H7 | Size | Release |
|---|---|---|---|---|---|
| B1 | **Tools over MCP**: the same binary runs as a per-chat MCP server, fed with `--mcp-config`, and tool calls go back to the server over the local socket. **H7 keeps its approval gate; Baude pre-allows its own tools** | F4, `agenttools.rs`, `tools/mod.rs` | core (process ownership + gate); plugins register through the Tools service (§10) | L | **0.5.0** |
| B2 | **Steer into a running turn, plus a saved, editable queue.** Record a fixture first, proving the `claude` CLI accepts a user line mid-turn, before flipping `Caps.steer` (`h7-claude/src/backend.rs:95` says `false`). Enter queues; `ctrl+enter` steers (D10) | F1, F2, `sessions.rs:2831-2856` | core (owns stdin and the queue); rendering in the client; `Session:Steer` and `Session.Queued` in Sessions | M | **0.5.0** (R2) |
| B3 | **Usage-limit warnings at 95%** (5-hour and weekly) **and auto-resume** after the reset, with backoff, stopping after 3 failures. H7 drops `rate_limit_event` today | F3, `usagealerts.rs`, `hostresume.rs` | core: event parse, `Session.Limits`, the "resume at" verb. Plugins: status meter, notifications note, usage Limits tab | M | **0.5.0** (R7) |
| B4 | **An inbox of agent and script questions**, answerable from any window: asks with Markdown, options and forms, persisted and synced, and answerable after the turn | F5, `inbox.rs`, `ask_user` | core: a persisted ask record with answer routing, `Approvals:Ask` (minor bump), and an `ask_user` MCP tool. Plugin: an Inbox screen in agents | M–L | **0.5.x** (after v2; it needs Tools and UI) |
| B5 | **A git PR follower**: failing checks, merge conflicts and review comments fed back into the chat between turns; it turns off when the PR merges | F6, `autofix.rs` | plugin: **optional, part of the git plugin**, off by default, through Prompt chips (auto-send optional). Decided (D2) | M | **0.5.0** |
| B6 | **A feature checklist (parity ledger)** that every PR ticks off with `Parity: P-…` lines, gated in CI before old code is removed | `rust/parity/README.md`, `coverage.py` | process: `qa/parity/` (§22.1) | S | **0.5.0** (from M0) |
| B7 | Headless oneshot (`h7 run --json`, exit codes 0/1/2/3) | F7 | core CLI | S–M | 0.5.0 if time allows (S6), else 0.5.x |
| B8 | Waits between chats (an agent's answer sent back to the thread that started it; restart-safe) | F10 | core verb, `Agents:Start{NotifySession}` | M | 0.5.x (the field is reserved in 0.5.0) |
| B9 | Recreate a missing worktree on resume | F13 | core (thread launch) or worktrees | S | 0.5.0 |
| B10 | `h7-server connect` over ssh (a stdio bridge) | F12 (first step) | core | S | 0.5.0 if time allows (S4) |
| B11 | Multiple accounts and subscriptions per thread | F11 | core | M | later |
| B12 | Tasks with triggers; circumvent; Meta; feedback auto-fix | F8, F9, F14, F15 | plugins on v2 | L/M | later (registry) |

### 19.2 Quick fixes (all core, all 0.5.0, each S)

| # | Fix | Baude ref | H7 today | Spec item |
|---|---|---|---|---|
| Q-1 | Strip `CLAUDECODE` and `CLAUDE_CODE_*` (also `CLAUDE_PID`, `CLAUDE_EFFORT`) before spawning `claude` | `agent.rs:222-230` | no `env_remove` in h7-claude: a server started inside a Claude Code shell leaks them | R8 |
| Q-2 | Stop timeout: force-stop a turn not ended 5 s after an interrupt | `sessions.rs:3420-3430` | Stop can hang | R9 |
| Q-3 | Disk-full safety: no corrupted files; keep the old file and the memory state | `atomic.rs:55-64` | atomic writes; ENOSPC behaviour unknown | R10 |
| Q-4 | `h7 update` self-tests the new binary (`--version`, then a sandboxed serve that must listen) before swapping | `release.rs:98-130` | checks SHA-256, then swaps | R3 |

### 19.3 Engineering practices

- **Lock-hold timing.** Add `#[track_caller]` lock wrappers recording wait and hold time per call site for the hub, the store writer and the plugin queues. This is about 100 lines. Baude found a lock held 9× longer than needed this way (#1772). The numbers are exposed in `h7 debug stats` and flagged in CI perf runs. **0.5.0, S, core.**
- **Golden captures before refactors.** The old code writes a capture, and the new code must match it (Baude's `codex_golden.json`). This is used for P6 (ToolView), D2 (UI pieces → view tree), D3 (the hub split) and every plugin port (§22.2). **0.5.0, S, process.**
- **Stateful fake backends.** Baude's `fake-codex` keeps threads and fails a resume like the real one. H7 should build the same before turning Codex on (S5). **With S5.**
- **Crash-ordered multi-step changes,** with a settle step on start (`rotate.rs`). Apply this to fork, rename and move. **0.5.0 with R5.**

### 19.4 Where H7 is already ahead (do not copy)

- **Tests and CI:**
  - about 1,440 tests in 96k lines, against about 770 in 300k;
  - fmt, clippy `-D warnings`, nextest tiers, e2e, snapshots, fuzz, a drift watch and a Claude-version watch;
  - Baude has no public PR CI, clippy config or rustfmt config.
- **The plugin system:** Luau VMs, budgets, consent, a registry, health. Baude has none.
- **The approval-gate guarantee:** plugins only narrow, and typed rules are derived by core. Baude pre-allows its tools and leans on Auto mode.
- **Protocol conformance tests** and versioning: `MIN_PROTOCOL..PROTOCOL`, caps, conformance TOMLs, line and backlog limits.
- **Packaging:** install scripts, brew, scoop, winget, deb, Docker, channels and rollback.
- **Windows support** as a first-class platform.
- Also: honest backend `Caps` instead of translating everything into Claude's stream-json, and twelve focused crates.

### 19.5 Avoid

- **A single global `Mutex<Server>` god struct.** Baude had to split it under load (#1772). H7 keeps its hub, per-session state and store writer, and the hub split (D3) moves further away from it.
- **Files over 4k lines.** Baude has `codex.rs` at 4.4k lines and `tasks.rs` at 4.2k. H7's own offenders are `h7-lua/src/lib.rs` (4,337) and `api.rs` (3,240); v2 splits them. **New rule:** check-deps warns at 1,500 production lines per file and fails at 3,000 for new files.
- **Repo bloat.** Baude is about 1 GB to clone, with issue #1588 "baude is 11gb". H7 keeps screenshots in `assets/` small (2 MiB each), out of the main repo where possible (registry screenshots live in plugin repos), and vendors nothing.

---

## 20. Migration

### 20.1 A clean break

- **No v1 shims.** Plugin API 1.x code does not load on 0.5.0:
  - `/plugins` lists such a plugin as `needs-migrate`;
  - the problem `h7/needs_migrate` says "run `h7 plugin migrate <dir>`".
- **Manifest schemas 1 and 2 are refused.** Schema 3 is required.
- **Settings keep their values.** `[plugins.<name>]` keys in `config.toml` keep working where the setting keeps its name. Renamed settings use `renamed_from`; for example, autotitle's `every` becomes `every_prompts`. The old top-level `[<name>]` tables (deprecated "until 0.5") stop being read, with one notice listing them.
- **First start of 0.5.0 on a 0.4 home:**
  1. `<home>/scripts/` (seeded defaults, possibly edited by the user) moves to `<home>/scripts.v1/`, untouched. The v2 defaults install into `<home>/plugins/`.
  2. If a seeded default had been edited (its hash differs from the seed), a notice lists it: "your edits to status are kept in scripts.v1/status; v2 replaced it".
  3. Per-chat plugin meta (`chats.json`) and v1 stores (`<home>/store/<name>.json`) are imported into each kept plugin's v2 stores by that plugin's first-load migration, `Storage:Migrate(…, 0, fn)`. Version 0 means a v1 store.
  4. The full-text index is purged (§16.3).
  5. `trusted.json` entries for folder *code* are dropped. Folder trust for backends stays.

### 20.2 `h7 plugin migrate`

A codemod that does the mechanical part and marks the rest with `-- TODO(migrate): …`.

| v1 | v2 (the codemod writes) |
|---|---|
| `init.luau` at the root, `--! permissions:` headers, schema 1 or 2 | `src/init.luau`; schema 3 with `[services]` derived from the permissions and from the API calls found; `--!strict` added; `tests/basic.spec.luau` stub; README and CHANGELOG stubs |
| `h7.on("turn_ended", fn(event, ctx))` | `Sessions.TurnEnded:Connect(function(session, result) … end)`; `ctx.session` → `session` |
| `h7.on("*")` | TODO: pick signals or bind values (no wildcard in v2) |
| `h7.command(name, desc, fn(args, ctx))` | `Input:Command{Name, Description, Run = function(inv) … end}`; `args` → `inv.Args` |
| `h7.key(k, desc, fn)` | `Input:Map{Action = <slug>, Keys = k, Desc = desc, Run = …}`, plus `[keys.<slug>]` in the manifest |
| `ctx.status(spans, nil, {slot})` | `UI:Segment{Bar = slot == "top" and "top" or "status", Render = …}`, with spans converted to `UI.Text`; TODO to bind values |
| `ctx.list` / `ctx.popup` / `ctx.screen` | TODO with a skeleton `UI:Float`/`UI:Screen` and `UI.Table`; the columns copied over |
| `ctx.label(id, text, style)` | TODO: a `label` decoration |
| `ctx.notify` | `UI:Toast(inv.Window, …)` or `UI:Notice(session, …)` |
| `ctx.action("open_session", id)` | `inv.Window:OpenSession(Sessions:Get(id))` |
| `h7.store.get/set` | `Storage:GetStore("default")` with a `[storage.stores.default]` scope global, schema `any` (TODO: add a schema) |
| `h7.after/every/spawn`, `h7.now_ms` | `Tasks:Delay`, `:Every`, `:Spawn`, `:Now` |
| `h7.run`, `h7.http.*`, `h7.complete`, `h7.os.notify`, `h7.presence.*`, `h7.agents.start` | `Exec:Run`, `Net:*`, `Model:Complete`, `Notify:Send`, `Presence:Connect`, `Agents:Start` (with field renames) |
| `h7.config("x")`, `h7.settings.x` | `Settings:<Type>("x")`; `config` reads of other plugins' keys are a TODO (not allowed in v2) |
| `h7.require("other")` | `Plugins:Get("other")` plus `[dependencies]`; same-plugin modules become `require("./x")` |
| colours `"#rrggbb"` | TODO: nearest Token suggested in a comment |

- **The result does not pass `h7 plugin check` until the TODOs are done.** The codemod prints them, by file:line.
- **The codemod is tested** on all 20 kept defaults' v1 sources plus sparkle and the three cut ones: its output must parse, and the TODO count must be stable.

### 20.3 Porting the kept defaults

- Every kept default is **hand-finished** after the codemod, with the parity rows (§22.1) as its acceptance test.
- **Order:**
  1. **Proof plugins:** agents and status, approvals and git, discord and notifications, then dispatch.
  2. **Essentials:** chats, models, manager, themes, motion.
  3. **Workflow:** worktrees, fork, groups.
  4. **Insight:** usage, autotitle, thinking.
  5. **Flair:** working, saver (sparkle's presets land with motion).

### 20.4 The registry

- `plugin-registry/` becomes `plugins/`, with `registry.toml` listing the 20 Official plugins; the generated `plugins/index.json` is published from `staging`.
- Community plugins in today's `index.json`/`index.v2.json` (if any outside the defaults) get an issue each: "needs v2", with a link to the migrate guide. They are not carried over until they pass the gates.
- The v1 `plugin-registry/index.json` and `index.v2.json` stay frozen at their old paths for 0.4.x clients.

---

## 21. Release plan

### 21.1 Nightly first

**A long-lived `v2` branch, no feature flag** (decision D8).

- **Branches:**
  - `staging` keeps shipping 0.4.x point releases, including the Track R items (R1–R12).
  - `v2` is cut from `staging` once M0 has landed. M0 is pure refactoring that helps 0.4.x too, and landing it on `staging` first keeps the two branches close.
  - Every v2 task (M1–M9) is **a small PR into `v2`**, with merge commits only, the usual labels and `Parity:` lines.
  - v2 code replaces v1 code directly on `v2`. There are no flags or dual runtimes, but `v2` must always build and start, since it is the owner's daily driver.
- **Fixes on staging flow into v2 by merging, never rebasing.**
  - `staging` is merged into `v2` at least weekly, and after every 0.4.x point release, as one merge PR (`Merge staging into v2`).
  - Conflicts are resolved in that PR, never by rewriting `v2`. **No force-push to `v2`, ever**: it is protected like `staging`.
  - A fix that only matters to v1 code that `v2` has deleted is resolved in favour of `v2`, with a note in the merge PR.
- **CI:**
  - `ci.yml` runs on PRs into `v2`, as it does for `staging`. The branch protection on `v2` requires the same checks.
  - **`nightly.yml` builds a second artifact, `nightly-v2`, from the head of `v2`.** The owner runs it daily; `h7 update --channel nightly-v2` switches.
  - `h7 update` keeps the two channels' homes compatible: 0.5 migrates a 0.4 home (§20.1), and going back to 0.4 restores `scripts.v1/`.
- **Cutover: one `v2` → `staging` merge PR (M10)**, when the gates in §21.2 are met. It is a merge commit, never a squash, so the v2 history is kept. The version becomes `0.5.0-pre.1` on `staging`.
  - After that merge, `v2` is closed and deleted.
  - 0.4.x fixes after cutover go on a `release/0.4` branch if still needed.
- **Pre-releases** `0.5.0-pre.N` go on the `pre` channel for at least a week before stable.

### 21.2 0.5.0 gates

| Gate | Measure |
|---|---|
| All 20 kept defaults are ported | every parity row for them is ticked; no v1 code remains |
| Registry passes | the `plugins/**` gates are green for all 20 Official plugins; `index.json` and signatures verify in a clean install |
| Docs site is up | h7.dev/docs/plugins has a reference page per service, the components gallery, and the guides; every example type-checks |
| Must-ship R1–R12 | merged, each with its tests |
| Performance | warm start p95 ≤ 0.4.x + 10%; first input frame p95 unchanged or better; per-VM create ≤ 2 ms p95; the 20 defaults' eager load ≤ 60 ms p95 (CI, the IDEAS #9 harness) |
| Stability | 14 days on nightly-v2 (from `v2`) and pre with no open P0, and no plugin auto-disabled in the owner's daily use |
| Migration | upgrading a real 0.4 home (Windows and macOS) keeps settings, edited defaults and store data, per §20.1 |
| Approval gate | the gate test suite, extended to `mcp__h7__*`, read-only install rules and narrowers on plugin tools, passes |

---

## 22. Testing strategy

### 22.1 The parity ledger

- **Location:** `qa/parity/ledger.toml`.
- **Rows:** each row is `{id, area, given, when, then, status, prs}`.
- **How a PR ticks rows:** it adds lines like `Parity: P-GIT-01, P-GIT-02` to its body. CI (`qa/parity/coverage.py`) records them, and fails a PR that deletes v1 code for an area with unticked rows.
- **Each row has an automated test** that names it in a comment (`-- parity: P-GIT-01`). The coverage script checks that the test exists.
- **Rows for every kept plugin follow.** New v2 behaviour is marked (new).

| ID | Given | When | Then |
|---|---|---|---|
| P-AGENTS-01 | threads in several folders, one waiting with no window on it | ctrl+b | the threads list opens on the waiting thread; order: here, need you (oldest wait first), active by activity, dormant dimmed |
| P-AGENTS-02 | the threads list is open | Enter on a thread / on a subagent / on "✓ N done" | goes to the thread / opens the subagent's transcript, where Esc returns to the list / unfolds the finished subagents |
| P-AGENTS-03 | a thread with todos and subagents | ctrl+t | the plan float shows todos with subagents under the todo each took, the rest under "other agents"; Enter opens one |
| P-AGENTS-04 | the groups plugin, grouping by repo, threads in two repos | ctrl+b | a heading per group, each where its first thread would be |
| P-AGENTS-05 (new) | a Task row for a running subagent | the subagent's action, tools and todos change | the card in the chat updates in place; waiting shows "◆ waiting for you"; done folds to one line with the result |
| P-AGENTS-06 (new) | transcript mode on a subagent card | Enter or click | the subagent's transcript opens |
| P-STATUS-01 | a thread with a model, effort, context, cost and todos | a status event | the status line shows `opus 5.5 high · ──── 21% · $1.84 · 2/14 tasks ctrl+t` |
| P-STATUS-02 | subagents running and waiting | they change | `⠹ 9 running · 2 waiting ctrl+b`, the waiting count pulsing; after the batch, `✓ N done` for done_seconds, fading |
| P-STATUS-03 | a reopened chat with no context window known | open | `12k context` instead of a meter |
| P-STATUS-04 (new) | `Session.Limits` at 0.82 / 0.96 / limited | it changes | `5h 82%` / the same in warn / `limited · resets 14:05` |
| P-APPROVALS-01 | `deny = ["Bash(rm -rf *)"]` | Claude asks for `rm -rf build` (also inside `a && rm -rf b`) | denied, with "matches Bash(rm -rf *)" |
| P-APPROVALS-02 | `ask = ["Bash(git push*)"]` and a kept allow rule for Bash | Claude asks for `git push` | the card shows (the allow is narrowed to Ask) |
| P-APPROVALS-03 | `offer_scopes = ["session"]` | any approval | "don't ask again" offers the session scope only |
| P-APPROVALS-04 | no lists configured | any approval | no narrower registered; approvals never wait for the plugin |
| P-APPROVALS-05 | the narrower errors or overruns | an approval | it counts as Ask; nothing is auto-allowed while the plugin is off for faults |
| P-GIT-01 | a thread in a repo on branch `main` | a window shows it | the top-right segment says `main` |
| P-GIT-02 | a worktree (`.git` file with gitdir) / a detached HEAD | open | the worktree's branch / `@<short sha>` |
| P-GIT-03 | outside a repository | open | no segment |
| P-GIT-04 | Claude switches branch during a turn | the turn ends | the segment updates |
| P-GIT-05 (new) | 3 changed files, 2 ahead, 1 behind | status changes | `main ●3 ↑2 ↓1`; settings off → `main ●` |
| P-GIT-06 (new) | two windows on two repos | both open | each shows its own repository's branch |
| P-GIT-07 (new, if B5 kept) | `follow_pr = true`, a PR with a newly failing check | the next poll while idle | a context chip with the failing log tail and a notification; nothing sent unless `auto_send` |
| P-DISCORD-01 | threads: one waiting, one busy | any change | the card is about the waiting one: "Waiting for you · 1 agent", elapsed since that state |
| P-DISCORD-02 | privacy settings all off (default except show_model) | a busy thread running `cargo test` | "Coding with Claude", "Running Bash", the model in the logo tooltip; never the title, folder or arguments |
| P-DISCORD-03 | show_action = true | `Edit src/lib.rs` / `TOKEN=x cargo b` | "Edit lib.rs" / "Running cargo" |
| P-DISCORD-04 | no window open and nothing working | — | the card is cleared |
| P-DISCORD-05 | Discord not running | — | quiet retries every 30 s; health says so |
| P-NOTIFY-01 | an approval still waiting after needs_you_after_s | — | a critical OS note "<thread> needs you · Allow Bash?" |
| P-NOTIFY-02 | a turn longer than finished_after_s while nobody looks | it ends | "<thread> finished · Done after 1m 12s" |
| P-NOTIFY-03 | a turn fails / claude stops mid-turn | — | "<thread> failed" / "<thread> stopped" |
| P-NOTIFY-04 | quiet hours "22:00-08:00" at 23:00 | any note | none sent |
| P-NOTIFY-05 | previews = false | any note | no title, command, question or reply text in it |
| P-NOTIFY-06 | two non-critical notes within 10 s for one thread | — | the second is dropped; critical always passes |
| P-DISPATCH-01 | `/dispatch the login button is dead` in a clone of hkfe/h7 | confirm with Enter | a scrubbed `[Dispatch] <title>` issue is filed with the banner and label; a background agent starts in worktree `dispatch/<n>`; toast "Dispatched #n" |
| P-DISPATCH-02 | Esc at the one-line confirmation | — | nothing filed; the command goes back to the input |
| P-DISPATCH-03 | the agent ends | — | a toast with the PR link or the failure; the PR's Debug section filled |
| P-DISPATCH-04 | merged or closed dispatch PRs | `/dispatch status` or `clean` | their worktrees and branches removed unless dirty or unpushed (kept and reported) |
| P-DISPATCH-05 | events = default | an issue | only event kinds, tool names and sizes; no prompt, path or output |
| P-CHATS-01 | a thread in folder B opened from a window started in A | `/clear` | a new chat in **B** (fixes the IDEAS #1 bug) |
| P-CHATS-02 | — | `/rename x`, `/rename` (empty), `/pin`, `/unpin`, `/resume` | named x; name removed; pinned; unpinned; the chat picker opens |
| P-MODELS-01 | — | `/model` | the model picker, then the effort picker, with the current ones marked; Enter applies; effort from the next message |
| P-MODELS-02 | — | `/model opus high`, `/mode plan`, `/mode nonsense` | set at once; a warning listing the modes |
| P-MODELS-03 (new) | a Codex thread | `/model` | Codex's models from Backends |
| P-MANAGER-01 | — | `/plugins` | Installed tab, problems first; tabs Browse, Updates, Profile, Logs |
| P-MANAGER-02 | a selected plugin | d / u / x / r / c / l / s | off or on; updated with live progress; removed after one confirm; its VM reloads; check runs; log opens; settings form |
| P-MANAGER-03 | — | `/` and type | the list filters as you type |
| P-MANAGER-04 (new) | an update that adds a service | Updates → u | the prompt shows the permission diff before installing |
| P-THEMES-01 | — | start | the ember palette applies; every token is defined (`warn` included) |
| P-MOTION-01 | `motion.reduced = true` | any animation | still frames only |
| P-MOTION-02 | — | start | the client gets tokens, easings, presets and fps |
| P-MOTION-03 | status shows `✓ 4 done`; saver's caption shows | render | both use the `twinkle` preset (sparkle's old effect); still frames under reduced motion |
| P-WT-01 | in a repo | `/wt new feat/x fix the parser` | a worktree at `<repo>.worktrees/feat-x` (or under `dir`), a thread started there with the task and opened |
| P-WT-02 | — | `/wt` | a list of worktrees with their live threads; Enter opens a live one |
| P-WT-03 | a dirty worktree / one with a live thread / one holding a nested worktree | `/wt rm <branch>` | refused, with the reason |
| P-WT-04 | a clean worktree | `/wt rm <branch>` | removed; the branch deleted, or kept with the reason |
| P-FORK-01 | a thread named "api" | `/fork` / `/fork try2` | a new thread "fork: api" / "try2" with the transcript, opened |
| P-GROUPS-01 | — | `/group by folder`, `/group by default`, `/group` | grouping kept across restarts; back to config; a description incl. this thread's group and tags |
| P-GROUPS-02 | a chat | `/tag api`, `/tag -api`, a 9th tag | tagged; untagged; refused (at most 8) |
| P-GROUPS-03 | a linked worktree | grouping by repo | grouped with its main repository, labelled `owner/name` from origin |
| P-USAGE-01 | — | `/usage`, `/usage 7`, `/usage x` | 30 days by day; 7 days; a warning |
| P-USAGE-02 | the usage view | tab / Enter on a thread / r / Esc | day → model → thread (→ plugins → limits, new); the thread's last 50 turns; read again; back |
| P-USAGE-03 (new) | autotitle made 41 Model calls today | the Plugins tab | autotitle with calls, tokens and est. cost |
| P-AUTOTITLE-01 | a new chat | the first exchange ends | titled in 3–6 words by the setting's model |
| P-AUTOTITLE-02 | every_prompts = 6 | the 7th prompt's turn ends | re-titled if the topic changed |
| P-AUTOTITLE-03 (new) | every_minutes = 30 and a new prompt since | 30 minutes pass | re-titled; with no new prompt, no call |
| P-AUTOTITLE-04 | the user renamed the chat (before or during a call) | — | no rename by autotitle, now or later |
| P-AUTOTITLE-05 (new) | titled before a restart | restart, turn ends | no re-title until due |
| P-THINKING-01 | summary = visible | a thinking block ends | "thought for 7s about parsing argv" with the first words, fading in |
| P-THINKING-02 | summary = model / off / redacted thinking | — | a model summary, one call at a time per chat (visible words meanwhile) / duration only / duration only |
| P-WORKING-01 | — | a turn runs | a random word, a new one every every_s, fading in; words/extra_words settings apply (live, new) |
| P-SAVER-01 | 5 idle minutes | — | the Game of Life screen with the sessions caption; any key returns |
| P-SAVER-02 | motion.reduced, or 30 minutes of ticking | — | a still frame |

### 22.2 Golden captures before refactors

- **Before P6, D2, D3 and each plugin port:**
  1. An `h7-qa` scenario runs the **v1** code against fake-claude.
  2. The scenario writes `qa/golden/v1/<area>/<scenario>.jsonl`, with the UI pieces and the events in order, plus a text render from `h7-snap`.
- **The v2 test** replays the same scenario and compares text renders. A difference must be explained in the PR and recorded in `qa/golden/DIFFERENCES.md`, for intended changes such as the new dirty marker.
- **Scenarios:** a turn with each tool kind, a subagent batch, an approval (allowed, denied or narrowed), a fork, a reopened chat, two windows on two repos, and idle into the saver.

### 22.3 The fake H7 harness

There are three layers:

1. **Plugin unit tests:** `h7 plugin test`, with service mocks (§13.5). Every plugin has these, and registry CI runs them.
2. **Runtime integration:** a Rust test kit in `server/h7-api/tests/` that loads real plugins into real VMs with fake hosts. It checks budgets, OOM, faults, cross-VM exports, mirrors, the differ (property tests: a random tree mutation, then patches, then applying them gives the same tree) and scope enforcement for every method from the registry.
3. **End to end:** `h7-qa` with fake-claude and a real server and client. It covers the golden scenarios, MCP tool calls through the gate, the update self-test, a full disk (a tmpfs quota) and migration of a 0.4 home fixture.

**Build load:** the owner's PC runs at most 2 cargo builders at once. Layers 2 and 3 run in CI; locally, run the affected tests only (`tools/test_affected.py`).

---

## 23. Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| One VM per plugin adds startup time and memory (20 VMs) | medium | high (speed is the feel) | the startup budget is gated in CI from M3 (S2 starts early); a shared frozen base environment; lazy triggers for 14 of 21 defaults; a per-VM heap counted in Profile |
| The view protocol and differ are a large, subtle piece | high | high | the generic node and ops kept minimal; property tests for diff, apply and equality; golden captures of every v1 piece before retiring it; v1 pieces kept until M10 |
| MCP tools and Claude's permission flow interact unexpectedly (prompt tool, tool search, MCP naming) | medium | high (the gate) | a recorded fixture of a real `claude` with an h7 MCP server before building on it; gate tests for `mcp__h7__*`; the drift job watches the CLI flags |
| Steering depends on CLI behaviour | medium | medium | a fixture plus a probe before flipping `Caps.steer`; the queue works without it |
| Scope: 27 services, 20 ports, a manager, a registry and R1–R12 | high | high | services ship in waves (plan-outline M4); proof plugins first; S-items are droppable; Codex (S5) slips first; parity rows make "done" objective |
| Cross-VM exports become async: agents and groups lose synchronous `group_of` | low | medium | mirrored values for hot reads (`groups.Groups`); async calls only for actions |
| The Luau toolchain on Windows (luau-analyze, selene, StyLua downloads) | medium | medium | pinned, hashed downloads into `~/.h7/tools` (D6); CI on Windows runs `h7 plugin check`; an offline install path |
| Protocol 8 breaks older windows during the nightly period | medium | low | protocol 7 clients keep core chrome plus a notice; `h7 update` updates the client and server together |
| Signing keys: loss or compromise | low | high | an offline release key; a CI key scoped to one repo's protected branch; a revocation list in the binary; documented rotation |
| Owners of folder plugins (`.h7/scripts`) lose them | low | low | a notice once; the migrate guide shows how to make a user plugin, plus `.h7` recommend |
| `v2` and `staging` drift apart (the hub split, the TUI split and Track R touch the same files) | high | medium | M0 lands on `staging` before `v2` is cut; weekly staging → v2 merges; Track R items that touch v2-rewritten files land in `v2` first and are back-ported only if needed |
| Build load on the owner's PC | high | medium | ≤ 2 cargo builders locally (plan-outline marks heavy tasks); CI does full builds; Luau and Python tasks need no cargo |

---

## 24. Decisions

The owner answered this spec's open questions in rounds 13–15 of `PLUGINS-v2-decisions.md`. They are applied throughout. "D" numbers keep the old question numbers.

| # | Question | Decision | Where applied |
|---|---|---|---|
| D1 | Does discord stay opt-in? | **Yes**, `default = false` | §16 |
| D2 | Where does the git PR follower live? | **In git, off by default** (`follow_pr = false`, `auto_send = false`) | §16.2 git, §19 B5, P-GIT-07 |
| D3 | sparkle after celebrate is cut? | **Folded into motion.** Its effects become motion presets and its folder is deleted. **20 plugins are kept** | §16, P-MOTION-03, plan M8 |
| D4 | Leader key default? | **`ctrl+space`**, with which-key after 400 ms | §6.7 |
| D5 | Auto-resume after a usage limit? | **On by default, always with a notice** in the thread, cancellable with Esc | §18 R7 |
| D6 | The Luau toolchain? | **Downloaded on first use**: pinned, checksummed, into `~/.h7/tools`; never bundled | §13.3 |
| D7 | Where does the plugin library live? | **In the hkfe/h7 monorepo**: no separate registry repository. `plugin-registry/` becomes `plugins/`. Publishing is a PR to hkfe/h7, and CI gates only `plugins/**` | §14, §20.4 |
| D8 | How is v2 developed? | **No feature flag.** Continuous small PRs into a long-lived `v2` branch, with staging merged in regularly (never rebased); `nightly-v2` built from `v2`; one `v2` → staging merge for 0.5.0 | §21.1, plan |
| D9 | Springs and Tweens? | **Client-run presets only** in 0.5.0 (as proposed) | §4, §6 |
| D10 | Enter while a turn runs? | **Enter queues; `ctrl+enter` steers** | §18 R2, §19 B2 |
| D11 | A notice when a plugin spends a lot? | **No notice at all.** Usage shows only in `/usage` → Plugins | §11 |
| D12 | Where does `Send` live? | **Stays on Sessions** (as proposed) | §5 |
| D13 | Who may replace tool rows? | **Any plugin with the UI service, on any row.** Core invariant regardless: approval cards are drawn by core, show the real full input, and cannot be decorated, hidden or replaced | §6.1, §9.5 |
| D14 | The inbox? | **0.5.x**, as `Approvals:Ask` plus an inbox screen | §19 B4 |
| D15 | When does the canonical tool view land? | **Before v2** (M0) | §17 P6 |
| D16 | (new) Co-authoring | A new **h7-agent** GitHub App. Its trailer goes on the maintainers' agent commits and PRs, and on commits made in H7 threads (a setting, on by default) | §18.2 R12 |

**Still open (small, for the plan reviewers, not the owner):**
- The h7-agent bot's numeric id, needed for the trailer. It is known once the App exists.
- Whether `plugins/index.json` is also committed to the repo or only published to h7.dev. The proposal is to publish only, so the repo history does not churn.
