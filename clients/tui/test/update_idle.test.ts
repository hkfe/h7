// `h7 stop --when-idle`, as `h7 update` runs it: the server stops only
// once no thread runs a turn or waits for an answer.

import { expect, test } from "bun:test"

import { MockServer } from "../mock/server"
import { Client, ServerError } from "../src/connection/client"
import type { SessionInfo } from "../src/protocol"
import { App } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { busyLines, waitIdleAndStop, whenIdleFailed, type IdleServer } from "../src/update"
import { plain } from "../src/view/text"
import { demo, freshAddress, waitFor } from "./helpers"

const thread = (over: Partial<SessionInfo>): SessionInfo => ({
  session_id: "s1",
  rev: 1,
  title: "fix the tests",
  pinned: false,
  cwd: "/work/app",
  mode: "default",
  busy: false,
  waiting: false,
  attached_clients: 1,
  ...over,
})

test("what a waiting update lists: running turns and open approvals", () => {
  expect(busyLines([thread({}), thread({ session_id: "s2", dormant: true })])).toEqual([])
  expect(
    busyLines([
      thread({ busy: true, action: "Bash cargo test" }),
      thread({ session_id: "s2", title: "", busy: true, waiting: true, asks: "Bash gh pr create" }),
    ]),
  ).toEqual(["fix the tests: a turn is running (Bash cargo test)", "/work/app: waits for an answer (Bash gh pr create)"])
})

/** A server whose threads go idle after `rounds` lists. */
function fakeServer(rounds: number, refuseReady = false) {
  const sent: string[] = []
  let lists = 0
  const server: IdleServer = {
    async request(request) {
      sent.push(request.type)
      if (request.type === "server.update_ready" && refuseReady) throw new Error("unknown request")
      if (request.type === "sessions.list") {
        lists++
        return { sessions: lists <= rounds ? [thread({ busy: true })] : [thread({})] }
      }
      return {}
    },
  }
  return { server, sent }
}

test("an update during a turn stops the server only after the turn ends", async () => {
  const { server, sent } = fakeServer(3)
  const said: string[] = []
  await waitIdleAndStop(server, { version: "0.5.1", say: (t) => said.push(t), sleep: async () => {} })
  expect(sent).toEqual(["server.update_ready", "sessions.list", "sessions.list", "sessions.list", "sessions.list", "server.stop"])
  // The list is said once, not at every look.
  expect(said).toEqual([
    "H7 0.5.1 is ready. It switches once these are done (to switch at once: Ctrl+C, then run the same command with --now):",
    "  fix the tests: a turn is running",
    "every thread is idle: switching",
  ])
})

test("an idle server stops at once, and an older one that does not know update_ready still waits", async () => {
  const idle = fakeServer(0)
  await waitIdleAndStop(idle.server, { version: "0.5.1", say: () => {}, sleep: async () => {} })
  expect(idle.sent).toEqual(["server.update_ready", "sessions.list", "server.stop"])
  const older = fakeServer(1, true)
  await waitIdleAndStop(older.server, { version: "0.5.1", say: () => {}, sleep: async () => {} })
  expect(older.sent).toEqual(["server.update_ready", "sessions.list", "sessions.list", "server.stop"])
  // No version (a plain `h7 stop --when-idle`): nothing to tell the windows.
  const plain = fakeServer(0)
  await waitIdleAndStop(plain.server, { say: () => {}, sleep: async () => {} })
  expect(plain.sent).toEqual(["sessions.list", "server.stop"])
})

test("a window says an update is ready while h7 update waits, and stops saying it when the updater goes", async () => {
  const address = freshAddress()
  const server = new MockServer(demo)
  await server.listen(address)
  const window = await Client.connect(address)
  const app = new App(window, { cwd: "/work/demo", version: "0.1.0", clipboard: async () => undefined })
  try {
    await app.open()
    expect(plain(statusLine(app, 100))).not.toContain("ready")
    const updater = await Client.connectAny(address)
    await updater.request({ type: "server.update_ready", version: "0.5.1" })
    await waitFor(() => app.updateReady === "0.5.1", "update_ready")
    expect(plain(statusLine(app, 100))).toContain("update 0.5.1 ready, switches when idle")
    // A window that comes while it waits hears it too.
    const late = await Client.connect(address)
    const heard: (string | undefined)[] = []
    await waitFor(() => late.updateReady === "0.5.1", "update_ready after hello")
    late.onUpdate((version) => heard.push(version))
    // Told at once of the one that waits already.
    expect(heard).toEqual(["0.5.1"])
    updater.close()
    await waitFor(() => app.updateReady === undefined, "the update to be called off")
    expect(plain(statusLine(app, 100))).not.toContain("ready")
    late.close()
  } finally {
    window.close()
    await server.close()
  }
})

test("h7 stop --when-idle: a server gone is done, any other error fails", () => {
  expect(whenIdleFailed(new Error("the server closed the connection"), true)).toEqual({ code: 0, text: "" })
  expect(whenIdleFailed(new TypeError("sessions is undefined"), false)).toEqual({
    code: 1,
    text: "h7: h7-server did not stop: sessions is undefined",
  })
  expect(whenIdleFailed(new ServerError("busy", "refused"), true).code).toBe(1)
})
