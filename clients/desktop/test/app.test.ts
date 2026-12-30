// The window's state on a fake transport: the link's states, the threads
// and the plugin views, and what the smoke run opens.

import { expect, test } from "bun:test"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import type { OpenTransport, TransportHandlers } from "../src/connection/transport"
import type { ClientMessage, ServerMessage, SessionInfo, ViewNode } from "../src/protocol"
import { App } from "../src/state/app"
import { label } from "../src/state/threads"

const info = (session_id: string, more: Partial<SessionInfo> = {}): SessionInfo => ({
  session_id,
  rev: 1,
  title: "",
  pinned: false,
  cwd: "/work",
  mode: "default",
  busy: false,
  waiting: false,
  attached_clients: 0,
  ...more,
})

const text = (s: string): ViewNode => ({ t: "Text", p: { text: s } })

/** A server in memory: it keeps what it was sent and answers what `answers` says. */
class FakeServer {
  sent: ClientMessage[] = []
  sessions: SessionInfo[] = []
  version = "0.5.0"
  /** Why the next connections fail; they work without. */
  down: Error | undefined
  /** Request types that get no answer. */
  silent = new Set<string>()
  private handlers: TransportHandlers | undefined

  readonly open: OpenTransport = async (_declared, handlers) => {
    if (this.down) throw this.down
    this.handlers = handlers
    return {
      hello: { protocol: 8, server_version: this.version, epoch: 1, conn: 1, caps: ["view"] },
      send: (line) => this.receive(JSON.parse(line) as ClientMessage),
      close: () => {},
    }
  }

  say(message: ServerMessage) {
    this.handlers!.message(message)
  }

  drop() {
    this.handlers!.closed()
  }

  /** The requests of `type` sent so far, without their ids. */
  requests(type: string) {
    return this.sent.filter((m) => m.type === type).map(({ id: _, ...rest }) => rest)
  }

  private receive(message: ClientMessage) {
    this.sent.push(message)
    if (this.silent.has(message.type)) return
    queueMicrotask(() => this.say({ type: "ok", id: message.id, result: this.answer(message) }))
  }

  private answer(message: ClientMessage): unknown {
    if (message.type === "sessions.list") return { sessions: this.sessions }
    if (message.type !== "session.open") return {}
    const session = this.sessions.find((s) => s.session_id === message.session_id) ?? info("new", { cwd: message.cwd })
    return { session, transcript: [], more: false, seq: 0 }
  }
}

/** Lets everything already under way finish. */
const settled = () => Bun.sleep(5)

async function world(sessions: SessionInfo[] = []) {
  const server = new FakeServer()
  server.sessions = sessions
  const connect = () => Client.connect(server.open)
  const link = new Link(await connect(), { connect, windowMs: 0, stoppedMs: 0, sleep: () => Bun.sleep(1) })
  const app = new App(link)
  return { server, app, link }
}

test("a connected app has the server's version, protocol and threads, and opens none", async () => {
  const { server, app } = await world([info("a", { title: "first" }), info("b", { name: "named", title: "second" })])
  expect(app.status).toBe("connected")
  expect(app.serverVersion).toBe("0.5.0")
  expect(app.protocol).toBe(8)
  expect(app.listed).toBe(false)
  await app.list()
  expect(app.listed).toBe(true)
  expect(app.sessions.map(label)).toEqual(["first", "named"])
  expect(server.sent.map((m) => m.type)).toEqual(["sessions.list"])
})

test("sessions_changed adds, updates and removes threads, and an older record is ignored", async () => {
  const { server, app } = await world()
  let changes = 0
  app.threads.watch.on(() => changes++)
  server.say({ type: "sessions_changed", sessions: [info("a", { rev: 3, title: "now" }), info("b")], full: true })
  expect(changes).toBe(1)
  server.say({ type: "sessions_changed", sessions: [info("a", { rev: 2, title: "before" })] })
  expect(app.sessions.map((s) => s.title)).toEqual(["now", ""])
  server.say({ type: "sessions_changed", sessions: [], removed: ["a"] })
  // A late record does not bring it back.
  server.say({ type: "sessions_changed", sessions: [info("a", { rev: 4 })] })
  expect(app.sessions.map((s) => s.session_id)).toEqual(["b"])
  // A full list starts over.
  server.say({ type: "sessions_changed", sessions: [info("a")], full: true })
  expect(app.sessions.map((s) => s.session_id)).toEqual(["a"])
})

