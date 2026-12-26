// The page's code against the real h7-server, with fake-claude as `claude`.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { Client, OpenError } from "../src/connection/client"
import { CAPS } from "../src/connection/declare"
import { Link } from "../src/connection/link"
import { PROTOCOL } from "../src/protocol"
import { App } from "../src/state/app"
import { type Drawn, draw } from "../src/view/node"
import { socketTransport } from "./socket"

const SERVER = process.env.H7_SERVER
const exe = process.platform === "win32" ? ".exe" : ""

/** Waits longer than the unit tests do: a real process answers. */
async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

/** A temporary home, the servers started on it, and a folder for chats. */
class Stage {
  private readonly temp = mkdtempSync(join(tmpdir(), "h7-desktop-e2e-"))
  readonly home = join(this.temp, "h7")
  readonly cwd = join(this.temp, "chat")
  readonly servers: ReturnType<typeof Bun.spawn>[] = []

  constructor() {
    const fake = join(dirname(SERVER!), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)
    for (const dir of ["h7", "chat", "claude", "codex"]) mkdirSync(join(this.temp, dir))
    writeFileSync(join(this.home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
  }

  /** Connects to a server that runs, never starting one. */
  readonly find = () => Client.connect(socketTransport(this.home))

  /** Connects, starting the server when none listens, as the Rust core does. */
  readonly connect = async (): Promise<Client> => {
    const deadline = Date.now() + 10_000
    let started = false
    for (;;) {
      try {
        return await this.find()
      } catch (error) {
        if (!(error instanceof OpenError) || error.kind !== "nothing_listens" || Date.now() > deadline) throw error
        if (!started) this.start()
        started = true
        await Bun.sleep(50)
      }
    }
  }

  private start() {
    const at = (name: string) => join(this.temp, name)
    this.servers.push(
      Bun.spawn([SERVER!], {
        env: {
          ...process.env,
          H7_HOME: this.home,
          H7_LOCK_DIR: at("locks"),
          CLAUDE_CONFIG_DIR: at("claude"),
          CODEX_HOME: at("codex"),
          H7_DISCORD_IPC: at("no-discord"),
          H7_NOTIFY_SINK: at("notes.jsonl"),
          H7_TEST_MEMORY: "normal",
        },
        stdio: ["ignore", "ignore", "ignore"],
        windowsHide: true,
      }),
    )
  }

  /** `h7 stop`, from another window. */
  async stop() {
    const other = await this.find()
    await other.request({ type: "server.stop" })
    other.close()
  }

  async close() {
    await this.stop().catch(() => {})
    for (const server of this.servers) {
      if (server.exitCode === null && server.signalCode === null) server.kill()
      await server.exited
    }
    rmSync(this.temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
}

const plain = (d: Drawn): string => (d.text ?? "") + d.children.map(plain).join("")

/** The status plugin's segment, drawn; none while the server has not mounted it. */
function statusText(app: App): string | undefined {
  const view = app.views.segments("status").find((v) => v.view.startsWith("status/"))
  return view && plain(draw(view.tree, { rows: 1 }))
}

/** Puts the window on a new thread whose model is known: the status plugin draws nothing without. */
async function openThread(link: Link, cwd: string): Promise<string> {
  const { session } = await link.request({ type: "session.open", cwd })
  await link.request({ type: "session.set_model", session_id: session.session_id, model: "opus" })
  return session.session_id
}

test.skipIf(!SERVER)(
  "it lists threads, draws the status plugin's segment, and comes back after the server died",
  async () => {
    const stage = new Stage()
    let link: Link | undefined
    let other: Client | undefined
    try {
      link = new Link(await stage.connect(), { connect: stage.connect, find: stage.find })
      const app = new App(link)
      expect(link.caps.toSorted()).toEqual(CAPS.toSorted())
      expect(app.protocol).toBe(PROTOCOL)
      expect(app.serverVersion).toMatch(/^\d+\.\d+\.\d+/)
      await app.list()
      expect(app.sessions).toEqual([])
      expect(statusText(app)).toBeUndefined()

      const mine = await openThread(link, stage.cwd)
      await until(() => !!statusText(app), "the status segment")
      expect(statusText(app)).toBe("opus")
      // Another window's thread comes by itself, and a new list has both.
      other = await stage.find()
      const theirs = (await other.request({ type: "session.open", cwd: stage.cwd })).session.session_id
      await until(() => app.sessions.length === 2, "the other window's thread")
      await app.list()
      expect(app.sessions.map((s) => s.session_id).toSorted()).toEqual([mine, theirs].toSorted())

      // The server dies: the views go, and a new server takes its place.
      const epoch = link.epoch
      stage.servers[0]!.kill("SIGKILL")
      await until(() => app.status === "reconnecting", "the drop")
      expect(app.views.size).toBe(0)
      await until(() => app.status === "connected" && app.listed, "the reconnect")
      expect(stage.servers).toHaveLength(2)
      expect(link.epoch).toBeGreaterThan(epoch)
      // The new connection mounts its own views.
      await openThread(link, stage.cwd)
      await until(() => statusText(app) === "opus", "the status segment again")
    } finally {
      link?.close()
      other?.close()
      await stage.close()
    }
  },
  40_000,
)

test.skipIf(!SERVER)(
  "after h7 stop it starts no server, and finds the next one",
  async () => {
    const stage = new Stage()
    let link: Link | undefined
    try {
      link = new Link(await stage.connect(), { connect: stage.connect, find: stage.find })
      const app = new App(link)
      await app.list()
      const epoch = link.epoch

      await stage.stop()
      expect(await stage.servers[0]!.exited).toBe(0)
      await until(() => app.status === "stopped", "the window to see the stop")
      // Long enough for several tries: none may start a server.
      await Bun.sleep(1000)
      expect(stage.servers).toHaveLength(1)
      expect(app.status).toBe("stopped")

      // Someone starts it again: the window finds it.
      ;(await stage.connect()).close()
      await until(() => app.status === "connected" && app.listed, "the reconnect")
      expect(stage.servers).toHaveLength(2)
      expect(link.epoch).toBeGreaterThan(epoch)
    } finally {
      link?.close()
      await stage.close()
    }
  },
  40_000,
)
