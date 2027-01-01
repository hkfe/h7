// How a client shows a problem (error codes spec 10.1). The SDK owns the
// policy: tone from severity, actions from class and retry, and the link
// sets from each code's `link` key. Clients draw what present() gives and
// match codes with isCode, never by text.

import { create } from "@bufbuild/protobuf"

import { codeSpec, codesWithLink, currentCode, H7Error, type Problem } from "../errors.js"
import type { ErrorCode } from "../gen/errors.js"
import { Tone, type View, ViewKind, ViewSchema } from "../gen/pb/h7/svc/intents_pb.js"

/** What a client draws for one problem. */
export interface ProblemPresentation {
  /** From severity (error codes spec 6.3); an unknown severity or class is error. */
  readonly tone: Tone
  /** The message the server sent (already shaped by show), else the code's title. */
  readonly headline: string
  /** What the person can do now. */
  readonly next: string
  /** The fix and the cause, for a "details" toggle. */
  readonly detail?: string
  /** From class and retry (error codes spec 6.2). */
  readonly actions: readonly ProblemAction[]
  /** Set when retry is auto or yes and the server said how long to wait. */
  readonly retryInMs?: number
}

/** A key hint a client offers with a problem. */
export type ProblemAction =
  | { readonly kind: "retry" }
  /** settings (config), plugins (a plugin's grant), log (a plugin's), picker (backend). */
  | { readonly kind: "open"; readonly view: View }
  /** An H7 bug: shows `h7 bug`. */
  | { readonly kind: "report" }

/** Refusals that never get better by redialing with the same key and version: link fatal and unpaired (error codes spec 6.5). */
export const FATAL_CODES: ReadonlySet<string> = codesWithLink("fatal", "unpaired")
/** Attach refusals that no retry fixes: FATAL_CODES and link attach. */
export const ATTACH_FATAL: ReadonlySet<string> = codesWithLink("fatal", "unpaired", "attach")
/** A server's refusal of a key it has not paired: link unpaired. */
export const NOT_PAIRED: ReadonlySet<string> = codesWithLink("unpaired")

const TONES: Readonly<Record<string, Tone>> = { info: Tone.NORMAL, warn: Tone.WARN, error: Tone.ERROR, fatal: Tone.ERROR }

/** The plugin a problem's `from` names (plugin:<name>), if any. */
function pluginFrom(from: string): string | undefined {
  return from.startsWith("plugin:") && from.length > "plugin:".length ? from.slice("plugin:".length) : undefined
}

function open(kind: ViewKind, fields: { plugin?: string; option?: string; pluginLog?: string } = {}): ProblemAction {
  return { kind: "open", view: create(ViewSchema, { kind, ...fields }) }
}

function actionsOf(p: Problem): ProblemAction[] {
  const plugin = pluginFrom(p.from)
  switch (p.class) {
    case "grant":
      return plugin === undefined ? [] : [open(ViewKind.PLUGINS, { plugin })]
    case "config":
      return [open(ViewKind.SETTINGS)]
    case "backend":
      return [open(ViewKind.PICKER, { option: "backend" })]
    case "plugin":
      return plugin === undefined ? [] : [open(ViewKind.LOG, { pluginLog: plugin })]
    case "network":
    case "limit":
    case "transient":
      return p.retry === "yes" ? [{ kind: "retry" }] : []
    case "h7":
      // A code this client does not know has no actions (spec 10.3).
      return codeSpec(p.code) === undefined ? [] : [{ kind: "report" }]
    default:
      // input, setup, state, info and a class this client does not know: next says it.
      return []
  }
}

/** What a client draws for a problem or an error. */
export function present(problem: Problem | H7Error): ProblemPresentation {
  const p = problem instanceof H7Error ? problem.problem() : problem
  const spec = codeSpec(p.code)
  const known = p.class !== "unknown"
  const detail = [p.fix, p.cause].filter((s) => s !== "").join("\n")
  const wait = (p.retry === "auto" || p.retry === "yes") && p.retryAfterMs !== undefined && p.retryAfterMs > 0 ? p.retryAfterMs : undefined
  return {
    tone: known ? (TONES[p.severity] ?? Tone.ERROR) : Tone.ERROR,
    headline: p.message || spec?.title || p.code,
    next: p.next || spec?.next || "",
    ...(detail ? { detail } : {}),
    actions: actionsOf(p),
    ...(wait === undefined ? {} : { retryInMs: wait }),
  }
}

/** The same request may succeed later unchanged (retry yes). */
export function isRetryable(e: H7Error): boolean {
  return e.retry === "yes"
}

/** The process or session cannot go on: severity fatal, or a code whose CODES entry has `link` set. A plugin's code is never in CODES. */
export function isFatal(e: H7Error): boolean {
  if (e.severity === "fatal") return true
  return (codeSpec(e.code)?.link ?? null) !== null
}

/** Whether `e` carries `code`. An old name and its new code match each other (RENAMED). */
export function isCode(e: unknown, code: ErrorCode | string): boolean {
  const got = (e as { code?: unknown } | null | undefined)?.code
  return typeof got === "string" && currentCode(got) === currentCode(code)
}
