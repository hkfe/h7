// Test helpers: a mock server on a fresh home, a connected app, waiting.

import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { MockServer, type Script } from "../mock/server"
import { serverAddress } from "../src/connection/address"
import { Client } from "../src/connection/client"
import type { Server } from "../src/connection/port"
import { char, type Key, key } from "../src/input/key"
import { App, type AppOptions } from "../src/state/app"

export const demo = (await Bun.file(join(import.meta.dir, "..", "mock", "sessions", "demo.json")).json()) as Script

export function freshAddress(): string {
  return serverAddress(mkdtempSync(join(tmpdir(), "h7-test-")))
}

export interface World {
  server: MockServer
  /** Where the mock server listens: other windows connect there. */
  address: string
  client: Client
  app: App
  /** Turns ended so far. */
  turns: () => number
  /** Moves the app's clock on by `ms`; it stands still otherwise. */
  advance: (ms: number) => void
  close: () => Promise<void>
}

/** A mock server, a client and an app with a new chat open. */
export async function world(script: Script = demo, cwd = "/work/demo", options: Partial<AppOptions> = {}): Promise<World> {
  const address = freshAddress()
  const server = new MockServer(script)
  await server.listen(address)
  const client = await Client.connect(address)
  // The app's clock stands still until the test moves it, so no key steps over a guard by chance.
  let now = 1_000_000
  // Never the real clipboard: a test that wants one gives a fake.
  const app = new App(withCatalog(client, server), {
    cwd,
    version: "0.1.0",
    now: () => now,
    clipboard: async () => undefined,
    clipboardText: async () => undefined,
    ...options,
  })
  let turns = 0
  client.onEvent((m) => {
    if (m.event.kind === "turn_ended") turns++
  })
  await app.open()
  return {
    server,
    address,
    client,
    app,
    turns: () => turns,
    advance: (ms) => {
      now += ms
    },
    close: async () => {
      client.close()
      await server.close()
    },
  }
}

/** `client` with the mock server's catalog and its `catalog.select` and `catalog.set`, as a 0.6 server's port has them. */
export function withCatalog<T extends Server>(client: T, server: MockServer): T {
  const catalog = server.catalog.catalog()
  return Object.assign(client, {
    catalog,
    select: (thread: string, pick: Parameters<NonNullable<Server["select"]>>[1]) => server.catalog.select(thread, pick),
    set: (id: string, value: string) => server.catalog.set(id, value),
  })
}

/** Waits until `done` holds, for up to 3 s. */
export async function waitFor(done: () => boolean, what = "the condition"): Promise<void> {
  const deadline = Date.now() + 3000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(5)
  }
}

export function type(app: App, text: string) {
  for (const c of text) app.key(char(c))
}

export function press(app: App, k: Key | Parameters<typeof key>[0]) {
  app.key(typeof k === "string" ? key(k) : k)
  app.changed()
}

/** True when some transcript item holds `wanted`. */
export function hasText(app: App, wanted: string): boolean {
  return JSON.stringify(app.transcript.items).includes(JSON.stringify(wanted).slice(1, -1))
}

/** True when some reply of the assistant holds `wanted`: unlike
 * `hasText`, the user's own message never counts. */
export function hasReply(app: App, wanted: string): boolean {
  return app.transcript.items.some((item) => item.kind === "assistant" && item.text.includes(wanted))
}
