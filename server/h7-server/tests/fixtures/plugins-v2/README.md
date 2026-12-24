Test-only plugins for the plugin API v2 runtime (`tests/plugins_v2.rs`).
They are never seeded, packaged or published.

- `hello`: eager. A status segment counting hellos; `/hello [n]` (over
  100 raises its declared Log problem), `/soon` (a Tasks timer), `/boom`
  (its `Run` throws) and the key f7.
- `later`: lazy (`[load] on = ["command:later"]`). Its `/later` is listed
  before it loads; running it loads the plugin, which draws a winbar segment.

For `tests/plugins_v2_services.rs`, the M4 services through the server:

- `wired`: eager, with a consent record. A status segment over
  `Sessions.All` and `Approvals.Pending`; `/wired` names the thread's
  chat (Chat), shows a toast (UI:Toast), reads a setting (Settings), a
  motion token (Theme) and the thread's backend (Backends); `/pick`
  opens a float with a List whose
  selection and activation come back to the plugin; `/name` opens a float
  with a TextField and an enter key; `/tools` runs `git --version`
  through Exec and asks Git and Workspace about the thread's folder;
  `/fresh` starts a new chat there (`Window:NewChat`). Its
  narrower (`Approvals:Narrow`) denies a push, asks for every other
  request and shows what it matched on; a first narrower it replaces has
  its stale handle removed, which must leave the current one in place.
- `asker`: eager, declares Sessions with no consent recorded: Sessions
  is left out of its grant.
- `foldered`: eager, with `sessions:read` consented. `/foldered` reads its `folder = true` setting `mode`
  through `Settings:For(session)` and shows it in a status segment;
  `Settings.Changed` shows the key and reads the view again, so an edit
  to the repository's `.h7/config.toml` shows without a restart.
- `themer`: eager, with `theme:define` and `sessions:bypass` consented.
  It registers and uses a palette and sets the motion spec (Theme), and
  `/bypass` sets the thread's mode to `bypassPermissions` (Sessions).
- `lazytheme`: lazy (`[load] on = ["command:lazytheme"]`), with
  `theme:define` consented. As it loads it tries `Theme:Register`, `Use`
  and `SetMotion`, and its winbar segment shows what each threw
  (`h7/lazy_lasting`).
- `opener`: lazy (`[load] on = ["folder:**/opener*", "file:opener.marker"]`).
  A thread opened in a folder that matches loads it; server.log says
  which trigger did.

For `tests/chips.rs`, context chips through Prompt:

- `prompter`: eager, with `prompt` and `sessions:read` consented.
  `/chip [sticky]` attaches a chip to the invoking thread
  (`Prompt:Attach`); a status segment shows what its handle heard
  (`Sent`, `Dismissed`) and how many chips the thread has
  (`Prompt:Chips`).
- `unprompted`: eager, asks for Prompt without declaring it, and shows
  the error it got.

For `tests/plugins_v2_power.rs`, the services M3.1d wires:

- `agentic`: eager, with `agents:start` and `sessions:read` consented.
  `SubagentStarted` draws the subagent's name in a status segment;
  `/subs` says what `Agents:For`, `Get` and `Watch` know of the
  thread's subagents; `/start <folder>` starts a background thread there
  (`Agents:Start`), refused unless the user trusts the folder.
- `provider` and `consumer`: `consumer` is eager and depends on
  `provider`, which is lazy, so `provider` loads first.
  `consumer` reads `provider`'s live Count and calls its Add from a task.
  Its optional dependency `absent` is not installed, so it is nil.
- `reacher`: eager, with `presence(providers=discord)` and
  `clipboard:read` consented. `/show` sets a Discord activity
  (the test's fake Discord pipe receives it). `/copy` copies through the
  window. `/paste` reads the clipboard while the command runs, and again
  from a task, which reads nothing.
- `dataful`: eager, with Fs (`$data`), Secrets, Net, Model and History
  consented. The test writes the port of its own HTTP server into
  `plugin.toml` (`PORT`) and the secret `token` into `secrets.toml`.
  `/files` writes, reads and lists in `$data`, and is refused a write to
  `.claude`. `/fetch` sends the token to the test's server. `/ask` asks
  fake-claude and then reads the plugin's usage.
- `decor`: eager. A status segment draws a `UI.Table` with a node in a
  cell, and `UI:Decorate` labels each user row. Segment `who` is drawn
  per window, with the window's id and the keys bound to `decor.mark`
  (`Input:KeysFor`). Segment `about` shows `h7:About()`.
- `pruner`: eager. `/prune` runs `Git:PruneWorktrees` on the invoking
  thread and toasts what it answered.
- `execer`: eager. `/probe` runs `git config --get h7.probe` through
  Exec in the invoking thread and toasts what it printed.
- `onlooker`: eager. A segment lists the waiting approvals and whether
  a window said it showed each (`session.seen`).
- `motion`: eager. A schema 3 plugin named motion, so v1's
  `h7.require("motion")` gets h7-server's bridge.
- `keeper`: eager. Its stores `notes` (global) and `marks` (thread)
  migrate from version 0, so they take in the `h7.store` keys and the
  per-chat meta a 0.4 home kept for it; a status segment shows them.

For `tests/plugins_v2_ui.rs`, the UI service on a real host:

- `viewer`: eager, with `sessions:read` consented. A status segment
  lists every member of its UI table (checked against apis/ui); a
  decoration on tool rows shows the call, `Live` and `Result` as the
  call runs; `/panel` opens a split (`UI:Split`) with a Tabs around a
  Form of a Toggle, a NumberField and a Select, whose events come back
  to the plugin; `/note` adds a custom row (`UI:InsertRow`) and a notice
  (`UI:Notice`) to the invoking thread. Its key f8 toggles a float with
  a key of its own (`r`): f8 pressed at the float is not one of its
  `Keys`, so the plugin's own binding runs and closes it.

For `tests/backends_hook.rs`, Backends through the server:

- `hooker`: eager, with `backends:hooks` consented. It connects
  `Backends.Hook` and draws the last hook's name, tool and whether a
  thread came with it, and whether `Backends.All` lists codex enabled.
- `deaf`: eager, declares Backends without `hooks`: reading
  `Backends.Hook` is refused with `h7/scope_denied`.

For `tests/plugins_v2_storage.rs`, Storage through the server:

- `storer`: eager. A global store `notes`, a thread store `marks` that
  forks inherit and a thread store `private` that they do not. `/mark
  <text>` sets both thread stores of the invoking thread, `/note <text>`
  the global one, and `/show [chat id]` toasts what they hold.

For `tests/plugins_v2_sessions.rs`, Sessions driven through the server:

- `driver`: eager, with `sessions:drive` consented. `/say <text>` sends
  the text to the invoking thread (`Session:Send`), `/peek` toasts its
  `Queued`; `UserSent` and `TurnEnded` toast what they carried.
