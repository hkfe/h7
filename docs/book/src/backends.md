# Backends

A backend is a translator between one agent CLI and H7's shared language of
events and commands. Nothing else in H7 knows which agent is running, which
is why the window, the plain commands and plugins work the same with both.

| | Claude Code (`claude`) | Codex (`codex`) |
|---|---|---|
| Needs | `claude` on `PATH`, signed in | `codex` 0.162.0 or newer, `codex login` |
| Default | yes | `--backend codex` |
| Approvals | every Claude Code permission prompt | command and file-change approvals |
| Plugin tools | `mcp__h7__<name>` | `h7.<name>` |
| Tool kinds | per tool (`Read` is `read`, `Bash` is `shell`, ...) | every command is `shell` |
| Cost in status line | tokens and cost | tokens only (Codex reports no cost) |
| Interrupt | yes | yes; pending approvals are cancelled first |
| `/model`, `/permissions` | `sonnet`, `opus`, `haiku`; five modes | models Codex lists; `default`, `read-only`, `full-access` |
| Resume after a restart | `claude --resume` | `thread/resume` (persistent threads) |
| Live tool output | elapsed time only | command output as it prints |

## Claude Code

`--backend claude`, the default. H7 runs the `claude` CLI found on the
server's `PATH`.

- **Approvals.** Every permission prompt Claude Code would show in a terminal
  becomes an H7 approval, for example
  `[approval <id>] Write {"content":"hi","file_path":".../probe.txt"}`. By
  default Claude Code asks before editing files or running commands; reads
  in the working directory need no answer. A denial reaches Claude as
  "denied by user".
- **Permission modes.** `--permission-mode` is passed to Claude Code:
  `default`, `acceptEdits`, `plan`, `auto`, `bypassPermissions`, `dontAsk`.
  `bypassPermissions` and `dontAsk` never ask, so no approval appears;
  `auto` lets the CLI decide. See
  [Permissions and modes](permissions.md).
- **Tool kinds.** `Read`, `Glob`, `LS` are `read`; `Edit`, `Write`,
  `MultiEdit`, `NotebookEdit` are `edit`; `Bash` is `shell`; `Grep` is
  `search`; `WebFetch`, `WebSearch` are `web`; plugin tools are `plugin`;
  anything else is `other`.
- **Plugin tools** reach Claude Code through the MCP configuration H7 passes
  it (`--mcp-config`). Claude Code's own permission prompt for the tool is
  the approval.
- **Resume.** A suspended session comes back with `claude --resume` on the
  same conversation (see [Resume](resume.md)).
- **Live events.** H7 runs Claude Code with `--include-partial-messages`, so
  reasoning and text stream; a tool's output arrives only when it ends (see
  [Live tool output and reasoning](live.md)).

## Codex

`--backend codex`. H7 drives `codex app-server`.

- **Needs** the Codex CLI 0.162.0 or newer, signed in with `codex login`. An
  older version is refused with a message naming it. When two versions are
  installed, the first `codex` on `PATH` is used; put the newer one first, or
  set `H7_CODEX_BIN`.
- **Permission modes:**

  | `--permission-mode` | Codex approval policy | Codex sandbox |
  |---|---|---|
  | none, `default`, `acceptEdits` | `on-request` | `workspace-write` |
  | `read-only`, `plan` | `untrusted` | `read-only` |
  | `full-access`, `bypassPermissions` | `never` | `danger-full-access` |

  Any other value is refused.
- **Switching model and mode.** `/permissions` takes `default`, `read-only` or
  `full-access` (the rows above; the Claude names are accepted when a
  session is created only). `/model` takes a model Codex lists: H7 asks
  Codex for its visible models when a Codex session opens its thread and
  the server has no list yet, then keeps the list. H7 guesses no model
  name: until Codex has answered, or if it gives none, `/model <name>` says
  Codex cannot switch models (a failed list is asked again by the next
  session). A switch is sent with the next turn: no restart, and a turn
  already running is not affected. Tab completes the same names.
- **Only you pick `full-access` or `default`**, with `--permission-mode` or
  `/permissions`. A plugin asking for either (`h7.sessions.create`,
  `ctx.set_mode`) is refused with `permission_denied`, whatever its grants,
  unless you granted it the mode (`allow_modes`, see
  [Configuration](configuration.md#granting-a-plugin-a-mode-that-never-asks));
  `read-only` stays open to plugins.
- **Approvals.** Codex's command and file-change approvals appear as H7
  approvals. Denying lets the turn go on: Codex is told the command was
  declined. Any other Codex prompt (from another MCP server, say) is refused
  automatically and H7 shows a notice.
- **Tool kinds.** Every command Codex runs is kind `shell`, even one Codex
  itself parses as a read or a search (its own classification stays in the
  tool input as `commandActions`). File changes are `edit`, web searches
  `web`, calls to Codex's own MCP servers `other`. A plugin that approves
  `read` kinds therefore does not approve a Codex command.
- **Plugin tools** are given to Codex as the MCP server `h7`. Codex runs MCP
  tool calls outside its sandbox, so H7 asks for approval of every plugin
  tool call itself, in every permission mode, `full-access` included. You are
  asked once. H7 gives Codex a tool timeout of 1900 s for this server, room
  for an AgentTunnel ask of up to 30 minutes.
- **Your Codex configuration applies**, including the MCP servers it lists.
  Tool calls of those servers are not confined by the Codex sandbox.
- **Threads are persistent**: Codex keeps each conversation in its own home,
  and a suspended session comes back with `thread/resume` (see
  [Resume](resume.md)). `[backends.codex] ephemeral = true` in `config.toml`
  restores ephemeral threads, which cannot be resumed. The resume path has
  not been checked against a recording of a real Codex yet.
- **Live events.** Command output streams under the running call, and
  reasoning and its summaries stream (see
  [Live tool output and reasoning](live.md)).
- Codex warnings (configuration warnings, MCP servers that fail to start,
  retried errors) show as notices.
- Closing a Codex session can take up to 10 s: H7 closes Codex's input and
  waits for it to exit before ending its process tree.
- On Windows, a failed command with `setup refresh had errors` is a problem
  of the Codex sandbox on that machine, fixed in Codex rather than in H7.

## Switching model and mode

Each backend declares the models and permission modes a session can switch
to. In the window, `/model` and `/permissions` without a name open a picker,
and `/model <name>` or `/permissions <name>` switches; Shift+Tab steps through
the modes, skipping bypass. Plugins can switch the model (`ctx.set_model`),
and the mode only to one that asks, unless you granted them more.

| Backend | Models | Modes |
|---|---|---|
| Claude Code | `sonnet`, `opus`, `haiku` | `default`, `acceptEdits`, `plan`, `auto`, `bypassPermissions` |
| Codex | the visible models Codex lists | `default`, `read-only`, `full-access` |

With Claude Code, H7 sends the switch to the running CLI (its `set_model`
and `set_permission_mode` control requests): the session is not restarted.
With Codex, the new model and policy go with the next turn; see
[Codex](#codex).
