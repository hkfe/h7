// What a notice says of a problem besides its words: its details to open,
// and a button for each thing that can be done (src/connection/problem.ts).

import { afterEach, expect, test } from "bun:test"

import { create, toBinary } from "@bufbuild/protobuf"
import { NoticeEventSchema } from "@h7/client/pb/h7/svc/thread_pb"
import { ErrorClass, ProblemSchema, Severity } from "@h7/client/pb/h7/svc/problems_pb"
import { Codes, problemOf } from "@h7/client"

import { shownProblem } from "../src/connection/problem"
import { logDecoders } from "../src/connection/sdk/decode"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const NODE = "h7://you/laptop"
const shown = (code: string, from = "server", cause = "") => shownProblem(problemOf({ code, message: "said", cause, from }))

test("each class has its buttons, and a code from nowhere has none", () => {
  const steps = (code: string, from?: string) => shown(code, from).steps
  expect(steps(Codes.CONFIG_INVALID)).toEqual([{ label: "Settings", view: { kind: "settings" } }])
  expect(steps(Codes.PLUGIN_REFUSED, "plugin:git")).toEqual([{ label: "Plugins", view: { kind: "plugins" } }])
  expect(steps(Codes.PLUGIN_ERROR, "plugin:git")).toEqual([{ label: "Plugin log", view: { kind: "log", plugin: "git" } }])
  expect(steps(Codes.BACKEND_BAD_LINE)).toEqual([{ label: "Choose an agent", view: { kind: "picker", option: "backend" } }])
  // Nobody named whose grant or log it is.
  expect(steps(Codes.PLUGIN_REFUSED)).toBeUndefined()
  // May succeed later, but a notice does not know what was asked.
  expect(steps(Codes.CONFIG_STALE)).toBeUndefined()
  expect(steps("h7/from_a_newer_server")).toBeUndefined()
})

test("the words are the server's with the code, the level is the code's, and the fix and cause are the details", () => {
  const problem = shown(Codes.PLUGIN_ERROR, "plugin:git", "line 3")
  expect(problem.text).toStartWith(`said [${Codes.PLUGIN_ERROR}]\n`)
  expect(problem.level).toBe("error")
  expect(problem.detail).toBe("read the error in the plugin log and fix the code that raised it\nline 3")
  expect(shown(Codes.CONFIG_INVALID).detail).toBeUndefined()
})

test("a notice in a thread's log: with a code by its problem, without one as it is", () => {
  const notice = (init: Parameters<typeof create<typeof NoticeEventSchema>>[1]) =>
    logDecoders().decode({ seq: 1, tsMs: 0, kind: "thread.notice", payload: toBinary(NoticeEventSchema, create(NoticeEventSchema, init)) } as never)
  expect(notice({ text: "compacted", level: 1 })).toEqual([{ kind: "notice", text: "compacted", level: "info" }])
  const problem = create(ProblemSchema, { code: "git/gone", next: "look again", class: ErrorClass.PLUGIN, severity: Severity.WARN, cause: "no folder", from: "plugin:git" })
  expect(notice({ text: "no repository", code: "git/gone", problem })).toEqual([
    { kind: "notice", text: "no repository [git/gone]\nlook again", level: "warn", detail: "no folder", steps: [{ label: "Plugin log", view: { kind: "log", plugin: "git" } }] },
  ])
})

test("the home screen shows the details under the line, and a button opens its view", async () => {
  const w = await openSdkWindow(new Clock(), ["one"], undefined)
  closers.push(w.end)
  const at = `${NODE}/svc/notices/notice/n1`
  const problem = create(ProblemSchema, { code: "git/gone", class: ErrorClass.PLUGIN, severity: Severity.WARN, cause: "no folder", from: "plugin:git" })
  w.gw.set(at, "Notice", "code", "git/gone")
  w.gw.set(at, "Notice", "problem", toBinary(ProblemSchema, problem))
  w.gw.set(at, "Notice", "message", "no repository")
  await waitFor(() => w.has(".home .notice-steps button"), "the notice")
  expect(w.text(".notice-more summary")).toStartWith("no repository [git/gone]")
  expect(w.text(".notice-own")).toBe("no folder")
  expect(w.text(".notice-steps button")).toBe("Plugin log")
  w.get(".notice-steps button").click()
  await waitFor(() => w.app.intents.log?.plugin === "git", "the log")
})

test("in a chat too, and one that came before a chat was open keeps its details in it", async () => {
  const w = await openSdkWindow(new Clock(), ["one"], undefined)
  closers.push(w.end)
  const raise = (at: string) => {
    w.gw.set(at, "Notice", "code", Codes.CONFIG_INVALID)
    w.gw.set(at, "Notice", "problem", { code: Codes.CONFIG_INVALID, class: "config", severity: "error", cause: at.slice(-2), from: "server" } as never)
    w.gw.set(at, "Notice", "message", "a bad limit")
  }
  raise(`${NODE}/svc/notices/notice/n1`)
  await waitFor(() => w.has(".home .notice-steps"), "the notice")
  await w.open(w.threads[0]!)
  raise(`${NODE}/svc/notices/notice/n2`)
  const kept = () => w.app.session.page!.transcript.items.flatMap((item) => (item.kind === "notice" ? [[item.detail, item.steps?.[0]?.label, item.level]] : []))
  await waitFor(() => kept().length === 2, "both")
  expect(kept()).toEqual([["n1", "Settings", "error"], ["n2", "Settings", "error"]])
})
