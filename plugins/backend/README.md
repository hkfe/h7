# backend

> Not a default on H7 0.6: the TUI swaps a thread's backend itself, from the catalog. This plugin is for H7 0.5.

`/backend [id] [--new]`: carry on in this thread with another coding
agent, or in a new thread on it.

- `/backend`: a list of the agents, the current one marked, each saying
  what choosing it does and those turned off saying why. Arrows or a
  number choose, enter switches, esc cancels.
- `/backend <id>`: change this thread's agent, as in `/backend codex`. The
  agent's name works too, in any case.
- `/backend <id> --new`: open a new, empty thread on that agent.

Changing the agent keeps the thread: its history, title, folder and cost
stay, and the new agent gets the conversation, trimmed if it is long, with
your next message. That sends what was said so far to the other agent's
provider. `/backend claude` changes it back. Only Claude Code and Codex can
take over a thread, and only while no turn, approval, queued message or
subagent is open.

With `--new`, nothing of this chat is carried over. The new thread runs in
this thread's folder and is named `<this thread's title> · <agent>`.
Between Claude Code and Codex it keeps this thread's permission mode (plan
mode too), unless approvals are off; an ACP agent names its own modes, so a
thread on or from one starts in the agent's default. This thread is kept:
it stays in the thread list, and a turn that is running finishes in the
background.

When Claude Code or Codex has used 90% of its 5-hour or weekly limit, and
again when it reaches it, H7 offers to change the thread to the other one,
between turns. It asks once for each until the limit resets, in one thread
for all, and nothing changes unless you choose it. There is no offer if the
other agent is off or used up as well. How much Codex has left is asked of
Codex at that moment.

Agents are turned on in `config.toml`'s `[backends]`.

Screenshot: `assets/backend.png`.
