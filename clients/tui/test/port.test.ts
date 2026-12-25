import { expect, test } from "bun:test"

import { knownCode, type LinkedServer, ServerError } from "../src/connection/port"
import * as client from "../src/connection/client"
import type { Link } from "../src/connection/link"

test("the port holds the error type, and client.ts re-exports the same class", () => {
  const e = new ServerError("busy", "wait", true, 50)
  expect(e.code).toBe("busy")
  expect(e.retry).toBe(true)
  expect(e.afterMs).toBe(50)
  expect(new ServerError("h7/whatever", "x").code).toBe("internal")
  expect(knownCode("not_found")).toBe("not_found")
  expect(client.ServerError).toBe(ServerError)
  expect(client.knownCode).toBe(knownCode)
})

// Compile-time check: today's Link must keep satisfying the LinkedServer
// port, so tsc fails if either drifts before Link implements it.
const linked = (link: Link): LinkedServer => link

test("Link fits the LinkedServer port", () => {
  expect(typeof linked).toBe("function")
})
