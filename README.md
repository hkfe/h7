# H7

A terminal app for working with Claude Code. It drives the real `claude`
CLI, so Claude Code's config, sessions, slash commands and skills just
apply.

H7 is two programs:

- `h7` (`h7.exe`), the terminal UI, written in TypeScript with OpenTUI and
  compiled with Bun. It draws and reads keys; everything it shows comes
  from the server.
- `h7-server` (`h7-server.exe`), in Rust. One runs per H7 home and owns
  every chat: it runs `claude`, reads Claude Code's files and runs Luau
  scripts. The first `h7` starts it; it keeps running when windows close,
  so a chat goes on and another window can open it live. A chat nobody has
  open, with no turn running, is put to sleep after 30 minutes and wakes
  up (with `claude --resume`) when opened again.

See `docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md`.

## Build

Needs Rust 1.95 or newer, and Node.js with npm (the TUI's Bun comes from
npm). From cmd.exe:

```
scripts\build.cmd
```

or from bash, `scripts/build`. Both put `h7.exe` and `h7-server.exe` (`h7`
and `h7-server` on Linux and macOS) into `dist\`, with the plugin install
handler in `dist\h7pkg\`. `h7` finds `h7-server` next to itself, or at
`H7_SERVER`.

## Run

Needs Claude Code (`claude`) on the `PATH`, or set in `config.toml`. From
cmd.exe, in the folder you want to work in:

```
dist\h7.exe                 new chat in this folder
dist\h7.exe --continue      the newest chat in this folder
dist\h7.exe --resume        pick a chat (Claude Code's and H7's alike)
dist\h7.exe --resume <id>   continue that chat
dist\h7.exe stop            stop the server
```

To keep a separate H7 home (its own server, config and scripts):

```
set H7_HOME=%USERPROFILE%\.h7-v2
dist\h7.exe
```

H7 chats are Claude Code sessions: Claude Code's `/resume` sees them, and
H7 continues any Claude Code chat.

Keys: Enter sends, Shift+Enter (or Ctrl+J) makes a new line, Up and Down
recall what you sent, Esc stops the turn, Ctrl+C stops / clears / quits,
Ctrl+R opens the chat list (on the home screen, `1`-`9` open a recent
chat). PageUp/PageDown, Ctrl+Up/Down and the mouse wheel scroll the chat
(Ctrl+End goes back down); Ctrl+O or a click unfolds tools and folded
batches. Dragging selects chat text and copies it (Shift+drag uses the
terminal's own selection). `?` on an empty input lists the keys.

When Claude asks to run a tool, a box takes the input's place: `1` (or
`y`) allows, `2` allows and stops asking for the rest of the session when
Claude offers it, the last (or `n`, or Esc) says no; `e` edits the input
first. Questions use the same box: the options by number, `Other` to type
your own answer, Tab and Shift+Tab between questions, then a review.
A subagent's ask shows in the same box, labelled with the agent.

Subagents: `ctrl+b` opens the dashboard; Enter there shows an agent's
whole transcript full-screen and read-only, `[` and `]` step between
agents and Esc goes back. `ctrl+t` shows the todo list with each agent's
own todos.

`/` opens the command menu: H7's own (`/clear`, `/model <name>`,
`/mode <mode>`, `/resume`, `/rename <name>`, `/pin`, `/unpin`, `/help`,
`/quit`), your scripts', your Claude commands and skills, and the CLI's own
(such as `/compact`). Anything H7 does not know goes to Claude as typed.

H7 keeps its own data in `%USERPROFILE%\.h7` (or `H7_HOME`): `config.toml`,
`chats.json` (names and pins), `server.log` and `scripts\` (your scripts
and installed plugins). For example:

```toml
# config.toml
claude = 'C:\path\to\claude.exe'   # default: claude on the PATH
model = "sonnet"                    # model for new chats
permission_mode = "default"         # or acceptEdits, plan
theme = "dark"                      # shades for a dark terminal; or "light"
                                    # default: what the terminal says
