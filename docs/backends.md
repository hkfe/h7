# Backends

A backend is the agent CLI a thread runs on. Every thread runs on Claude Code today. The server can also drive other CLIs through the same interface, but nothing starts a thread on one yet: this page says what exists, so you can see where it is going.

| id | CLI | How H7 talks to it | Status |
|---|---|---|---|
| `claude` | Claude Code | `claude --print` stream JSON | The default; always on |
| `codex` | Codex CLI | `codex app-server` (JSON-RPC) | Experimental, off |
| `gemini` | Gemini CLI | Agent Client Protocol (`--experimental-acp` or `--acp`) | Experimental, off |
| `opencode` | OpenCode | Agent Client Protocol (`opencode acp`) | Experimental, off |
| any name | Any ACP agent | Agent Client Protocol | Experimental, off |

The experimental drivers are tested only against recorded-format fixtures written from each CLI's documentation, never against the real CLI. Treat them as unproven until a release says otherwise.

## Configure

In `~/.h7/config.toml`:

```toml
# A built-in backend takes only these two keys.
[backends.codex]
enabled = true
program = "C:/tools/codex.cmd"   # optional; found on PATH otherwise

# Any other ACP agent.
[backends.my-agent]
kind = "acp"
name = "My agent"
command = ["my-agent", "--acp"]
env = { MY_AGENT_LOG = "1" }
enabled = true
```

- `claude` cannot be turned off; `program` under `[backends.claude]` points H7 at another `claude`. H7 uses that `program`, else the top-level `claude = ...`, else `claude` on the `PATH`. `[backends.claude]` is read again at each session open; the top-level `claude` only when the server starts.
- A table H7 cannot use is left out whole, and the reason goes to `server.log`: an unknown key, `kind` or `command` on a built-in backend, an empty program, or an id that is not letters, digits, `-` and `_`.
- The file is read each time a window asks, so a change needs no restart.

## What a window sees

A protocol-7 window asks `backends.list` and gets every backend with `id`, `name`, `enabled`, `experimental` and `why` (the reason it is off). Claude Code comes first.

## Safety

- An experimental backend runs only in a folder you trust: these CLIs read the folder's own configuration (MCP servers, settings) whatever H7 asks.
- H7 answers an approval with the one-time option only. It never picks "always allow" in the agent's own memory; remembered rules stay in H7.
- An approval with edited input is refused for Codex and ACP agents: they would run the original.
- Codex approvals H7 cannot show faithfully (terminal input, network access, a whole-folder grant) are declined with a notice.
- A Codex thread that answers with another approval policy than H7 asked for is ended.
