// `h7 update` against the real h7-server, with fake-claude as `claude`:
// an update that comes during a turn stops the server only after the
// turn ends. Skipped unless H7_SERVER is the path of a built h7-server;
// fake-claude must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { canonicalHome, serverAddress } from "../src/connection/address"
import { type EventMessage } from "../src/connection/client"
import { connectOrStart } from "../src/connection/start"
import { App, GUARD_MS } from "../src/state/app"
import { stopWhenIdle } from "../src/update"
import { press, type } from "./helpers"

const SERVER = process.env.H7_SERVER
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "h7-claude", "tests", "fixtures")
const exe = process.platform === "win32" ? ".exe" : ""

async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

test.skipIf(!SERVER)(
  "an update during a turn switches after TurnEnded",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)
    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    mkdirSync(claudeDir)
    writeFileSync(join(home, "config.toml"), `claude = '${fake}'\n`)
    // A turn that waits on an approved Write: it runs until the user answers.
    const cwd = join(temp, "chat")
    mkdirSync(cwd)
    writeFileSync(join(cwd, "fake-claude.jsonl"), readFileSync(join(FIXTURES, "approval_allow.jsonl"), "utf8"))

    let child: ReturnType<typeof Bun.spawn> | undefined
    const client = await connectOrStart({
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
    const kinds: string[] = []
    client.onEvent((m: EventMessage) => kinds.push(m.event.kind))
    let stopped = false
    try {
      const app = new App(client, { cwd, version: "0.1.0" })
      await app.open()
      type(app, "write it")
      press(app, "enter")
      await until(() => app.cards.length > 0, "the approval card")

      // The update comes now: the window hears it is ready, and the server keeps running.
      const update = stopWhenIdle(serverAddress(home), "9.9.9").then((r) => {
        stopped = true
        return r
      })
      await until(() => app.updateReady === "9.9.9", "the window to hear the update is ready")
      await Bun.sleep(1500)
      expect(stopped).toBe(false)
      expect(child!.exitCode).toBeNull()

      // The turn ends: then the server stops.
      await Bun.sleep(GUARD_MS + 50)
      type(app, "y")
      app.changed()
      expect(await update).toEqual({ code: 0, text: "" })
      expect(kinds).toContain("turn_ended")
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
