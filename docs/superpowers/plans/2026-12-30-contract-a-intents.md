# H7 0.6 contract plan (a): intents and command replies

**Goal:** The server and plugins can open, focus and close a view, ask the person, reply to whoever asked, and notify, in the window that asked. `/manager` opens its panel. Plugin keys fire.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 5. Where this plan and the spec disagree, the spec wins.

**Fixes:** C1, C2, C3, C4, B4 (plugin side), F3 (server side).

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`. A task that edits `server/services/schema/` lists `fields.lock` and the regenerated `sdk/ts/src/gen/*`, and never runs in parallel with another schema task. Every field added to an existing message is `T?`, a list or a map (spec 5.2, the `fields.lock` rule).

## Order

```
A1 -> { A2, A3 } -> A4 -> { A5, A6, A7 } -> { A8, A9 } -> A10 -> A11
```

A2 and A3 run in parallel. A5, A6 and A7 run in parallel (A6 is the only schema task among them). A8 and A9 run in parallel.

## Tasks

### A1. Schema: `intents.toml`, caller and reply fields, cross-service children

- **Files:** `server/services/schema/intents.toml` (new), `server/services/schema/commands.toml`, `server/services/schema/plugin.toml`, `server/services/schema/gateway.toml`, `server/services/schema/tree.toml`, `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`, `server/services/gen/src/validate.rs`, `server/services/gen/src/ir.rs`, `server/plugins/host/src/catalog.rs`, `server/identity/src/limits.rs`, `sdk/ts/src/gen/*` (regenerated).
- **Changes:** Add `intents.toml` exactly as spec 5.2: service `Intents`, key `intents` (enums `IntentKind`, `ViewKind`, `Tone`, `AskForm`, `CallerKind`, `Outcome`, `DeclineReason`; types `Caller`, `Target`, `View`, `AskChoice`, `Ask`, `Reply`, `Note`, `Intent`, `CommandReply`; remotes `decline`, `closed`; errors `intent_caller_gone`, `intent_declined`, `intent_not_yours`).
  - `commands` to `1.4.0` (minor): `run` args gain `caller` (n 4, `intents.Caller?`); returns gain `reply` (n 3, `intents.CommandReply?`). Mark `Command`, `list` and `Action` deprecated in their docs ("removed at 0.7").
  - `plugin` to `1.2.0` (minor): `command` args gain `caller` (n 4, `intents.Caller?`) and `request` (n 5, `string?`); `key` args gain `caller` (n 3, `intents.Caller?`) and `request` (n 4, `string?`); `ui_event` args gain `caller` (n 6, `intents.Caller?`); `command` and `key` returns gain `reply` (n 2, `intents.CommandReply?`). Declare the error `plugin_command_unhandled` here, because A4 uses it.
  - `gateway`: `ServerEvent` gains `intent` (n 6, `intents.Intent?`). Declare `[calls.deliver]` (args `intent`, `target`; `requires = { tool = "gateway:deliver", isolation = "I0" }`). Until plan (c) adds scopes, `gateway:deliver` joins the host's `NEVER_GRANTED` and the tools `*` leaves out (`NAMED_ONLY_TOOLS` in `server/identity/src/limits.rs`), so no plugin or client grant can reach it.
  - `tree.Prompt` gains `form` (n 7, `intents.AskForm?`), `client` (n 8, `address?`), `choices_detail` (n 9, `list<intents.AskChoice>`). `plugins.Mount` gains `client` (n 9, `address?`).
  - The generator accepts cross-service children (`children = ["tree.Prompt"]`), moved here from plan (b) B6. `plugins.Plugin` lists `tree.Prompt` as a child, for asks with no thread (spec 5.4).
  - Update the lock with `--write-lock` and regenerate `sdk/ts/src/gen`.
  - Error codes note (error codes plan E-2): every `[errors.*]` entry carries the class keys of error codes spec 18.3 (`class`, `severity`, `fixer`, `retry`), a `title` and a `doc`; the generator refuses an entry without them. For `fixer = "author"` (`intent_not_yours`, `plugin_command_unhandled`), `next` is the person's step and `fix` what the author changes. E-2 already classified the four codes this task declared; a later change keeps those keys.
- **Tests:** generator golden output for the new file; the generator refuses a type named like its service (a fixture with service `Intent` and type `Intent`); the lock accepts the new optional fields and refuses a fixture with a required one; the generator accepts a cross-service child and refuses an unknown one; a schema test that `Intent` with an unknown kind is refused by the TS decoder fixture; `gateway:deliver` is not in any grant `*` gives.
- **Parallel:** none; blocks every other task.

### A2. Gateway: caller table and stamping

- **Files:** `server/gateway/src/callers.rs` (new), `server/gateway/src/session.rs`, `server/gateway/src/lib.rs`.
- **Changes:** A per-session caller table: mint a 128-bit base64url token, map it to the session's client address, cap 1,024 live tokens per session (oldest dropped), clear on session end. When the session forwards `commands.run`, `plugin.command`, `plugin.key` or `plugin.ui_event`, it builds `intents.Caller { kind, client, thread, token }` and fills the call's `caller` arg (declared in A1). A `caller` sent by the client is overwritten, never trusted.
- **Tests:** a token maps to exactly one session; a client-sent caller is replaced on each of the four calls; tokens die with the session; the cap drops the oldest.
- **Parallel:** with A3.

### A3. Gateway: intent delivery

- **Files:** `server/gateway/src/deliver.rs` (new), `server/gateway/src/session.rs` (presence lives here, `presence` at about line 506).
- **Changes:** Implement `gateway.deliver(intent, target)` (declared in A1; `I0`, server-only). Resolves a `caller` token to its session, `all` to every session of the owner, none to the session with the newest `Presence.seen_ms` (a `notify` with no target goes to every session). Writes `ServerEvent.intent` into the attach stream in order. No match fails `h7/intent_caller_gone`. Handles the `intents.decline` and `intents.closed` remotes by forwarding them to the intent's `from` (the host for plugins) and counting declines per session. On session end, tells the host which client address ended, so the host can remove that window's mounts (A4).
- **Tests:** routing to one session; `all`; default window by `seen_ms`; gone session error; per-session order; decline and closed reach the sender; session end reaches the host.
- **Parallel:** with A2.

### A4. Plugin runtime and host: Luau intent API

- **Files:** `server/plugins/runtime/src/ui/intent.rs` (new), `server/plugins/runtime/src/ui/mod.rs`, `server/plugins/runtime/types/UI.d.luau`, `server/plugins/host/src/ui.rs`, `server/plugins/host/src/host.rs`, `server/plugins/host/src/derive.rs`.
- **Changes:** Add `Caller` userdata and the `Invocation` methods `Reply`, `Fail`, `Open`, `Focus`, `Close`, `Ask`, `Notify`, and `UI:Open`, `UI:Focus`, `UI:Close`, `UI:Ask`, `UI:Notify` as spec 5.4. The current caller rides the Luau thread and is copied into `Tasks:Spawn` children. Button handlers run by `plugin.ui_event` get that call's `caller`. A handler's return value becomes its reply; a late `inv:Reply` produces `outcome = pending` and a later `reply` intent with the same `request`; 60 s with no reply closes it with `h7/plugin_command_unhandled` (declared in A1). The host checks ownership (own mount, own token; `"all"` needs `ui` scope `broadcast`; until plan (c) lands, a host constant allows it for official plugins only), stamps `from` and an id, and calls `gateway.deliver`. `MountSpec.To` sets `Mount.client`; mounts made inside a handler default to the caller. When a window's session ends (A3), the host removes every mount whose `client` is that window and runs its `OnClose`. `MountSpec.OnClose` also runs on `intents.closed`. `UI:Ask` opens a `Prompt` node with `form`, `client`, `choices_detail`: under the thread when the ask has one, through its log as today; else as a live child of the asking `plugins.Plugin` node, removed when answered, timed out or when the plugin stops. It sends `ask` and yields until the prompt closes. `plugin.command` and `plugin.key` return the `CommandReply`.
- **Tests:** runtime tests for each Luau call producing the right `Emit`; return value to reply; late reply to pending; timeout to `h7/plugin_command_unhandled`; `Tasks:Spawn` keeps the caller; a button handler gets the pressing window's caller; opening another plugin's mount fails `h7/intent_not_yours`; `Ask` resolves on answer, timeout and decline; an ask with no thread lives under the `Plugin` node and goes away after; `OnClose` runs on close and on session end; a session end removes that window's mounts only.
- **Parallel:** none.

### A5. Commands: typed replies and `send_to_agent`

- **Files:** `server/commands/src/builtin.rs`, `server/commands/src/plugin_command.rs`, `server/commands/src/lib.rs`, `server/h7-server/src/systems/commands.rs`.
- **Changes:** Every built-in returns a `CommandReply`. `/help` returns `open { kind = help }`; `/plugin` subcommands return `reply` text; `/log` returns `open { kind = log }` when a plugin is named, else `reply`. `/quit` stays a server command through 0.6.x: it answers `action = quit` and a `CommandReply` with `outcome = handled` (the TUI sends it to the server until plan (b) B10; it is removed at 0.7). A plugin command passes `commands.run`'s `caller` and a request id to `plugin.command` and returns its `CommandReply`. A line that names nothing returns `outcome = send_to_agent` with `message`; `h7/command_unknown` stays only for a `/name` that is no command and no skill of the thread's provider. Fill the old `text` and `action` from the reply.
- **Tests:** each built-in's reply; `/quit` still answers `action = quit`; plugin reply passes through with the caller; plain text and unknown skill lines return `send_to_agent`; an unknown `/name` with no matching skill fails `h7/command_unknown`; old fields are filled.
- **Parallel:** with A6 and A7.

### A6. Catalog: plugin key actions and the TUI's built-in actions

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/actions.toml`, `server/services/schema/fields.lock`, `sdk/ts/src/gen/*` (regenerated), `server/services/impl/catalog/src/book.rs`, `server/services/impl/catalog/src/service.rs`, `server/plugins/host/src/listing.rs`.
- **Changes:** Add `catalog.Action { id, label, doc, keys, mode, source }` and an `actions` list prop on `catalog/main`. A new call `set_plugin_actions` (tool `catalog:plugin`) and event `plugin_actions_set`. The host publishes each plugin's `[keys.<name>]` as `<plugin>.<name>` at load, from the manifest, so lazy plugins' keys show before they start. Built-in client actions join the list with `source = "builtin"`. Add the actions `threads` (Ctrl+B) and `plan` (Ctrl+T) to `actions.toml`, so the TUI's agents keys become built-in actions (spec 5.7).
- **Tests:** whole-list rewrite on change; a lazy plugin's keys listed before start; a plugin action id outside its own prefix is refused; `actions.threads` and `actions.plan` are listed with their default chords.
- **Parallel:** with A5 and A7.

### A7. Panels: `To`, `OnClose` and `Show` on `SetPanel`

- **Files:** `server/plugins/runtime/src/ui/panel.rs`, `server/plugins/runtime/src/ui/helpers.luau`, `server/plugins/runtime/types/UI.d.luau`.
- **Changes:** Panels are already listed screen mounts built in Rust (`panel.rs`). Add the `To`, `OnClose` and `Show` fields to `SetPanel`'s spec and pass them to the mount. Nothing else changes; the runtime does not write `panels.panel_set`.
- **Tests:** `To` sets the mount's `client`; `inv:Open("panel.<id>")` opens it; `OnClose` runs on close; `Show` overrides `listed`.
- **Parallel:** with A5 and A6.

### A8. `@h7/client`: intents, `IntentSurface`, notes

- **Files:** `sdk/ts/src/client/intents.ts` (new), `sdk/ts/src/client/client.ts`, `sdk/ts/src/client/catalog.ts`, `sdk/ts/src/index.ts`, `sdk/ts/src/testing/fake_gateway.ts`.
- **Changes:** Read `ServerEvent.intent` and `CommandReply.intents` (an unset `reply` from an older server reads as `handled` from `text` and `action`); drop repeats by id; call the client's `IntentSurface` (spec 5.6); for a `Declined` result send `intents.decline`, raise a `Warnings` entry and show a one-line `Reply` in that window; send `intents.closed` from a `closed(view)` method clients call; decline unknown kinds with `too_old`. A `ToastQueue` for notes: expiry from `ttl_ms` on the SDK clock, replace by `group`, cap 4. `keymap(actions, userBindings)` merges catalog actions and reports chord conflicts. `pressAction(id, thread)` calls `plugin.key` for plugin actions. `FakeGateway` can push intents and record declines.
- **Tests:** dedup by id; decline path, including the one-line reply; unknown kind declines; an older server's reply without `reply`; note expiry and grouping; keymap conflicts; a plugin action press calls `plugin.key` and handles the reply.
- **Parallel:** with A9.

### A9. Plugin test harness: intents and UI events

- **Files:** `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `docs/plugins/api/testing.md`.
- **Changes:** Commands and keys in specs get a fake caller. Add `h:Replies()`, `h:Intents()`, `h:Answer(prompt, value)`, `h:Close(view)`, `h:EndSession()`, and `h:Press(mount, path)`, `h:Change(mount, path, value)`, `h:Submit(mount, path)` routed through the real `ui_event` path with the fake caller.
- **Tests:** harness self-tests for each new driver and assertion.
- **Parallel:** with A8.

### A10. Default plugins use intents

- **Files:** `plugins/manager/src/init.luau`, `plugins/usage/src/init.luau`, `plugins/dispatch/src/status.luau`, `plugins/dispatch/src/shared.luau`, `plugins/chats/src/init.luau`, `plugins/fork/src/init.luau`, `plugins/worktrees/src/init.luau`, `plugins/telemetry/src/init.luau`, each plugin's `tests/*.spec.luau`.
- **Changes:** `/manager` calls `inv:Open("panel.plugins")`; `/usage` opens its screen; `/dispatch` reopens its `now` screen with `inv:Open`; `chats` and `fork` return replies; the copied toast helpers become `UI:Notify` with a `group`.
- **Tests:** a spec per plugin asserting the reply and intents with `h:Intents()`; `/dispatch` after `h:Close` reopens.
- **Parallel:** none (needs A4, A7, A9).

### A11. TUI: implement `IntentSurface`

- **Files:** `clients/tui/src/connection/intents.ts` (new), `clients/tui/src/state/app.ts`, `clients/tui/src/state/plugin_ui.ts`, `clients/tui/src/state/keys.ts`, `clients/tui/src/connection/sdk/agents.ts`, `clients/tui/parity.toml`, `docs/guide/keys.md`.
- **Changes:** The TUI implements `open`, `focus`, `close` for every `ViewKind` (mount, thread, picker, settings, plugins, help, log); `ask` through its questions view; `reply` in the input-area line; `notify` drawn from the SDK `ToastQueue`. Keys bind through `keymap`. The agents keys Ctrl+B and Ctrl+T move from `agents.ts` to the built-in actions `actions.threads` and `actions.plan` (A6), so they keep working; `docs/guide/keys.md` names the actions. Calls `closed(view)` on esc. Ledger items for each intent kind and `plugin.key` move from `gap` to `supported`, each naming its conformance scenario.
- **Tests:** `clients/tui/src/connection/intents.test.ts` runs the SDK conformance scenarios for intents (plan b, B11 adds the shared runner; until then the test feeds fixtures directly), one per `ViewKind`; Ctrl+B and Ctrl+T still open their lists.
- **Parallel:** none.

### Desktop note

Spec 9.4: the `IntentSurface` and `keymap` changes are described in the desktop proposal PR (plan b, B12). No task here edits `clients/desktop`. The `commands` and `plugin` changes are minor bumps, so the unchanged desktop keeps attaching.
