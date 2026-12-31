// How the h7 launcher ends (error codes spec 16). Its own failures print
// as h7-server prints one, the message and its code, then the next step,
// and exit with the status of the code's class. A program it runs (Python,
// h7-server) ends the run with its own status, and 130 when Ctrl+C ended it.

import { codeSpec, Codes, type ErrorClass, isCode } from "@h7/client"
import { constants } from "node:os"

import { h7Code, problemOfError } from "./connection/sdk/errors"

/** The exit status of each class: 1 for an H7 bug, 2 to 11 for the others, 0 for info (a run that did what was asked). */
export const EXIT: Readonly<Record<ErrorClass, number>> = {
  input: 2,
  grant: 4,
  config: 3,
  setup: 5,
  network: 6,
  backend: 7,
  plugin: 8,
  state: 9,
  limit: 10,
  transient: 11,
  h7: 1,
  info: 0,
}

/** A run the person stops with Ctrl+C, or that ends in h7/cancelled. */
export const INTERRUPTED = 130

/** The status Windows gives a program Ctrl+C ended (STATUS_CONTROL_C_EXIT). */
const CONTROL_C_EXIT = 0xc000013a

/**
 * The status a failed run that ends in `code` exits with: the status of its
 * class (`cls`, else the class CODES gives it), 130 for h7/cancelled. A
 * class this client does not know is 1, and so is info: no failed run exits 0.
 */
export function exitStatus(code: string, cls?: string): number {
  if (isCode({ code }, Codes.CANCELLED)) return INTERRUPTED
  const status = (EXIT as Readonly<Record<string, number | undefined>>)[cls ?? codeSpec(code)?.class ?? "unknown"]
  return status === undefined || status === 0 ? 1 : status
}

/** The code and class of a failure: the first coded error in its cause chain (an H7Error, or a ServerError made from one). */
export function codedFailure(error: unknown): { code: string; class?: string; next: string } | undefined {
  for (let e = error, depth = 0; e !== undefined && e !== null && depth < 8; e = (e as { cause?: unknown }).cause, depth++) {
    const problem = problemOfError(e)
    if (problem !== undefined) return { code: problem.code, class: problem.class, next: problem.next }
    const code = h7Code(e)
    if (code !== undefined) return { code, next: codeSpec(code)?.next ?? "" }
  }
  return undefined
}

/** The status a failed request exits with: its code's class's, 1 when it carries no code. */
export function failedStatus(error: unknown): number {
  const coded = codedFailure(error)
  return coded === undefined ? 1 : exitStatus(coded.code, coded.class)
}

/** A failure as h7-server prints one: the message and its code, then the next step (the code's when none is given; none when it is empty). */
export function codedLines(message: string, code: string, next?: string): string[] {
  const step = next ?? codeSpec(code)?.next ?? ""
  return step ? [`${message}: ${code}`, `  next:   ${step}`] : [`${message}: ${code}`]
}

/** Says one of the launcher's own failures on stderr; the status to exit with. */
export function fail(code: string, message: string, write: (text: string) => void = (t) => void process.stderr.write(`${t}\n`)): number {
  for (const line of codedLines(message, code)) write(line)
  return exitStatus(code)
}

/** How a program the launcher ran ended, as spawnSync tells it. */
export interface Ended {
  status: number | null
  signal: NodeJS.Signals | null
}

/** The status to exit with after a program ended: its own, 130 after Ctrl+C, 128 and the signal's number after another signal. */
export function childStatus(done: Ended): number {
  if (done.signal === "SIGINT" || done.status === CONTROL_C_EXIT) return INTERRUPTED
  if (done.status !== null) return done.status
  const n = done.signal === null ? undefined : constants.signals[done.signal]
  return n === undefined ? 1 : 128 + n
}

/**
 * What the launcher says when an error reaches its top level, and the status
 * to exit with. A coded error (or one caused by a coded error: a refusal, a
 * link that could not be made) keeps its code and its class's status; any
 * other is a bug in the launcher, h7/client_crashed.
 */
export function crashed(error: unknown): { lines: string[]; status: number } {
  const message = `h7: ${error instanceof Error ? error.message : String(error)}`
  const coded = codedFailure(error)
  if (coded === undefined) return { lines: codedLines(message, Codes.CLIENT_CRASHED), status: exitStatus(Codes.CLIENT_CRASHED) }
  // A refusal's text already ends in its next step.
  const next = message.includes(coded.next) ? "" : coded.next
  // The class comes from the error (the wire's Problem), so a plugin's code or a newer server's keeps its status.
  return { lines: codedLines(message, coded.code, next), status: exitStatus(coded.code, coded.class) }
}
