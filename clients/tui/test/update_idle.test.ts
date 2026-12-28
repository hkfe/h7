// `h7 stop --when-idle`, as `h7 update` runs it: the server stops only
// once no thread runs a turn or waits for an answer.

import { expect, test } from "bun:test"

import { mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { H7Error } from "@h7/client"

import { MockServer } from "../mock/server"
import { type Request, ServerError } from "../src/connection/port"
import { toServerError } from "../src/connection/sdk/errors"
import { nodeFile, prepareClient } from "../src/connection/sdk/identity"
import { NOT_RUNNING } from "../src/connection/stop"
import type { SessionInfo } from "../src/protocol"
import { App } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { busyLines, type IdleServer, stopWhenIdle, waitIdleAndStop } from "../src/update"
import { plain } from "../src/view/text"
import { demo, waitFor } from "./helpers"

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
  const server = new MockServer(demo)
  await server.listen()
  const window = await server.connect()
  const app = new App(window, { cwd: "/work/demo", version: "0.1.0", clipboard: async () => undefined })
  try {
    await app.open()
    expect(plain(statusLine(app, 100))).not.toContain("ready")
    const updater = await server.connect()
    await updater.request({ type: "server.update_ready", version: "0.5.1" })
    await waitFor(() => app.updateReady === "0.5.1", "update_ready")
    expect(plain(statusLine(app, 100))).toContain("update 0.5.1 ready, switches when idle")
    // A window that comes while it waits hears it too.
    const late = await server.connect()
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

/** A home with node.toml and a paired tui-1 key, so stopWhenIdle links to it. */
async function home06(): Promise<string> {
  const h = mkdtempSync(join(tmpdir(), "h7-idle-"))
  writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
  await prepareClient(h, "tui-1", async () => {})
  return h
}

/** A fake 0.6 link: `threads` lists the threads each poll; `stop` is how the stop request ends. */
function fakeIdle(threads: SessionInfo[][], stop: unknown | "closed" = "closed") {
  let gone: ((e: Error) => void) | undefined
  const link = {
    asked: [] as string[],
    closed: false,
    ready: async () => {},
    onGone: (fn: (e: Error) => void) => void (gone = fn),
    go: () => gone?.(new Error("gone")),
    close: () => void (link.closed = true),
    request: async (r: Request) => {
      link.asked.push(r.type)
      if (r.type === "sessions.list") return { sessions: threads.length > 1 ? threads.shift() : threads[0] }
      if (r.type === "server.stop") {
        if (stop === "closed") throw toServerError(H7Error.sdk("h7/sdk_closed", "the link closed"))
        throw stop
      }
      throw new ServerError("unavailable", `${r.type} is not in H7 0.6.0`)
    },
  }
  return link
}

test("h7 stop --when-idle on 0.6: waits for the busy thread, then stops; the link closing is the stop", async () => {
  const h = await home06()
  const link = fakeIdle([[thread({ busy: true })], [thread({})]])
  const out = await stopWhenIdle(h, "0.6.1", { env: {}, pair: async () => {}, connect: async () => link, sleep: async () => {}, say: () => {} })
  expect(out).toEqual({ code: 0, text: "" })
  expect(link.asked).toEqual(["server.update_ready", "sessions.list", "sessions.list", "server.stop"])
  expect(link.closed).toBe(true)
})

test("h7 stop --when-idle on 0.6: a thread that got busy as it stopped keeps the server running, and the wait goes on", async () => {
  const h = await home06()
  const link = fakeIdle([[thread({})]])
  let tries = 0
  const stopIfIdle = async () => {
    link.asked.push("stop if idle")
    // The first time a turn started after the look; the second the link closes as the server stops.
    if (tries++ === 0) throw new ServerError("unavailable", "the server keeps running: a: a turn is running", false, undefined, { code: "h7/command_threads_busy" })
    throw toServerError(H7Error.sdk("h7/sdk_closed", "the link closed"))
  }
  const out = await stopWhenIdle(h, undefined, { env: {}, pair: async () => {}, connect: async () => ({ ...link, stopIfIdle }), sleep: async () => {}, say: () => {} })
  expect(out).toEqual({ code: 0, text: "" })
  expect(link.asked).toEqual(["sessions.list", "stop if idle", "sessions.list", "stop if idle"])
})

test("h7 stop --when-idle on 0.6: a server that does not stop fails, and a link that goes is done", async () => {
  const h = await home06()
  const refused = fakeIdle([[thread({})]], new ServerError("unavailable", "stopping the server is not in H7 0.6.0"))
  const out = await stopWhenIdle(h, undefined, { env: {}, pair: async () => {}, connect: async () => refused, sleep: async () => {}, say: () => {} })
  expect(out.code).toBe(1)
  expect(out.text).toStartWith("h7: h7-server did not stop:")
  const going = fakeIdle([[thread({ busy: true })]])
  const gone = await stopWhenIdle(h, undefined, { env: {}, pair: async () => {}, connect: async () => going, sleep: async () => going.go(), say: () => {} })
  expect(gone).toEqual({ code: 0, text: "" })
  expect(going.asked).not.toContain("server.stop")
})

test("h7 stop --when-idle with no 0.6 server on the home says nothing runs", async () => {
  const h = mkdtempSync(join(tmpdir(), "h7-idle-"))
  expect(await stopWhenIdle(h, undefined, { env: {} })).toEqual({ code: 0, text: NOT_RUNNING })
})
