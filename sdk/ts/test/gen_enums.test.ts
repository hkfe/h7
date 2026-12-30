import { expect, test } from "bun:test"

import { fromBinary, toBinary, create } from "@bufbuild/protobuf"

import { Warnings } from "../src/client/warnings"
import { KINDS, type KindSpec } from "../src/gen/kinds"
import { decodeThreadState } from "../src/gen/tree"
import { TextEventSchema } from "../src/gen/pb/h7/svc/thread_pb"
import { ThreadState } from "../src/gen/pb/h7/svc/tree_pb"

const at = "h7://you/laptop/thread/1"

test("a known enum value decodes to its name without a warning", () => {
  const w = new Warnings()
  const cases: [number | string, string][] = [
    [ThreadState.IDLE, "idle"],
    [ThreadState.CLOSED, "closed"],
    ["waiting", "waiting"],
  ]
  for (const [raw, want] of cases) expect([raw, decodeThreadState(raw, w, at)]).toEqual([raw, want])
  expect(w.current()).toEqual([])
})

test("an unknown enum number or name decodes to unknown and warns with the address", () => {
  const w = new Warnings()
  expect(decodeThreadState(99, w, at)).toBe("unknown")
  expect(decodeThreadState("dormant", w)).toBe("unknown")
  expect(w.current()).toEqual([
    { kind: "unknown_enum", address: at, detail: "ThreadState:99" },
    { kind: "unknown_enum", detail: "ThreadState:dormant" },
  ])
})

test("an unset enum value is unknown with no warning", () => {
  const w = new Warnings()
  for (const raw of [undefined, 0, ""]) expect(decodeThreadState(raw, w, at)).toBe("unknown")
  expect(w.current()).toEqual([])
})

test("KINDS decodes a log entry's payload by its kind and has a summary", () => {
  const spec: KindSpec = KINDS["thread.text"]
  const payload = toBinary(TextEventSchema, create(TextEventSchema, { text: "hi" }))
  expect(fromBinary(spec.schema, payload)).toMatchObject({ text: "hi" })
  expect(spec.summary).toBe("A finished block of agent text: {text}")
  // Server-only kinds never reach a client.
  expect(Object.keys(KINDS)).not.toContain("catalog.provider_set")
})
