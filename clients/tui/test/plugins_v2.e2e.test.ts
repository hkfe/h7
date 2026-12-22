// Plugin API v2 end to end: the real h7-server loads a schema 3 plugin
// (the test-only `hello` from server/h7-server/tests/fixtures/plugins-v2)
// in its own VM; its status segment shows in this window's status line,
// and `/hello 2` typed in the input and its key f7 pressed, each routed
// by the TUI to the server, redraw it.
// Skipped unless H7_SERVER is the path of a built h7-server; fake-claude
// must sit next to it (`cargo build -p h7-server -p fake-claude`).

import { expect, test } from "bun:test"
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import { canonicalHome, serverAddress } from "../src/connection/address"
import { connectOrStart } from "../src/connection/start"
import { char, key } from "../src/input/key"
import { App } from "../src/state/app"
import { statusLine } from "../src/ui/chrome"
import { plain } from "../src/view/text"

const SERVER = process.env.H7_SERVER
const exe = process.platform === "win32" ? ".exe" : ""
const FIXTURE = join(import.meta.dir, "../../../server/h7-server/tests/fixtures/plugins-v2/hello")

async function until(done: () => boolean, what: string) {
  const deadline = Date.now() + 10_000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(10)
  }
}

test.skipIf(!SERVER)(
  "a v2 plugin's status segment shows in the status line and its command and key redraw it",
  async () => {
    const server = SERVER!
    const fake = join(dirname(server), `fake-claude${exe}`)
    expect(existsSync(fake)).toBe(true)
    const temp = mkdtempSync(join(tmpdir(), "h7-e2e-"))
    const home = canonicalHome(join(temp, "h7"))
    const claudeDir = join(temp, "claude")
    mkdirSync(claudeDir)
    writeFileSync(join(home, "config.toml"), `claude = ${JSON.stringify(fake)}\n`)
    cpSync(FIXTURE, join(home, "scripts", "hello"), { recursive: true })
    const cwd = join(temp, "chat")
    mkdirSync(cwd)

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
    try {
      expect(client.caps).toContain("view")
      const app = new App(client, { cwd, version: "0.1.0" })
      await app.open()
      await until(() => plain(statusLine(app, 120)).includes("v2-hello hellos 0"), "the v2 segment")
      // Typed: the TUI sends `/hello 2` as `command.run`, not to Claude.
      for (const c of "/hello 2") app.key(char(c))
      app.key(key("enter"))
      await until(() => plain(statusLine(app, 120)).includes("v2-hello hellos 2"), "the segment redrawn")
      // Pressed: f7 is in the window's keys from `ui.load`, and goes as `ui.key`.
      await until(() => app.bindings.some((b) => b.key === "f7" && b.action === "hello.bump"), "the v2 key")
      app.key(key("f7"))
      await until(() => plain(statusLine(app, 120)).includes("v2-hello hellos 3"), "the segment redrawn by the key")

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
