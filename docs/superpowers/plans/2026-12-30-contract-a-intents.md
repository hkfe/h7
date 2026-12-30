# H7 0.6 contract plan (a): intents and command replies

**Goal:** The server and plugins can open, focus and close a view, ask the person, reply to whoever asked, and notify, in the window that asked. `/manager` opens its panel. Plugin keys fire.

**Spec:** `docs/superpowers/specs/2026-12-30-h7-0.6-contract-design.md` section 5. Where this plan and the spec disagree, the spec wins.

**Fixes:** C1, C2, C3, C4, B4 (plugin side), F3 (server side).

**Rules:** Each task is one PR to `staging`, merge commits only. Tests follow `docs/contributing/testing.md`. The gate is GitHub `ci`; no local cargo builds. No task edits `clients/desktop`.

## Order

```
A1 -> { A2, A3 } -> A4 -> { A5, A6, A7 } -> { A8, A9 } -> A10 -> A11
```

A2 and A3 run in parallel. A5, A6 and A7 run in parallel. A8 and A9 run in parallel.

## Tasks

### A1. Schema: `intent.toml`, reply fields on `commands` and `plugin`

- **Files:** `server/services/schema/intent.toml` (new), `server/services/schema/commands.toml`, `server/services/schema/plugin.toml`, `server/services/schema/gateway.toml`, `server/services/schema/tree.toml`, `server/services/schema/plugins.toml`, `server/services/schema/fields.lock`.
- **Changes:** Add `intent.toml` exactly as spec 5.2 (enums `IntentKind`, `ViewKind`, `Tone`, `AskForm`, `CallerKind`, `Outcome`, `DeclineReason`; types `Caller`, `Target`, `View`, `AskChoice`, `Ask`, `Reply`, `Note`, `Intent`, `CommandReply`; remotes `decline`, `closed`; errors `intent_caller_gone`, `intent_declined`, `intent_not_yours`). `commands` to `2.0.0`: `run` returns gain `reply` (n 3). `plugin` to `2.0.0`: `command` args gain `caller` (n 4) and `request` (n 5); `key` args gain `caller` (n 3) and `request` (n 4); both returns gain `reply` (n 2). `gateway.ServerEvent` gains `intent` (n 6). `tree.Prompt` gains `form` (n 7, `intent.AskForm?`), `client` (n 8, `address?`), `choices_detail` (n 9, `list<intent.AskChoice>`). `plugins.Mount` gains `client` (n 9, `address?`). Update the lock with `--write-lock`.
- **Tests:** generator golden output for the new file; a schema test that `Intent` with an unknown kind is refused by the TS decoder fixture; the lock accepts only new optional fields.
- **Parallel:** none; blocks every other task.

### A2. Gateway: caller table and stamping

- **Files:** `server/gateway/src/callers.rs` (new), `server/gateway/src/session.rs`, `server/gateway/src/lib.rs`.
- **Changes:** A per-session caller table: mint a 128-bit base64url token, map it to the session's client address, cap 1,024 live tokens per session (oldest dropped), clear on session end. When the session forwards `commands.run`, `plugin.command`, `plugin.key` or `plugin.ui_event`, it builds `intent.Caller { kind, client, thread, token }` and fills the `caller` arg. A `caller` sent by the client is overwritten, never trusted.
- **Tests:** a token maps to exactly one session; a client-sent caller is replaced; tokens die with the session; the cap drops the oldest.
- **Parallel:** with A3.

### A3. Gateway: intent delivery

- **Files:** `server/gateway/src/deliver.rs` (new), `server/gateway/src/session.rs`, `server/gateway/src/presence.rs`.
- **Changes:** An internal, server-only `deliver(intent, target)` (`I0`, not a client remote). Resolves `caller` token to its session, `all` to every session of the owner, none to the session with the newest `Presence.seen_ms` (a `notify` with no target goes to every session). Writes `ServerEvent.intent` into the attach stream in order. No match fails `h7/intent_caller_gone`. Handles the `intent.decline` and `intent.closed` remotes by forwarding them to the intent's `from` (the host for plugins) and counting declines per session.
- **Tests:** routing to one session; `all`; default window by `seen_ms`; gone session error; per-session order; decline and closed reach the sender.
- **Parallel:** with A2.

