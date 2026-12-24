# backend

`/backend [id]`: carry on in this folder with another coding agent
(claude, codex, gemini, opencode, or one `config.toml` names).

- `/backend`: a list of the agents, the current one marked and those
  turned off saying why. Arrows or a number choose, enter switches, esc
  cancels.
- `/backend <id>`: switch at once, as in `/backend codex`. The agent's
  name works too, in any case.

Switching opens a new, empty thread on that agent in this thread's folder
and shows it; nothing of this chat is carried over. The new thread is
named `<this thread's title> · <agent>`. Between Claude Code and Codex it
keeps this thread's permission mode (plan mode too), unless approvals are
off; an ACP agent names its own modes, so a thread on or from one starts
in the agent's default. This thread is kept: it stays in the thread list,
and a turn that is running finishes in the background.

Agents are turned on in `config.toml`'s `[backends]`.

Screenshot: `assets/backend.png`.
