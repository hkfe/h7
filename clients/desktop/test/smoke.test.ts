// What the smoke run waits for, and what it says when something is missing.

import { expect, test } from "bun:test"

import { ANSWER, COPIED, smoke, SMOKE_CHAT, SMOKE_MESSAGE, type SmokeHands, type SmokeOptions, STATUS_SEGMENT, WRITTEN } from "../src/smoke"
import type { App } from "../src/state/app"
import { Tells } from "../src/state/tells"

/** What of the app the smoke run looks at. */
type Fake = FakeApp & {
  serverVersion: string
  protocol: number
  sessions: object[]
  link: { catalog?: object }
  views: { segments: () => { view: string }[] }
  threads: { chats: { title: string; cwd: string }[]; loadChats: () => Promise<void> }
  folder: string
  folders: { choose: (folder: string) => void }
  written: string[]
  composer: { said: { text: string; level: string } | undefined; type: (text: string) => void; enter: () => Promise<void> }
  session: { problem: string | undefined; info: { busy: boolean } | undefined; page: { transcript: { items: object[] } } | undefined }
  sends: { onTheWay: number; shown: () => unknown[] }
}

interface FakeApp {
  status: string
  reason?: string
  listed: boolean
  mounted: boolean
  opened: number
  openForSmoke: () => Promise<void>
  /** The titles of the stored chats. */
  chats: string[]
  /** What becomes of the message, as the steps of the clock go by. */
  sent: (app: Fake) => void
}

function fakeApp(more: Partial<FakeApp> = {}) {
  const app: Fake = {
    status: "connected",
    listed: true,
    mounted: true,
    opened: 0,
    openForSmoke: async () => void app.opened++,
    serverVersion: "0.5.0",
    protocol: 8,
    sessions: [{}],
    link: {},
    views: { segments: () => (app.mounted ? [{ view: "status/status#w1" }] : []) },
    chats: ["another chat", SMOKE_CHAT],
    threads: { chats: [], loadChats: async () => void (app.threads.chats = app.chats.map((title) => ({ title, cwd: `/work/${title}` }))) },
    folder: "",
    folders: { choose: (folder: string) => void (app.folder = folder) },
    written: [],
    composer: { said: undefined, type: (text: string) => void app.written.push(text), enter: async () => app.sent(app) },
    session: { problem: undefined, info: undefined, page: undefined },
    sends: { onTheWay: 0, shown: () => Array.from({ length: app.sends.onTheWay }) },
    sent: () => answer(app, "pong"),
    ...more,
  }
  return app
}

/** The new thread, with the message and `reply` in it. */
function answer(app: Fake, reply: string, done = true) {
  app.session.info = { busy: !done }
  app.session.page = { transcript: { items: [{ kind: "user", text: SMOKE_MESSAGE }, { kind: "assistant", text: reply, done }] } }
}