### A4. Plugin runtime and host: Luau intent API

- **Files:** `server/plugins/runtime/src/ui/intent.rs` (new), `server/plugins/runtime/src/ui/mod.rs`, `server/plugins/runtime/types/UI.d.luau`, `server/plugins/host/src/ui.rs`, `server/plugins/host/src/host.rs`.
- **Changes:** Add `Caller` userdata and the `Invocation` methods `Reply`, `Fail`, `Open`, `Focus`, `Close`, `Ask`, `Notify`, and `UI:Open`, `UI:Focus`, `UI:Close`, `UI:Ask`, `UI:Notify` as spec 5.4. The current caller rides the Luau thread and is copied into `Tasks:Spawn` children. A handler's return value becomes its reply; a late `inv:Reply` produces `outcome = pending` and a later `reply` intent with the same `request`; 60 s with no reply closes it with `h7/plugin_command_unhandled`. The host checks ownership (own mount, own token; `"all"` needs `ui` scope `broadcast`, until plan (c) lands a host constant allows it for official plugins only), stamps `from` and an id, and calls `deliver`. `MountSpec.To` sets `Mount.client`; mounts made inside a handler default to the caller. `MountSpec.OnClose` runs on `intent.closed`. `UI:Ask` opens a `Prompt` node with `form`, `client`, `choices_detail`, sends `ask`, and yields until the prompt closes. `plugin.command` and `plugin.key` return the `CommandReply`.
- **Tests:** runtime tests for each Luau call producing the right `Emit`; return value to reply; late reply to pending; timeout to `h7/plugin_command_unhandled`; `Tasks:Spawn` keeps the caller; opening another plugin's mount fails `h7/intent_not_yours`; `Ask` resolves on answer, timeout and decline; `OnClose` runs.
- **Parallel:** none.

### A5. Commands: typed replies and `send_to_agent`

- **Files:** `server/commands/src/builtin.rs`, `server/commands/src/plugin_command.rs`, `server/commands/src/lib.rs`, `server/h7-server/src/systems/commands.rs`.
- **Changes:** Every built-in returns a `CommandReply`. `/help` returns `open { kind = help }`; `/plugin` subcommands return `reply` text; `/log` returns `open { kind = log }` when a plugin is named, else `reply`. `/quit` is no longer a server command (client-local, plan b). A plugin command passes the caller and request id to `plugin.command` and returns its `CommandReply`. A line that names nothing returns `outcome = send_to_agent` with `message`; `h7/command_unknown` stays only for a `/name` that is no command and no skill of the thread's provider. Fill the old `text` and `action` from the reply for one release.
- **Tests:** each built-in's reply; plugin reply passes through; plain text and unknown skill lines return `send_to_agent`; an unknown `/name` with no matching skill fails `h7/command_unknown`; old fields are filled.
- **Parallel:** with A6 and A7.

### A6. Catalog: plugin key actions

- **Files:** `server/services/schema/catalog.toml`, `server/services/schema/fields.lock`, `server/services/impl/catalog/src/book.rs`, `server/services/impl/catalog/src/service.rs`, `server/plugins/host/src/listing.rs`.
- **Changes:** Add `catalog.Action { id, label, doc, keys, mode, source }` and an `actions` list prop on `catalog/main`. A new call `set_plugin_actions` (tool `catalog:plugin`) and event `plugin_actions_set`. The host publishes each plugin's `[keys.<name>]` as `<plugin>.<name>` at load, from the manifest, so lazy plugins' keys show before they start. Built-in `ui.*` actions join the list with `source = "builtin"`.
- **Tests:** whole-list rewrite on change; a lazy plugin's keys listed before start; a plugin action id outside its own prefix is refused.
- **Parallel:** with A5 and A7.

### A7. Panels as sugar over mounts

