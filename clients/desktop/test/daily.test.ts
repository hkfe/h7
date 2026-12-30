// What a full day needs of the page's state: todos, what the window says
// for a moment, what the Rust core did not find, the transcript shown. The
// thread's effort is the catalog's on 0.6 (catalog_pick.test.ts).

import { afterEach, expect, jest, test } from "bun:test"

import { Start } from "../src/state/start"
import { Tells, TELL_MS } from "../src/state/tells"
import { type Reach, showReach, transcriptReach } from "../src/ui/reach"
import { waitFor } from "./helpers"
import { say, sdkApp } from "./sdk_fakes"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

test("a thread's todos are the latest its log said, and another thread has its own", async () => {
  const w = await sdkApp("one", "two")
  closers.push(w.close)
  const [one, two] = w.threads as [string, string]
  const { session } = w.app
  say(w.gw, { kind: "todos", todos: [{ content: "Read", status: "pending" }] }, one)
  await waitFor(() => w.app.sessions.length === 2, "the threads")
  await session.open({ session_id: one, cwd: "/w", title: "one" })
  await waitFor(() => session.todos[0]?.status === "pending", "the todos")
  say(w.gw, { kind: "todos", todos: [{ content: "Read", status: "completed" }] }, one)
  await waitFor(() => session.todos[0]?.status === "completed", "the todos changed")
  await session.open({ session_id: two, cwd: "/w", title: "two" })
  expect(session.todos).toEqual([])
})

test("a tell goes after its time, and the one before does not take it along", () => {
  jest.useFakeTimers()
  try {
    const tells = new Tells()
    tells.tell("a")
    jest.advanceTimersByTime(TELL_MS - 1000)
    tells.tell("b")
    jest.advanceTimersByTime(TELL_MS - 1000)
    expect(tells.now?.text).toBe("b")
    jest.advanceTimersByTime(1000)
    expect(tells.now).toBeUndefined()
  } finally {
    jest.useRealTimers()
  }
})

test("the newest tell is the one that shows, and the same words again are told again", () => {
  const tells = new Tells()
  let told = 0
  tells.watch.on(() => told++)
  tells.tell("Copied")
  const first = tells.now
  tells.tell("Copied")
  expect(tells.now).toEqual({ text: "Copied", level: "info" })
  expect(tells.now).not.toBe(first)
  tells.clear()
  tells.clear()
  expect([tells.now, told]).toEqual([undefined, 3])
})

test("what the core did not find stands until it is read", () => {
  const start = new Start(
    () => Promise.reject(new Error("none")),
    () => {
      throw new Error("no app")
    },
  )
  start.lacking(["claude"])
  expect(start.lacks).toEqual(["claude"])
  start.dismissLacks()
  expect(start.lacks).toEqual([])
})

test("a transcript that goes after the next one came does not take it along", () => {
  const reach = (): Reach => ({ scroll() {}, focus() {}, selectAll() {}, selected: () => "", unseen: () => false })
  const [a, b] = [reach(), reach()]
  const goA = showReach(a)
  const goB = showReach(b)
  goA()
  expect(transcriptReach()).toBe(b)
  goB()
  expect(transcriptReach()).toBeUndefined()
})
