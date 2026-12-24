// What the smoke run waits for, and what it says when something is missing.

import { expect, test } from "bun:test"

import { COPIED, OFF, smoke, type SmokeHands, type SmokeOptions, STATUS_SEGMENT } from "../src/smoke"
import type { App } from "../src/state/app"
import { Tells } from "../src/state/tells"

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

/** A page that does what the window does; `broken` leaves one thing out. */
function page(options: { broken?: "tasks" | "esc" | "outside" | "focus" | "copy" | "size" | "button" | "list"; models?: string; seen?: boolean } = {}) {
  const { broken, seen = true } = options
  let dialog: string | undefined
  let notice: string | undefined
  const tells = new Tells()
  const models = { float: undefined as object | undefined }
  let width = 1200
  let at: "chat" | "dialog" | "nowhere" = "chat"
  const app = Object.assign(fakeApp(), {
    tells,
    native: { zoom: async (percent: number) => void (broken !== "size" && (width = (1200 * 100) / percent)) },
    models,
    session: { page: { transcript: { notice: (text: string) => void (notice = text) } } },
  })
  const hands: SmokeHands = {
    press: (key, ctrl) => {
      if (key === "t" && ctrl && broken !== "tasks") [dialog, at] = ["Tasks No plan yet", "dialog"]
      if (key === "F1") [dialog, at] = ["Keys", "dialog"]
      if (key !== "Escape" || broken === "esc" || (broken === "outside" && at === "nowhere")) return
      dialog = models.float = undefined
      at = broken === "focus" ? "nowhere" : "chat"
    },
    leave: () => void (at = "nowhere"),
    inChat: () => at === "chat",
    click: () => {
      if (broken === "button") return false
      if (options.models) tells.tell(options.models)
      else if (broken !== "list") [dialog, models.float] = ["model 1. default 2. opus", {}]
      return true
    },
    copy: () => (broken === "copy" ? `1${notice}` : notice),
    width: () => width,
    seen: () => seen,
  }
  const text = (selector: string) => (selector === STATUS_SEGMENT ? "opus" : selector === ".notice" ? notice : dialog)
  return run({ app: as(app), text, hands }).finally(() => tells.clear())
}

test("it opens and closes the panels, copies a line and lists the models", async () => {
  expect(await page()).toEqual({ ok: true, detail: 'h7-server 0.5.0, protocol 8, threads 1, status segment "opus", copy works, models listed' })
  // A window nobody can see draws no new line.
  expect((await page({ seen: false })).detail).toEndWith("copy not tried in a hidden window, models listed")
})

test("a list of models the core has off is said, and does not fail it; another reason does", async () => {
  const off = `Could not list the models: ${OFF}`
  expect(await page({ models: off })).toMatchObject({ ok: true, detail: expect.stringContaining(`models: ${off}`) })
  const failed = "Could not list the models: no such thread"
  expect(await page({ models: failed })).toEqual({ ok: false, detail: failed })
})

test("each thing that does not work in the window fails it, by name", async () => {
  const fails = async (broken: "tasks" | "esc" | "outside" | "focus" | "copy" | "size" | "button" | "list") => {
    const { ok, detail } = await page({ broken })
    expect(ok).toBe(false)
    return detail
  }
  expect(await fails("tasks")).toBe('the panel "Tasks" did not open')
  expect(await fails("esc")).toBe('Esc did not close the panel "Tasks"')
  expect(await fails("outside")).toBe('Esc did not close the panel "Keys"')
  expect(await fails("focus")).toBe('the keys did not go back to the chat from the panel "Tasks"')
  expect(await fails("copy")).toBe(`a copy gave ${JSON.stringify(`1${COPIED}`)}`)
  expect(await fails("size")).toBe("the text did not change its size")
  expect(await fails("button")).toBe("no button for the model")
  expect(await fails("list")).toBe("the list of models did not open")
})