- **Files:** `server/plugins/runtime/src/ui/panel.rs`, `server/plugins/runtime/src/helpers.luau`, `server/plugins/runtime/types/UI.d.luau`.
- **Changes:** `UI:SetPanel(id, spec)` builds a `panel.<id>` mount through `helpers.luau` from text, list, table, progress, form and button elements, and accepts every `MountSpec` field (`Show`, `Order`, `Target`, `To`, `OnClose`). Keep writing `panels.panel_set` for one release so old clients still draw.
- **Tests:** a panel becomes a mount with the same content; `inv:Open("panel.<id>")` opens it; old event still written.
- **Parallel:** with A5 and A6.

### A8. `@h7/client`: intents, `IntentSurface`, notes

- **Files:** `sdk/ts/src/client/intents.ts` (new), `sdk/ts/src/client/client.ts`, `sdk/ts/src/client/catalog.ts`, `sdk/ts/src/index.ts`, `sdk/ts/src/testing/fake_gateway.ts`.
- **Changes:** Read `ServerEvent.intent` and `CommandReply.intents`; drop repeats by id; call the client's `IntentSurface` (spec 5.6); send `intent.decline` for a `Declined` result and raise a `Warnings` entry; send `intent.closed` from a `closed(view)` method clients call; decline unknown kinds with `too_old`. A `ToastQueue` for notes: expiry from `ttl_ms` on the SDK clock, replace by `group`, cap 4. `keymap(actions, userBindings)` merges catalog actions and reports chord conflicts. `pressAction(id, thread)` calls `plugin.key` for plugin actions. `FakeGateway` can push intents and record declines.
- **Tests:** dedup by id; decline path; unknown kind declines; note expiry and grouping; keymap conflicts; a plugin action press calls `plugin.key` and handles the reply.
- **Parallel:** with A9.

### A9. Plugin test harness: intents and UI events

- **Files:** `server/h7-server/src/plugin_test/harness.rs`, `server/h7-server/src/plugin_test/h7test.luau`, `docs/plugins/api/testing.md`.
- **Changes:** Commands and keys in specs get a fake caller. Add `h:Replies()`, `h:Intents()`, `h:Answer(prompt, value)`, `h:Close(view)`, and `h:Press(mount, path)`, `h:Change(mount, path, value)`, `h:Submit(mount, path)` routed through the real `ui_event` path.
- **Tests:** harness self-tests for each new driver and assertion.
- **Parallel:** with A8.

### A10. Default plugins use intents

- **Files:** `plugins/manager/src/init.luau`, `plugins/usage/src/init.luau`, `plugins/dispatch/src/status.luau`, `plugins/dispatch/src/shared.luau`, `plugins/chats/src/init.luau`, `plugins/fork/src/init.luau`, `plugins/worktrees/src/init.luau`, `plugins/telemetry/src/init.luau`, each plugin's `tests/*.spec.luau`.
- **Changes:** `/manager` calls `inv:Open("panel.plugins")`; `/usage` opens its screen; `/dispatch` reopens its `now` screen with `inv:Open`; `chats` and `fork` return replies; the copied toast helpers become `UI:Notify` with a `group`.
- **Tests:** a spec per plugin asserting the reply and intents with `h:Intents()`; `/dispatch` after `h:Close` reopens.
- **Parallel:** none (needs A4, A7, A9).

### A11. TUI: implement `IntentSurface`

- **Files:** `clients/tui/src/connection/intents.ts` (new), `clients/tui/src/state/app.ts`, `clients/tui/src/state/plugin_ui.ts`, `clients/tui/src/state/keys.ts`, `clients/tui/src/connection/sdk/agents.ts`, `clients/tui/parity.toml`.
- **Changes:** The TUI implements `open`, `focus`, `close` for mount, thread, picker, settings, plugins, help and log views; `ask` through its questions view; `reply` in the input-area line; `notify` drawn from the SDK `ToastQueue`. Keys bind through `keymap`; drop the hard-coded agents keys. Calls `closed(view)` on esc. Ledger items for each intent kind and `plugin.key` move from `gap` to `supported`, each naming its conformance scenario.
- **Tests:** `clients/tui/src/connection/intents.test.ts` runs the SDK conformance scenarios for intents (plan b, B11 adds the shared runner; until then the test feeds fixtures directly).
- **Parallel:** none.

### Desktop note

Spec 9.4: the `IntentSurface` and `keymap` changes are described in the desktop proposal PR (plan b, B12). No task here edits `clients/desktop`.
