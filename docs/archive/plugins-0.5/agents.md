# Agents

Subagents and background threads

Subagents inside threads (Task/Agent calls) and background threads.
Starting one with approvals off also needs Sessions scope bypass.

| | |
|---|---|
| Version | 2.0.0 |
| Set | power |
| Stability | stable |
| Sensitivity | powerful: one line each, marked |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `read` | Sees your threads' subagents and what they do |  |  |
| `start` | Starts new threads in the background, with your account | `read` |  |

## Agents

### `Agents:For`

```luau
function For(self, session: Session): ReadValue<{Subagent}>
```

A thread's subagents, in start order.

Since 2.0. Needs `read`.

### `Agents:Get`

```luau
function Get(self, session: Session, id: string): Subagent?
```

One subagent by its id.

Since 2.0. Needs `read`.

### `Agents:Watch`

```luau
function Watch(self, session: Session, id: string): ReadValue<Subagent?>
```

One subagent, live: nil until H7 has registered it (its row can show first), then the subagent.

Since 2.0. Needs `read`.

### `Agents:Start`

```luau
function Start(self, spec: StartSpec): Future<Session>
```

Resolves once the thread exists (not when it ends). Fails with h7/agents_denied when spec.Cwd is neither in $workspace nor a worktree StartSpec.Cwd allows.

Since 2.0. Needs `start`, `sessions.bypass if spec.Mode is "bypassPermissions"`.

### `Agents.SubagentStarted`

```luau
SubagentStarted: Signal<Session, Subagent>
```

A signal. Since 2.0. Needs `read`.

### `Agents.SubagentFinished`

```luau
SubagentFinished: Signal<Session, Subagent>
```

A signal. Since 2.0. Needs `read`.

### `Agents.BackgroundEnded`

```luau
BackgroundEnded: Signal<Session, BackgroundEnd>
```

A thread this plugin started ended a turn or its process, or was dropped. Fires several times per thread, in this order: turn_ended for each turn, ended when its process exits, then dropped if no chat keeps it. Check end.Reason first.

A signal. Since 2.0. Needs `read`.

## Types

### `SubagentState`

```luau
export type SubagentState = "running" | "waiting" | "done" | "failed"
```

Since 2.0.

### `Subagent`

```luau
export type Subagent = {
	--- The tool call that started it (the transcript row's id).
	Id: string,
	--- 1, 2, ... within the thread.
	N: number,
	Name: string,
	Kind: string,
	StartedAtMs: number,
	--- The parent's todo in progress when it started.
	Todo: string?,
	State: ReadValue<SubagentState>,
	Action: ReadValue<string?>,
	EndedAtMs: ReadValue<number?>,
	Tools: ReadValue<number>,
	Tokens: ReadValue<number>,
	Todos: ReadValue<{ Todo }>,
	--- First line of its result, once done.
	Result: ReadValue<string?>,
}
```

One subagent. Live fields are ReadValues so a card can bind to them.

Since 2.0.

### `StartSpec`

```luau
export type StartSpec = {
	--- Must be in $workspace (a folder one of your threads already runs in,
	--- or below it), or be a linked worktree (as Git:Worktrees lists it) of
	--- a repository in $workspace whose folder is in a worktree root, as for
	--- Git:AddWorktree (such as <MainRoot>.worktrees/<name>). Paths are
	--- compared as Fs compares paths, with the same home and network-path
	--- rules (see Fs.d.luau). Anything else fails with h7/agents_denied: a
	--- new thread's folder joins $workspace, so a plugin must not pick one,
	--- such as ~/.ssh or the Startup folder, to widen its own Fs and Git
	--- reach.
	Cwd: string,
	Prompt: string,
	--- On the threads list.
	Name: string,
	Model: string?,
	Mode: string?,
	Backend: string?,
	--- Reserved for 0.5.x (waits between chats): accepted and ignored in
	--- 0.5.0, so nothing is delivered yet.
	NotifySession: Session?,
}
```

Since 2.0.

### `BackgroundEnd`

```luau
export type BackgroundEnd =
	{ Reason: "turn_ended", Turn: TurnResult }
	| { Reason: "ended", Text: string? }
	| { Reason: "dropped", Text: string }
```

How a background thread this plugin started ended, by Reason:

```text
turn_ended  one of its turns ended; Turn is that turn
ended       its process exited (after its turns, or before one ended:
            a crash, a bad model, a stop); Text is the backend's
            reason, if any
dropped     after ended, no chat kept it and it was dropped
```

Since 2.0.
