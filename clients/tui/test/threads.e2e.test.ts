// The owner's rules for threads, with real windows (Apps) on the real
// h7-server and fake-claude. Skipped unless H7_SERVER is the path of a
// built h7-server; fake-claude must sit next to it.

import { expect, test } from "bun:test"
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { canonicalHome, serverAddress } from "../src/connection/address"
import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { connectOrStart } from "../src/connection/start"
import { App, GUARD_MS } from "../src/state/app"
import { hasText, press, type } from "./helpers"

const SERVER = process.env.H7_SERVER
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "h7-claude", "tests", "fixtures")
const exe = process.platform === "win32" ? ".exe" : ""
/** The chat id resume.jsonl reports. */
const CHAT = "00000000-0000-0000-0000-000000000000"

/** Waits longer than the unit tests do: a real process answers. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

/** A temp home whose `claude` is fake-claude, and windows that start its server hidden. */
function home(env: Record<string, string> = {}) {
  const server = SERVER!
  const fake = join(dirname(server), `fake-claude${exe}`)
  expect(existsSync(fake)).toBe(true)
  const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
  const h7 = canonicalHome(join(temp, "h7"))
  const claudeDir = join(temp, "claude")
  mkdirSync(claudeDir, { recursive: true })
  writeFileSync(join(h7, "config.toml"), `claude = '${fake}'\n`)
  const address = serverAddress(h7)
  const children: ReturnType<typeof Bun.spawn>[] = []
  const connect = () =>
    connectOrStart({
      address,
      server,
      timeoutMs: 10_000,
      start: (path) => {
        children.push(
          Bun.spawn([path], {
            env: { ...process.env, ...env, H7_HOME: h7, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl"), H7_TEST_MEMORY: "normal" },
            stdio: ["ignore", "ignore", "ignore"],
            windowsHide: true,
          }),
        )
      },
    })
  /** A folder where fake-claude replays `fixture`. */
  const folder = (name: string, fixture: string) => {
    const cwd = join(temp, name)
    mkdirSync(cwd, { recursive: true })
    copyFileSync(join(FIXTURES, fixture), join(cwd, "fake-claude.jsonl"))
    return cwd
  }
  /** Chat `id`, as Claude stores it for `cwd`. */
  const stored = (cwd: string, id: string) => {
    const project = join(claudeDir, "projects", cwd.replace(/[^A-Za-z0-9]/g, "-"))
    mkdirSync(project, { recursive: true })
    const user = { type: "user", message: { role: "user", content: `earlier question ${id}` }, cwd, sessionId: id }
    const reply = { type: "assistant", message: { role: "assistant", content: [{ type: "text", text: "earlier answer" }] } }
    writeFileSync(join(project, `${id}.jsonl`), `${JSON.stringify(user)}\n${JSON.stringify(reply)}\n`)
  }
  const links: Link[] = []
  /** A window that reconnects as the real one does. */
  const window = async (cwd: string) => {
    const link = new Link(await connect(), { connect, find: () => Client.connect(address) })
    links.push(link)
    const app = new App(link, { cwd, version: "0.1.0" })
    link.onLost((stopped) => app.lost(stopped))
    link.onBack(() => void app.reconnected())
    return app
  }
  const close = async () => {
    for (const link of links) link.close()
    const stopper = await Client.connect(address).catch(() => undefined)
    await stopper?.request({ type: "server.stop" }).catch(() => {})
    stopper?.close()
    for (const child of children) {
      if (child.exitCode === null) child.kill()
      await child.exited
    }
    rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
  /** `h7 stop`: the server ends, and windows wait for the next one. */
  const stop = async () => {
    const stopper = await Client.connect(address)
    await stopper.request({ type: "server.stop" }).catch(() => {})
    stopper.close()
    for (const child of [...children]) await child.exited
  }
  /** The next server, as the next `h7` starts it. */
  const start = async () => (await connect()).close()
  return { h7, address, children, folder, stored, window, stop, start, close }
}

test.skipIf(!SERVER)(
  "two windows on one thread: a message in one, and the answer to its approval in the other, show in both",
  async () => {
    const h = home()
    try {
      const cwd = h.folder("chat", "approval_allow.jsonl")
      const a = await h.window(cwd)
      const b = await h.window(cwd)
      await a.open()
      const id = a.session!.session_id
      await b.openSession(id)
      expect(b.session!.session_id).toBe(id)
      await until(() => a.session!.attached_clients === 2, "A to count two windows")

      type(a, "write it")
      press(a, "enter")
      await until(() => hasText(b, "write it"), "B to show A's message")
      await until(() => a.cards.length === 1 && b.cards.length === 1, "the card in both")
      // B answers once its card's guard is over.
      await Bun.sleep(GUARD_MS + 50)
      type(b, "y")
      b.changed()
      await until(() => a.cards.length === 0, "A's card to go")
      await until(() => !a.session!.busy && !b.session!.busy, "the turn to end in both")
      // The same transcript, but for when each window saw a tool start and end.
      const shown = (app: App) => JSON.stringify(app.transcript.items).replace(/"(started|finished)":\d+/g, "")
      expect(shown(a)).toBe(shown(b))
      expect(a.transcript.items.filter((i) => i.kind === "user")).toHaveLength(1)
    } finally {
      await h.close()
    }
  },
  30_000,
)

test.skipIf(!SERVER)(
  "after the server is killed, two windows come back to their own threads, each shown once",
  async () => {
    const h = home()
    try {
      const one = h.folder("one", "resume.jsonl")
      const two = h.folder("two", "resume.jsonl")
      const other = "11111111-1111-1111-1111-111111111111"
      h.stored(one, CHAT)
      h.stored(two, other)
      const a = await h.window(one)
      const b = await h.window(two)
      await a.open(CHAT)
      await b.open(other)
      await until(() => readFileSync(join(h.h7, "threads.json"), { encoding: "utf8", flag: "a+" }).includes(other), "both kept")
      await until(() => readFileSync(join(h.h7, "threads.json"), "utf8").includes(CHAT), "both kept")

      // A crash: the next server starts when the windows reconnect.
      h.children[0]!.kill()
      await h.children[0]!.exited
      await until(() => a.reconnecting && b.reconnecting, "the drop")
      await until(() => !a.reconnecting && !b.reconnecting, "the reconnect")
      // Each window may start one; the home takes only one server.
      expect(h.children.length).toBeGreaterThanOrEqual(2)
      expect(a.session!.chat_id).toBe(CHAT)
      expect(b.session!.chat_id).toBe(other)
      expect(a.transcript.items.filter((i) => i.kind === "user")).toHaveLength(1)
      expect(hasText(a, `earlier question ${CHAT}`)).toBe(true)
      expect(hasText(b, `earlier question ${other}`)).toBe(true)

      // The thread goes on in the first, and a third window on it sees it.
      const c = await h.window(one)
      await c.openSession(a.session!.session_id)
      await Bun.sleep(GUARD_MS + 50)
      type(a, "more")
      press(a, "enter")
      await until(() => hasText(c, "more") && !c.session!.busy, "C to see the turn")
      await until(() => readFileSync(join(one, "fake-claude.log"), "utf8").includes("--resume"), "the resume")
      expect(b.transcript.items.some((i) => JSON.stringify(i).includes("more"))).toBe(false)
    } finally {
      await h.close()
    }
  },
  40_000,
)

test.skipIf(!SERVER)(
  "a thread left idle sleeps, and wakes with --resume when a window opens it and writes",
  async () => {
    const h = home({ H7_IDLE_TIMEOUT_MS: "100" })
    try {
      const cwd = h.folder("chat", "resume.jsonl")
      h.stored(cwd, CHAT)
      const a = await h.window(cwd)
      await a.open(CHAT)
      const id = a.session!.session_id
      type(a, "hello there")
      press(a, "enter")
      await until(() => hasText(a, "hello there") && !a.session!.busy, "the first turn")
      // The window goes to a new chat: the first has nobody on it, and sleeps.
      await a.open()
      await until(() => a.threads.get(id)?.dormant === true, "the thread to sleep")
      await until(() => readFileSync(join(cwd, "fake-claude.log"), "utf8").includes('"exit"'), "its claude to stop")

      await a.openSession(id)
      expect(a.session!.dormant).not.toBe(true)
      expect(hasText(a, `earlier question ${CHAT}`)).toBe(true)
      await Bun.sleep(GUARD_MS + 50)
      type(a, "more")
      press(a, "enter")
      await until(() => hasText(a, "more") && !a.session!.busy, "the turn after waking")
      const launches = readFileSync(join(cwd, "fake-claude.log"), "utf8")
        .split("\n")
        .filter((l) => l.startsWith("[") && l.includes("stream-json"))
      expect(launches).toHaveLength(2)
      expect(launches[1]).toContain("--resume")
      expect(launches[1]).toContain(CHAT)
    } finally {
      await h.close()
    }
  },
  30_000,
)

const users = (app: App) => app.transcript.items.filter((i) => i.kind === "user").length

test.skipIf(!SERVER)(
  "two windows on two threads each come back to their own thread after h7 stop, and a message in one shows in a third window on the same thread",
  async () => {
    const h = home()
    try {
      const one = h.folder("one", "resume.jsonl")
      const two = h.folder("two", "resume.jsonl")
      const other = "11111111-1111-1111-1111-111111111111"
      h.stored(one, CHAT)
      h.stored(two, other)
      const a = await h.window(one)
      const b = await h.window(two)
      await a.open(CHAT)
      await b.open(other)
      const ids = [a.session!.session_id, b.session!.session_id]
      await until(() => readFileSync(join(h.h7, "threads.json"), "utf8").includes(other), "both kept")
      await until(() => readFileSync(join(h.h7, "threads.json"), "utf8").includes(CHAT), "both kept")

      await h.stop()
      await until(() => a.reconnecting && b.reconnecting, "the stop")
      await h.start()
      await until(() => !a.reconnecting && !b.reconnecting, "the reconnect")
      // The same threads, by the same ids: a thread id outlives its server.
      expect([a.session!.session_id, b.session!.session_id]).toEqual(ids)
      expect(a.session!.chat_id).toBe(CHAT)
      expect(b.session!.chat_id).toBe(other)

      const c = await h.window(one)
      await c.openSession(ids[0]!)
      await Bun.sleep(GUARD_MS + 50)
      type(a, "after the stop")
      press(a, "enter")
      await until(() => hasText(c, "after the stop") && !c.session!.busy, "C to see the turn")
      expect(hasText(b, "after the stop")).toBe(false)
    } finally {
      await h.close()
    }
  },
  40_000,
)

test.skipIf(!SERVER)(
  "a window rejoined after a restart shows its transcript once and the next turn live",
  async () => {
    const h = home()
    try {
      const cwd = h.folder("chat", "resume.jsonl")
      h.stored(cwd, CHAT)
      const a = await h.window(cwd)
      await a.open(CHAT)
      await until(() => readFileSync(join(h.h7, "threads.json"), "utf8").includes(CHAT), "the thread kept")
      const before = a.transcript.items.length
      expect(users(a)).toBe(1)

      await h.stop()
      await until(() => a.reconnecting, "the stop")
      await h.start()
      await until(() => !a.reconnecting, "the reconnect")
      expect(users(a)).toBe(1)
      expect(a.transcript.items.length).toBe(before)

      await Bun.sleep(GUARD_MS + 50)
      type(a, "live after the restart")
      press(a, "enter")
      await until(() => hasText(a, "live after the restart") && !a.session!.busy, "the next turn")
      expect(users(a)).toBe(2)
      expect(JSON.stringify(a.transcript.items).split("live after the restart").length).toBe(2)
    } finally {
      await h.close()
    }
  },
  30_000,
)