/** A page that draws all there is. */
const page = (app: Fake, lacks?: string) => (selector: string) => {
  if (selector === lacks) return undefined
  if (selector === STATUS_SEGMENT) return "opus"
  const kind = { [WRITTEN]: "user", [ANSWER]: "assistant" }[selector]
  return (app.session.page?.transcript.items as { kind: string; text: string }[] | undefined)?.find((item) => item.kind === kind)?.text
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

const as = (app: Fake) => () => app as unknown as App

test("it passes once connected, listed, on a thread and the segment is drawn, opening one thread", async () => {
  const app = fakeApp({ listed: false })
  let drawn: string | undefined
  const asked = new Set<string>()
  const result = await run({ app: as(app), text: (selector) => (asked.add(selector), selector === STATUS_SEGMENT ? drawn : page(app)(selector)) }, (now) => {
    if (now >= 200) app.listed = true
    if (now >= 400) drawn = "opus"
  })
  expect(result).toEqual({ ok: true, detail: 'h7-server 0.5.0, protocol 8, threads 1, status segment "opus", reply "pong"' })
  expect(app.opened).toBe(1)
  expect([...asked]).toEqual([STATUS_SEGMENT, WRITTEN, ANSWER])
  expect([app.folder, app.written]).toEqual([`/work/${SMOKE_CHAT}`, [SMOKE_MESSAGE]])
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

test("on H7 0.6, whose plugins the page does not draw yet, it does not wait for a segment", async () => {
  const app = fakeApp({ mounted: false })
  app.link = { catalog: {} }
  expect(await run({ app: as(app), text: page(app, STATUS_SEGMENT) })).toEqual({ ok: true, detail: 'h7-server 0.5.0, protocol 8, threads 1, no plugin UI yet, reply "pong"' })
})

test("a font that does not load fails it, with the reason", async () => {
  const result = await run({ app: as(fakeApp()), text: () => "opus", font: () => Promise.reject(new Error("no Geist")) })
  expect(result).toEqual({ ok: false, detail: "a font did not load: no Geist" })
})

/** A window that does what the real one does; `broken` leaves one thing out. */
function handled(options: { broken?: "tasks" | "esc" | "outside" | "focus" | "copy" | "size" | "button" | "list"; models?: string; seen?: boolean; drawn?: boolean; label?: string } = {}) {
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
    ...(options.label === undefined ? {} : { link: { catalog: { models: () => [{ id: "opus", label: options.label }] } } }),
    session: { problem: undefined, info: undefined, page: { transcript: { items: [], notice: (text: string) => void (notice = text) } } },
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
  const drawn = page(app as unknown as Fake)
  const text = (selector: string) => (options.drawn === false && selector.startsWith(".transcript") ? undefined : selector === ".notice" ? notice : selector === '[role="dialog"]' ? dialog : drawn(selector))
  return run({ app: as(app), text, hands }).finally(() => tells.clear())
}

test("it opens and closes the panels, copies a line and lists the models", async () => {
  expect(await handled()).toEqual({ ok: true, detail: 'h7-server 0.5.0, protocol 8, threads 1, status segment "opus", copy works, models listed, reply "pong"' })
  // A window nobody can see draws no new line.
  expect((await handled({ seen: false })).detail).toEndWith("copy not tried in a hidden window, models listed, reply \"pong\"")
  expect((await handled({ seen: false, drawn: false })).detail).toEndWith('reply "not drawn in a hidden window"')
  // One that can be seen must show it.
  expect(await handled({ drawn: false })).toMatchObject({ ok: false, detail: expect.stringContaining("the message is not in the page") })
})

test("on H7 0.6 it looks for the model under the server's label", async () => {
  expect(await handled({ label: "opus" })).toMatchObject({ ok: true })
  expect(await handled({ label: "Opus 5.6" })).toEqual({ ok: false, detail: "the list of models is not in the page" })
})

test("a list of models that does not come fails it, with the reason", async () => {
  const failed = "Could not list the models: no such thread"
  expect(await handled({ models: failed })).toEqual({ ok: false, detail: failed })
})

test("each thing that does not work in the window fails it, by name", async () => {
  const fails = async (broken: "tasks" | "esc" | "outside" | "focus" | "copy" | "size" | "button" | "list") => {
    const { ok, detail } = await handled({ broken })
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

test("without a folder made for it nothing is written", async () => {
  const app = fakeApp({ chats: ["another chat"] })
  const { ok, detail } = await run({ app: as(app), text: page(app) })
  expect([ok, app.folder, app.written]).toEqual([false, "", []])
  expect(detail).toContain("scripts/smoke_chat.ts")
})

test("a reply that comes in time passes, and what is still missing is said", async () => {
  const slow = fakeApp({ sent: (app) => answer(app, "po", false) })
  expect(await run({ app: as(slow), text: page(slow) }, (now) => now >= 500 && answer(slow, "pong"))).toMatchObject({ ok: true })
  const lacking = async (app: Fake, lacks?: string) => (await run({ app: as(app), text: page(app, lacks) })).detail
  expect(await lacking(fakeApp({ sent: () => {} }))).toBe("after 1 s: no new thread")
  expect(await lacking(fakeApp({ sent: (app) => answer(app, "po", false) }))).toBe("after 1 s: the reply does not end")
  expect(await lacking(fakeApp(), WRITTEN)).toBe("after 1 s: the message is not in the page")
  expect(await lacking(fakeApp(), ANSWER)).toBe("after 1 s: the reply is not in the page")
  const twice = fakeApp()
  twice.sends.onTheWay = 1
  expect(await lacking(twice)).toBe("after 1 s: the message still shows as on its way")
})

test("a message that is refused ends it at once, with the reason", async () => {
  const refused = fakeApp({ sent: (app) => void (app.composer.said = { text: "Could not send to x: no", level: "error" }) })
  expect(await run({ app: as(refused), text: page(refused) })).toEqual({ ok: false, detail: "could not send a message: Could not send to x: no" })
  const folder = fakeApp({ sent: (app) => void (app.session.problem = "Could not start a thread: gone") })
  expect(await run({ app: as(folder), text: page(folder) })).toEqual({ ok: false, detail: "could not send a message: Could not start a thread: gone" })
})

test("with a page the message is written in its text box, not told to the state", async () => {
  const app = fakeApp()
  const typed: string[] = []
  const write = (text: string) => {
    typed.push(text)
    answer(app, "pong")
  }
  expect(await run({ app: as(app), text: page(app), write })).toMatchObject({ ok: true })
  expect([typed, app.written]).toEqual([[SMOKE_MESSAGE], []])
})
