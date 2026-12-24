# Backends

A backend is the agent CLI a thread runs on. Claude Code is the default and always on: with no settings, every thread runs on Claude. You can opt in to an experimental backend for new interactive threads with [`default_backend`](#default_backend), or switch a window to another backend with `/backend`; everything else (plugin sessions, background agents, forks, stored Claude chats) stays on Claude.

| id | CLI | How H7 talks to it | Status |
|---|---|---|---|
| `claude` | Claude Code | `claude --print` stream JSON | The default; always on |
| `codex` | Codex CLI | `codex app-server` (JSON-RPC) | Experimental, off |
| `gemini` | Gemini CLI | Agent Client Protocol (`--experimental-acp` or `--acp`) | Experimental, off |
| `opencode` | OpenCode | Agent Client Protocol (`opencode acp`) | Experimental, off |
| any name | Any ACP agent | Agent Client Protocol | Experimental, off |

The experimental drivers are tested only against fixtures written from each CLI's documentation or schema, never against the real CLI. Treat them as unproven until a release says otherwise. `default_backend` accepts any enabled backend; Codex has the most work behind it, and its [limitations](#codex-limitations) are listed below.

## default_backend

The top-level `default_backend` key in `~/.h7/config.toml` picks the backend for new interactive threads. Put it before any table header.

```toml
default_backend = "codex"

[backends.codex]
enabled = true
```

- Unset, or `default_backend = "claude"`, means Claude Code. Claude is the default and stays the default.
- Another backend is used only if its table says `enabled = true` as well.
- A value H7 cannot use (a typo, an unknown id, a disabled or misconfigured backend, or a value that is not a string) leaves new threads on Claude Code. Each new thread shows a warning that names the setting to fix, and `server.log` says the same once.
- It applies to new threads only. An existing thread keeps its backend, including across restarts. Remove the key, or set it to `"claude"`, to go back.
- Plugin sessions, background agents (`agents.start`), forks of Claude threads and reopened Claude chats always run on Claude, whatever this says.

## Configure

In `~/.h7/config.toml`:

```toml
# A built-in backend takes only these two keys.
[backends.codex]
enabled = true
# program = 'C:\tools\codex.cmd'   # optional: a full path; leave it out to search PATH

# Any other ACP agent.
[backends.my-agent]
kind = "acp"
name = "My agent"
command = ["my-agent", "--acp"]
env = { MY_AGENT_LOG = "1" }
enabled = true
```

- Leave `program` out to find the CLI on your `PATH` (on Windows that finds npm's `codex.cmd`). Give it only as a full path: a bare name such as `"codex"` is used as it is and is not looked up as `codex.cmd`.
- `claude` cannot be turned off; `program` under `[backends.claude]` points H7 at another `claude`. H7 uses that `program`, else the top-level `claude = ...`, else `claude` on the `PATH`, and every Claude session (new, reopened, restored, forked, a plugin's) runs it. `[backends.claude]` is read again at each session open; the top-level `claude` only when the server starts.
- A table H7 cannot use is left out whole, and the reason goes to `server.log`: an unknown key, `kind` or `command` on a built-in backend, an empty program, or an id that is not letters, digits, `-` and `_`.
- The file is read each time a window asks, so a change needs no restart.

## Claude's models

`/model` on a Claude thread lists the models your `claude` says it offers. H7 asks when it starts one: the first line it sends is an `initialize` request, and it reads only the models from the answer. Until a chat has started, after H7 starts, `/model` shows H7's own list (`opus`, `sonnet` and `haiku`), and it keeps that list with a `claude` too old to answer. A model that is not listed can still be typed: `/model <name>`.

- The list is kept per `claude` program, not per folder: models a folder's own settings add or remove can show in another folder until a chat starts there.
- To not ask, set the environment variable `H7_CLAUDE_INITIALIZE=0` for H7's server. With `[hooks] enabled = true` the request is sent anyway: it registers the hooks.

## Switch backends

`/backend` lists the backends, the current one marked and each one that is off with its reason. `/backend codex` switches straight to Codex.

Switching opens a new thread on that backend in the same folder and shows it in the window. Between Claude Code and Codex it keeps the thread's permission mode (plan mode included, bypass not); Gemini, OpenCode and other ACP agents name their own modes, so a switch to or from one starts in that agent's default mode. It does not keep the model or effort, and it carries no transcript over. The previous thread is kept: it stays in the threads list (`ctrl+b`), and if it was working it goes on in the background.

A thread keeps the backend it was started on, including after H7 restarts. `default_backend` in `config.toml` picks the backend for new chats.

`/resume` lists Claude Code's own sessions only. Find a Codex, Gemini, OpenCode or other ACP thread in the threads list instead.

## What a window sees

A protocol-7 window asks `backends.list` and gets every backend with `id`, `name`, `enabled`, `experimental` and `why` (the reason it is off). Claude Code comes first.

## Safety

- An experimental backend runs only in a folder you trust: these CLIs read the folder's own configuration (MCP servers, settings) whatever H7 asks. Send it a message in a folder you have not trusted yet, and H7 asks whether to trust it.
- H7 answers an approval with the one-time option only. It never picks "always allow" in the agent's own memory; remembered rules stay in H7.
- The default `approvals` plugin checks a Codex file change against its `Edit`, `Write`, `MultiEdit` and `Patch` path patterns: every changed path and move target, read both as given and from the thread's folder. A deny or ask match on any one path applies to the whole change, and a change whose files are unknown is asked about when a file pattern is set.
- An approval with edited input is refused for Codex and ACP agents: they would run the original.
- Codex approvals H7 cannot show faithfully (terminal input, network access, a whole-folder grant) are declined with a notice.
- A Codex thread that answers with another approval policy than H7 asked for, or a wider sandbox than its mode allows, is ended when it starts or resumes. `acceptEdits` also takes a read-only sandbox, which Codex uses on Windows when its own sandbox is off.

## Codex limitations

Codex support is **experimental**. The Codex driver was built against Codex CLI 0.178.0 and tested only against fixtures written from its app-server schema, not recordings of a real run; the `codex app-server` protocol is itself marked experimental by OpenAI and can change between releases. Expect rough edges, and keep Claude as the default for anything important.

What works: streaming text and reasoning summaries, commands, file changes, MCP and web-search tools, approvals and questions, interrupt, images, per-turn model and mode changes, context fullness, and resuming a thread after sleep or a restart.

What differs from Claude, and may never match:

| Limitation | What you see |
|---|---|
| Modes | Codex has its own approval and sandbox model. `default` asks on request in a read-only sandbox, so every write asks, as Claude's `default` does. `acceptEdits` asks on request with workspace write access. `plan` is read-only. `bypassPermissions` has full access and never asks. Codex offers only these four: there is no `auto` or `dontAsk`, and switching a Codex thread to `auto` is refused. |
| Remembered rules | A command approval can be remembered as with Claude. A file-change approval can be remembered for this thread or for the folder that holds every changed file (moves included), never everywhere; a later change is allowed only if all its files are in that folder. A change that touches `.git`, `.claude` or `.h7`, or a path with `..`, offers no remembered rule, as for Claude's Edit and Write. A permissions (sandbox escalation) approval is never remembered: it is asked each time. A whole-tool file-change or permissions rule saved by an earlier build is dropped and allows nothing. |
| Edit-and-approve | Refused: Codex would run the original input. |
| Deny reason | Codex's decline carries no reason, so the model does not see why. |
| Some approvals | Approvals H7 cannot show faithfully (terminal input, network access, a whole-folder grant) are declined with a notice. |
| Cost | Codex reports tokens only, so there is no cost in USD. |
| Thinking | Codex gives reasoning summaries, not full thinking text. |
| Model list | `/model` lists the models the Codex CLI itself reports. H7 learns them when a Codex chat starts, for every Codex thread, and does not save them: after H7's server restarts, `/model` says Codex lists none until the first chat has started (`/model <name>` still sets one). A Codex CLI too old to report its models lists none. `default` in a new thread is the model your Codex config names, else Codex's own; in a thread that has started it is the one Codex marks as its default. |
| Model and effort | The top-level `model` and `effort` settings and Claude's aliases apply to Claude only. Codex uses its own defaults, and a Codex thread takes only Codex's effort levels: `none` to `xhigh`, and any other its models report. |
| Slash commands, skills, `/goal`, hooks | Claude-only. Claude's hooks never fire for a Codex thread. |
| Fork | Codex threads cannot be forked. |
| Background agents | Run on Claude. |
| Plugin model calls | Refused when made from an event or command of a thread that is not on Claude, Gemini, OpenCode and other ACP threads included, so there are no automatic titles. A plugin you allowed to use the model can still send text it saved from such a thread later, from a timer. |
| History search | Claude's history search does not index Codex transcripts. |
| Folder trust | Codex starts only in a folder you trust in H7, and Codex keeps its own trust list in `~/.codex/config.toml`: both apply. |
| Storage | H7 keeps a Codex thread's backend in `backend-threads.json` and its displayed transcript in `transcript-*.json` in the H7 home. Older H7 versions ignore these, so after a downgrade those threads do not reopen. Treat the transcript files as conversation data. If a thread list is damaged, H7 keeps a copy of it (`<list>.bad`), and if one is damaged or missing, every transcript it may have named. `transcripts.bad` lists the ones kept so; delete that file to let H7 clean them up. |

Setup and troubleshooting are in the guide: [Install](guide/install.md#codex-experimental) and [Troubleshooting](guide/troubleshooting.md#codex).
