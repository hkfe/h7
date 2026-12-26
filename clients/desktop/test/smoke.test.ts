// What the smoke run waits for, and what it says when something is missing.

import { expect, test } from "bun:test"

import { smoke, type SmokeOptions, STATUS_SEGMENT } from "../src/smoke"
import type { App } from "../src/state/app"

interface FakeApp {
  status: string
  reason?: string
  listed: boolean
  mounted: boolean
  opened: number
  openForSmoke: () => Promise<void>
}

function fakeApp(more: Partial<FakeApp> = {}) {
  const app = {
    status: "connected",
    listed: true,
    mounted: true,
    opened: 0,
    openForSmoke: async () => void app.opened++,
    serverVersion: "0.5.0",
    protocol: 8,
    sessions: [{}],
    views: { segments: () => (app.mounted ? [{ view: "status/status#w1" }] : []) },
    ...more,
  }
  return app
}

/** Runs the smoke on a clock of its own; `each` runs at every wait. */
async function run(options: Partial<SmokeOptions>, each: (now: number) => void = () => {}) {
  let now = 0
  const results: [boolean, string][] = []
  await smoke({
    app: () => undefined,
    failed: () => undefined,
    text: () => undefined,
    done: async (ok, detail) => results.push([ok, detail]),
    timeoutMs: 1000,
    now: () => now,
    sleep: async (ms) => {
      now += ms
      each(now)
    },
    ...options,
  })
  expect(results.length).toBe(1)
  return { ok: results[0]![0], detail: results[0]![1] }
}

const as = (app: ReturnType<typeof fakeApp>) => () => app as unknown as App

test("it passes once connected, listed, on a thread and the segment is drawn, opening one thread", async () => {
  const app = fakeApp({ listed: false })
  let drawn: string | undefined
  const asked = new Set<string>()
  const result = await run({ app: as(app), text: (selector) => (asked.add(selector), drawn) }, (now) => {
    if (now >= 200) app.listed = true
    if (now >= 400) drawn = "opus"
  })
  expect(result).toEqual({ ok: true, detail: 'h7-server 0.5.0, protocol 8, threads 1, status segment "opus"' })
  expect(app.opened).toBe(1)
  expect([...asked]).toEqual([STATUS_SEGMENT])
})

test("a segment drawn before sessions.list is answered is not enough", async () => {
  const app = fakeApp({ listed: false })
  expect(await run({ app: as(app), text: () => "opus" })).toEqual({ ok: false, detail: "after 1 s: no answer to sessions.list" })
  expect(app.opened).toBe(0)
})

test("a failed first connection ends it at once, with the reason", async () => {
  expect(await run({ failed: () => "denied" })).toEqual({ ok: false, detail: "could not connect to h7-server: denied" })
})

test("no connection in time says so", async () => {
  expect(await run({})).toEqual({ ok: false, detail: "after 1 s: no connection to h7-server" })
})

test("a link that is gone ends it at once", async () => {
  const app = fakeApp({ status: "gone", reason: "crashed", listed: false })
  expect(await run({ app: as(app) })).toEqual({ ok: false, detail: "the link is gone: crashed" })
})

test("a thread that cannot be opened ends it at once", async () => {
  const app = fakeApp({ openForSmoke: () => Promise.reject(new Error("forbidden")) })
  expect(await run({ app: as(app) })).toEqual({ ok: false, detail: "could not open a thread: forbidden" })
})

test("it tells a segment never mounted from one not drawn and one drawn empty", async () => {
  expect((await run({ app: as(fakeApp({ mounted: false })) })).detail).toBe("after 1 s: the server mounted no segment of the status plugin")
  expect((await run({ app: as(fakeApp()) })).detail).toBe("after 1 s: the status plugin's segment is not in the page")
  expect((await run({ app: as(fakeApp()), text: () => " " })).detail).toBe("after 1 s: the status plugin's segment is in the page but empty")
})

test("a font that does not load fails it, with the reason", async () => {
  const result = await run({ app: as(fakeApp()), text: () => "opus", font: () => Promise.reject(new Error("no Geist")) })
  expect(result).toEqual({ ok: false, detail: "a font did not load: no Geist" })
})
