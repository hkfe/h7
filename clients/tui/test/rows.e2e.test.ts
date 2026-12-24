// Row decorations end to end: the real h7-server with the test plugin's
// decorations (`H7_TEST_DECORATIONS`, a test build's stand-in for
// `UI:Decorate`) replaces the tool row of a chat in this window; Enter in
// transcript mode activates it, and the server draws it again.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { canonicalHome, serverAddress } from "../src/connection/address"
import { connectOrStart } from "../src/connection/start"
import { char, key } from "../src/input/key"
import { App } from "../src/state/app"
import { frameText, screen } from "../src/ui/screen"

const SERVER = process.env.H7_SERVER
const exe = process.platform === "win32" ? ".exe" : ""
const FIXTURES = join(import.meta.dir, "..", "..", "..", "server", "h7-claude", "tests", "fixtures")

async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

test.skipIf(!SERVER)(
  "the test plugin's card replaces the tool row, and Enter in transcript mode activates it",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)
    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    mkdirSync(claudeDir)
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
    const cwd = join(temp, "chat")
    mkdirSync(cwd)
    copyFileSync(join(FIXTURES, "tool.jsonl"), join(cwd, "fake-claude.jsonl"))
    const text = (s: string) => ({ t: "Text", p: { text: s } })
    const decorations = join(temp, "decorations.json")
    writeFileSync(
      decorations,
      JSON.stringify([{ plugin: "test", id: "card", rows: ["tool"], tool_kinds: ["look"], place: "replace", tree: text("e2e-card"), activated: text("e2e-opened") }]),
    )

    let child: ReturnType<typeof Bun.spawn> | undefined
    const client = await connectOrStart({
      address: serverAddress(home),
      server,
      timeoutMs: 10_000,
      start: (path) => {
        child = Bun.spawn([path], {
          env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl"), H7_TEST_MEMORY: "normal", H7_TEST_DECORATIONS: decorations },
          stdio: ["ignore", "ignore", "ignore"],
          windowsHide: true,
        })
      },
    })
    try {
      const app = new App(client, { cwd, version: "0.1.0" })
      await app.open()
      for (const c of "read it") app.key(char(c))
      app.key(key("enter"))
      await until(() => app.session !== undefined && !app.session.busy && app.transcript.items.some((i) => i.kind === "assistant"), "the turn")
      const shown = () => frameText(screen(app, 100, 30)).join("\n")
      await until(() => shown().includes("e2e-card"), "the card")

      // Esc enters transcript mode; up to the tool row; Enter activates it.
      app.key(key("escape"))
      const tool = app.transcript.items.findIndex((i) => i.kind === "tool")
      while (app.cursor && "item" in app.cursor && app.cursor.item > tool) app.key(char("k"))
      expect(app.cursor).toEqual({ item: tool })
      app.key(key("enter"))
      await until(() => shown().includes("e2e-opened"), "the card drawn again")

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
