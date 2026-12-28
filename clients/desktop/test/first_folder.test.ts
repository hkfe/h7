// The first folder of a window: whether to trust it is asked on the home
// screen, before Claude starts there, and either answer leads on. And what
// a new user reads who has no folder, no Claude Code, or no account yet.

import { afterEach, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { waitFor } from "./helpers"
import { MockServer } from "./mock"
import { Clock, openWindow } from "./page"

let end: (() => void) | undefined
afterEach(() => {
  end?.()
  end = undefined
})

/** The home screen of a window whose server has a chat in each of `folders`, the first used last; nobody trusts the `untrusted`. */
async function home(folders: string[], untrusted: string[] = folders) {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  folders.forEach((cwd, i) => mock.chat({ id: `c${i}`, cwd, title: cwd, updated_at: 100 - i }))
  for (const folder of untrusted) mock.untrusted.add(folder)
  const w = await openWindow(mock, clock)
  end = w.end
  await waitFor(() => w.app.threads.chatsListed, "the chats")
  await w.settle()
  const loads = () => mock.requests("ui.load").map((m) => (m as { cwd: string }).cwd)
  const sent = () => mock.requests("session.send").map((m) => (m as { text: string }).text)
  const values = () => mock.requests("ui.reply").map((m) => (m as { value?: unknown }).value)
  return { ...w, mock, loads, sent, values }
}

for (const [answer, value] of [["1", 0], ["2", 1]] as const) {
  test(`the first folder is asked about on the home screen, once, and ${value === 0 ? "a yes" : "a no"} leads on to the chat`, async () => {
    const w = await home(["/work/shop"])
    expect(w.text(".card-question")).toContain("Trust /work/shop?")
    expect(w.mock.requests("session.open")).toEqual([])
    w.pass()
    w.press(answer)
    await waitFor(() => !w.has(".card"), "the answer")
    expect(w.values()).toEqual([value])
    // Only the yes lasts, so only that is asked again by the system.
    expect(w.mock.asked.map((d) => d.title)).toEqual(value === 0 ? ["Trust this folder?"] : [])
    w.app.composer.type("hello")
    await w.app.composer.enter()
    await waitFor(() => w.sent().length === 1, "the message")
    w.app.newThread()
    await w.settle()
    expect(w.has(".card")).toBe(false)
    expect(w.loads()).toEqual(["/work/shop"])
  })
}

test("a message waits for the answer: Claude reads the folder's settings as it starts", async () => {
  const w = await home(["/work/shop"])
  w.app.composer.type("hello")
  await w.app.composer.enter()
  expect(w.text(".composer-said")).toBe("Answer first whether to trust the folder")
  expect(w.mock.requests("session.open")).toEqual([])
  expect(w.app.composer.draft.text).toBe("hello")
  w.pass()
  w.app.asks.trust(w.app.asks.picks[0]!, null)
  await waitFor(() => !w.has(".card"), "the answer")
  // Not asked for any more.
  expect(w.text(".composer-said")).toBe("")
  await w.app.composer.enter()
  await waitFor(() => w.sent().length === 1, "the message")
})

test("a message sent before the server said whether it asks waits for that too", async () => {
  const w = await home(["/work/shop"], [])
  w.mock.untrusted.add("/work/other")
  w.mock.pick("/work/other")
  w.mock.slow.set("ui.load", 30)
  w.app.folders.choose("/work/other")
  w.app.composer.type("hello")
  await w.app.composer.enter()
  expect(w.mock.requests("session.open")).toEqual([])
  expect(w.text(".card-question")).toContain("Trust /work/other?")
  expect(w.app.composer.busy).toBe(false)
})

test("another folder chosen on the home screen is asked about in place of the first, which is asked about again on the way back", async () => {
  const w = await home(["/work/shop", "/work/other", "/work/mine"], ["/work/shop", "/work/other"])
  const asked = async (folder: string) => {
    w.app.folders.choose(folder)
    await w.settle()
    return w.text(".card-question")
  }
  expect(await asked("/work/other")).toStartWith("Trust /work/other?")
  expect(await asked("/work/mine")).toBe("")
  expect(await asked("/work/shop")).toStartWith("Trust /work/shop?")
  expect(w.app.asks.picks).toHaveLength(1)
  // One answered late, for a folder left meanwhile, does not come up.
  w.mock.slow.set("ui.load", 20)
  w.app.folders.choose("/work/other")
  await Bun.sleep(0)
  w.app.folders.choose("/work/mine")
  await Bun.sleep(40)
  expect(w.has(".card")).toBe(false)
})

test("the folder of a thread opened first of all is asked about too, and again on a new connection until it is answered", async () => {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  mock.thread({ session_id: "s1", cwd: "/work/shop" }, [{ kind: "user", text: "hello" }])
  mock.untrusted.add("/work/shop")
  const w = await openWindow(mock, clock, "s1")
  end = w.end
  await w.settle()
  expect(w.text(".card-question")).toContain("Trust /work/shop?")
  mock.kill()
  await waitFor(() => w.app.status !== "connected", "the drop")
  expect(w.has(".card")).toBe(false)
  mock.start()
  await waitFor(() => w.has(".card"), "the question again")
  expect(w.app.asks.picks).toHaveLength(1)
})

test("a thread opened while the server is still asked about another folder has its own asked about, once", async () => {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  mock.thread({ session_id: "s1", cwd: "/work/shop" }, [{ kind: "user", text: "hello" }])
  mock.chat({ id: "c1", cwd: "/work/home", updated_at: Date.now() + 1000 })
  mock.untrusted.add("/work/shop").add("/work/home")
  mock.slow.set("ui.load", 30)
  const w = await openWindow(mock, clock)
  end = w.end
  await waitFor(() => mock.requests("ui.load").length === 1, "the first question")
  await w.app.session.open({ session_id: "s1", cwd: "/work/shop", title: "" })
  await waitFor(() => w.has(".card"), "the question")
  await Bun.sleep(40)
  expect(w.app.asks.picks.map((pick) => pick.folder)).toEqual(["/work/shop"])
})

test("a server that cannot say it does not keep the message", async () => {
  const w = await home(["/work/shop"], [])
  w.mock.refuse.set("ui.load", { code: "bad_request", message: "no such request" })
  w.app.folders.choose("/work/shop")
  w.app.composer.type("hello")
  await w.app.composer.enter()
  await waitFor(() => w.sent().length === 1, "the message")
})

test("a new user without any folder is told what to do first", async () => {
  const w = await home([])
  expect(w.text(".home .notice")).toContain("Choose a folder")
  w.app.folders.choose(w.mock.pick("/work/new"))
  await w.settle()
  expect(w.has(".home .notice")).toBe(false)
})

test("a turn that failed as nobody is signed in says where to sign in, another failure only what it was", async () => {
  const w = await home(["/work/shop"], [])
  const id = w.mock.thread({ cwd: "/work/shop" })
  await w.settle()
  await w.app.session.open({ session_id: id, cwd: "/work/shop", title: "" })
  const fails = (why: string): Event => ({ kind: "notice", text: `the turn failed: ${why}`, level: "error" })
  const own = () => w.app.session.page!.transcript.items.flatMap((item) => (item.kind === "notice" ? [item.text] : []))
  w.mock.play(id, fails("API Error: 529 overloaded"))
  await w.settle()
  expect(own()).toHaveLength(1)
  w.mock.play(id, fails("Not logged in · Please run /login"))
  await w.settle()
  expect(own().at(-1)).toContain("Run claude in a terminal and sign in there")
})

test("a program that is not there is said with what to install; any other failure is not", async () => {
  const w = await home(["/work/shop"], [])
  for (const [message, helps] of [
    ["could not start claude: No such file or directory (os error 2)", true],
    ["could not start claude: Permission denied (os error 13)", false],
  ] as const) {
    w.mock.refuse.set("session.send", { code: "claude_failed", message })
    w.app.composer.type("hello")
    await w.app.composer.enter()
    await waitFor(() => w.app.composer.said !== undefined, "why")
    expect(w.app.composer.said!.text.includes("Is Claude Code installed?")).toBe(helps)
    expect(w.app.composer.draft.text).toBe("hello")
  }
})
