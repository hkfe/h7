# backend

## 0.7.2

- Loads at start instead of on `event:Sessions.TurnEnded`, which H7 0.6 no longer accepts as a load trigger. On H7 0.5 it works as before.

## 0.7.1

- No longer a default: on H7 0.6 the TUI swaps a thread's backend itself, from the catalog. It stays in the registry for H7 0.5.
- Specs: only the pure cases are kept; the 0.5 harness cases cannot run on the 0.6 harness.

## 0.7.0

- When Claude Code or Codex is near its usage limit, or reached it, H7
  offers to change the thread to the other one: once when it is near and
  once when it is reached, until it resets. Nothing changes unless you
  choose it, and there is no offer if the other agent is off or used up.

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