test("views are mounted and patched, and one a patch does not fit is asked for once", async () => {
  const { server, app } = await world()
  const surface = { kind: "segment", bar: "status", order: 0 } as const
  const shown = () => app.views.segments("status").map((v) => v.tree.p.text)
  server.say({ type: "view.mount", view: "status/status#w1", window: 1, surface, rev: 1, tree: text("one") })
  server.say({ type: "view.patch", view: "status/status#w1", rev: 2, ops: [{ op: "set", path: [], props: { text: "two" } }] })
  expect(shown()).toEqual(["two"])
  server.say({ type: "view.patch", view: "status/status#w1", rev: 5, ops: [] })
  server.say({ type: "view.patch", view: "status/status#w1", rev: 6, ops: [] })
  expect(server.requests("view.resync")).toEqual([{ type: "view.resync", view: "status/status#w1" }])
  expect(shown()).toEqual(["two"])
  server.say({ type: "view.mount", view: "status/status#w1", window: 1, surface, rev: 6, tree: text("six") })
  expect(shown()).toEqual(["six"])
})

test("a dropped link drops the views and comes back with the new server's version and threads", async () => {
  const { server, app } = await world([info("a")])
  await app.list()
  server.say({ type: "view.mount", view: "git/branch#w1", window: 1, surface: { kind: "segment", bar: "top", order: 0 }, rev: 1, tree: text("main") })
  const seen: string[] = []
  app.watch.on(() => seen.push(app.status))
  server.version = "0.5.1"
  server.drop()
  expect(app.status).toBe("reconnecting")
  expect(app.views.size).toBe(0)
  expect(app.listed).toBe(false)
  // What it knew stays in sight while it waits.
  expect(app.serverVersion).toBe("0.5.0")
  expect(app.sessions.length).toBe(1)
  await settled()
  expect(app.status).toBe("connected")
  expect(app.serverVersion).toBe("0.5.1")
  expect(app.listed).toBe(true)
  expect(seen[0]).toBe("reconnecting")
})

test("a link that cannot come back is gone, with the reason", async () => {
  const { server, app } = await world()
  server.down = new Error("nothing listens")
  server.drop()
  await settled()
  expect(app.status).toBe("gone")
  expect(app.reason).toBe("nothing listens")
})

test("a server stopped on purpose shows as stopped", async () => {
  const { server, app } = await world()
  server.down = new Error("nothing listens")
  server.say({ type: "server_stopping" })
  server.drop()
  expect(app.status).toBe("stopped")
  await settled()
  // Nothing went wrong, so it stays so once nobody looks for a server any more.
  expect(app.status).toBe("stopped")
  expect(app.reason).toBe("none was started since")
})

test("a list asked for before a drop does not count after it", async () => {
  const { server, app } = await world([info("a")])
  server.silent.add("sessions.list")
  const asked = app.list().catch(() => "dropped")
  server.drop()
  expect(await asked).toBe("dropped")
  expect(app.listed).toBe(false)
})

test("a list answered just as the link drops does not count", async () => {
  const { server, app } = await world()
  server.silent.add("sessions.list")
  const asked = app.list()
  server.say({ type: "ok", id: server.sent[0]!.id, result: { sessions: [info("a")] } })
  server.drop()
  await asked
  expect(app.listed).toBe(false)
  expect(app.sessions).toEqual([])
})

test("a resync that fails is asked again at the next patch that does not fit", async () => {
  const { server, app } = await world()
  server.silent.add("view.resync")
  const view = "status/status#w1"
  server.say({ type: "view.mount", view, window: 1, surface: { kind: "segment", bar: "bottom", order: 0 }, rev: 1, tree: text("one") })
  server.say({ type: "view.patch", view, rev: 5, ops: [] })
  server.say({ type: "error", id: server.sent.at(-1)!.id, code: "internal", message: "no" })
  await settled()
  server.say({ type: "view.patch", view, rev: 6, ops: [] })
  expect(server.requests("view.resync")).toHaveLength(2)
  expect(app.views.size).toBe(1)
})

test("the smoke run opens a new thread, gives it a model and leaves the others alone", async () => {
  const { server, app } = await world([info("mine", { model: "opus" })])
  await app.list()
  server.sessions = [...server.sessions, info("new", { cwd: "/" })]
  await app.openForSmoke()
  expect(server.sent.map(({ id: _, ...rest }) => rest)).toEqual([
    { type: "sessions.list" },
    { type: "session.open", cwd: "/" },
    { type: "session.set_model", session_id: "new", model: "opus" },
    { type: "sessions.list" },
    { type: "session.open", session_id: "new", cwd: "/", full: true },
    { type: "ui.load", cwd: "/" },
  ])
  expect(app.session.info?.session_id).toBe("new")
})
