// The app against the scenarios every client runs (contract spec 10,
// sdk/ts/conformance): the real page, its link and its own ports on the
// runner's gateway. Commands go through the link as the message box sends
// them; the log of a plugin is read as its command prints it.

import { afterAll, expect, test } from "bun:test"
import { type ClientUnderTest, type ConformanceAdapter, loadScenarios, runScenario, T1 } from "@h7/client/conformance"
import type { FakeGateway } from "@h7/client/testing"

import { Clock, openWindowOn } from "./page"
import { textOf } from "../src/ui/copy"

/** A view's key (src/connection/intents.ts) as the runner names it: a mount by plugin and id. */
function runnerKey(key: string): string {
  const mount = /^mount:h7:\/\/[^/]+\/[^/]+\/plugin\/([^/]+)\/ui\/(.+)$/.exec(key)
  return mount ? `mount:${mount[1]}/${mount[2]}` : key
}

const desktop: ConformanceAdapter = {
  name: "desktop",
  async start(gw: FakeGateway): Promise<ClientUnderTest> {
    const w = await openWindowOn(gw, new Clock(), T1)
    return {
      address: w.address,
      async command(line) {
        const [, name, args = ""] = /^\/(\S+)(?:\s+(.*))?$/.exec(line)!
        const ran = await w.app.link.request({ type: "command.run", session_id: T1, cwd: "/work", name: name!, args })
        if (ran.local) return { local: ran.local }
        // Without words of its own the line goes as it was typed (src/state/sends.ts).
        return ran.handled ? { handled: true } : { send: ran.send ?? line }
      },
      // The page draws no chat here, as nothing in it has a size: its rows are read as they are copied, which is what
      // they show (test/routes.test.ts). The server's questions show one after the other.
      shows: () => {
        const { page } = w.app.session
        const asked = w.app.asks.prompts.flatMap(({ title, options }) => [title, ...options.map(({ label }) => label)])
        return [w.words(), page ? textOf(page.transcript.blocks(), page) : "", ...asked].join("\n")
      },
      views: () => w.app.intents.shown().map(runnerKey),
      thread: (address) => w.server.threadRow(address),
      close: () => w.end(),
    }
  },
}

const scenarios = loadScenarios()
const passed: string[] = []

for (const one of scenarios) {
  test(`the app passes scenario ${one.id}`, async () => {
    expect(await runScenario(one, desktop)).toEqual([])
    passed.push(one.id)
  })
}

// By name, so a lost one shows here.
afterAll(() => {
  for (const id of ["route.pending", "route.change", "route.origins", "route.summary", "route.seed"]) expect(passed).toContain(id)
})
