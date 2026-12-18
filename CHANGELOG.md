# Changelog

All notable changes to H7 are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-18

Iteration 02: a new start. H7 is now a full-screen terminal app for Claude
Code, with a Rust server, a TypeScript window and Luau plugins. Iteration 01
(version 0.1.0, a Rust window for Claude Code and Codex) was never
released; its code stays in the git history only.

### Added

- **Server and windows.** One `h7-server` per machine (per H7 home) runs
  every chat. The `h7` window is a client: it starts the server when needed,
  and any number of windows can be open, on the same chat or on different
  ones. Closing a window does not stop its chat, and approvals wait for the
  next window. A window that loses the server reconnects and reopens its
  chat. Chats nobody has open go to sleep after 30 minutes and resume with
  `claude --resume` when used, also after a server restart. `h7 stop` stops
  the server.
- **Claude Code's own chats.** H7 keeps no copy of your chats: it lists
  Claude Code's sessions, so any Claude Code chat can be resumed in H7 and
  the other way round. Your settings, `CLAUDE.md`, MCP servers, slash
  commands and skills apply. Ctrl+R opens the chat list; the home screen
  shows this folder's recent chats. Chats can be renamed and pinned, and are
  named from what they are about.
- **The conversation.** Streaming answers, Markdown with tables, one line
  per tool call, batches folded by kind, inline diffs and short thinking
  summaries. Pasted images become chips, dropped files go in as `@path`,
  and `@` completes paths. `/model` (with effort) and `/mode` change only
  once Claude confirms.
- **Approvals and questions.** A card takes the input's place: allow, allow
  and don't ask again for the session, deny, or edit the input first.
  Answer keys are ignored for one second after a card appears. An approval
  is answered once, in every window. Claude's questions use the same card.
  The status line counts other chats that wait for you, and Ctrl+N opens
  the one that has waited longest.
- **Subagents and todos.** The status line counts agents by state. Ctrl+B
  opens a dashboard of every agent with its tool calls, tokens and
  transcript; you can switch into one. Ctrl+T shows the todo lists.
  Subagents ask for approval in the main chat.
- **Plugins.** Luau scripts run by the server, each in its own sandbox with
  time budgets; one that keeps failing is turned off. They add commands,
  keys, screens, popups, status segments and event hooks, and animate on a
  shared frame clock. Plugins that ask a model, run programs, start
  background agents, show Discord presence or turn approvals off must say
  so, and H7 asks you once. A folder's own plugins load only after you
  trust the folder.
- **Eleven default plugins** make up H7's own look: `motion`, `themes`,
  `status`, `agents`, `thinking`, `git`, `chats`, `models`, `working`,
  `saver` and `autotitle`. You can edit, turn off or remove each one.
- **The plugin registry** in `plugin-registry/`, checked against content
  hashes, with `h7 plugin` and `/plugin` to search, install, update and
  remove (needs Python). Optional plugins include `discord` (Rich Presence)
  and `dispatch` (`/dispatch` files an issue from your report and has a
  local agent open a pull request).
- **Install and update from source:** `install.py` builds H7 into
  `~/.h7/versions/`, and `h7 update` fetches, builds and switches to the new
  version, with `--rollback`.
- **Builds and releases:** `scripts/build` puts `h7` and `h7-server` in
  `dist/`. CI tests Rust, the TUI, the end-to-end path and the Python tools
  on Windows and Linux, and builds release archives for Windows, Linux and
  macOS (Apple Silicon and Intel).
- MIT licence.

### Known limits

- Claude Code is the only backend.
- "Don't ask again" lasts while the chat is live; it is not saved to Claude
  Code's settings.
- A `claude` still running outside H7 is not shown as live, and resuming its
  chat in H7 at the same time splits it.
