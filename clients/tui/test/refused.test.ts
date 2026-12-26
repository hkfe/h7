// The refusal text is the SDK error's own: message and next pass through unchanged.

import { expect, test } from "bun:test"

import { FATAL_CODES, H7Error } from "@h7/client"

import { refusalText } from "../src/connection/refused"

const message = "message from the server"
const next = "next step from the server"

test("every SDK fatal code shows the message and next exactly as sent", () => {
  expect(FATAL_CODES.size).toBeGreaterThan(0)
  for (const code of FATAL_CODES) {
    expect(refusalText(new H7Error(code, message, { next }))).toBe(`${message}\n${next}`)
    expect(refusalText(new H7Error(code, message))).toBe(message)
    expect(refusalText(new H7Error(code, message, { next: "" }))).toBe(message)
  }
})

test("a code the SDK does not treat as fatal gives undefined", () => {
  for (const code of ["h7/sdk_closed", "h7/sdk_timeout", "h7/sdk_reconnected", "h7/busy"]) {
    expect(FATAL_CODES.has(code)).toBe(false)
    expect(refusalText(new H7Error(code, message, { next }))).toBeUndefined()
  }
})

test("the next step is shown once", () => {
  // Built the way the SDK builds a version refusal: the message ends with the
  // upgrade step and `next` is that same step.
  const step = "upgrade step from the server"
  const rows: { message: string; next?: string; shown: string }[] = [
    { message: `${message}: ${step}`, next: step, shown: `${message}: ${step}` },
    { message, next, shown: `${message}\n${next}` },
    { message, shown: message },
  ]
  for (const row of rows) {
    const error = new H7Error("h7/wire_version", row.message, row.next === undefined ? {} : { next: row.next })
    expect(refusalText(error)).toBe(row.shown)
  }
})
