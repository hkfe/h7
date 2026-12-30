import { expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { CAPABILITIES } from "../src/gen/capabilities"
import { ServerEventSchema } from "../src/gen/pb/h7/svc/gateway_pb"
import { IntentKind, IntentSchema, ViewKind } from "../src/gen/pb/h7/svc/intents_pb"

// The kinds this SDK knows (spec contract 5.1). Every other number is a
// kind from a newer server, which the SDK declines with too_old (5.6).
const KNOWN = new Set<number>([
  IntentKind.OPEN,
  IntentKind.FOCUS,
  IntentKind.CLOSE,
  IntentKind.ASK,
  IntentKind.REPLY,
  IntentKind.NOTIFY,
])

test("the intent kinds are the fixed six, numbered 1 to 6", () => {
  const numbers = Object.values(IntentKind).filter((v): v is number => typeof v === "number" && v !== 0)
  expect(numbers.sort()).toEqual([1, 2, 3, 4, 5, 6])
  expect(CAPABILITIES).toContain("intents.v1")
})

test("an intent rides ServerEvent.intent", () => {
  const ev = create(ServerEventSchema, {
    intent: { id: "i1", kind: IntentKind.OPEN, from: "plugin:manager", view: { kind: ViewKind.MOUNT, plugin: "manager", mount: "panel.plugins" } },
  })
  const back = fromBinary(ServerEventSchema, toBinary(ServerEventSchema, ev))
  expect(back.intent?.id).toBe("i1")
  expect(back.intent?.view?.mount).toBe("panel.plugins")
  expect(KNOWN.has(back.intent?.kind ?? 0)).toBe(true)
})

test("an intent of a kind from a newer server decodes, and its kind is not a known one", () => {
  const bytes = toBinary(IntentSchema, create(IntentSchema, { id: "i2", kind: 7 as IntentKind, from: "server" }))
  const got = fromBinary(IntentSchema, bytes)
  expect(got.id).toBe("i2")
  expect(got.kind as number).toBe(7)
  expect(KNOWN.has(got.kind)).toBe(false)
})
