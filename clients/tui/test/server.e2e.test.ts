// The TUI against the real h7-server, with fake-claude as `claude`.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { canonicalHome, serverAddress } from "../src/connection/address"
import { Client, type EventMessage } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { connectOrStart } from "../src/connection/start"
import { ctrl } from "../src/input/key"
import { App, GUARD_MS } from "../src/state/app"
import { topLine } from "../src/ui/chrome"
import type { ViewNode } from "../src/protocol"
import { plain as plainText } from "../src/view/text"
import { hasReply, hasText, press, type, waitFor } from "./helpers"

const SERVER = process.env.H7_SERVER
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "h7-claude", "tests", "fixtures")
const exe = process.platform === "win32" ? ".exe" : ""

/** Waits longer than the unit tests do: a real process answers. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

test.skipIf(!SERVER)(
  "the TUI drives the real server: a turn, an approval, commands, /clear, stop",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)

    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    mkdirSync(claudeDir)
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
    // fake-claude replays this folder's script: an approved Write, then "pong".
    const cwd = join(temp, "chat")
    mkdirSync(cwd)
    const script = ["approval_allow.jsonl", "text.jsonl"].map((f) => readFileSync(join(FIXTURES, f), "utf8").trimEnd())
    writeFileSync(join(cwd, "fake-claude.jsonl"), `${script.join("\n")}\n`)

    let child: ReturnType<typeof Bun.spawn> | undefined
    const client = await connectOrStart({
      address: serverAddress(home),
      server,
      timeoutMs: 10_000,
      start: (path) => {
        child = Bun.spawn([path], {
          env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl"), H7_TEST_MEMORY: "normal" },
          stdio: ["ignore", "ignore", "ignore"],
          windowsHide: true,
        })
      },
    })
    const events: EventMessage[] = []
    // The transcript's events; records (`session_updated`) are checked apart.
    client.onEvent((m) => {
      if (m.event.kind !== "session_updated") events.push(m)
    })
    const kinds = (): string[] => events.map((m) => m.event.kind)
    try {
      expect(child).toBeDefined()
      expect(client.serverVersion).not.toBe("")

      const app = new App(client, { cwd, version: "0.1.0" })
      await app.open()
      const first = app.session!
      expect(first.attached_clients).toBe(1)
      expect(first.busy).toBe(false)
      await until(() => app.commands.length > 0, "the command list")

      // commands.list: H7's few built-ins, and the default plugins' commands.
      const builtins = app.commands.filter((c) => c.source === "h7").map((c) => c.name)
      expect(builtins.slice(0, 4)).toEqual(["help", "quit", "version", "plugin"])
      const names = app.commands.map((c) => c.name)
      for (const name of ["clear", "model", "mode", "resume", "rename", "pin", "unpin"]) {
        expect(names).toContain(name)
      }

      // A turn that asks to run a tool: the approval card, then allow.
      type(app, "write it")
      press(app, "enter")
      await until(() => app.cards.length > 0, "the approval card")
      expect(app.cards[0]).toMatchObject({ kind: "approval", tool: "Write" })
      expect(app.session!.busy).toBe(true)
      // Answer keys count once the card's guard is over.
      await Bun.sleep(GUARD_MS + 50)
      type(app, "y")
      app.changed()
      await until(() => kinds().includes("turn_ended"), "the turn to end")
      await until(() => !app.session!.busy, "the session to be idle")
      expect(kinds().slice(0, 2)).toEqual(["user", "status"])
      for (const kind of ["started", "tool_call", "approval_needed", "tool_result", "text"]) {
        expect(kinds()).toContain(kind)
      }
      expect(events.map((m) => m.seq)).toEqual(events.map((_, i) => i + 1))
      expect(app.session!.chat_id).toBeDefined()
      expect(readFileSync(join(cwd, "fake-claude.log"), "utf8")).toContain('"behavior":"allow"')

      // A built-in command: /model goes to the CLI and comes back as status.
      // The input takes Enter once the card has been gone a moment (the guard).
      await Bun.sleep(GUARD_MS + 50)
      type(app, "/model sonnet")
      press(app, "enter")
      await until(() => app.session!.model === "sonnet", "the model to change")
      type(app, "/rename e2e chat")
      press(app, "enter")
      // The chats plugin (plugin API v2) says so in a toast, outside the transcript.
      await until(() => app.toast?.text === "renamed to e2e chat", "the rename toast")
      // The owner's bug: the title at the top kept the first message.
      await until(() => app.session!.title === "e2e chat", "the record with the new title")
      expect(plainText(topLine(app, 80, Date.now()))).toContain("e2e chat")
      // fake-claude writes no chat files, so the name shows only in H7's own list.
      expect(readFileSync(join(home, "chats.json"), "utf8")).toContain("e2e chat")

      // A second turn in the same session.
      type(app, "Reply with exactly: pong")
      press(app, "enter")
      await until(() => kinds().filter((k) => k === "turn_ended").length === 2, "the second turn")
      await until(() => hasReply(app, "pong"), "the reply")

      // The agents plugin's ctrl+b threads list and ctrl+t plan (plugin API
      // v2 floats), through ui.key.
      const float = (id: string) => app.views.floats().find((f) => f.view.startsWith(`agents/${id}#`))
      await until(() => app.bindings.some((b) => b.key === "ctrl+b"), "the bound keys")
      press(app, ctrl("b"))
      await until(() => float("threads") !== undefined, "the threads list")
      // This window's thread is on it, first, marked.
      const table = (node: ViewNode): ViewNode | undefined => (node.t === "Table" ? node : node.c?.map(table).find((n) => n !== undefined))
      await until(() => table(float("threads")!.tree) !== undefined, "the threads table")
      const threads = table(float("threads")!.tree)!
      const top = (threads.p.rows as { id: string; mark?: { node: number } }[])[0]!
      expect(top.id).toBe(`t:${app.session!.session_id}`)
      // A cell or mark that is a node names one of the table's children.
      const textOf = (node: ViewNode | undefined): string =>
        node ? (typeof node.p?.text === "string" ? node.p.text : "") + (node.c ?? []).map(textOf).join("") : ""
      expect(textOf(threads.c?.[top.mark?.node ?? -1])).toBe("▶")
      // A float just shown waits out the guard, as a popup does.
      await Bun.sleep(GUARD_MS + 50)
      press(app, "escape")
      await until(() => float("threads") === undefined, "the threads list to close")
      press(app, ctrl("t"))
      await until(() => float("plan") !== undefined, "the plan")
      await Bun.sleep(GUARD_MS + 50)
      press(app, "escape")
      await until(() => float("plan") === undefined, "the plan to close")

      const count = (kind: string) => app.transcript.items.filter((item) => item.kind === kind).length
      const before = { user: count("user"), assistant: count("assistant") }

      // /clear: a new chat in this folder, the old session kept by the server.
      // The input takes Enter once the popup has been gone a moment (the guard).
      await Bun.sleep(GUARD_MS + 50)
      type(app, "/clear")
      press(app, "enter")
      await until(() => app.session!.session_id !== first.session_id, "a new session")
      expect(app.session!.chat_id).toBeUndefined()
      const { sessions } = await client.request({ type: "sessions.list" })
      const old = sessions.find((s) => s.session_id === first.session_id)
      expect(old?.attached_clients).toBe(0)
      expect(sessions.find((s) => s.session_id === app.session!.session_id)?.attached_clients).toBe(1)

      // Opening the first chat again attaches to its live session, transcript and all.
      const chatId = old!.chat_id!
      await app.open(chatId)
      expect(app.session!.session_id).toBe(first.session_id)
      expect(hasReply(app, "pong")).toBe(true)
      expect({ user: count("user"), assistant: count("assistant") }).toEqual(before)
      expect(app.cards).toEqual([])

      // /help is drawn by the TUI when the server asks for it. Its key rows
      // and their wording come from the server's listed actions (none from a
      // 0.5 server), so only the help's heading is waited for.
      type(app, "/help")
      press(app, "enter")
      await until(() => hasText(app, "Keys"), "the help")

      // server.stop: the reply, then the process exits.
      await client.request({ type: "server.stop" })
      expect(await child!.exited).toBe(0)
    } finally {
      client.close()
      if (child && child.exitCode === null) child.kill()
      await child?.exited
      rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
    }
  },
  30_000,
)

// #684: what Claude gets for a /claude:name, picked, typed, recalled, and
// before the CLI has reported its commands.
test.skipIf(!SERVER)(
  "a /claude:name reaches the Claude command a plugin's shadows",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    mkdirSync(claudeDir)
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
    const cwd = join(temp, "chat")
    mkdirSync(join(cwd, ".claude", "commands"), { recursive: true })
    // The project's /rename, under the chats plugin's.
    writeFileSync(join(cwd, ".claude", "commands", "rename.md"), "---\ndescription: Rename things\n---\nRename.\n")
    // Three turns, each answered "pong".
    const turn = readFileSync(join(FIXTURES, "text.jsonl"), "utf8").trimEnd()
    writeFileSync(join(cwd, "fake-claude.jsonl"), `${[turn, turn, turn].join("\n")}\n`)
    const log = () => readFileSync(join(cwd, "fake-claude.log"), { encoding: "utf8", flag: "a+" })

    let child: ReturnType<typeof Bun.spawn> | undefined
    let client: Client | undefined
    // Started inside the try: a start that fails still stops the server and removes the folder.
    try {
      client = await connectOrStart({
        address: serverAddress(home),
        server,
        timeoutMs: 10_000,
        start: (path) => {
          child = Bun.spawn([path], {
            env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl") },
            stdio: ["ignore", "ignore", "ignore"],
            windowsHide: true,
          })
        },
      })
      let ended = 0
      client.onEvent((m) => {
        if (m.event.kind === "turn_ended") ended++
      })
      const app = new App(client, { cwd, version: "0.1.0" })
      await app.open()
      await until(() => app.commands.length > 0, "the command list")
      expect(app.commands.filter((c) => c.name.endsWith("rename")).map((c) => [c.name, c.source, c.sends])).toEqual([
        ["rename", "script", undefined],
        ["claude:rename", "project", "rename"],
      ])

      // Before Claude has started, so before it reported its /review.
      type(app, "/claude:review first")
      press(app, "enter")
      await until(() => ended === 1, "the first turn")
      expect(log()).toContain('"/review first"')

      // Picked in the menu, completed with Tab.
      type(app, "/rename")
      const rows = app.menu()!
      for (let i = 0; i < rows.length && rows[app.menuSelected]!.name !== "claude:rename"; i++) press(app, "down")
      expect(rows[app.menuSelected]!.name).toBe("claude:rename")
      press(app, "tab")
      type(app, "it")
      press(app, "enter")
      await until(() => ended === 2, "the second turn")
      expect(log()).toContain('"/rename it"')

      // Recalled from history and sent again: the same command.
      press(app, "up")
      expect(app.composer.text()).toBe("/claude:rename it")
      press(app, "enter")
      await until(() => ended === 3, "the third turn")
      expect(log().split('"/rename it"').length - 1).toBe(2)
      expect(log()).not.toContain("/claude:")
    } finally {
      client?.close()
      const stopper = await Client.connect(serverAddress(home)).catch(() => undefined)
      await stopper?.request({ type: "server.stop" }).catch(() => {})
      stopper?.close()
      if (child && child.exitCode === null) child.kill()
      await child?.exited
      rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
    }
  },
  30_000,
)

test.skipIf(!SERVER)(
  "a window outlives h7 stop: it waits for a server instead of starting one, and its chat resumes on the next",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
    const cwd = join(temp, "chat")
    mkdirSync(cwd)
    copyFileSync(join(FIXTURES, "resume.jsonl"), join(cwd, "fake-claude.jsonl"))
    // A chat Claude stored for the folder, with the id resume.jsonl reports.
    const chat = "00000000-0000-0000-0000-000000000000"
    const project = join(claudeDir, "projects", cwd.replace(/[^A-Za-z0-9]/g, "-"))
    mkdirSync(project, { recursive: true })
    const user = { type: "user", message: { role: "user", content: "earlier question" }, cwd, sessionId: chat }
    const reply = { type: "assistant", message: { role: "assistant", content: [{ type: "text", text: "earlier answer" }] } }
    writeFileSync(join(project, `${chat}.jsonl`), `${JSON.stringify(user)}\n${JSON.stringify(reply)}\n`)

    const children: ReturnType<typeof Bun.spawn>[] = []
    const address = serverAddress(home)
    const connect = () =>
      connectOrStart({
        address,
        server,
        timeoutMs: 10_000,
        start: (path) => {
          children.push(
            Bun.spawn([path], {
              env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl"), H7_TEST_MEMORY: "normal" },
              stdio: ["ignore", "ignore", "ignore"],
              windowsHide: true,
            }),
          )
        },
      })
    const find = () => Client.connect(address)
    const link = new Link(await connect(), { connect, find })
    const app = new App(link, { cwd, version: "0.1.0" })
    let lost = 0
    link.onLost((stopped) => {
      lost++
      app.lost(stopped)
    })
    link.onBack(() => void app.reconnected())
    try {
      await app.open(chat)
      expect(hasText(app, "earlier answer")).toBe(true)

      // `h7 stop` from another window.
      const other = await Client.connect(address)
      await other.request({ type: "server.stop" })
      other.close()
      expect(await children[0]!.exited).toBe(0)
      await until(() => lost === 1, "the window to see the drop")
      expect(app.serverStopped).toBe(true)
      // Stopped on purpose: the window starts no server (an upgrade can
      // replace its executable).
      await Bun.sleep(1000)
      expect(children).toHaveLength(1)
      expect(app.reconnecting).toBe(true)
      // The upgraded server starts: the window finds it.
      ;(await connect()).close()
      await until(() => children.length === 2 && !app.reconnecting, "the reconnect")
      expect(app.session!.chat_id).toBe(chat)
      expect(hasText(app, "earlier answer")).toBe(true)
      expect(app.transcript.items.filter((item) => item.kind === "user")).toHaveLength(1)

      // The chat goes on: its claude starts with --resume.
      type(app, "more")
      press(app, "enter")
      await until(() => !!readFileSync(join(cwd, "fake-claude.log"), { encoding: "utf8", flag: "a+" }).includes("--resume"), "the resume")
      expect(readFileSync(join(cwd, "fake-claude.log"), "utf8")).toContain(chat)
      // resume.jsonl answers "lantern".
      await until(() => app.session!.busy === false && hasReply(app, "lantern"), "the turn")
    } finally {
      link.close()
      const stopper = await Client.connect(address).catch(() => undefined)
      await stopper?.request({ type: "server.stop" }).catch(() => {})
      stopper?.close()
      for (const child of children) {
        if (child.exitCode === null) child.kill()
        await child.exited
      }
      rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
    }
  },
  30_000,
)

// T4a-11: what the mock could not show, against the real hub: a fresh
// chat whose mode changed is still closed when the window leaves it
// (T4a-4); a thread whose window quit mid-approval needs you and ctrl+n
// reaches it (T4a-6); a thread closed while a window attaches does not
// stay in that window's store (T4a-5).
test.skipIf(!SERVER)(
  "two windows against the real hub: leaving, need you, and a close during an attach",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    mkdirSync(claudeDir)
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
    const cwd = join(temp, "chat")
    mkdirSync(cwd)
    copyFileSync(join(FIXTURES, "approval_allow.jsonl"), join(cwd, "fake-claude.jsonl"))
    let child: ReturnType<typeof Bun.spawn> | undefined
    const address = serverAddress(home)
    const connect = () =>
      connectOrStart({
        address,
        server,
        timeoutMs: 10_000,
        start: (path) => {
          child = Bun.spawn([path], {
            env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl"), H7_TEST_MEMORY: "normal" },
            stdio: ["ignore", "ignore", "ignore"],
            windowsHide: true,
          })
        },
      })
    const a = await connect()
    const b = await connect()
    const c = await connect()
    const listed = async () => (await c.request({ type: "sessions.list" })).sessions.map((s) => s.session_id)
    try {
      const appA = new App(a, { cwd, version: "0.1.0" })
      await appA.open()
      const fresh = appA.session!.session_id
      // A mode change in a fresh chat, then leave it: it is closed.
      await a.request({ type: "session.set_mode", session_id: fresh, mode: "plan" })
      await until(() => appA.session!.mode === "plan", "the mode")
      await appA.open()
      await until(() => !appA.threads.has(fresh), "the fresh chat to be closed")
      expect(await listed()).not.toContain(fresh)

      // Window B quits while its thread waits for an approval.
      const appB = new App(b, { cwd, version: "0.1.0" })
      await appB.open()
      type(appB, "write it")
      press(appB, "enter")
      await until(() => appB.cards.length > 0, "B's card")
      const waiting = appB.session!.session_id
      // Shown by B: not A's to answer.
      await until(() => appA.threads.get(waiting)?.waiting === true, "A to see it wait")
      expect(appA.needYou()).toBe(0)
      b.close()
      await until(() => appA.needYou() === 1, "A to count it")
      press(appA, ctrl("n"))
      await until(() => appA.session?.session_id === waiting && appA.cards.length === 1, "ctrl+n to open it")
      expect(appA.needYou()).toBe(0)

      // A thread closed while A attaches to it.
      const { session } = await c.request({ type: "session.open", cwd })
      await until(() => appA.threads.has(session.session_id), "the new thread")
      const attaching = appA.openSession(session.session_id).catch(() => {})
      await c.request({ type: "session.close", session_id: session.session_id })
      await attaching
      await Bun.sleep(300)
      const held = await listed()
      for (const id of appA.threads.keys()) expect(held).toContain(id)
    } finally {
      for (const client of [a, b, c]) client.close()
      const stopper = await Client.connect(address).catch(() => undefined)
      await stopper?.request({ type: "server.stop" }).catch(() => {})
      stopper?.close()
      if (child && child.exitCode === null) child.kill()
      await child?.exited
      rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
    }
  },
  30_000,
)
