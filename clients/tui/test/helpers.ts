// Test helpers: a mock server on a fresh home, a connected app, waiting.

import { mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Address, Catalog, H7Client, newSeed, signerFromSeed } from "@h7/client"
import { catalog as catalogSvc } from "@h7/client/gen"

import { MOCK_NODE, type MockCatalog } from "../mock/catalog"
import { MockServer, type Script } from "../mock/server"
import { serverAddress } from "../src/connection/address"
import { Client } from "../src/connection/client"
import type { CatalogPick } from "../src/connection/port"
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
  /**
   * Runs `write` (the server writing one property of its catalog, as a
   * commands list, or a key whose call makes the server write it) and waits
   * until the app's tree has the change. Only in a world with the catalog.
   */
  written: (write: () => void) => Promise<void>
  /** Waits, change by change of the app's catalog tree, until `done` holds. Only in a world with the catalog. */
  until: (done: () => boolean) => Promise<void>
  close: () => Promise<void>
}

/** What a world is made with: the app's options, and `catalog` to give the app the mock's catalog. */
export type WorldOptions = Partial<AppOptions> & {
  /** The app reads the mock's catalog (models, options, commands, settings) through an SDK client, as on a 0.6 server. */
  catalog?: boolean
}

/** A mock server, a client and an app with a new chat open. Only a world made with `catalog: true` has the catalog's lists. */
export async function world(script: Script = demo, cwd = "/work/demo", options: WorldOptions = {}): Promise<World> {
  const { catalog, ...appOptions } = options
  const address = freshAddress()
  const server = new MockServer(script)
  await server.listen(address)
  const client = await Client.connect(address)
  const link = catalog ? await catalogLink(server.catalog) : undefined
  // The app's clock stands still until the test moves it, so no key steps over a guard by chance.
  let now = 1_000_000
  // Never the real clipboard: a test that wants one gives a fake.
  const app = new App(link ? Object.assign(client, link.port) : client, {
    cwd,
    version: "0.1.0",
    now: () => now,
    clipboard: async () => undefined,
    clipboardText: async () => undefined,
    ...appOptions,
  })
  let turns = 0
  client.onEvent((m) => {
    if (m.event.kind === "turn_ended") turns++
  })
  await app.open()
  // The thread's selection, written as it opened, is in the app's tree before the test looks.
  const thread = app.session?.session_id
  if (link && thread !== undefined) await link.until(() => link.port.catalog.selection(thread) !== undefined)
  return {
    server,
    address,
    client,
    app,
    turns: () => turns,
    advance: (ms) => {
      now += ms
    },
    written: async (write) => {
      if (!link) throw new Error("this world has no catalog: make it with { catalog: true }")
      await link.written(write)
    },
    until: async (done) => {
      if (!link) throw new Error("this world has no catalog: make it with { catalog: true }")
      await link.until(done)
    },
    close: async () => {
      client.close()
      await link?.close()
      await server.close()
    },
  }
}

/** `world` with the mock's catalog: for a test that reads the server's lists (commands, models, labels, settings). */
export function catalogWorld(script: Script = demo, cwd = "/work/demo", options: Partial<AppOptions> = {}): Promise<World> {
  return world(script, cwd, { ...options, catalog: true })
}

/**
 * A client of the mock's catalog, as a 0.6 server's port has one: an
 * H7Client on its gateway, one tree subscription holding the catalog and the
 * threads' selections, the SDK Catalog over it, and `catalog.select` and
 * `catalog.set` through the generated CatalogClient.
 */
export async function catalogLink(mock: MockCatalog) {
  const h7 = await H7Client.connect({ endpoint: "mem:", client: Address.parse(MOCK_NODE).child("client", "tui-test"), signer: await signerFromSeed(newSeed()), dial: mock.gateway.dial })
  const tree = h7.tree(`${MOCK_NODE}/**`)
  await tree.ready
  const svc = new catalogSvc.CatalogClient(h7.transport)
  return {
    port: {
      catalog: new Catalog(tree.replica),
      select: async (thread: string, pick: CatalogPick) => void (await svc.select({ thread, ...pick })),
      set: async (id: string, value: string) => void (await svc.set({ id, value })),
    },
    written: async (write: () => void) => {
      const next = tree.replica.changed.next()
      write()
      await next
    },
    /** Waits, change by change of the app's tree, until `done` holds. */
    until: async (done: () => boolean) => {
      while (!done()) await tree.replica.changed.next()
    },
    close: () => h7.close(),
  }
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

/** Waits, change by change of the app (`App.onChange`), until `done` holds. */
export function changedUntil(app: App, done: () => boolean): Promise<void> {
  return new Promise((resolve) => {
    if (done()) return resolve()
    const stop = app.onChange(() => {
      if (!done()) return
      stop()
      resolve()
    })
  })
}
