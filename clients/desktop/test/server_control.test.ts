// Stopping the server and the update it waits for,
// (state/server_control.ts): an App over the adapter over the SDK's
// FakeGateway. What the core asks first is tested in src-tauri/src/wire/gate.rs.

import { afterEach, expect, test } from "bun:test"

import { ServerError } from "../src/connection/errors"
import { SdkServer } from "../src/connection/sdk/server"
import { App } from "../src/state/app"
import { linkSays } from "../src/ui/says"
import { waitFor } from "./helpers"
import { decoders, fakeClient, fakePorts, NODE, noNative, sdkGateway } from "./sdk_fakes"

const closers: (() => unknown)[] = []
afterEach(async () => {
  for (const close of closers.splice(0)) await close()
})

async function world(status: string, stop: (ifIdle?: boolean) => Promise<void>) {
  const { gw } = await sdkGateway([{ title: "one", status }])
  const stops: (boolean | undefined)[] = []
  const ports = { ...fakePorts([], gw), stop: (ifIdle?: boolean) => (stops.push(ifIdle), stop(ifIdle)) }
  const server = new SdkServer(await fakeClient(gw), ports, decoders)
  closers.push(() => server.close())
  const app = new App(server, noNative)
  await app.enter()
  await waitFor(() => app.sessions.length === 1, "the thread listed")
  return { gw, app, server, stops }
}

test("a stop goes for good while a chat works, and only if idle while none does", async () => {
  for (const [status, ifIdle] of [["running", false], ["waiting", false], ["idle", true]] as const) {
    const w = await world(status, async () => {})
    await w.app.control.stop()
    expect(w.stops).toEqual([ifIdle])
  }
  // Its turn is over, and a subagent of it still works.
  const w = await world("idle", async () => {})
  w.gw.set(w.app.sessions[0]!.session_id, "Thread", "busy", true, w.app.sessions[0]!.session_id)
  await waitFor(() => w.app.sessions[0]!.works === true, "the work")
  await w.app.control.stop()
  expect(w.stops).toEqual([false])
})

test("a server that ends without an answer has stopped, and the window offers to start it", async () => {
  // Never answered, as the server ends first.
  const w = await world("idle", () => new Promise(() => {}))
  const stopped = w.app.control.stop()
  expect(w.app.control.stopping).toBe(true)
  // Pressed twice, it is asked once.
  await w.app.control.stop()
  expect(w.stops).toHaveLength(1)
  const seen: string[] = []
  w.app.watch.on(() => seen.push(w.app.status))
  await w.gw.drop()
  await stopped
  expect(seen[0]).toBe("stopped")
  expect(w.app.control.stopping).toBe(false)
  expect(linkSays("stopped", undefined)?.button).toBe("Start it now")
})

test("a stop that did not come about is said, and the next loss is none", async () => {
  const refusals: [ServerError, string][] = [
    [new ServerError("forbidden", "refused by the desktop app: declined in the system's dialog"), "h7-server runs on"],
    [new ServerError("internal", "the server keeps running: one", false, undefined, { code: "h7/command_threads_busy" }), "A chat started to work, so h7-server runs on"],
    [new ServerError("forbidden", "no server:stop"), "h7-server was not stopped: no server:stop"],
  ]
  for (const [error, said] of refusals) {
    const w = await world("idle", async () => {
      throw error
    })
    await w.app.control.stop()
    expect(w.app.tells.now?.text).toBe(said)
    const seen: string[] = []
    w.app.watch.on(() => seen.push(w.app.status))
    await w.gw.drop()
    await waitFor(() => seen.length > 0, "the loss")
    expect(seen[0]).toBe("reconnecting")
    w.app.tells.clear()
  }
})

test("an update that waits is said, and the server that goes for it was stopped on purpose", async () => {
  const w = await world("idle", async () => {})
  expect(w.app.control.update).toBeUndefined()
  w.gw.set(`${NODE}/server/main`, "Server", "update_ready", "0.7.1")
  await waitFor(() => w.app.control.update === "0.7.1", "the update")
  const seen: string[] = []
  w.app.watch.on(() => seen.push(`${w.app.status} ${w.app.control.update}`))
  await w.gw.drop()
  await waitFor(() => w.app.status === "connected" && seen.length > 1, "back")
  expect(seen[0]).toBe("stopped 0.7.1")
  expect(linkSays("stopped", undefined, false, "0.7.1")?.hint).toBe("for the update to H7 0.7.1: start it once h7 update is done")
})
