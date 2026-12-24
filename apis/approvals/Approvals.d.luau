--!strict
-- Approvals: narrow-only. A narrower can turn a request into Ask or Deny and
-- limit the "don't ask again" offer; it can never Allow. An error, an overrun
-- or a missed deadline counts as Ask.

--- @since 2.0
export type ApprovalRequest = {
	Id: string,
	Session: Session,
	Tool: ToolCall,
	--- Set when a subagent asks.
	AgentId: string?,
	--- The scopes core would offer for "don't ask again".
	Offer: { "session" | "folder" | "global" },
}

--- nil: no opinion (pass).
--- @since 2.0
export type Verdict = {
	Verdict: ("ask" | "deny")?,
	--- Shown to you, and to the agent on deny.
	Reason: string?,
	--- Narrow the offer: a subset of request.Offer; {} removes it.
	Offer: { "session" | "folder" | "global" }?,
}

--- @since 2.0
export type PendingApproval = {
	Id: string,
	Session: Session,
	Tool: ToolCall,
	AgentId: string?,
	SinceMs: number,
	--- True once a window showed it on screen (not merely attached).
	Seen: boolean,
}

declare extern type Approvals with
	--- Every request waiting for an answer, oldest first. A question waits
	--- here too, as a call of the tool "AskUserQuestion"; answered, it
	--- ends "allowed".
	--- @scope observe
	--- @since 2.0
	Pending: ReadValue<{ PendingApproval }>
	--- @scope observe
	--- @signal
	--- @since 2.0
	Requested: Signal<PendingApproval>
	--- How it ended: "allowed", "denied", "cancelled".
	--- @scope observe
	--- @signal
	--- @since 2.0
	Resolved: Signal<PendingApproval, "allowed" | "denied" | "cancelled">
	--- This plugin's narrower (a second call replaces it). It must answer at
	--- once: it cannot yield.
	--- @scope narrow
	--- @since 2.0
	function Narrow(self, fn: (req: ApprovalRequest) -> Verdict?): Handle
end
