// H7's coded errors (spec 10.2) as the app's ServerError codes. The
// H7 code and next step stay in `details` and in the message. The same rules
// as the TUI's (clients/tui/src/connection/sdk/errors.ts).

import { H7Error } from "@h7/client"

import { type ErrorCode, ServerError } from "../errors"

function codeFor(code: string): ErrorCode {
  if (code === "h7/busy" || code === "h7/wire_busy") return "busy"
  if (code === "h7/sdk_closed" || code === "h7/sdk_reconnected" || code === "h7/sdk_not_attached") return "unavailable"
  if (code === "h7/gateway_unknown_remote" || code === "h7/gateway_no_handler" || code === "h7/unknown_method") return "unavailable"
  // Transient: the gateway is between attaches, or has too many streams open for now.
  if (code === "h7/gateway_not_attached" || code === "h7/gateway_session_failed" || code === "h7/gateway_too_many_subs") return "unavailable"
  // Plan 5's built-in codes, before the suffix rules below.
  if (code === "h7/denied") return "forbidden"
  if (code === "h7/bad_request" || code === "h7/conflict") return "bad_request"
  if (code === "h7/sdk_timeout") return "deadline_exceeded"
  if (code === "h7/sdk_refused" || code === "h7/wire_not_admitted") return "unauthorized"
  // An approval or a question that was answered already.
  if (code === "h7/thread_no_request") return "not_found"
  if (code.endsWith("_too_large")) return "too_large"
  if (code.endsWith("_not_found") || code.endsWith("_unknown") || code.endsWith("_missing")) return "not_found"
  if (code.endsWith("_not_granted") || code.startsWith("h7/warden_")) return "forbidden"
  if (code.endsWith("_bad_request") || code.endsWith("_invalid")) return "bad_request"
  return "internal"
}

export function toServerError(e: unknown): ServerError {
  if (e instanceof ServerError) return e
  if (!(e instanceof H7Error)) return new ServerError("internal", e instanceof Error ? e.message : String(e))
  const code = codeFor(e.code)
  const message = e.next ? `${e.message} (${e.next})` : e.message
  return new ServerError(code, message, code === "busy", e.retryAfterMs, { code: e.code, next: e.next })
}
