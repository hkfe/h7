// The threads the keys open: by place, one on, the one that waits.

import { afterEach, expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { Chat, SessionInfo } from "../src/protocol"
import { App } from "../src/state/app"
import { besideThread, longestWaiting, nextWaiting, pickThread, stepThread } from "../src/state/pick"
import { groupsOf, Threads } from "../src/state/threads"
import { sessionInfo, waitFor } from "./helpers"
import { MockServer, noNative } from "./mock"

let app: App | undefined
afterEach(() => {
  app?.link.close()
  app = undefined
})

/** An app on `mock`, with every thread and chat known. */
async function on(mock: MockServer, threads: number): Promise<App> {
  const connect = () => Client.connect(mock.open)
  app = new App(new Link(await connect(), { connect }), noNative)
  await waitFor(() => app!.sessions.length === threads, "the threads")
  await app.threads.loadChats()
  return app
}

const chat = (id: string): Chat => ({ id, title: id, cwd: "/w", updated_at: 1, pinned: false }) as Chat
const SESSIONS: SessionInfo[] = [
  sessionInfo("new", { since_ms: 9, chat_id: "c-new" }),
  sessionInfo("old", { since_ms: 3 }),
  sessionInfo("asks", { since_ms: 5, waiting: true }),
  sessionInfo("sleeps", { since_ms: 1, dormant: true }),
]
const at = (id: string) => ({ session_id: id, cwd: "/w", title: id })

test("the next thread is the one under it in the sidebar, round at the ends, and never a stored chat", () => {
  const threads = new Threads({} as Link)
  threads.sessionsChanged({ type: "sessions_changed", sessions: SESSIONS })
  threads.chats = [chat("stored")]
  expect(threads.side("all").archived.rows).toHaveLength(1)
  const groups = threads.groups()
  const walk = (step: 1 | -1) => ["asks", "new", "old", "sleeps"].map((id) => besideThread(groups, at(id), step)?.key)
  expect(walk(1)).toEqual(["new", "old", "sleeps", "asks"])
  expect(walk(-1)).toEqual(["sleeps", "asks", "new", "old"])
})

test("from the home screen it is the first or the last; alone, or with none, there is none", () => {
  const groups = groupsOf(SESSIONS)
  expect([besideThread(groups, undefined, 1)?.key, besideThread(groups, undefined, -1)?.key]).toEqual(["asks", "sleeps"])
  expect(besideThread(groupsOf([SESSIONS[0]!]), at("new"), 1)).toBeUndefined()
  expect(besideThread([], undefined, 1)).toBeUndefined()
  // A chat that is in a thread by now.
  expect(besideThread(groups, { chat_id: "c-new", cwd: "/w", title: "" }, 1)?.key).toBe("old")
})

test("the one that waited longest, but not the one shown, one that sleeps or one another window shows", () => {
  const waits = (id: string, since_ms: number, more: Partial<SessionInfo> = {}) => sessionInfo(id, { waiting: true, since_ms, attached_clients: 0, ...more })
  const all = [waits("later", 8), waits("first", 4), waits("shown", 1), waits("asleep", 2, { dormant: true }), waits("other", 3, { attached_clients: 1 }), sessionInfo("idle", { attached_clients: 0 })]
  expect(longestWaiting(all, "shown")?.session_id).toBe("first")
  expect(longestWaiting([waits("shown", 1)], "shown")).toBeUndefined()
})

test("a place opens what is there, and past the end nothing; two quick steps go two on", async () => {
  const mock = new MockServer()
  // With a chat: a thread nobody wrote in goes once it is left.
  for (const n of [1, 2, 3]) mock.thread({ session_id: `t${n}`, chat_id: `c${n}`, title: `t${n}`, since_ms: 10 - n })
  const { session, threads } = await on(mock, 3)
  const order = threads.groups().flatMap((group) => group.rows.map((row) => row.key))
  pickThread(app!, 2)
  await waitFor(() => session.info?.session_id === order[1] && !session.switching, "the second")
  pickThread(app!, 9)
  expect(session.switching).toBeUndefined()
  pickThread(app!, 1)
  await waitFor(() => session.info?.session_id === order[0] && !session.switching, "the first")
  // The second step counts from the thread the first one is still opening.
  stepThread(app!, 1)
  stepThread(app!, 1)
  await waitFor(() => session.info?.session_id === order[2] && !session.switching, "the third")
})

test("the places and steps count the swarms first, as the sidebar shows them", async () => {
  const mock = new MockServer()
  for (const n of [1, 2, 3]) mock.thread({ session_id: `t${n}`, chat_id: `c${n}`, title: `t${n}`, since_ms: 10 - n })
  const { session, swarms } = await on(mock, 3)
  swarms.saw({ chat_id: "c3" })
  pickThread(app!, 1)
  await waitFor(() => session.info?.session_id === "t3" && !session.switching, "the swarm")
  stepThread(app!, 1)
  await waitFor(() => session.info?.session_id === "t1" && !session.switching, "the first thread")
})

test("ctrl+n with nothing that waits says so", async () => {
  const mock = new MockServer()
  mock.thread({ title: "idle" })
  await on(mock, 1)
  nextWaiting(app!)
  expect(app!.tells.now?.text).toBe("No other thread is waiting for you")
  expect(app!.session.switching).toBeUndefined()
})

test("ctrl+n opens the one that waits", async () => {
  const mock = new MockServer()
  mock.thread({ title: "idle" })
  const waits = mock.thread({ title: "waits", waiting: true, attached_clients: 0 })
  await on(mock, 2)
  nextWaiting(app!)
  await waitFor(() => app!.session.info?.session_id === waits, "the one that waits")
})
