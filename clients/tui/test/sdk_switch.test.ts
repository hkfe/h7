// The window on the SDK (Plan 12 Task 13B): the App over SdkServer with
// the real service ports and log decoders, end to end on FakeGateway, and
// openSdk (what `h7` now calls) on a first run. main.tsx runs main() when
// imported, so its wiring is guarded by reading it as text.

import { afterEach, expect, test } from "bun:test"
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { create, type DescMessage, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import * as bk from "@h7/client/pb/h7/svc/backends_pb"
import * as th from "@h7/client/pb/h7/svc/thread_pb"
import * as ths from "@h7/client/pb/h7/svc/threads_pb"
import { FakeGateway } from "@h7/client/testing"

import { connectSdk, loadIdentity, nodeFile, openSdk, prepareClient } from "../src/connection/sdk/identity"
import type { SdkServer } from "../src/connection/sdk/server"
import { App } from "../src/state/app"
import { hasText, waitFor } from "./helpers"
import { NODE, T1 } from "./sdk_fakes"

const bin = <D extends DescMessage>(schema: D, init: MessageInitShape<D>) => toBinary(schema, create(schema, init))

const closers: (() => void)[] = []
const homes: string[] = []
afterEach(() => {
  // The client closes first: on Windows its key file is let go only then.
  for (const c of closers.splice(0)) c()
  for (const h of homes.splice(0)) rmSync(h, { recursive: true, force: true })
})

/** A throwaway H7_HOME with node.toml, as a 0.6 server writes it. */
function home(): string {
  const h = mkdtempSync(join(tmpdir(), "h7-tui-switch-"))
  homes.push(h)
  writeFileSync(nodeFile(h), 'owner = "you"\nnode = "laptop"\n')
  return h
}

/** A FakeGateway that opens a new thread T1 with one text entry in its log. */
async function gateway(): Promise<FakeGateway> {
  const gw = await FakeGateway.create(NODE)
  gw.handle("backends", "list", () => bin(bk.ListReplySchema, { backends: [{ id: "claude", name: "Claude" }] }))
  gw.handle("threads", "create", () => bin(ths.CreateReplySchema, { thread: T1 }))
  gw.set(T1, "Thread", "title", "demo", T1)
  gw.append(T1, "thread.text", bin(th.TextEventSchema, { text: "hello from 0.6" }))
  return gw
}

function app(server: SdkServer): App {
  closers.push(() => server.close())
  return new App(server, { cwd: "/work", version: "0.6.0", now: () => 1_000_000, clipboard: async () => undefined, clipboardText: async () => undefined })
}

test("the App opens a new chat and shows its transcript over the SDK, with the real ports and decoders", async () => {
  const gw = await gateway()
  const h = home()
  await prepareClient(h, "tui-1", async () => {})
  const a = app(await connectSdk(await loadIdentity(h, {}), { dial: gw.dial }))
  await a.open()
  expect(a.session?.session_id).toBe(T1)
  await waitFor(() => hasText(a, "hello from 0.6"), "the transcript")
  gw.append(T1, "thread.text", bin(th.TextEventSchema, { text: "and live" }))
  await waitFor(() => hasText(a, "and live"), "the live entry")
})

test("first run through openSdk: the key is made and paired, and a server that answers is not started", async () => {
  const gw = await gateway()
  const h = home()
  const paired: [string, string][] = []
  const server = await openSdk(h, {
    env: { H7_ENDPOINT: "mem:", H7_SERVER: join(h, "h7-server-06-not-there") },
    pair: async (name, key) => void paired.push([name, key]),
    dial: gw.dial,
    start: () => {
      throw new Error("must not start a server")
    },
  })
  const a = app(server)
  expect(paired.length).toBe(1)
  expect(paired[0]?.[0]).toBe("tui-1")
  expect(paired[0]?.[1]).toMatch(/^[0-9a-f]{64}$/)
  const key = join(h, "identity", "client", "tui-1.key")
  expect(existsSync(key)).toBe(true)
  expect(statSync(key).size).toBe(32)
  await a.open()
  expect(a.session?.session_id).toBe(T1)
  await waitFor(() => hasText(a, "hello from 0.6"), "the transcript")
})

test("main.tsx opens the window over the SDK and stops the 0.6 server", () => {
  const main = readFileSync(join(import.meta.dir, "..", "src", "main.tsx"), "utf8")
  expect(main).not.toContain('from "./connection/link"')
  expect(main).toContain("openSdk(h7Home()")
  expect(main).toContain("stopServer(h7Home())")
  expect(main).toContain("stopWhenIdle(h7Home(), args.update)")
  expect(main).toContain('startDetached(path, ["serve"])')
})
