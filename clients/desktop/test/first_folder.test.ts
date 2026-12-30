// What a new user reads who has no folder, no Claude Code, or no account yet.

import { afterEach, expect, test } from "bun:test"

import type { Event } from "../src/protocol"
import { waitFor } from "./helpers"
import { MockServer } from "./mock_h7"
import { Clock, openWindow } from "./page"

let end: (() => void) | undefined
afterEach(() => {
  end?.()
  end = undefined
})

/** The home screen of a window whose server has a chat in each of `folders`, the first used last. */
async function home(folders: string[]) {
  const clock = new Clock()
  const mock = new MockServer({ now: clock.now })
  folders.forEach((cwd, i) => mock.chat({ id: `c${i}`, cwd, title: cwd, updated_at: 100 - i }))
  const w = await openWindow(mock, clock)
  end = w.end
  await waitFor(() => w.app.threads.chatsListed, "the chats")
  await w.settle()
  return { ...w, mock }
}

test("a new user without any folder is told what to do first", async () => {
  const w = await home([])
  expect(w.text(".home .notice")).toContain("Choose a folder")
  w.app.folders.choose("/work/new")
  await w.settle()
  expect(w.has(".home .notice")).toBe(false)
})

test("a turn that failed as nobody is signed in says where to sign in, another failure only what it was", async () => {
  const w = await home(["/work/shop"])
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
  const w = await home(["/work/shop"])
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
