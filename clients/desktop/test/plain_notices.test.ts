// The server's notices for whoever wrote a plugin, in plain words
// (view/notice_words.ts), once for both copies the server keeps.

import { afterEach, expect, test } from "bun:test"

import type { FakeGateway } from "@h7/client/testing"

import { plainNotice } from "../src/view/notice_words"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

const NODE = "h7://you/laptop"
const NEXT = "it restarts by itself, or /plugin reload · /plugin log"
const stopped = (next: string) => `saver stopped: h7/plugin_budget\n  cause:  took longer than 200 ms in src/life.luau\n  next:   ${next}`
const told = (said: string, code = "h7/plugin_error") => `${said} [${code}]\n${NEXT}`

test("a stopped plugin's notice is one line, and says whether it comes back", () => {
  const back = "it restarts in 30 s, or /plugin reload saver · /plugin log saver"
  for (const said of [stopped(back), `${NODE}/plugin/saver: ${stopped(back)}`, stopped(back).replace(/\s+/g, " ")]) expect(plainNotice(told(said))).toBe("The saver plugin stopped and will restart by itself")
  expect(plainNotice(told(stopped("it stays stopped until /plugin reload saver · /plugin log saver")))).toBe("The saver plugin stopped. To start it again, write /plugin reload saver")
  expect(plainNotice(told(stopped("it may restart by itself, or /plugin reload saver · /plugin log saver")))).toBe("The saver plugin stopped, and may restart by itself")
})

test("lost messages are one line, and other notices stay as they are", () => {
  expect(plainNotice(told("2 accepted message(s) were dropped when this actor stopped", "h7/actor_undelivered"))).toBe("Some messages were lost when a part of H7 stopped")
  expect(plainNotice("disk almost full [h7/store_trouble]")).toBeUndefined()
  expect(plainNotice(told("no reason given"))).toBeUndefined()
})

const raise = (gw: FakeGateway, at: string, message: string) => {
  gw.set(at, "Notice", "code", "h7/plugin_error")
  gw.set(at, "Notice", "level", "warn")
  gw.set(at, "Notice", "message", message)
}
const SAID = stopped("it restarts in 30 s, or /plugin reload saver · /plugin log saver")

test("the home screen shows both copies once, with the one that can be cleared, and its own words under it", async () => {
  const w = await openSdkWindow(new Clock(), ["one", "two"], undefined)
  closers.push(w.end)
  const [kept, service] = [`${NODE}/limits/main/notice/n1`, `${NODE}/svc/notices/notice/n2`]
  raise(w.gw, kept, `${NODE}/plugin/saver: ${SAID}`)
  await waitFor(() => w.has(".home .notice-more"), "the notice")
  expect(w.has(".notice-clear")).toBe(false)
  raise(w.gw, service, SAID)
  await waitFor(() => w.has(".home .notice-clear"), "the copy that can be cleared")
  expect(w.app.session.notices).toHaveLength(1)
  expect(w.text(".notice-more summary")).toStartWith("The saver plugin stopped and will restart by itself")
  expect(w.text(".notice-own")).toContain("took longer than 200 ms in src/life.luau")
  w.gw.remove(kept, "Notice")
  w.gw.remove(service, "Notice")
  await waitFor(() => !w.has(".notice-more"), "the notice gone")
})

test("in a chat it shows once as well, whichever copy comes first", async () => {
  const w = await openSdkWindow(new Clock(), ["one"], 1)
  closers.push(w.end)
  const lines = () => w.app.session.page!.transcript.items.flatMap((item) => (item.kind === "notice" ? [item.id] : []))
  const [kept, service] = [`${NODE}/limits/main/notice/n1`, `${NODE}/svc/notices/notice/n2`]
  raise(w.gw, service, SAID)
  await waitFor(() => lines().length === 1, "the notice")
  raise(w.gw, kept, `${NODE}/plugin/saver: ${SAID}`)
  await new Promise((resolve) => setTimeout(resolve, 30))
  expect(lines()).toEqual([service])
  // The other order.
  w.gw.remove(kept, "Notice")
  w.gw.remove(service, "Notice")
  await waitFor(() => lines().length === 0, "the notice gone")
  const [later, clears] = [`${NODE}/limits/main/notice/n3`, `${NODE}/svc/notices/notice/n4`]
  raise(w.gw, later, `${NODE}/plugin/saver: ${SAID}`)
  await waitFor(() => lines().length === 1, "the notice")
  raise(w.gw, clears, SAID)
  await waitFor(() => lines()[0] === clears, "the copy that can be cleared")
  expect(lines()).toEqual([clears])
})
