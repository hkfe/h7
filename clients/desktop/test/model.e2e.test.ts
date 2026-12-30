// Choosing the model against the real h7-server and its models plugin: the
// list is drawn as the plugin sends it, and what is chosen is set. Over a
// plain socket, so without the Rust core's checks (src-tauri/tests/server.rs
// has those). Skipped unless H7_SERVER is the path of a built h7-server;
// fake-claude must sit next to it.

import { afterEach, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { App } from "../src/state/app"
import { pickList, pickModel } from "../src/state/models"
import { keptModel } from "../src/state/new_model"
import { type Drawn, draw } from "../src/view/node"
import { socketTransport } from "./socket"

const SERVER = process.env.H7_SERVER
const TURN = join(import.meta.dir, "..", "..", "..", "server", "backends", "claude", "tests", "fixtures", "resume.jsonl")
const exe = process.platform === "win32" ? ".exe" : ""

/** Waits longer than the unit tests do: a real process answers. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

let close: (() => Promise<void>) | undefined
afterEach(async () => {
  await close?.()
  close = undefined
})

/** A window on a new thread, on a server of its own in a temporary home. */
async function world(): Promise<App> {
  const temp = mkdtempSync(join(tmpdir(), "h7-desktop-model-"))
  const at = (name: string) => join(temp, name)
  const fake = join(dirname(SERVER!), `fake-claude${exe}`)
  expect(existsSync(fake)).toBe(true)
  for (const dir of ["h7", "chat", "claude", "codex"]) mkdirSync(at(dir))
  writeFileSync(at("h7/config.toml"), `claude = ${JSON.stringify(fake)}\n`)
  const env = { ...process.env, H7_HOME: at("h7"), H7_LOCK_DIR: at("locks"), CLAUDE_CONFIG_DIR: at("claude"), CODEX_HOME: at("codex"), H7_DISCORD_IPC: at("no-discord"), H7_NOTIFY_SINK: at("notes.jsonl"), H7_TEST_MEMORY: "normal" }
  const server = Bun.spawn([SERVER!], { env, stdio: ["ignore", "ignore", "ignore"], windowsHide: true })
  let app: App | undefined
  let other: Client | undefined
  close = async () => {
    app?.link.close()
    other?.close()
    server.kill()
    await server.exited
    rmSync(temp, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
  }
  let client: Client | undefined
  const connect = () => Client.connect(socketTransport(at("h7")))
  for (const deadline = Date.now() + 10_000; !client; ) {
    client = await connect().catch(async (error) => {
      if (Date.now() > deadline) throw error
      await Bun.sleep(50)
      return undefined
    })
  }
  app = new App(new Link(client, { connect }))
  // The terminal window made it: the page starts no thread itself.
  other = await connect()
  const { session } = await other.request({ type: "session.open", cwd: at("chat") })
  await app.list()
  await app.session.open({ session_id: session.session_id, cwd: session.cwd, title: "" })
  return app
}

const shown = (app: App) => {
  const float = app.models.float
  return float && pickList(float)
}
const all = (d: Drawn): Drawn[] => [d, ...d.children.flatMap(all)]

test.skipIf(!SERVER)("the plugin's lists come one after the other, and what is chosen is the thread's", async () => {
  const app = await world()
  await pickModel(app)
  expect(shown(app)?.title).toBe("model")
  expect(shown(app)?.items.map((item) => item.id)).toContain("opus")
  // Drawn whole: every item is a row with its words.
  const rows = all(draw(app.models.float!.tree)).filter((d) => d.item !== undefined)
  expect(rows.map((row) => row.item)).toEqual(shown(app)!.items.map((item) => item.id))
  expect(rows.map((row) => all(row).map((d) => d.text ?? "").join(" "))).toEqual(rows.map((row) => expect.stringContaining(row.item!) as unknown as string))

  await app.models.choose("opus")
  await until(() => shown(app)?.title === "effort", "the efforts")
  await app.models.choose("high")
  await until(() => app.session.info?.effort === "high", "the effort")
  expect(app.session.info?.model).toBe("opus")
  expect(app.models.float).toBeUndefined()
  await until(() => app.tells.now !== undefined, "the plugin's word on it")
  expect(app.tells.now?.text).toContain("effort high")

  // Opened again it says what is set, and Esc changes nothing.
  await pickModel(app)
  const list = shown(app)!
  expect(list.items[list.at]?.id).toBe("opus")
  app.models.close()
  expect(app.models.float).toBeUndefined()
  await pickModel(app)
  expect(shown(app)?.title).toBe("model")
})

test.skipIf(!SERVER)("/mode draws in the same float, and is closed before anyone sees it", async () => {
  const app = await world()
  const { session_id, cwd } = app.session.info!
  await app.link.request({ type: "command.run", session_id, cwd, name: "mode", args: "" })
  expect(app.models.float).toBeUndefined()
  expect(app.views.floats()).toEqual([])
  await until(() => app.tells.now !== undefined, "the word on it")
  expect(app.session.info?.mode).toBe("default")
  await pickModel(app)
  expect(shown(app)?.title).toBe("model")
})

test.skipIf(!SERVER)("the model Claude picks for a new thread is kept for the next, one the user chose is not", async () => {
  const kept = new Map<string, string>()
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) } })
  try {
    const app = await world()
    const { cwd } = app.session.info!
    /** Claude runs the thread shown, as chat `n`. */
    const runs = async (n: number) => {
      const { session_id, chat_id } = app.session.info!
      writeFileSync(join(cwd, "fake-claude.jsonl"), readFileSync(TURN, "utf8").replaceAll("00000000-0000-0000-0000-000000000000", `00000000-0000-0000-0000-00000000000${n}`))
      await app.link.request({ type: "session.send", session_id, text: "go" })
      await until(() => app.session.info?.chat_id !== chat_id, "the agent's start")
    }
    await app.session.startNew(cwd)
    expect(app.session.info?.model).toBeUndefined()
    await app.link.request({ type: "command.run", session_id: app.session.info!.session_id, cwd, name: "model", args: "haiku" })
    await until(() => app.session.info?.model === "haiku", "the choice")
    await runs(1)
    expect(keptModel()).toBeUndefined()

    await app.session.startNew(cwd)
    await runs(2)
    // The record that has the chat's id comes just before the event that names the model.
    await until(() => keptModel() !== undefined, "the model to be kept")
    expect(app.session.info?.model).toBeTruthy()
    expect(keptModel()).toEqual({ model: app.session.info!.model!, backend: "" })
  } finally {
    Reflect.deleteProperty(globalThis, "localStorage")
  }
})
