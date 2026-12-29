// The bundled plugins' floats and screens against the real h7-server and its
// plugins: they open here, take what the page sends, and close. Over a
// plain socket, so without the Rust core's checks (src-tauri/tests/server.rs
// has those). Skipped unless H7_SERVER is the path of a built h7-server;
// fake-claude must sit next to it.

import { afterEach, expect, test } from "bun:test"
import { cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { Client } from "../src/connection/client"
import { Link } from "../src/connection/link"
import { App } from "../src/state/app"
import { nameOf } from "../src/state/surfaces"
import { edited, fieldOf } from "../src/view/forms"
import { nodeAt, viewKey } from "../src/view/collections"
import { socketTransport } from "./socket"

const SERVER = process.env.H7_SERVER
const exe = process.platform === "win32" ? ".exe" : ""

const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "backends", "claude", "tests", "fixtures")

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
async function world(own?: string): Promise<App> {
  const temp = mkdtempSync(join(tmpdir(), "h7-desktop-views-"))
  const at = (name: string) => join(temp, name)
  const fake = join(dirname(SERVER!), `fake-claude${exe}`)
  expect(existsSync(fake)).toBe(true)
  for (const dir of ["h7", "chat", "claude", "codex"]) mkdirSync(at(dir))
  if (own) cpSync(join(import.meta.dir, "plugin", own), at(`h7/scripts/${own}`), { recursive: true })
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

const top = (app: App) => app.surfaces.top && nameOf(app.surfaces.top.view)

async function run(app: App, name: string) {
  const { session_id, cwd } = app.session.info!
  app.surfaces.runs(name, session_id)
  await app.link.request({ type: "command.run", session_id, cwd, name, args: "" })
}

test.skipIf(!SERVER)("the usage screen, the name of a chat and the agents, as their plugins have them", async () => {
  const app = await world()
  const { session_id } = app.session.info!
  // What fake-claude answers with.
  const turn = readFileSync(join(FIXTURES, "text.jsonl"), "utf8").trimEnd()
  writeFileSync(join(app.session.info!.cwd, "fake-claude.jsonl"), `${turn}\n`.repeat(40))
  await run(app, "usage")
  await until(() => top(app) === "usage/usage", "the screen")
  const usage = app.surfaces.top!.view
  const tabs = () => nodeAt(app.views.get(usage)!.tree, [1])!
  expect(tabs().t).toBe("Tabs")
  expect(tabs().p.selected).toBe("day")
  app.surfaces.press(usage, "tab")
  await until(() => tabs().p.selected === "model", "the next tab")
  app.surfaces.act(usage, viewKey(app.views.get(usage)!.tree, "right", { focus: [1] })!)
  await until(() => JSON.stringify(app.views.get(usage)!.tree).includes("by thread"), "the threads")
  // The plugin counts no turn that ends before it knows the new chat's id,
  // and the fake answers at once: so there are turns until one is counted.
  const counted = () => JSON.stringify(app.views.get(usage)!.tree).match(/"\d+ turns?"/)?.[0]
  for (let i = 0; i < 30 && !counted(); i++) {
    await app.link.request({ type: "session.send", session_id, text: `message ${i}` })
    await until(() => app.session.info?.chat_id !== undefined && !app.session.info.busy, "the turn")
    await Bun.sleep(100)
    app.surfaces.press(usage, "r")
    await Bun.sleep(100)
  }
  expect(counted()).toBeDefined()
  app.surfaces.press(usage, "enter")
  await until(() => top(app) === "usage/turns" || app.tells.now !== undefined, "a thread's turns")
  expect(top(app)).toBe("usage/turns")
  app.surfaces.closeAll()
  expect(top(app)).toBeUndefined()

  await run(app, "rename")
  await until(() => top(app) === "chats/rename", "the field")
  const field = app.surfaces.top!
  for (const said of ["R", "Ro", "Rows"]) app.surfaces.act(field.view, edited([], fieldOf("TextField", field.tree.p)!, said))
  app.surfaces.press(field.view, "enter")
  await until(() => app.session.info?.name === "Rows", "the name")
  await until(() => top(app) === undefined, "the field to go")

  await run(app, "backend")
  await until(() => top(app) === "backend/pick", "the agents")
  app.surfaces.close(app.surfaces.top!.view)
  await run(app, "backend")
  await until(() => top(app) === "backend/pick", "the agents again")
  // Read off the row as the plugin draws it: the thread's own agent is chosen first.
  app.surfaces.press(app.surfaces.top!.view, "enter")
  expect(app.tells.now?.text).toBe("This thread is on Claude Code already")
  expect(top(app)).toBe("backend/pick")
}, 60_000)

test.skipIf(!SERVER)("a plugin of the user's own: its commands open its float and its screen, which take what is done in them", async () => {
  const app = await world("notes")
  const shows = (words: string) => () => JSON.stringify(app.surfaces.top?.tree ?? "").includes(words)
  const enter = async (text: string) => {
    app.composer.put({ text, chips: [] })
    await app.composer.enter()
  }
  await enter("/notes")
  await until(() => top(app) === "notes/list", "the float")
  const float = app.surfaces.top!
  expect(float.surface.kind).toBe("float")
  app.surfaces.act(float.view, { path: [], event: { event: "activate", value: "two" } })
  await until(shows("opened two"), "the screen")
  const page = app.surfaces.top!
  expect([nameOf(page.view), page.surface.kind]).toEqual(["notes/page", "screen"])
  app.surfaces.act(page.view, edited([1, 0], fieldOf("TextField", nodeAt(page.tree, [1, 0])!.p)!, "milk"))
  app.surfaces.act(page.view, { path: [1], event: { event: "submit" } })
  await until(shows("saved milk"), "the note")
  app.surfaces.press(page.view, "r")
  await until(shows("pressed r"), "the key")
  app.surfaces.closeAll()
  await enter("/note by hand")
  await until(shows("asked by hand"), "the screen again")
  expect(app.composer.draft.text).toBe("")
})

test.skipIf(!SERVER)("/plugins lists them, tab by tab, and closes", async () => {
  const app = await world()
  app.composer.put({ text: "/plugins", chips: [] })
  await app.composer.enter()
  await until(() => top(app) === "manager/plugins" && JSON.stringify(app.surfaces.top!.tree).includes("worktrees"), "the list")
  app.surfaces.press(app.surfaces.top!.view, "2")
  await until(() => nodeAt(app.surfaces.top!.tree, [0])!.p.selected === "browse", "the next tab")
  app.surfaces.closeAll()
  expect(top(app)).toBeUndefined()
})
