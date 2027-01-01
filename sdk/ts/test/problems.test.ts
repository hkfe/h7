// How a client shows a problem (error codes spec 10.1): present() for each
// class, the retry and fatal helpers, isCode across a rename, and the link
// sets generated from each code's link key (spec 6.5).
import { create } from "@bufbuild/protobuf"
import { expect, test } from "bun:test"

import { ATTACH_FATAL, FATAL_CODES, isCode, isFatal, isRetryable, NOT_PAIRED, present } from "../src/client/problems"
import { H7Error, type Problem } from "../src/errors"
import { CODES, Codes, RENAMED } from "../src/gen/errors"
import { Tone, ViewKind } from "../src/gen/pb/h7/svc/intents_pb"
import { ErrorClass, ProblemSchema, Retry, Severity } from "../src/gen/pb/h7/svc/problems_pb"
import * as dialer from "../src/wire/dialer"
import * as pairing from "../src/model/pairing"

function problem(over: Partial<Problem>): Problem {
  return { code: "h7/x", message: "it failed", next: "do this", fix: "", cause: "", class: "input", severity: "error", fixer: "person", retry: "no", show: "message", from: "server", ...over }
}

/** The actions as short words, for one expect. */
function actions(p: Problem): string[] {
  return present(p).actions.map((a) => (a.kind === "open" ? `open ${ViewKind[a.view.kind]} ${a.view.plugin ?? a.view.pluginLog ?? a.view.option ?? ""}`.trim() : a.kind))
}

test("present gives each class its action", () => {
  const cases: [Partial<Problem>, string[]][] = [
    [{ class: "input" }, []],
    [{ class: "grant", from: "plugin:git-sync" }, ["open PLUGINS git-sync"]],
    [{ class: "grant", from: "server" }, []],
    [{ class: "config" }, ["open SETTINGS"]],
    [{ class: "setup" }, []],
    [{ class: "network", retry: "yes" }, ["retry"]],
    [{ class: "network", retry: "no" }, []],
    [{ class: "backend" }, ["open PICKER backend"]],
    [{ class: "plugin", from: "plugin:git" }, ["open LOG git"]],
    [{ class: "plugin", from: "server" }, []],
    [{ class: "state" }, []],
    [{ class: "limit", retry: "yes" }, ["retry"]],
    [{ class: "limit", retry: "no" }, []],
    [{ class: "transient", retry: "yes" }, ["retry"]],
    [{ class: "transient", retry: "auto" }, []],
    [{ code: "h7/actor_failed", class: "h7", fixer: "h7" }, ["report"]],
    [{ class: "info", severity: "info" }, []],
    [{ class: "unknown" }, []],
  ]
  for (const [over, want] of cases) expect([over, actions(problem(over))]).toEqual([over, want])
})

test("an unknown code from an older server has no actions and tone error (spec 10.3)", () => {
  const e = new H7Error("h7/from_the_future", "something new failed", { from: "server" })
  expect(e.class).toBe("h7")
  const p = present(e)
  expect([p.tone, p.headline, p.actions]).toEqual([Tone.ERROR, "something new failed", []])
})

test("present takes its tone from severity; an unknown class or severity is error", () => {
  const cases: [Partial<Problem>, Tone][] = [
    [{ severity: "info" }, Tone.NORMAL],
    [{ severity: "warn" }, Tone.WARN],
    [{ severity: "error" }, Tone.ERROR],
    [{ severity: "fatal" }, Tone.ERROR],
    [{ severity: "unknown" }, Tone.ERROR],
    [{ class: "unknown", severity: "info" }, Tone.ERROR],
  ]
  for (const [over, want] of cases) expect([over, present(problem(over)).tone]).toEqual([over, want])
})

test("present shows the server's words, the details and the retry time", () => {
  const p = present(problem({ class: "transient", retry: "auto", retryAfterMs: 1500, fix: "add the scope", cause: "timed out" }))
  expect(p).toEqual({ tone: Tone.ERROR, headline: "it failed", next: "do this", detail: "add the scope\ntimed out", actions: [], retryInMs: 1500 })
  // No retry time when the same request fails again.
  expect(present(problem({ retry: "no", retryAfterMs: 1500 })).retryInMs).toBeUndefined()
  // A known code with no words of its own shows its title and next from CODES.
  const busy = present(problem({ code: Codes.BUSY, message: "", next: "" }))
  expect([busy.headline, busy.next]).toEqual([CODES["h7/busy"].title, CODES["h7/busy"].next])
  // An unknown code with no words shows the code.
  expect(present(problem({ code: "git/odd", message: "", class: "unknown" })).headline).toBe("git/odd")
})

