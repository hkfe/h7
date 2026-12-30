// When a notification comes, with the real h7-server and its notifications
// plugin: not for what someone looks at in this window. The server writes
// notes to a file (H7_NOTIFY_SINK) and shows none. Over a plain socket, so
// without the Rust core's checks (src-tauri/tests/server.rs has those).
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it.

import { expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { App } from "../src/state/app"
import { noNative } from "./sdk_fakes"
import { socketTransport } from "./socket"

const SERVER = process.env.H7_SERVER
const exe = process.platform === "win32" ? ".exe" : ""
/** How long an ask waits before the plugin says so. */
const AFTER_MS = 1000

async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

const ask = (request_id: string) => ({ type: "control_request", request_id, request: { subtype: "can_use_tool", tool_name: "Bash", tool_use_id: `t-${request_id}`, input: { command: "ls" } } })
/** A turn of fake-claude that took a second, as it says. */
const turn = (...parts: unknown[]) =>
  [
    { type: "system", subtype: "init", cwd: "/", session_id: "chat", tools: ["Bash"], model: "fake", permissionMode: "default" },
    ...parts,
    { type: "result", subtype: "success", is_error: false, duration_ms: 1000, result: "done", session_id: "chat" },
  ].map((line) => `${JSON.stringify(line)}\n`).join("")

/** A server whose fake-claude plays `turns`, and windows on one thread of it. */
async function stage(turns: string[], body: (on: { window: () => Promise<App>; send: () => Promise<void>; notes: () => { title: string; urgency: string }[] }) => Promise<void>) {
  const temp = mkdtempSync(join(tmpdir(), "h7-desktop-notes-"))
  const at = (name: string) => join(temp, name)
  const fake = join(dirname(SERVER!), `fake-claude${exe}`)
  expect(existsSync(fake)).toBe(true)
  for (const dir of ["h7", "chat", "claude", "codex"]) mkdirSync(at(dir))
  writeFileSync(at("h7/config.toml"), `claude = ${JSON.stringify(fake)}\n\n[plugins.notifications]\nneeds_you_after_s = ${AFTER_MS / 1000}\nfinished_after_s = 0\n`)
  writeFileSync(at("chat/fake-claude.jsonl"), turns.join(""))
  const env = { ...process.env, H7_HOME: at("h7"), H7_LOCK_DIR: at("locks"), CLAUDE_CONFIG_DIR: at("claude"), CODEX_HOME: at("codex"), H7_DISCORD_IPC: at("no-discord"), H7_NOTIFY_SINK: at("notes.jsonl"), H7_TEST_MEMORY: "normal" }
  const server = Bun.spawn([SERVER!], { env, stdio: ["ignore", "ignore", "ignore"], windowsHide: true })
  const open: (() => void)[] = []
  const connect = () => Client.connect(socketTransport(at("h7")))
  try {
    let other: Client | undefined
    for (const deadline = Date.now() + 10_000; !other; ) {
      other = await connect().catch(async (error) => {
        if (Date.now() > deadline) throw error
        await Bun.sleep(50)
        return undefined
      })
    }
    const client = other
    open.push(() => client.close())
    // The terminal makes the thread and writes in it.
    const { session } = await client.request({ type: "session.open", cwd: at("chat") })
    const { session_id, cwd } = session
    await until(() => readFileSync(at("h7/server.log"), "utf8").includes("notifications loaded"), "the plugin")
    await body({
      async window() {
        const app = new App(new Link(await connect(), { connect }), noNative)
        open.push(() => app.link.close())
        await app.list()
        await app.session.open({ session_id, cwd, title: "" })
        expect(app.session.problem).toBeUndefined()
        // The terminal leaves it, so that only the windows here show it: not before, or the empty thread would go.
        await client.request({ type: "session.detach", session_id })
        return app
      },
      send: async () => void (await client.request({ type: "session.send", session_id, text: "go on" })),
      notes: () => (existsSync(at("notes.jsonl")) ? readFileSync(at("notes.jsonl"), "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line)) : []),
    })
  } finally {
    for (const close of open) close()
    server.kill()
    await server.exited
    rmSync(temp, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
}

/** The server has taken all that `app` sent. */
const taken = (app: App) => app.list()

/** Runs `act`, then waits until a turn has ended, for `app` and for the plugin too: it looks at the windows a moment later. */
async function ends(app: App, act: () => Promise<unknown>) {
  let ended = false
  app.link.onEvent(({ event }) => void (ended ||= event.kind === "turn_ended"))
  await act()
  await until(() => ended, "the turn's end")
  await Bun.sleep(300)
}

test.skipIf(!SERVER)("the end of a long turn is a note only while no window that shows it is looked at", async () => {
  await stage([turn(), turn(), turn()], async ({ window, send, notes }) => {
    const app = await window()
    app.presence.focus(true)
    await taken(app)
    await ends(app, send)
    // Another window on the thread is looked at.
    const second = await window()
    second.presence.focus(true)
    app.presence.focus(false)
    await Promise.all([taken(app), taken(second)])
    await ends(app, send)
    // That one goes home: the thread shows only where nobody looks.
    second.newThread()
    await taken(second)
    // Plugins hear of it a moment later, and a turn here takes no time.
    await Bun.sleep(500)
    await ends(app, send)
    await until(() => notes().length > 0, "the note")
    // One about the turns before would have come before it.
    expect(notes()).toHaveLength(1)
    expect(notes()[0]).toMatchObject({ title: expect.stringMatching(/ finished$/), urgency: "normal" })
  })
}, 40_000)

test.skipIf(!SERVER)("an approval that was seen is no note while the window is looked at, and is one after", async () => {
  await stage([turn(ask("a1")), turn(ask("a2"))], async ({ window, send, notes }) => {
    const app = await window()
    app.presence.focus(true)
    for (const looks of [true, false]) {
      await send()
      await until(() => app.session.cards.length === 1, "the card")
      const card = app.session.cards[0]!
      app.cardShown(card)
      app.presence.focus(looks)
      await taken(app)
      if (looks) await Bun.sleep(AFTER_MS + 700)
      else await until(() => notes().length > 0, "the note")
      expect(notes()).toHaveLength(looks ? 0 : 1)
      app.presence.focus(true)
      await ends(app, () => app.link.request({ type: "session.approve", session_id: app.session.info!.session_id, request_id: card.requestId, decision: "allow" }))
    }
    expect(notes()[0]).toMatchObject({ title: expect.stringMatching(/ needs you$/), body: "Allow Bash?", urgency: "critical" })
  })
}, 40_000)
