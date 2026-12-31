// H7Error's classification (error codes spec 9.5 and 10.1): from the
// server's Problem, else from the generated CODES table, else class h7 with
// one warning. The SDK's own codes read CODES.
import { create } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { fromServiceError } from "../src/client/rpc"
import { Warnings } from "../src/client/warnings"
import { asH7, H7Error, problemOf, sdkMessage, type SdkCode } from "../src/errors"
import { CODES } from "../src/gen/errors"
import { ServiceErrorSchema } from "../src/gen/pb/h7/svc/common_pb"
import { ErrorClass, Fixer, ProblemSchema, Retry, Severity, Show } from "../src/gen/pb/h7/svc/problems_pb"

test("a server's Problem gives the class and the rest", () => {
  const problem = create(ProblemSchema, {
    code: "h7/plugin_conflict",
    message: "two plugins",
    next: "turn one off",
    fix: "rename the command",
    class: ErrorClass.PLUGIN,
    severity: Severity.WARN,
    fixer: Fixer.AUTHOR,
    retry: Retry.NO,
    show: Show.TITLE,
    retryAfterMs: 0n,
    from: "plugin:git-sync",
  })
  const e = fromServiceError(create(ServiceErrorSchema, { code: "h7/conflict", message: "two plugins", next: "turn one off", problem }))
  // The legacy code stays the old name; the classification is the Problem's.
  expect([e.code, e.class, e.severity, e.fixer, e.retry, e.show, e.fix, e.from]).toEqual(["h7/conflict", "plugin", "warn", "author", "no", "title", "rename the command", "plugin:git-sync"])
})

test("an older server's error without a Problem gets its class from the table", () => {
  const warnings = new Warnings()
  const e = fromServiceError(create(ServiceErrorSchema, { code: "h7/busy", message: "busy", next: "wait" }), warnings)
  const spec = CODES["h7/busy"]
  expect([e.class, e.severity, e.fixer, e.retry, e.show, e.from]).toEqual([spec.class, spec.severity, spec.fixer, spec.retry, spec.show, "server"])
  expect(warnings.current()).toEqual([])
  // An old name reads its new code's entry.
  const old = new H7Error("h7/conflict", "two plugins")
  expect(old.class).toBe(CODES["h7/plugin_conflict"].class)
})

test("an unknown code is class h7 and warns once", () => {
  const warnings = new Warnings()
  const e = fromServiceError(create(ServiceErrorSchema, { code: "h7/from_the_future", message: "new" }), warnings)
  fromServiceError(create(ServiceErrorSchema, { code: "h7/from_the_future", message: "again" }), warnings)
  expect([e.class, e.severity, e.fixer, e.retry, e.show]).toEqual(["h7", "error", "h7", "no", "title"])
  expect(warnings.current()).toEqual([{ kind: "unknown_code", detail: "h7/from_the_future" }])
})

test("a class value this client does not know is unknown and warns", () => {
  const warnings = new Warnings()
  const p = problemOf({ code: "h7/x", message: "m", problem: create(ProblemSchema, { code: "h7/x", class: 99 as ErrorClass, severity: Severity.ERROR, fixer: Fixer.NONE, retry: Retry.YES, show: Show.MESSAGE }) }, warnings)
  expect(p.class).toBe("unknown")
  expect(warnings.current()).toEqual([{ kind: "unknown_enum", detail: "ErrorClass:99" }])
})

test("the SDK's own codes read CODES and keep their old words", () => {
  const e = H7Error.sdk("h7/sdk_key", "no file")
  expect([e.message, e.next, e.class, e.from]).toEqual(["the client key could not be read: no file", CODES["h7/sdk_key"].next, "setup", "client"])
  expect(sdkMessage("h7/sdk_not_plugin_action")).toBe("not a plugin's action")
  // The old SDK_ERRORS words, exactly.
  expect(sdkMessage("h7/sdk_decode")).toBe("a message from the server could not be read")
  expect(sdkMessage("h7/sdk_bad_frame")).toBe("a broken frame on the pipe")
  expect(sdkMessage("h7/sdk_frame_too_large")).toBe("a frame over the size limit")
  expect(sdkMessage("h7/sdk_timeout")).toBe("no answer in time")
  expect(sdkMessage("h7/sdk_closed")).toBe("the connection is closed")
  // Every SDK code's message is its title as a phrase.
  for (const code of Object.keys(CODES).filter((c) => c.startsWith("h7/sdk_")) as SdkCode[]) {
    expect(sdkMessage(code).toLowerCase()).toBe(CODES[code].title.toLowerCase())
  }
  const wrapped = asH7(new Error("pipe broke"))
  expect([wrapped.code, wrapped.message, wrapped.causeText]).toEqual(["h7/sdk_closed", "the connection is closed: pipe broke", "Error: pipe broke"])
})
