// Why a connection did not open, and why a request failed.

/**
 * `denied` is a pipe or socket this user may not open. A server that is not
 * this home's fails later, as the core signs nothing for it.
 */
export type OpenErrorKind = "nothing_listens" | "denied" | "failed"

/** A connection that did not open. */
export class OpenError extends Error {
  constructor(
    readonly kind: OpenErrorKind,
    message: string,
  ) {
    super(message)
  }
}

const KINDS: ReadonlySet<unknown> = new Set<OpenErrorKind>(["nothing_listens", "denied", "failed"])

/** Why the core's `wire_open` refused; a failure of Tauri's own is `failed`. */
export function openError(error: unknown): OpenError {
  const { kind, message } = (error ?? {}) as { kind?: unknown; message?: unknown }
  return new OpenError(KINDS.has(kind) ? (kind as OpenErrorKind) : "failed", typeof message === "string" ? message : String(error))
}

export type ErrorCode = "bad_request" | "not_found" | "busy" | "internal" | "unauthorized" | "forbidden" | "overloaded" | "deadline_exceeded" | "cancelled" | "too_large" | "unavailable" | "unknown";

/** The codes this build knows; a newer server's other code is `internal`. */
const CODES: ReadonlySet<string> = new Set<ErrorCode>([
  "bad_request",
  "not_found",
  "busy",
  "internal",
  "unauthorized",
  "forbidden",
  "overloaded",
  "deadline_exceeded",
  "cancelled",
  "too_large",
  "unavailable",
])

/** The code a client acts on: one it knows, else `internal`. */
export function knownCode(code: string): ErrorCode {
  return CODES.has(code) ? (code as ErrorCode) : "internal"
}

/** An `error` reply. */
export class ServerError extends Error {
  readonly code: ErrorCode
  constructor(
    code: string,
    message: string,
    /** errors.v2: the same request may work if sent again (after `afterMs`). */
    readonly retry = false,
    readonly afterMs?: number,
    readonly details?: unknown,
  ) {
    super(message)
    this.code = knownCode(code)
  }
}
