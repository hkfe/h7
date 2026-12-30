# Approvals

Tool approvals

Narrow-only. A narrower can turn a request into Ask or Deny and
limit the "don't ask again" offer; it can never Allow. An error, an overrun
or a missed deadline counts as Ask.

| | |
|---|---|
| Version | 2.0.0 |
| Set | power |
| Stability | stable |
| Sensitivity | powerful: one line each, marked |

## Scopes

| Scope | What it lets a plugin do | Implies | Notes |
|---|---|---|---|
| `observe` | Sees the tool approvals your threads ask for |  |  |
| `narrow` | Can make H7 ask you, or refuse, before a tool runs (it can never allow one) | `observe` | loads the plugin eagerly |

## Approvals

### `Approvals.Pending`

```luau
Pending: ReadValue<{PendingApproval}>
```

Every request waiting for an answer, oldest first. A question waits here too, as a call of the tool "AskUserQuestion"; answered, it ends "allowed".

Since 2.0. Needs `observe`.

### `Approvals.Requested`

```luau
Requested: Signal<PendingApproval>
```

A signal. Since 2.0. Needs `observe`.

### `Approvals.Resolved`

```luau
Resolved: Signal<PendingApproval, "allowed" | "denied" | "cancelled">
```

How it ended: "allowed", "denied", "cancelled".

A signal. Since 2.0. Needs `observe`.

### `Approvals:Narrow`

```luau
function Narrow(self, fn: (req: ApprovalRequest) -> Verdict?): Handle
```

This plugin's narrower (a second call replaces it). It must answer at once: it cannot yield.

Since 2.0. Needs `narrow`.

## Types

### `ApprovalRequest`

```luau
export type ApprovalRequest = {
	Id: string,
	Session: Session,
	Tool: ToolCall,
	--- Set when a subagent asks.
	AgentId: string?,
	--- The scopes core would offer for "don't ask again".
	Offer: { "session" | "folder" | "global" },
}
```

Since 2.0.

### `Verdict`

```luau
export type Verdict = {
	Verdict: ("ask" | "deny")?,
	--- Shown to you, and to the agent on deny.
	Reason: string?,
	--- Narrow the offer: a subset of request.Offer; {} removes it.
	Offer: { "session" | "folder" | "global" }?,
}
```

nil: no opinion (pass).

Since 2.0.

### `PendingApproval`

```luau
export type PendingApproval = {
	Id: string,
	Session: Session,
	Tool: ToolCall,
	AgentId: string?,
	SinceMs: number,
	--- True once a window showed it on screen (not merely attached).
	Seen: boolean,
}
```

Since 2.0.
