// H7 0.6.0's coded errors as the TUI's ServerError. The kind comes from the
// code's class (error codes spec 10.2), never from the code's text; the H7
// code, its next step and its problem stay in `details`. ServerError goes
// once the TUI reads SDK models (contract plan (b) B10).

import { type ErrorClass, type ErrorCode, H7Error, isCode, type Problem } from "@h7/client"
import { Codes } from "@h7/client/gen"

import type { ErrorCode as Kind } from "../../model"
import { ServerError } from "../port"

/** The ServerError kind of each class; a class this client does not know is internal. */
export const KIND_OF_CLASS: Readonly<Record<ErrorClass | "unknown", Kind>> = {
  input: "bad_request",
  grant: "forbidden",
  config: "bad_request",
  setup: "unavailable",
  network: "unavailable",
  backend: "unavailable",
  plugin: "internal",
  state: "not_found",
  limit: "too_large",
  transient: "busy",
  h7: "internal",
  info: "cancelled",
  unknown: "internal",
}

/** What a ServerError made from an H7Error keeps in `details`. */
export interface CodedDetails {
  code: string
  next: string
  problem: Problem
}

export function toServerError(e: unknown): ServerError {
  if (e instanceof ServerError) return e
  if (!(e instanceof H7Error)) return new ServerError("internal", e instanceof Error ? e.message : String(e))
  const message = e.next ? `${e.message} (${e.next})` : e.message
  const again = e.retry === "yes" || e.retry === "auto"
  const details: CodedDetails = { code: e.code, next: e.next, problem: e.problem() }
  return new ServerError(KIND_OF_CLASS[e.class], message, again, e.retryAfterMs, details)
}

/** The H7 code of a failed request: a ServerError keeps it in `details`, an H7Error has it as `code`. */
export function h7Code(error: unknown): string | undefined {
  if (error instanceof H7Error) return error.code
  if (!(error instanceof ServerError)) return undefined
  const code = (error.details as { code?: unknown } | undefined)?.code
  return typeof code === "string" ? code : undefined
}

/** The problem of a failed request, when it carries one: an H7Error's, or the one a ServerError keeps. */
export function problemOfError(error: unknown): Problem | undefined {
  if (error instanceof H7Error) return error.problem()
  if (!(error instanceof ServerError)) return undefined
  return (error.details as { problem?: Problem } | undefined)?.problem
}

/** Whether a failed request carries `code`, or an old name of it (isCode). */
export function failedWith(error: unknown, code: ErrorCode): boolean {
  const got = h7Code(error)
  return got !== undefined && isCode({ code: got }, code)
}

/** The link to the server closed under a request, or was dialed again: the SDK's own two codes. */
export function linkClosed(error: unknown): boolean {
  return failedWith(error, Codes.SDK_CLOSED) || failedWith(error, Codes.SDK_RECONNECTED)
}
