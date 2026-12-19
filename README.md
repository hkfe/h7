# H7

A full-screen terminal app for Claude Code. It runs the real `claude` CLI
underneath, so your Claude Code setup, chats, commands and skills work as
they are, and it adds a server that keeps chats alive, a list of every
thread on it and Luau plugins.

![A chat in H7: a fix with tool calls and inline diffs](docs/images/chat.svg)

| | |
|---|---|
| ![The home screen: recent chats in this folder](docs/images/home.svg) | ![A subagent asks to run a command; the box takes the input's place](docs/images/approval.svg) |
| Home: this folder's recent chats | An approval, here from a subagent |
| ![The agents dashboard: every subagent with its state, tokens and transcript](docs/images/agents.svg) | ![The screensaver: the Game of Life in braille dots](docs/images/screensaver.svg) |
| `ctrl+b`: the agents dashboard | The screensaver, after five idle minutes |

These are real frames of the TUI against a made-up session, drawn by
[`clients/tui/scripts/render-readme-images.tsx`](clients/tui/scripts/render-readme-images.tsx).

H7 is a preview (iteration 02). See [Status](#status).

## What it does differently

- **Chats outlive the window.** `h7` is a thin client. One `h7-server` per
  machine owns every chat: close the terminal and the turn keeps going;
  open the chat again, from any number of windows at once, and you see it
  live. Every window knows every thread: the status line shows
  `◆ 2 need you` when threads no window shows wait for an approval or a
  question (one whose window closed mid-approval, say); ctrl+n opens the
  one that has waited longest.
  A chat nobody has open and that is not running sleeps after 30
  minutes and resumes (`claude --resume`) when opened.
- **Nothing to migrate.** H7 keeps no copy of your chats. It lists Claude
  Code's own sessions, so `h7 --resume` opens any Claude Code chat and
  Claude Code's `/resume` sees H7's. Because the real CLI runs underneath,
  your settings, `CLAUDE.md`, MCP servers, slash commands and skills
  apply; the `/` menu lists your commands and skills next to H7's.
  H7 runs Claude non-interactively (`-p`), which skips Claude Code's own
  "Do you trust this folder?" check, so H7 asks instead: a folder with its
  own `.claude/settings.json`, `.claude/settings.local.json` or `.mcp.json`
  (hooks, permissions, MCP servers) runs Claude with only your user
  settings and no MCP servers (`--setting-sources user
  --strict-mcp-config`) until you trust it.
- **Every thread, and what it waits on.** `ctrl+b` lists every thread on
  the server: this window's, other windows', resumed and dormant ones, and
  background ones such as `/dispatch`'s. The ones that need you (waiting
  on an answer with no window on them) come first, with what they ask;
  each thread's subagents sit under it. Enter takes the window there, or
  into a subagent's transcript, full-screen and read-only; Esc comes back
  to the list. The status line says `◆ 2 need you  ctrl+b`, and the list
  opens on the first of them. An agent's approval or question shows in
  the main chat, labelled with the agent. `ctrl+t` shows the plan, each
  agent under the todo it took.
- **Plugins for the parts you look at.** Plugins are Luau scripts run by
  the server. They add commands, hear events, bind keys, and show status
  segments, panels, popups and full-window screens. H7's own palette,
  status line, threads list, thinking summaries, chat titles,
  screensaver and animation timings are plugins you can edit, turn off or replace. More
  come from a registry in this repo.
- **Animation on a frame clock.** Spinners, fades and transitions are
  declared by plugins and run by the TUI at up to 60 frames a second, only
  while something moves; idle, it draws nothing. `[motion] reduced = true`
  turns movement off.

### Compared with Claude Code and Codex CLI

|  | H7 | Claude Code | Codex CLI |
|---|---|---|---|
| Runs the agent | the `claude` CLI, underneath | itself | itself |
| Models | Claude, through Claude Code | Claude | OpenAI's by default |
| Written in | Rust (server), TypeScript (TUI) | TypeScript | Rust |
| Source | public, this repo | not open source | open source, Apache-2.0 |
| Chats stored in | Claude Code's session files | `~/.claude/projects` | `~/.codex/sessions` |

H7 does not replace Claude Code: it needs it installed and signed in, and
everything Claude does goes through it.

## Install

Linux and macOS:

```
curl -fsSL https://h7.dev/install.sh | sh
```

Windows (PowerShell):

```
irm https://h7.dev/install.ps1 | iex
```

The script asks for the latest release or a build from source, and for
the folder (`~/.h7`). For a release it downloads the archive for your
machine and `SHA256SUMS`, refuses an archive whose SHA-256 does not
match, installs it as `h7 update` would and offers to put `~/.h7/bin` on
your PATH; from source it runs `install.py` (below). It needs Python 3.9
or newer either way. To ask nothing: `sh -s -- --yes` (options:
`--version X`, `--dir PATH`, `--from-source`, `--no-path`; `--help` lists
them), or on Windows
`& ([scriptblock]::Create((irm https://h7.dev/install.ps1))) -Yes`
(`-Version`, `-Dir`, `-FromSource`, `-NoPath`). With no terminal to ask
on, it takes the defaults. The scripts are in
[`packaging/install/`](packaging/install/).

Or with a package manager (see [docs/packages.md](docs/packages.md)):

| Where | Command |
| --- | --- |
| Homebrew (macOS, Linux) | `brew tap hkfe/h7 https://github.com/hkfe/h7`, then `brew install hkfe/h7/h7` |
| Scoop (Windows) | `scoop install https://raw.githubusercontent.com/hkfe/h7/staging/packaging/scoop/h7.json` |
| winget (Windows) | `winget install hkfe.H7` (once [its first manifest](https://github.com/microsoft/winget-pkgs/pull/511578) is merged) |
| Debian, Ubuntu | the `.deb` from the [release](https://github.com/hkfe/h7/releases/latest): `sudo apt install ./h7_<version>_amd64.deb` |
| Docker (server only) | `docker pull ghcr.io/hkfe/h7-server` (see [docs/docker.md](docs/docker.md)) |

`h7 update` on such an install names the package manager's own update
command.

Prebuilt archives for Windows (x86-64, Arm64), Linux (x86-64, Arm64,
glibc 2.28 and newer) and macOS (Apple silicon and Intel) are on the
[Releases](https://github.com/hkfe/h7/releases) page: unpack one and run
`h7` from it (see [From a release](#from-a-release)). To build it
yourself, `install.py` builds H7 from a clone and installs it. You need:

- git, and Python 3.9 or newer (for `install.py`, `h7 update` and
  installing plugins from the registry);
- Rust 1.95 or newer;
- Node.js with npm (the TUI's Bun comes from npm);
- Claude Code (`claude`) on the `PATH`, or set in `config.toml`.

Windows, from `cmd.exe`:

```
git clone -b staging https://github.com/hkfe/h7.git
cd h7
python install.py
```

Linux, macOS or Git Bash: the same, with `python3 install.py`.

It builds with `scripts/build` into `~/.h7/versions/<version>-<commit>/`
(`%USERPROFILE%\.h7\versions\...`; `H7_HOME` or `--home` for another
home), points `~/.h7/bin` at it and records the install in
`~/.h7/install.json`. On Windows `bin` holds `h7.cmd` and
`h7-server.cmd`, with `h7` and `h7-server` sh launchers next to them for
Git Bash, and install.py asks before adding `bin` to your user
`PATH` (`--yes` adds it without asking, `--no-path` leaves it alone); open
a new terminal afterwards. Elsewhere it prints the line to add to your
shell's startup file. A home given with `--home` is written into the
launchers in `bin` as `H7_HOME` (unless `H7_HOME` is set), so `h7`,
`h7-server` and `h7 update` use it. Running install.py again for the
version already in use only rewrites `bin` and the PATH: the server keeps
running. `--clone <path>` builds another clone; `install.py`
on its own clones h7 into `~/.h7/src` first, and when run again
fast-forwards that clone (refusing, as `h7 update` does, uncommitted
changes or unpushed commits; `--branch` must name the branch it is on).
Stop a running H7 (`h7 stop`) before installing over it.

### From a release

Unpack `h7-<version>-<target>.zip` (Windows) or `.tar.gz` anywhere and run
`h7` from that folder. It needs Python 3.9 or newer only for `h7 update`
and for installing plugins from the registry. The first `h7 update`
moves H7 into `~/.h7` (below): run it from the unpacked folder, then use
`~/.h7/bin` from then on.

```
h7 update --check    is there a newer release?
h7 update --path     install it into ~/.h7 and put ~/.h7/bin on your PATH
```

### Update

```
h7 update            update, stop the server and restart into the new version
h7 update --check    only say whether there is an update
h7 update --rollback go back to the previous version
h7 update --pre      (release installs) take pre-releases (-rc) too
h7 update --path     (release installs) put ~/.h7/bin on your PATH
h7 update --channel nightly   (release installs) follow the nightly build of staging
h7 update --pr 123   (release installs) try pull request 123's preview build
h7 update --channel stable    back to the releases (from nightly or a preview)
```

**Channels.** `--channel` picks what `h7 update` follows from then on
(it is remembered): `stable` (releases, the default), `pre` (releases
and `-rc` pre-releases, the same as `--pre`) or `nightly`, the rolling
GitHub release `nightly` that is built from `staging` every night
(versions such as `0.4.0-nightly.202612190317`; a stable release newer
than it wins). `--pr N` installs the preview build of pull request N,
which exists while the pull request is open and labelled `preview`
(the rolling release `preview-pr-N`), and follows its new pushes.
Every build is checked against its release's `SHA256SUMS`. Asking for
another channel switches to its newest build even when that is older,
so `h7 update --channel stable` is the way back; `h7 update --rollback`
also returns to the version before.

**Installed from a release.** `h7 update` asks GitHub's Releases API
(no sign-in; it allows 60 requests an hour per address, and says so
when they are used up) for the newest release, skipping pre-releases
unless `--pre` is given (it is remembered). It downloads that release's
archive for your platform and `SHA256SUMS`, refuses an archive whose
SHA-256 does not match, unpacks it into `~/.h7/versions/<version>/`, then
stops the server (`h7 stop`) and switches `~/.h7/bin` to it, as for a
clone. `install.json` records `"mode": "release"`. The first time, from
an unpacked archive, it also copies that folder into
`~/.h7/versions/<old version>/` so `--rollback` can go back to it; the
unpacked folder itself is never changed (on Windows its running `h7.exe`
is locked anyway). Put `~/.h7/bin` on your PATH in its place (`--path`
does it as install.py does: in your user PATH on Windows, a line to add
to your shell's startup file elsewhere), then delete the unpacked folder.
On other platforms there is no release build: use `install.py`.

**Installed with install.py.**

`h7 update` follows the branch the clone was on at install, and refuses
when the clone has been switched to another (run `install.py` again to
follow that one). It refuses, and changes nothing, when the clone has
uncommitted changes (new files in the folders the build reads count) or
commits the remote does not have: it never resets, stashes or forces,
and only fast-forwards. It says so when that branch is gone from the
remote, or was rewritten there. `install.py` builds uncommitted changes
too, under a version name of their own (`...-dirty-<tag>`), so
`h7 update` never takes that build for the commit's. It builds the new
version next to the running one, then stops the server (`h7 stop`; close
open H7 windows first, or they start the old server again) and switches
`bin` over. The new server installs or refreshes the default plugins.
The current and the previous version are kept; older ones are deleted.

### Building by hand

`scripts\build.cmd` (Windows) or `scripts/build` puts `h7` and
`h7-server` (`h7.exe` and `h7-server.exe` on Windows) into `dist/`, with
the plugin install handler in `dist/h7pkg/` and the updater in
`dist/h7up/` (`H7_DIST` picks another folder). `h7` finds `h7-server`
next to itself, or at `H7_SERVER`. Run it from there, or put `dist` on
your `PATH`. `h7 update` run from there treats the folder like an
unpacked release: it installs the latest release into `~/.h7`.

### Working on H7

`h7 dev` (or, in a checkout, `scripts\dev.cmd` or `scripts/dev`) runs
your checkout's H7 next to the installed one, in a home of its own
(`~/.h7-dev`). It builds the server with `-j 2` into `target/dev`, starts
it hidden, and opens the TUI from the sources:

- saving a TUI file restarts the window, back on the chat it was on (the
  dev home's `dev-window.json` notes it per folder; a real window never
  reads it);
- saving a default plugin in `plugin-registry/` reloads that plugin;
- saving the server or the protocol rebuilds the server, and restarts it
  once no turn runs.

`h7 dev status`, `h7 dev logs -f` and `h7 dev stop` look after the dev
server; `--name b` gives you a second dev home. The first run copies your
`config.toml` and `trusted.json`; nothing is written to `~/.h7`. The dev
window never looks like the real one: its top line shows a `dev
<branch>@<commit>` badge and its tab says `h7 dev`.

## Run

In the folder you want to work in:

```
h7                 a new chat in this folder
h7 --continue      the newest chat in this folder
h7 --resume        pick a chat (Claude Code's and H7's alike)
h7 --resume <id>   continue that chat
h7 stop            stop the server
h7 update          update H7 (see Install)
h7 bug             write a bug report to a file (see below)
h7 debug           watch what the server does, live (see below)
```

The first `h7` starts `h7-server`; it keeps running after windows close
until `h7 stop`. Open windows ride out a restart or crash: they reconnect
(starting the server again if needed) and reopen their chats, and the new
server
lists every thread that had a chat again, starting each one's `claude`
only when it is used. After `h7 stop` open windows do not start it again:
they wait (for an upgraded server, say) and reconnect once one runs. A
thread left with no window for 30 minutes goes dormant the same way: its
`claude` stops, it stays listed, and it resumes when used; only closing it
forgets it.

H7 keeps its data in `~/.h7` (`%USERPROFILE%\.h7` on Windows), or in
`H7_HOME`: `config.toml`, `chats.json` (names and pins), `threads.json`
(the threads to hold again after a restart), `server.lock` (held by the
running server), `server.log` and
`scripts/` (your scripts and plugins). Each H7 home has its own server, so
a second home is a second, separate H7:

```
set H7_HOME=%USERPROFILE%\.h7-test      (cmd.exe)
export H7_HOME=~/.h7-test               (bash)
```

```toml
# config.toml
claude = 'C:\path\to\claude.exe'   # default: claude on the PATH
model = "sonnet"                    # model for new chats
permission_mode = "default"         # or acceptEdits, plan, auto
effort = "high"                     # low, medium, high, xhigh or max

[plugins]
disabled = ["saver"]                # plugins to leave off

[approvals]
allow = ["Bash(cargo test)", "WebFetch(docs.rs)", "Edit(src)"]  # never asked

[motion]
reduced = true                      # no movement

[thinking]
summary = "visible"                 # or "model" (Haiku writes it), "off"

[autotitle]
every = 6                           # turns between topic checks
model = "haiku"                     # the model that names chats
```

### Bug reports

When `h7-server` panics it leaves a record in `crashes/` in the H7 home
(only you can read it; the newest 20 are kept), and a server that ended
without a clean stop is noted at the next start. `h7 bug` turns the newest
into a report you can read and share:

```
h7 bug                 write a report; say where, how big, and what was redacted
h7 bug --list          the crashes on file
h7 bug --crash <id>    that crash instead of the newest
h7 bug --with-log      add the last 300 lines of server.log
h7 bug --out <file>    write it there (default: bug-reports/ in the H7 home)
h7 bug --issue         then, if you say yes, file it as a public issue with gh
```

The report holds versions, the crash (message, place, backtrace), your
plugins' names and versions, and the names of the keys your
`config.toml` sets, never their values; never chats, titles or tool
arguments. Every section is scrubbed first (tokens, keys, emails, your
user name and home folder); if that fails, nothing is written. Nothing is
sent anywhere: read it, then attach it to an issue if you like.
`--issue` asks first, in a terminal only, and files that exact file with
`gh issue create`; without `gh` it gives you the address to paste it.

### Watching the server

`h7 debug` shows what the running server does, one line each: every
message each window sends and gets, windows coming and going, and
`server.log` lines. It only watches; it never starts a server and cannot
change a chat.

```
h7 debug                          everything, live (Ctrl+C stops)
h7 debug --session <id>           one thread
h7 debug --conn 3 --kind wire     one window's messages
h7 debug --type "session.*"       messages of a type (a glob)
h7 debug --grep approval          lines whose message holds a word
h7 debug --kind claude            what H7 writes to Claude and what Claude prints
h7 debug --kind plugin            each plugin event, command and timer, with its time
h7 debug --out trace.jsonl        also record to a file, one JSON line each
h7 debug --redact                 keep only the type and ids of what you typed
h7 debug view trace.jsonl         read a recording, with the same filters
h7 debug stats trace.jsonl        per request type: count, p50/p95/max time, errors; unanswered requests;
                                  and, recorded with --kind plugin, each plugin's entries and time
h7 debug chrome trace.jsonl --out trace.json
                                  a timeline for ui.perfetto.dev: each request from send to reply
h7 debug clients                  the windows and tools on the server
h7 debug state                    the server and its clients, as JSON
```

The server cuts each message to 32 KiB and replaces secrets (keys,
tokens, proofs) and image data before `h7 debug` sees them. What you
typed and what Claude said are shown, and marked `sensitive` in a
recording: read a recording, or record with `--redact`, before you share
it.

A plugin that asks a model (`autotitle`, `thinking` with
`summary = "model"`) runs your own `claude` headless: no tools, at most
$0.05 and 60 seconds a call. A plugin you install asks you once before it
may, and your answer is kept under `[plugins.allowed]`.

`[approvals] allow` takes only rules "don't ask again" could have made:
a command and its subcommand (`Bash(cargo test)`), a file tool and a
folder, a WebFetch host, or a bare tool. A compound command, a wrapper
such as `bash -c` or `timeout`, an MCP tool, or a protected folder
(`.git`, `.h7`, `.claude`, `.ssh`) is refused with a notice and allows
nothing. Only the config.toml in H7's home counts, never a project's
`.h7`. Rules kept for a folder or for every thread are in `rules.json`
in H7's home; if it cannot be read, a copy is put aside as
`rules.json.bad-<time>`, it allows nothing, and H7 leaves it as it is.

### Keys

Enter sends, Shift+Enter (or Ctrl+J) makes a new line, Up and Down recall
what you sent, Esc stops the turn, Ctrl+C stops the turn, clears the input
or quits. Ctrl+R opens the chat list; on the home screen Up/Down and Enter
open a recent chat. PageUp/PageDown, Ctrl+Up/Down and the wheel scroll
(Ctrl+End goes back down); Ctrl+O or a click unfolds tools. Dragging
selects and copies chat text (Shift+drag uses the terminal's own
selection). `?` on an empty input lists the keys.

Ctrl+V (Alt+V on Windows) pastes the clipboard's image as an `[Image #1]`
chip; pasting or dropping an image file does the same, and any other file
goes in as `@path`. `@` completes paths in the folder. Backspace removes a
chip whole, and a message recalled with Up keeps its images.

When Claude asks to run a tool, a box takes the input's place: `1` (or
`y`) allows, `2` allows and stops asking for the rest of the session when
Claude offers it, the last option (or `n`, or Esc) says no and stops the
turn, so you can say what to do instead (for a subagent's request, no
stops nothing: the turn goes on); `e` edits the input first. Questions
use the same box: the options by number, `Other` to type your own
answer, Tab and Shift+Tab between questions, then a review.

`/` opens the command menu: H7's own (`/clear`, `/model <name>`,
`/mode <mode>`, `/resume`, `/rename <name>`, `/pin`, `/unpin`, `/plugin`,
`/help`, `/quit`, and `/version`, which shows H7's version, the system and
the chat's model, mode and state, for a bug report), your plugins', your
Claude commands and skills, and the CLI's own (such as `/compact`).
Anything H7 does not know goes to Claude as typed.

## Plugins

The server loads plugins from `~/.h7/scripts` and from `.h7/scripts` in a
chat's folder, and reloads them when a file changes. A folder's own
scripts came with the folder, so H7 asks once whether you trust it before
loading them (kept in `~/.h7/trusted.json`); the same question covers the
folder's own Claude settings and `.mcp.json`. A script error shows in the
chat; it never stops H7. A plugin's model call (`h7.complete`) never loads
a folder's Claude settings, trusted or not.

### The defaults

H7's own look and its everyday tools are seventeen plugins. They live in
[`plugin-registry/`](plugin-registry/) with every other plugin, marked
`default = true`; they ship inside `h7-server`, which installs them on
first run into `~/.h7/scripts/<name>/`, where you can edit or remove them:

| Plugin | What it does |
|---|---|
| `motion` | timing tokens, easings, spinners and named animations, for the TUI and the other plugins |
| `themes` | the ember palette |
| `status` | the status line's right side: model, context used, cost, `2/5 tasks`, agents by state |
| `agents` | `ctrl+b` the threads list, `ctrl+t` the plan |
| `thinking` | a few words about each thinking block |
| `git` | the folder's git branch at the top right |
| `chats` | `/clear`, `/resume`, `/rename`, `/pin`, `/unpin` |
| `models` | `/model` and `/mode`, with lists to choose from |
| `working` | playful words on the working line while Claude thinks |
| `saver` | the Game of Life screensaver after five idle minutes |
| `autotitle` | names each chat from what it is about (Haiku), after the first exchange and when the topic moves; a name you give is kept |
| `manager` | `/plugins`: every plugin with its state, version and load time, the registry's plugins and newer versions with their notes, what each costs (`tab`), what is wrong, a plugin's log (`enter`) and health (`h`); `d` turns one on or off, `s` opens its settings; `/plugins git` (or `/`) finds plugins by their words |
| `approvals` | deny and ask lists in `[plugins.approvals]`; they can only make the approval gate stricter, never looser |
| `fork` | `/fork [name]`: the thread as a new thread |
| `groups` | `/group by repo\|folder\|tag\|none` and `/tag`: group headings in the threads list |
| `notifications` | an OS notification when a thread needs you, finishes while you look elsewhere, or fails (private by default) |
| `search` | `/search <words>` across every Claude chat on this machine; `enter` opens the chat |

H7 never overwrites your edits: a new H7 updates only the defaults you
have not changed. `h7 plugin remove saver` removes one for good;
`h7 plugin reset-defaults [name...]` brings removed or outdated ones back
(`--force` replaces your edits too).

### The registry

More plugins live in [`plugin-registry/`](plugin-registry/) in this repo. Install them
from the shell or from inside H7; both run the same Python install
handler:

```
h7 plugin search [text]           list the registry's plugins ([default] marks H7's own)
h7 plugin info <name>             a plugin's details
h7 plugin install <name>          install it and what it needs
h7 plugin update [name...]        update installed plugins
h7 plugin remove <name>           remove it
h7 plugin list                    what is installed
h7 plugin reset-defaults [name]   bring the default plugins back (no Python needed)
```

Inside H7 it is `/plugin install <name>` and so on; the output shows in
the chat and the plugins reload. The handler checks each plugin against
the content hash in the registry's index, installs dependencies first,
and records what it installed in `~/.h7/scripts/lock.json`. It will not
replace or remove a plugin whose files you changed, or one it did not
install, without `--force`.

The registry is read from GitHub: `plugin-registry/` of `hkfe/h7` at the
branch your H7 was built from (`h7-server --registry-ref` prints it); when
GitHub has no registry at that branch (a local or deleted one), at
`master`, and the command says so.
To use another branch or a local copy, set `plugins.registry_ref` or
`plugins.registry` in `config.toml` (or pass `--ref` / `--registry`).

Plugins are published by pull request: see
[Publishing a plugin](CONTRIBUTING.md#publishing-a-plugin).

**Permissions:** a plugin that asks a model (`model`), shows your
activity on Discord (`presence`), runs programs (`run`, only those it
names) or starts Claude sessions in the background (`agents`) says so in
its first lines, and H7 asks you once before it may; your answer is kept
under `[plugins.allowed]`. `run` checks the program, not its arguments:
a plugin allowed to run `git`, `gh` or a shell can run any command as
you (`git -c alias.x='!...' x`, `gh api`).

**Reporting a problem:** `h7 plugin install dispatch`, then
`/dispatch <what went wrong>`. It writes an issue from your report and
scrubbed debug details (the chat's recent events as kinds and sizes
only, unless you set `events = "full"`), asks once
with only its title (there is no preview of the body: the issue is
public, so only send what may be), files it on `hkfe/h7` with your own
`gh` when you press Enter, and starts a background agent (`ctrl+b`)
that fixes it in a fresh git worktree and opens a pull request. See
[docs/dispatch.md](docs/dispatch.md).
Otherwise a plugin runs with the whole plugin API, so read one before you
install it, as you would any script.

### Discord

`h7 plugin install discord` shows what you do in H7 on your Discord
profile: the chat (or Idle), Working, Waiting for approval or Idle, the
time since the turn started, and the h7 logo. Titles and folders stay
hidden unless you turn them on under `[discord]` in `config.toml`.
[docs/discord.md](docs/discord.md) has the settings, and how to use your
own Discord app.

## Status

Early. Work happens on `staging`, the default branch; releases are
tagged on `master`, with downloads for Windows, Linux and macOS (x64 and
arm64), a server image and package recipes; see
[Releases](https://github.com/hkfe/h7/releases). A `nightly` pre-release
follows staging. Expect changes, including to the plugin API.

Works: chats through Claude Code with streaming, tools, diffs, approvals
and questions; resuming any Claude Code chat; the server, with several
windows on one chat; the threads list (every thread, their subagents,
switching in, their approvals in the main chat) and the plan; the `/` menu with Claude's commands and
skills; Luau plugins, the seventeen defaults, `/plugins`, and the registry with
`h7 plugin` and `/plugin`.

Missing:

- prebuilt downloads and an installer;
- backends other than Claude Code.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md): building, tests, pull requests,
and writing and publishing plugins. The design is in
[`docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md`](docs/superpowers/specs/2026-12-13-h7-architecture-v2-design.md).

## License

MIT. See [LICENSE](LICENSE).
