// Coded errors (spec 10.2). Server errors keep the server's code, message,
// next step and cause. Every error also carries its classification (error
// codes spec 6.1): from the server's Problem when it sent one, else from the
// generated CODES table, else class h7 with a warning (error codes spec 9.5).

import type { ClientWarning } from "./client/warnings.js"
import { CODES, Codes, type ErrorClass, type ErrorCode, type Fixer, type Link, RENAMED, type Retry, type Severity, type Show } from "./gen/errors.js"
import type { Problem as PbProblem } from "./gen/pb/h7/svc/problems_pb.js"
import { decodeErrorClass, decodeFixer, decodeRetry, decodeSeverity, decodeShow } from "./gen/problems.js"

/** The SDK's own codes: the h7/sdk_* codes of CODES. */
export type SdkCode = Extract<ErrorCode, `h7/sdk_${string}`>

/** Where an unknown code or enum value is reported. The SDK's `Warnings` is one. */
export interface ProblemWarnings {
  warn(w: ClientWarning): void
}

const NO_WARNINGS: ProblemWarnings = { warn: () => {} }

/**
 * One error or notice as a client reads it (error codes spec 9.1), with its
 * enums as names. A class, severity, fixer, retry or show this client does
 * not know is "unknown".
 */
export interface Problem {
  readonly code: string
  readonly message: string
  readonly next: string
  readonly fix: string
  readonly cause: string
  readonly class: ErrorClass | "unknown"
  readonly severity: Severity | "unknown"
  readonly fixer: Fixer | "unknown"
  readonly retry: Retry | "unknown"
  readonly show: Show | "unknown"
  readonly retryAfterMs?: number
  /** server, plugin:<name>, backend:<id> or client. */
  readonly from: string
}

/** The code a name stands for: the new code for an old name in RENAMED, else the name itself. */
export function currentCode(code: string): string {
  return (RENAMED as Readonly<Record<string, { readonly new: string }>>)[code]?.new ?? code
}

/** A code's entry in CODES, following a rename. Undefined for a code this client does not know (a plugin's, or a newer server's). */
export function codeSpec(code: string): (typeof CODES)[ErrorCode] | undefined {
  return (CODES as Readonly<Record<string, (typeof CODES)[ErrorCode]>>)[currentCode(code)]
}

/** The h7/ codes whose `link` is one of `links` (error codes spec 6.5). */
export function codesWithLink(...links: Link[]): ReadonlySet<string> {
  const out = new Set<string>()
  for (const [code, spec] of Object.entries(CODES) as [string, { readonly link: Link | null }][]) {
    if (spec.link !== null && links.includes(spec.link)) out.add(code)
  }
  return out
}

/** The words of a carrier that has a code, a message and a next step, and may have a Problem. */
export interface ProblemCarrier {
  readonly code: string
  readonly message: string
  readonly next?: string
  readonly cause?: string
  readonly retryAfterMs?: number | bigint
  readonly problem?: PbProblem | undefined
  /** Who raised it when there is no Problem (default server). */
  readonly from?: string
}

/**
 * A carrier's problem. The server's Problem gives the classification when it
 * sent one; an older server sends none, so it comes from CODES. A code that
 * is in neither is class h7 and raises one `unknown_code` warning.
 */
export function problemOf(c: ProblemCarrier, warnings: ProblemWarnings = NO_WARNINGS): Problem {
  const wait = c.retryAfterMs === undefined ? 0 : Number(c.retryAfterMs)
  const p = c.problem
  if (p) {
    const after = p.retryAfterMs === undefined ? wait : Number(p.retryAfterMs)
    return {
      code: c.code,
      message: c.message,
      next: c.next ?? p.next,
      fix: p.fix ?? "",
      cause: c.cause || (p.cause ?? ""),
      class: decodeErrorClass(p.class, warnings),
      severity: decodeSeverity(p.severity, warnings),
      fixer: decodeFixer(p.fixer, warnings),
      retry: decodeRetry(p.retry, warnings),
      show: decodeShow(p.show, warnings),
      ...(after > 0 ? { retryAfterMs: after } : {}),
      from: p.from,
    }
  }
  const words = { code: c.code, message: c.message, next: c.next ?? "", cause: c.cause ?? "", ...(wait > 0 ? { retryAfterMs: wait } : {}), from: c.from ?? "server" }
  const spec = codeSpec(c.code)
  if (spec) {
    return { ...words, fix: spec.fix, class: spec.class, severity: spec.severity, fixer: spec.fixer, retry: spec.retry, show: spec.show }
  }
  warnings.warn({ kind: "unknown_code", detail: c.code })
  return { ...words, fix: "", class: "h7", severity: "error", fixer: "h7", retry: "no", show: "title" }
}