```

The TUI uses the terminal's own colours; `theme` picks the shades of its
few accents. `H7_THEME=light` (or `dark`) picks them for one run.

## Scripts

The server loads Luau scripts from `%USERPROFILE%\.h7\scripts` and from
`.h7\scripts` in a chat's folder, and reloads them when you save. Each
holds loose scripts (`hello.luau`) and plugin folders (`sparkle\init.luau`
plus any other files, which `init.luau` loads with
`h7.require("sparkle/palette")`). In one folder a loose script replaces a
plugin folder of the same name, and a chat folder's replaces yours. A
script error shows in the chat; it never stops H7.

```lua
-- %USERPROFILE%\.h7\scripts\hello.luau
h7.command("standup", "Summarize what changed today", function(args, ctx)
  ctx.session:send("Summarize today's commits in this repo. " .. args)
end)

h7.on("turn_ended", function(event, ctx)
  ctx.status(string.format("turn %.1fs", event.duration_ms / 1000))
end)
```

- `h7.command(name, description, fn(args, ctx))` adds a `/` command.
- `h7.on(kind, fn(event, ctx))` hears events by their `kind` (`user`,
  `text`, `tool_call`, `tool_result`, `approval_needed`, `question`,
  `turn_ended`, `status`, `ended`, ...; `*` for all).
- `ctx.session:send(text)`, `:interrupt()`, `:set_model(m)`,
  `:set_mode(m)`, `:status()`, `:history()`, `:agents()`, `:todos()`;
  `ctx.notify(text, level?)` shows a line in the chat;
  `ctx.status(text_or_spans, style?)` sets this script's segment on the
  right of the status line (in order of their script's file name);
  `ctx.panel(key, title, lines)` shows a block above the input;
  `ctx.pick(title, options, fn(index, ctx))` asks the user to pick;
  `ctx.action(name, arg?)` runs `resume`, `help`, `quit`, `clear_screen`
  or `open_agent`.
- `h7.theme(name, colors)` sets the palette; `h7.key(key, description,
  fn(ctx), {after_ms})` binds a key (`idle` fires after a quiet spell);
  `ctx.screen(...)` and `ctx.popup(...)` show a full-window view or a box
  that takes keys; `ctx.label(id, text)` names a transcript item;
  `h7.config(key)` reads `config.toml`; `h7.sessions()` lists sessions.
- `h7.require(name)` gives another script's module (what its file
  returns), loading it first: `local motion = h7.require("motion")`.
- Things that move are declared, not drawn frame by frame: a span's `anim`
  (`motion.span("⠋", "agent", "spinner")`, a pulse, a sweep, a fade) and a
  screen's or popup's `transition` (`motion.transition("dissolve",
  "generation")`). The TUI runs them on its own frame clock.
  The spec (`docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md`)
  has the details.

### Default plugins

H7's own look is made of plugins in `crates/h7-server/src/plugins`. They
ship inside `h7-server`, which installs them on first run into
`%USERPROFILE%\.h7\scripts\<name>\` as ordinary plugins you can edit or
remove:

- `motion.luau`: how H7 moves: timing tokens (`fast`, `normal`, `slow`,
  ...), easings, spinner styles and named animations, for the TUI and for
  the other plugins (`h7.require("motion")`).
- `themes.luau`: the ember palette.
- `status.luau`: the status line's right side: the model, how full the
  context is, the cost, `2/5 tasks` and the subagents by state.
- `agents.luau`: `ctrl+b` opens the subagents dashboard, `ctrl+t` the todo
  list.
- `thinking.luau`: a few words about each thinking block. `thinking.summary`
  in `config.toml` is `"visible"` (default: the first words of the visible
  text), `"model"` (not yet: it does what `visible` does) or `"off"`.
- `saver.luau`: the Game of Life screensaver after five idle minutes; the TUI
  dissolves each generation into the next.

To change one, edit its `init.luau` there. H7 never overwrites your
edits: when a new H7 ships a default differently, it updates only the
ones you have not changed. `h7 plugin remove saver` removes one for good;
H7 does not bring it back. `h7 plugin reset-defaults [name...]` brings
removed or outdated defaults back, and with `--force` replaces your
edits too. To turn one off without removing it:

```toml
# %USERPROFILE%\.h7\config.toml
[plugins]
disabled = ["saver"]
```

`status`, `agents`, `thinking` and `saver` need `motion`: with it turned
off they say so in the chat and stay off. To keep everything still:

```toml
[motion]
reduced = true
```

### Installing plugins

More plugins are in the registry, `registry\` in this repo. Install them
from the shell or from inside H7; both run the same Python install
handler, so they need Python 3.9 or later (`py -3`, `python3` or `python`
on the `PATH`; H7 says so if there is none):

```
h7 plugin search [text]           list the registry's plugins
h7 plugin info celebrate          a plugin's details
h7 plugin install celebrate       install it and what it needs
h7 plugin update [name...]        update installed plugins
h7 plugin remove celebrate        remove it
h7 plugin list                    what is installed
h7 plugin reset-defaults [name]   bring the default plugins back (no Python needed)
```

Inside H7 it is `/plugin install celebrate` and so on; the output shows
in the chat and the plugins reload. The handler checks each plugin's
content hash against the registry's index, installs what it needs first,
and records what it installed in `%USERPROFILE%\.h7\scripts\lock.json`.
It will not replace or remove a plugin whose files you changed, or one
it did not install, without `--force`, and it will not remove one
another plugin needs.

The registry is read from GitHub, `registry/` of `hkfe/h7` at `master`.
To read another branch or a local copy:

```toml
[plugins]
registry_ref = "preview-iteration02"   # or --ref, or H7_REGISTRY_REF
# registry = 'C:\src\h7\registry'     # or --registry, or H7_REGISTRY
```

### Publishing a plugin

Plugins are added and changed by pull request to this repo:

1. Add `registry\<name>\` with `init.luau`, any other files, and a
   `plugin.toml`:

   ```toml
   name = "celebrate"          # the folder's name: a-z, 0-9 and -
   version = "0.1.0"           # raise it with every change
   description = "/celebrate <what>: a small popup that sparkles"
   author = "you"
   requires = ["motion", "sparkle"]   # registry or default plugins
   min_h7 = "0.2.0"            # the oldest H7 it works with
   ```

2. Run `python scripts\registry.py build` (Python 3.11 or later) to update
   `registry\index.json`, and commit it with the plugin.
3. Check it: `python scripts\registry.py check` (the index is up to date,
   names are unique and are not a default's, dependencies resolve without
   cycles) and `cargo test -p h7-server --test registry` (every Luau file
   loads next to the defaults, and its commands run). CI runs both.

`registry\sparkle` (a module for other plugins) and `registry\celebrate`
(a command that uses it) are small examples.

## Layout

```
crates/
  h7-protocol/   messages between the TUI and the server, framing, the pipe
                 name; generates tui/src/protocol.ts
  h7-server/     the server: listener, connections, sessions, scripts,
                 builtin.luau (H7's own commands), plugins/ (the
                 defaults), seed.rs (installs them), pkg.rs (/plugin)
  h7-core/       sessions and the core API
  h7-claude/     drives the `claude` CLI in stream-json mode
  h7-history/    reads Claude Code's files: chats, transcripts, commands
  h7-lua/        the Luau runtime for scripts
  fake-claude/   a stand-in for `claude` in tests
tui/             the terminal UI (Bun, OpenTUI, Solid)
registry/        plugins to install: <name>/ and index.json
tools/h7pkg/     the plugin install handler (Python, standard library)
scripts/build    builds both into dist/ (scripts\build.cmd from cmd.exe)
scripts/registry.py  builds and checks registry/index.json
docs/            design specs and plans
```

## Check

```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cd tui
npm ci
node_modules\.bin\tsc --noEmit -p .
node_modules\.bin\bun test
cd ..
python scripts\registry.py check
python -m unittest discover -s tools
```

Tests never run the real `claude`: they use `fake-claude`, which replays
the recorded output in `crates/h7-claude/tests/fixtures`. Run the Rust
tests with `--workspace` so that binary is built. The TUI's end-to-end
test runs against the real server when `H7_SERVER` names a built
`h7-server` with `fake-claude` next to it:

```
cargo build -p h7-server -p fake-claude
set H7_SERVER=%CD%\target\debug\h7-server.exe
cd tui
node_modules\.bin\bun test
```
