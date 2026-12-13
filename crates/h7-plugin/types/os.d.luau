-- Luau definitions of h7.os (Task 22). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`. See the M10 plan, "Shared contracts".
export type OsReason = "unsupported" | "failed" | "rate_limited" | "no_window" | "timeout"
export type OsResult = { ok: boolean, text: string?, reason: OsReason? }
export type OsNotification = { title: string, body: string? }
--- members
os.notify: (notification: OsNotification) -> OsResult
os.clipboard.get: () -> OsResult
os.clipboard.set: (text: string) -> OsResult
