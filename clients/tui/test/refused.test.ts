// The refusal text is the server's own: message and next pass through unchanged.

import { expect, test } from "bun:test"

import { refusalText } from "../src/connection/refused"

const message = "server text: upgrade h7 to 0.6.1"
const next = "server next: run the installer again"

test("refusal codes pass the server's message and next through unchanged; other codes give undefined", () => {
  const cases: [string, string | undefined, string | undefined][] = [
    ["h7/wire_version", next, `${message}\n${next}`],
    ["h7/wire_feature_missing", next, `${message}\n${next}`],
    ["h7/sdk_refused", next, `${message}\n${next}`],
    ["h7/wire_version", undefined, message],
    ["h7/sdk_closed", next, undefined],
    ["h7/wire_timeout", undefined, undefined],
  ]
  for (const [code, n, want] of cases) {
    expect(refusalText(n === undefined ? { code, message } : { code, message, next: n })).toBe(want)
  }
})
