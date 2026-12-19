--!strict
-- Agents: subagents inside threads (Task/Agent calls) and background threads.
-- Starting one with approvals off also needs Sessions scope bypass.

--- @since 2.0
export type SubagentState = "running" | "waiting" | "done" | "failed"

--- One subagent. Live fields are ReadValues so a card can bind to them.
--- @since 2.0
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

--- @since 2.0
export type StartSpec = {
	Cwd: string,
	Prompt: string,
	--- On the threads list.
	Name: string,
	Model: string?,
	Mode: string?,
	Backend: string?,
	--- Send its final answer to this thread when it ends.
	NotifySession: Session?,
}

declare extern type Agents with
	--- A thread's subagents, in start order.
	--- @since 2.0
	function For(self, session: Session): ReadValue<{ Subagent }>
	--- One subagent by its id.
	--- @since 2.0
	function Get(self, session: Session, id: string): Subagent?
	--- One subagent, live: nil until H7 has registered it (its row can show
	--- first), then the subagent.
	--- @since 2.0
	function Watch(self, session: Session, id: string): ReadValue<Subagent?>
	--- Scope start. Resolves once the thread exists (not when it ends).
	--- @since 2.0
	function Start(self, spec: StartSpec): Future<Session>
	--- @since 2.0
	SubagentStarted: Signal<Session, Subagent>
	--- @since 2.0
	SubagentFinished: Signal<Session, Subagent>
	--- A thread this plugin started ended its first turn or its process.
	--- @since 2.0
	BackgroundEnded: Signal<Session, TurnResult>
end
