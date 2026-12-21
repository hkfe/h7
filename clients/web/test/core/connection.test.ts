import { afterEach, expect, it } from "vitest"

import { Connection } from "../../src/core/connection"
import { createCore } from "../../src/core/store"
import { FALLBACK } from "../../src/core/theme"
import { type Mock, startMock } from "../../mock/gateway"
import { socketsFor, until } from "../helpers"

let mock: Mock | undefined
let connection: Connection | undefined
afterEach(async () => {
  connection?.close()
  await mock?.close()
  mock = connection = undefined
})

const thread = {
  session: { session_id: "s1", chat_id: "c1", rev: 1, title: "One", pinned: false, cwd: "/p", mode: "default", busy: false, waiting: false, attached_clients: 0 },
  transcript: [{ kind: "user" as const, text: "hi" }],
}

function connect(m: Mock, token = m.token) {
  connection = new Connection({ origin: `http://127.0.0.1:${m.port}`, token, socket: socketsFor(m.port), retryMs: [20] })
  return connection
}

it("comes back after a drop and reopens the thread", async () => {
  mock = await startMock({ script: { cwd: "/p", threads: [thread], ui: [{ kind: "theme", name: "night", colors: { accent: "#00ff00" } }] } })
  const set = new Map<string, string>()
  const core = createCore(connect(mock), { root: { style: { setProperty: (k, v) => void set.set(k, v) } } })
  const opens: boolean[] = []
  core.connection.onOpen((_c, first) => opens.push(first))
  await core.start()
  await until(() => core.status() === "open")
  expect(core.info()?.cwd).toBe("/p")
  await until(() => core.themeName() === "night")
  expect(set.get("--h7-accent")).toBe("#00ff00")
  expect(core.palette().bg).toBe(FALLBACK.bg)
  await until(() => core.sessions().length === 1)
  await core.open({ session_id: "s1" })
  expect(core.thread()?.events).toEqual([{ kind: "user", text: "hi" }])

  mock.drop(4000)
  await until(() => opens.length === 2)
  expect(opens).toEqual([true, false])
  await until(() => core.status() === "open")
  // The reopen is a second session.open for s1.
  await until(() => mock!.received.filter((m) => m.type === "session.open").length === 2)
  expect(core.thread()?.session.session_id).toBe("s1")
})

it("adds live events to the open thread", async () => {
  mock = await startMock({ script: { cwd: "/p", threads: [structuredClone(thread)] } })
  const core = createCore(connect(mock), { root: { style: { setProperty: () => undefined } } })
  await core.start()
  await until(() => core.status() === "open")
  await core.open({ session_id: "s1" })
  await core.request({ type: "session.send", session_id: "s1", text: "go" })
  await until(() => core.thread()!.events.some((e) => e.kind === "approval_needed"))
  const approval = core.thread()!.events.find((e) => e.kind === "approval_needed")!
  if (approval.kind !== "approval_needed") throw new Error()
  expect(approval.input).toEqual({ command: "ls -la" })
  await core.request({ type: "session.approve", session_id: "s1", request_id: approval.request_id, decision: "allow" })
  await until(() => core.thread()!.events.some((e) => e.kind === "turn_ended"))
})

it("says denied for a token the gateway refuses, and stops trying", async () => {
  mock = await startMock()
  const core = createCore(connect(mock, "stale"), { root: { style: { setProperty: () => undefined } } })
  await core.start()
  expect(core.status()).toBe("denied")
  expect(mock.received).toEqual([])
})
