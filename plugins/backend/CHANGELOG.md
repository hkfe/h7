# backend

## 0.6.0

- `/backend codex` changes the agent of this thread, in place: it keeps its
  history, title, folder and cost, and the new agent gets the conversation
  with your next message. `/backend claude` changes it back. Only Claude
  Code and Codex can take over a thread.
- `--new` does what `/backend` did before: a new, empty thread on the other
  agent.
- The list says what choosing each agent does.

## 0.5.1

- `h7 plugin check` passes with the Luau tools installed: StyLua formatting. No change in behaviour.

## 0.5.0

- Plugin API v2. The thread is started and shown through
  `Window:SwitchBackend`, which keeps v1's rules: the same folder, the
  permission mode where it carries, and the thread switched from left as
  it was.
- The list of agents is a float: arrows or a number choose, enter
  switches, esc cancels.
- It loads on `/backend`, not at start.

## 0.4.1

- First version: `/backend [id]` carries on in this folder with another
  coding agent.
