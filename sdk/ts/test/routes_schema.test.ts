import { expect, test } from "bun:test"

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { Warnings } from "../src/client/warnings"
import { KINDS } from "../src/gen/kinds"
import { decodeRouteChange, decodeSeedKind, decodeSummaryMaker, decodeTurnPurpose } from "../src/gen/thread"
import { RouteChangedEventSchema, RouteChange, TextEventSchema } from "../src/gen/pb/h7/svc/thread_pb"

test("the route log kinds reach clients with a summary", () => {
  const kinds = ["thread.route_requested", "thread.route_changed", "thread.context_summary", "thread.seed_sent"] as const
  for (const kind of kinds) expect(KINDS[kind].summary).not.toBe("")
  const changed = create(RouteChangedEventSchema, {
    route: { backend: "codex", model: "gpt-5" },
    from: { backend: "claude" },
    kind: RouteChange.SESSION,
    by: "person",
  })
  const back = fromBinary(KINDS["thread.route_changed"].schema, toBinary(RouteChangedEventSchema, changed))
  expect(back).toMatchObject({ route: { backend: "codex", model: "gpt-5" }, by: "person" })
})

test("the route enums decode to their names", () => {
  const w = new Warnings()
  expect(decodeRouteChange(RouteChange.MODEL, w)).toBe("model")
  expect(decodeTurnPurpose("summary", w)).toBe("summary")
  expect(decodeSeedKind(3, w)).toBe("session_file")
  expect(decodeSummaryMaker(3, w)).toBe("cut")
  expect(w.current()).toEqual([])
})

test("an entry written before routes has no origin", () => {
  const old = fromBinary(TextEventSchema, toBinary(TextEventSchema, create(TextEventSchema, { text: "hi" })))
  expect(old.origin).toBeUndefined()
})
