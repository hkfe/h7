# Backends

A backend is the agent CLI a thread runs on. Claude Code is the default and always on: with no settings, new threads run on Claude. Every other CLI H7 knows is offered as soon as it is installed: no setting needed. The `/model` picker lists a CLI that is missing or too old as disabled, with what to install. You can start new interactive threads on an experimental backend for new interactive threads with [`default_backend`](#default_backend), or change the backend of a thread with [`/backend`](#switch-backends); everything else (plugin sessions, background agents, forks, stored Claude chats) stays on Claude.

| id | CLI | How H7 talks to it | Status |
|---|---|---|---|
| `claude` | Claude Code | `claude --print` stream JSON | The default; always on |
| `codex` | Codex CLI | `codex app-server` (JSON-RPC) | Experimental, on when installed |
| `gemini` | Gemini CLI | Agent Client Protocol (`--experimental-acp` or `--acp`) | Experimental, on when installed |
| `opencode` | OpenCode | Agent Client Protocol (`opencode acp`) | Experimental, on when installed |
| `acp`, any name | Any ACP agent | Agent Client Protocol | Experimental, on once you name its program |

The experimental drivers are tested only against fixtures written from each CLI's documentation or schema, never against the real CLI. Treat them as unproven until a release says otherwise. `default_backend` accepts any enabled backend; Codex has the most work behind it, and its [limitations](#codex-limitations) are listed below.

## default_backend

The top-level `default_backend` key in `~/.h7/config.toml` picks the backend for new interactive threads. Put it before any table header.

```toml
default_backend = "codex"
```

- Unset, or `default_backend = "claude"`, means Claude Code. Claude is the default and stays the default.
- Another backend is used only if it is installed and not turned off.
- A value H7 cannot use (a typo, an unknown id, a disabled or misconfigured backend, or a value that is not a string) leaves new threads on Claude Code. Each new thread shows a warning that names the setting to fix, and `server.log` says the same once.
- It applies to new threads only. An existing thread keeps its backend, including across restarts, until you change it with `/backend`. Remove the key, or set it to `"claude"`, to go back.
- Plugin sessions, background agents (`agents.start`), forks of Claude threads and reopened Claude chats always run on Claude, whatever this says.

## Configure

In `~/.h7/config.toml`:

```toml
# A built-in backend takes only these two keys. Both are optional.
[backends.codex]
enabled = false                    # hide it, even when installed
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
- A built-in backend is on without a table; `enabled = false` turns it off (it is not probed or started). The generic `acp` backend is on once `[backends.acp]` names a `program`.
- `claude` cannot be turned off; `program` under `[backends.claude]` points H7 at another `claude`. H7 uses that `program`, else the top-level `claude = ...`, else `claude` on the `PATH`, and every Claude session (new, reopened, restored, forked, a plugin's) runs it. Both are read again at each session open, so a change needs no restart. Codex and ACP take a `program` under their own table the same way.
- A table H7 cannot use is left out whole, and the reason goes to `server.log`: an unknown key, `kind` or `command` on a built-in backend, an empty program, or an id that is not letters, digits, `-` and `_`.
- The file is read each time a window asks, so a change needs no restart.

## Claude's models

`/model` on a Claude thread lists the models your `claude` says it offers. H7 asks when it starts one: the first line it sends is an `initialize` request, and it reads only the models from the answer. Until a chat has started, after H7 starts, `/model` shows H7's own list (`opus`, `sonnet` and `haiku`), and it keeps that list with a `claude` too old to answer. A model that is not listed can still be typed: `/model <name>`.

- The list is kept per `claude` program, not per folder: models a folder's own settings add or remove can show in another folder until a chat starts there.
- To not ask, set the environment variable `H7_CLAUDE_INITIALIZE=0` for H7's server. With `[hooks] enabled = true` the request is sent anyway: it registers the hooks.

## Switch backends

| Command | What it does |
|---|---|
| `/backend codex` | Codex takes over this thread, with its conversation. `/backend claude` goes back. |
| `/backend codex --new` | Opens a new, empty thread on Codex in the same folder. `--new` may also come first. |
| `/backend` | Lists the backends. The current one is marked, each other one says what choosing it does, and one that is off says why. |
| `/backend --new` | The same list, for a new thread. |

Only Claude Code and Codex can take over a thread from each other. For any other agent, or a thread that is on one, `/backend <id>` changes nothing and points to `--new`. In the list, choosing such an agent opens a new, empty thread, and the list says so.

### In this thread

**Your earlier conversation goes to the other provider.** After `/backend codex`, your next message sends OpenAI the conversation you had with Claude in this thread, and after `/backend claude` Anthropic gets what was said with Codex: your messages, the agent's answers, and its tool calls with a short part of their results, which can quote your files. Nothing is sent before that message. If the other provider must not see the conversation, use `--new`.

A plugin that is not one of H7's own can do the same only with a scope you approved when you installed it. The scope it needs is being redesigned for plugin API 3.

| Kept | Reset |
|---|---|
| The thread, its title and pin, and the history you see | The model and effort: the new agent's own defaults |
| The folder | "Don't ask again" answers that were for this thread |
| The cost so far | Bypass |
| The permission mode, if it is `default`, `acceptEdits` or `plan` | Any other permission mode (`auto`, `dontAsk`, `bypassPermissions`): it becomes `default`, which asks |

- **At most 60,000 characters are sent**, very roughly 10,000 words. A shorter conversation goes whole. Of a longer one, H7 sends your first message, the latest exchange, and as many of the turns before it as fit, the newest first. Older turns lose their tool calls first and are then left out, and a very long message loses its middle. A notice in the thread says what was left out. If something that matters was decided in that part, say it again. You still see the whole history. Images from earlier messages are not sent.
- **Going back** continues the agent's own earlier chat of this thread, and sends it only what it missed, up to the same limit. If that chat is gone, it gets the conversation as a new agent would.
- **If the first message fails** (a usage limit, say), nothing is lost: the next one brings the conversation along again. A slash command sent to Claude first goes without it; your next ordinary message brings it.
- **When it is refused**, nothing changes and H7 says why: a turn is running, an approval or question is open, a message is waiting to be sent, a subagent is working, the backend is off, the folder is not trusted, or the conversation cannot be read. For a folder that is not trusted, H7 also asks whether to trust it: a yes changes the agent, also of the other threads there that wait for it; a no leaves the thread as it is.
- **A thread that changed its agent cannot be forked**, also when it is back on Claude: Claude's own chat has only a part of the conversation.
- **H7 keeps the history** of such a thread in a `transcript-*.json` file in the H7 home, as it does for Codex threads. Treat it as conversation data.

**Going back to an older H7.** H7 0.4.0 and older do not know these threads, so they are not in its threads list. H7 leaves their files alone, and the threads are back after you update again. Until then, the part of the conversation that was held with Claude is an ordinary Claude chat in `/resume`, without what was said with Codex. If you go on in that chat in the older H7, it may be a thread of its own after the update. A build of `staging` from after Codex support and before this feature does list them, but it can lose what H7 kept: for a thread that is on Claude, the part held with Codex.

### At a usage limit

When the agent of a thread has used 90% of its plan's 5-hour or weekly limit, and again when it reaches a limit, H7 offers to change the thread to the other one: Codex for a thread on Claude Code, Claude Code for one on Codex. The offer says which limit it is, how much the other agent has left if that is known, and to whom the conversation goes. Nothing changes unless you choose it; then it is the same as `/backend <id>`, and the conversation goes to the other provider with your next message.

- **When it comes.** Between turns, in a window that shows the thread. With no window on it, the offer waits for one.
- **At most one offer when a limit is near and one when it is reached**, until it resets. The limit is your account's, so this counts for all threads together: the first one asks, and the others stay quiet, whatever you answered. Use `/backend <id>` to change those too. H7 remembers it across restarts. If H7 does not know the reset time, which it never does while a limit is only near, the offer counts for as long as the window lasts: five hours, or seven days for the weekly limit.
- **No offer** if the other agent is off or used up as well. If it cannot say how much is left (signed out, an old version, no answer within ten seconds), the offer comes without a figure.
- **If H7 refuses the change** you chose, it says why; Codex, for one, starts only in a folder you trust.
- To know what Codex has left, H7 starts its program for that one question, only if Codex is enabled. Claude Code cannot be asked: H7 goes by what it last said in any thread.
- **If you stay**, a thread that a limit stopped still waits for the reset and then continues by itself, as before. Changing the agent ends that wait.
- **No real limit has been recorded yet, from either CLI.** H7 reads the fields that both document: `rate_limit_event` in the Claude Agent SDK's documentation, and `account/rateLimits/*` and `usageLimitExceeded` in Codex's app-server schema. All of it is tested with fake agents only, so a real limit may look different or bring no offer.

To turn the offer off, turn off the `backend` plugin (`[plugins] disabled = ["backend"]`); `/backend` goes with it. Plugins read a thread's limits from `Session.Limits` and ask for an agent's with [`Backends:Usage`](../plugins/api/backends.md).

### In a new thread

`--new` opens a new, empty thread on that backend in the same folder and shows it in the window. Between Claude Code and Codex it keeps the thread's permission mode (plan mode included, bypass not); Gemini, OpenCode and other ACP agents name their own modes, so a switch to or from one starts in that agent's default mode. It does not keep the model or effort, and it carries no transcript over. The previous thread is kept: it stays in the threads list (`ctrl+b`), and if it was working it goes on in the background.

A thread keeps its backend until you change it, including after H7 restarts. `default_backend` in `config.toml` picks the backend for new chats.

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
| Fork | Codex threads cannot be forked, nor can a thread that [changed its agent](#in-this-thread). |
| Background agents | Run on Claude. |
| Plugin model calls | Refused when made from an event or command of a thread that is not on Claude, Gemini, OpenCode and other ACP threads included, so there are no automatic titles. After a change from Codex to Claude they are refused until Claude has answered your next message. A plugin you allowed to use the model can still send text it saved from such a thread later, from a timer. |
| History search | Claude's history search does not index Codex transcripts. |
| Folder trust | Codex starts only in a folder you trust in H7, and Codex keeps its own trust list in `~/.codex/config.toml`: both apply. |
| Storage | H7 keeps a Codex thread's backend in `backend-threads.json` and its displayed transcript in `transcript-*.json` in the H7 home. Older H7 versions ignore these, so after a downgrade those threads do not reopen. Treat the transcript files as conversation data. If a thread list is damaged, H7 keeps a copy of it (`<list>.bad`), and if one is damaged or missing, every transcript it may have named. `transcripts.bad` lists the ones kept so; delete that file to let H7 clean them up. |

Setup and troubleshooting are in the guide: [Install](../guide/install.md#codex-experimental) and [Troubleshooting](../guide/troubleshooting.md#codex).