test("present takes an H7Error", () => {
  const e = new H7Error("h7/plugin_task_failed", "the task failed", { next: "read the plugin log", problem: create(ProblemSchema, { code: "h7/plugin_task_failed", class: ErrorClass.PLUGIN, severity: Severity.ERROR, retry: Retry.NO, from: "plugin:git" }) })
  expect(present(e).actions).toEqual([{ kind: "open", view: expect.objectContaining({ kind: ViewKind.LOG, pluginLog: "git" }) }])
})

test("isRetryable is retry yes", () => {
  expect(isRetryable(new H7Error(Codes.SDK_TIMEOUT, "no answer"))).toBe(true)
  expect(isRetryable(new H7Error(Codes.SDK_NOT_ATTACHED, "wait"))).toBe(false)
  expect(isRetryable(new H7Error(Codes.BAD_ARGUMENT, "bad"))).toBe(false)
})

test("isFatal is severity fatal or an h7/ code with a link", () => {
  expect(isFatal(new H7Error(Codes.WIRE_BAD_PROOF, "bad proof"))).toBe(true)
  expect(isFatal(new H7Error(Codes.DENIED, "denied"))).toBe(true)
  expect(isFatal(new H7Error(Codes.SDK_BAD_FRAME, "corrupt"))).toBe(false)
  const fatal = create(ProblemSchema, { code: "h7/x", severity: Severity.FATAL, class: ErrorClass.H7 })
  expect(isFatal(new H7Error("h7/x", "the end", { problem: fatal }))).toBe(true)
  // A plugin's code is never fatal for a link, whatever its name.
  expect(isFatal(new H7Error("wire_bad_proof/x", "not ours"))).toBe(false)
})

test("isCode follows a rename both ways", () => {
  const [old, to] = Object.entries(RENAMED)[0]!
  expect(isCode(new H7Error(old, "m"), to.new)).toBe(true)
  expect(isCode(new H7Error(to.new, "m"), old)).toBe(true)
  expect(isCode({ code: "h7/conflict" }, Codes.PLUGIN_CONFLICT)).toBe(true)
  expect(isCode(new H7Error(Codes.BUSY, "m"), Codes.SDK_TIMEOUT)).toBe(false)
  expect(isCode(undefined, Codes.BUSY)).toBe(false)
  expect(isCode("h7/busy", Codes.BUSY)).toBe(false)
})

test("the link sets are exactly spec 6.5's table", () => {
  const fatal = ["h7/wire_refused", "h7/wire_version", "h7/wire_feature_missing", "h7/wire_bad_key", "h7/wire_bad_proof", "h7/wire_peer_key", "h7/sdk_wrong_server", "h7/sdk_node_key"]
  const unpaired = ["h7/wire_not_admitted", "h7/sdk_refused"]
  expect([...FATAL_CODES].sort()).toEqual([...fatal, ...unpaired].sort())
  expect([...ATTACH_FATAL].sort()).toEqual([...fatal, ...unpaired, "h7/denied"].sort())
  expect([...NOT_PAIRED].sort()).toEqual([...unpaired].sort())
  // A denied attach does not redial; a corrupt frame still redials.
  expect(ATTACH_FATAL.has("h7/denied")).toBe(true)
  expect(FATAL_CODES.has("h7/denied")).toBe(false)
  expect(FATAL_CODES.has("h7/sdk_bad_frame")).toBe(false)
  // A bad proof is not a pairing problem; h7/client_unpaired is gone.
  expect(NOT_PAIRED.has("h7/wire_bad_proof")).toBe(false)
  expect(ATTACH_FATAL.has("h7/client_unpaired")).toBe(false)
  // The dialer and pairing use the same sets.
  expect(dialer.FATAL_CODES).toBe(FATAL_CODES)
  expect(pairing.NOT_PAIRED).toBe(NOT_PAIRED)
})