export interface H7ErrorOptions {
  next?: string
  cause?: string
  details?: Uint8Array
  retryAfterMs?: number
  /** The server's Problem, when it sent one. */
  problem?: PbProblem | undefined
  /** Who raised it when there is no Problem (default client: the SDK made it). */
  from?: string
  /** Where an unknown code is reported (default: nowhere). */
  warnings?: ProblemWarnings
}

export class H7Error extends Error {
  readonly code: string
  readonly next: string
  readonly causeText: string
  readonly details: Uint8Array
  readonly retryAfterMs?: number
  readonly class: ErrorClass | "unknown"
  readonly severity: Severity | "unknown"
  readonly fixer: Fixer | "unknown"
  readonly retry: Retry | "unknown"
  readonly show: Show | "unknown"
  /** What the fixer must change; shown in details, not as the message. */
  readonly fix: string
  /** Who raised it: server, plugin:<name>, backend:<id> or client. */
  readonly from: string

  constructor(code: string, message: string, opts: H7ErrorOptions = {}) {
    super(message)
    this.name = "H7Error"
    const p = problemOf(
      {
        code,
        message,
        ...(opts.next === undefined ? {} : { next: opts.next }),
        ...(opts.cause === undefined ? {} : { cause: opts.cause }),
        ...(opts.retryAfterMs === undefined ? {} : { retryAfterMs: opts.retryAfterMs }),
        problem: opts.problem,
        from: opts.from ?? "client",
      },
      opts.warnings,
    )
    this.code = code
    this.next = p.next
    this.causeText = p.cause
    this.details = opts.details ?? new Uint8Array()
    if (p.retryAfterMs !== undefined) this.retryAfterMs = p.retryAfterMs
    else if (opts.retryAfterMs !== undefined) this.retryAfterMs = opts.retryAfterMs
    this.class = p.class
    this.severity = p.severity
    this.fixer = p.fixer
    this.retry = p.retry
    this.show = p.show
    this.fix = p.fix
    this.from = p.from
  }

  /** One of the SDK's own errors, with an optional detail after its message. */
  static sdk(code: SdkCode, detail?: string): H7Error {
    const message = sdkMessage(code)
    return new H7Error(code, detail ? `${message}: ${detail}` : message, { next: CODES[code].next })
  }

  /** This error as a Problem, for present() and the other helpers of problems.ts. */
  problem(): Problem {
    return {
      code: this.code,
      message: this.message,
      next: this.next,
      fix: this.fix,
      cause: this.causeText,
      class: this.class,
      severity: this.severity,
      fixer: this.fixer,
      retry: this.retry,
      show: this.show,
      ...(this.retryAfterMs === undefined ? {} : { retryAfterMs: this.retryAfterMs }),
      from: this.from,
    }
  }
}

/**
 * The message of one of the SDK's own codes: its message in CODES, or its
 * title as a lower-case phrase when the code keeps its text at the raise
 * site (the SDK is that site).
 */
export function sdkMessage(code: SdkCode): string {
  const spec = CODES[code]
  if (spec.message) return spec.message
  const t = spec.title
  // "A broken frame" too, but not an acronym such as "SDK".
  return /^[A-Z](?:[a-z]|\s)/.test(t) ? t[0]!.toLowerCase() + t.slice(1) : t
}

/**
 * The text a client shows for the server's words: the message and, when not
 * empty, its `next` on its own line. A next step the message already ends
 * with is shown once. Empty when the server sent no words, so the client
 * shows nothing. Clients add no words of their own (design section 3).
 */
export function serverText(words: { readonly message: string; readonly next: string }): string {
  const message = words.message.trimEnd()
  const next = words.next.trim()
  if (!next || message.endsWith(next)) return message
  if (!message) return next
  return `${message}\n${next}`
}

/** Any thrown value as a coded error; a non-H7 value gets `fallback` and keeps its text as the cause. Internal, not exported from the package. */
export function asH7(e: unknown, fallback: SdkCode = Codes.SDK_CLOSED): H7Error {
  if (e instanceof H7Error) return e
  const text = e instanceof Error ? `${e.name}: ${e.message}` : e === undefined ? "" : String(e)
  const known = sdkMessage(fallback)
  const message = e instanceof Error ? `${known}: ${e.message}` : known
  return new H7Error(fallback, message, { next: CODES[fallback].next, cause: text })
}
