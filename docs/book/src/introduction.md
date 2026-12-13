# Introduction

H7 is a coding-agent CLI written in Rust. It does not talk to model APIs
itself. It drives the agent CLIs you already use, **Claude Code** and
**Codex**, and puts one server and one interface on top of them.

- **One server, many windows.** One H7 server runs per machine. It owns every
  session and every agent process. The `h7` command is a thin client: the
  full-screen window and the plain commands (`h7 run`, `h7 send`, ...) all
  talk to the same server over a local socket.
- **Sessions outlive windows.** Close the window, open another one in a
  second terminal, and the session is still there, mid-turn if it was. Any
  number of windows can watch the same session at once.
- **One interface for two agents.** Claude Code and Codex speak one shared
  language inside H7: the same transcript, the same tool kinds (`read`,
  `edit`, `shell`, `search`, `web`, `plugin`), the same approvals.
- **Approvals you control.** When an agent asks before it acts, the request
  reaches every attached window. Any of them can answer; the first answer
  wins. Typing never answers by accident.
- **Luau plugins, sandboxed.** You can extend H7 with plugins written in
  Luau: hooks on events, slash commands, tools for the agent, status line
  segments. Each plugin runs in its own sandbox with time and memory limits.
  H7 ships no plugins and installs none; first-party plugins are optional
  installs from the default registry.
- **Cross-platform.** One `h7` binary for Windows, Linux and macOS.

```text
   h7 window        h7 window        h7 run / send / attach
        \               |               /
         └──── local socket, JSON-RPC ─┘
                        |
                   h7 server ── sessions, history, approvals, plugins
                    /        \
            claude CLI     codex app-server
```

## Status

H7 is pre-release. The core works today: the server, the window, the plain
commands, approvals, the Claude Code and Codex backends with `/model` and
`/permissions`, plugin settings in `config.toml`, an optional `profile/` folder for the
files you share between machines, and the plugin API described in
[Plugins](plugins/index.md), with permissions you approve.

Pages mark what is designed but not merged yet as **Coming in v0**. That
includes the profile and registry commands, and the redesigned window. Treat
those sections as a preview of the first release, not as behaviour you can
rely on today.

## Where to go next

- [Install](install.md) H7 and the agent CLIs it drives.
- [Quick start](quick-start.md): your first session in two minutes.
- [Using the window](window.md): keys, approvals, the session switcher.
- [CLI reference](cli.md): every command and flag.
