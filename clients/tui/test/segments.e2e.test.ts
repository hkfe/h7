// Plugin segments end to end: the real h7-server with the test plugin's
// segments (`H7_TEST_SEGMENTS`, a test build's stand-in for `UI:Segment`)
// mounts them in this window, and the TUI draws them in its bars.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { canonicalHome, serverAddress } from "../src/connection/address"
import { connectOrStart } from "../src/connection/start"
import { App } from "../src/state/app"
import { statusLine, topLine } from "../src/ui/chrome"
import { inputBox } from "../src/ui/composer"
import { screen } from "../src/ui/screen"
import { plain } from "../src/view/text"

const SERVER = process.env.H7_SERVER
const exe = process.platform === "win32" ? ".exe" : ""

async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

test.skipIf(!SERVER)(
  "the test plugin's segments show in the top line, the status line, the composer's edge and the winbar",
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
    const text = (s: string) => ({ t: "Text", p: { text: s } })
    const segments = join(temp, "segments.json")
    writeFileSync(
      segments,
      JSON.stringify([
        { plugin: "test", id: "branch", bar: "top", order: 100, tree: text("e2e-branch") },
        { plugin: "test", id: "model", bar: "status", order: 0, tree: { t: "Row", p: { gap: 1 }, c: [text("e2e-model"), text("8%")] } },
        { plugin: "test", id: "files", bar: "composer.left", order: 0, tree: text("e2e-left") },
        { plugin: "test", id: "keys", bar: "composer.right", order: 0, tree: text("e2e-right") },
        { plugin: "test", id: "path", bar: "winbar", order: 0, tree: text("e2e-winbar") },
      ]),
    )

    let child: ReturnType<typeof Bun.spawn> | undefined
    const client = await connectOrStart({
      address: serverAddress(home),
      server,
      timeoutMs: 10_000,
      start: (path) => {
        child = Bun.spawn([path], {
          env: { ...process.env, H7_HOME: home, CLAUDE_CONFIG_DIR: claudeDir, H7_LOCK_DIR: join(temp, "locks"), H7_NOTIFY_SINK: join(temp, "notes.jsonl"), H7_TEST_MEMORY: "normal", H7_TEST_SEGMENTS: segments },
          stdio: ["ignore", "ignore", "ignore"],
          windowsHide: true,
        })
      },
    })
    try {
      expect(client.caps).toContain("view")
      const app = new App(client, { cwd, version: "0.1.0" })
      await app.open()
      await until(() => app.views.size === 5, "the five segments")
      expect(plain(topLine(app, 120))).toContain("e2e-branch")
      expect(plain(statusLine(app, 120))).toContain("e2e-model 8%")
      const box = inputBox(app, 80, 8, 0)
      const edge = plain(box.lines[box.lines.length - 1]!)
      expect(edge).toContain("e2e-left")
      expect(edge).toContain("e2e-right")
      const s = screen(app, 100, 30)
      expect(plain(s.top[1]!)).toContain("e2e-winbar")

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
