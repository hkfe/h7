// The TUI against the shared conformance scenarios (contract spec 10): its
// real IntentSurface, SdkServer and App on the runner's gateway, through
// every scenario in sdk/ts/conformance/scenarios. commands.run goes through
// the window's own ports, so the runner's gateway answers it; opening the
// chat and reading a plugin's log stay on the test ports. The TUI declines
// nothing (spec 5.6).

import { afterAll, expect, test } from "bun:test"

import { type ClientUnderTest, type ConformanceAdapter, loadScenarios, runScenario, T1 } from "@h7/client/conformance"
import type { FakeGateway } from "@h7/client/testing"

import type { UiMessage } from "../src/connection/port"
import { logDecoders } from "../src/connection/sdk/decode"
import { servicePorts } from "../src/connection/sdk/ports"
import { SdkServer } from "../src/connection/sdk/server"
import { key } from "../src/input/key"
import { App } from "../src/state/app"
import { fakeClient, fakePorts } from "./sdk_fakes"

/** The TUI's key of a view (connection/intents.ts viewKey) as the runner names it: a mount by plugin and id. */
function runnerKey(key: string): string {
  const mount = /^mount:h7:\/\/[^/]+\/[^/]+\/plugin\/([^/]+)\/ui\/(.+)$/.exec(key)
  return mount ? `mount:${mount[1]}/${mount[2]}` : key
}

const tui: ConformanceAdapter = {
  name: "tui",
  async start(gw: FakeGateway): Promise<ClientUnderTest> {
    const client = await fakeClient(gw)
    const real = servicePorts(client)
    const ports = { ...fakePorts([]), runCommand: real.runCommand }
    const server = new SdkServer(client, ports, logDecoders())
    const pieces: UiMessage[] = []
    const views = new Set<string>()
    server.onUi((m) => {
      pieces.push(m)
      if (m.piece.kind !== "view") return
      if (m.piece.op === "close") views.delete(runnerKey(m.piece.key))
      else views.add(runnerKey(m.piece.key))
    })
    const app = new App(server, { cwd: "/work", version: "0.6.0", now: () => 1_000_000, clipboard: async () => undefined, clipboardText: async () => undefined })
    await app.open()
    return {
      address: client.address.toString(),
      async command(line) {
        const m = /^\/(\S+)(?:\s+(.*))?$/.exec(line)!
        const ran = await server.request({ type: "command.run", session_id: T1, cwd: "/work", name: m[1]!, args: m[2] ?? "" })
        if (ran.local) return { local: ran.local }
        if (ran.send !== undefined) return { send: ran.send }
        return { handled: true }
      },
      // What the App draws: its transcript (with the route rows and origins) and every UI piece it was sent.
      shows: () => JSON.stringify([app.transcript.items, pieces]),
      views: () => [...views],
      // Typed into the composer: the `@` list once the sources and the search have come, then Tab on the pick.
      async mention(text, pick) {
        app.composer.set(text)
        app.changed()
        const shown = (): readonly string[] | undefined => {
          const found = app.atSearch()
          if (found) return found.state.kind === "found" ? found.state.choices.map((c) => c.label) : found.state.kind === "failed" ? [] : undefined
          const names = app.atNames()
          return names.length > 0 ? names.map((r) => r.put) : undefined
        }
        let rows = shown()
        for (let i = 0; i < 50 && rows === undefined; i++) {
          await new Promise<void>((resolve) => setImmediate(resolve))
          rows = shown()
        }
        const choices = app.atSearch()?.state
        const at = pick === undefined || choices?.kind !== "found" ? -1 : choices.choices.findIndex((c) => c.id === pick)
        if (at >= 0) {
          app.menuSelected = at
          app.key(key("tab"))
        }
        return rows ?? []
      },
      thread: (address) => server.threadRow(address),
      close: () => server.close(),
    }
  },
}

const scenarios = loadScenarios()
const passed: string[] = []

for (const s of scenarios) {
  test(`the TUI passes scenario ${s.id}`, async () => {
    expect(await runScenario(s, tui)).toEqual([])
    passed.push(s.id)
  })
}

// The five route scenarios of routes spec 11, by name, so a lost one shows here.
afterAll(() => {
  for (const id of ["route.pending", "route.change", "route.origins", "route.summary", "route.seed"]) expect(passed).toContain(id)
})
