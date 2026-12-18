// Plays one snapshot scene: the real TUI, drawn by OpenTUI's test
// renderer (no terminal, no window), against the real h7-server and
// fake-claude, in a fresh world (snap/world.ts) on a clock that only the
// scene moves. Returns the frame as `.snap` text.

import { mkdtempSync, readdirSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"

import type { TestRendererSetup } from "@opentui/core/testing"
import { testRender } from "@opentui/solid"

import { serverAddress } from "../src/connection/address"
import { connectOrStart } from "../src/connection/start"
import { char, key } from "../src/input/key"
import { App } from "../src/state/app"
import { Window } from "../src/ui/window"
import { type SnapFrame, captureGrid, writeSnap } from "./grid"
import type { Scene, Stage } from "./scene"
import { BASE, acme } from "./world"

/** What a scene may be called (its file is `<name>.scene.ts`). */
export const NAME = /^[a-z0-9-]{1,40}$/
export const BASELINES = join(import.meta.dir, "baselines")

/** Every scene in snap/scenes, by name. */
export async function loadScenes(): Promise<Scene[]> {
  const dir = join(import.meta.dir, "scenes")
  const files = readdirSync(dir)
    .filter((f) => f.endsWith(".scene.ts"))
    .sort()
  const out: Scene[] = []
  for (const f of files) {
    const scene = (await import(join(dir, f))).default as Scene
    if (!NAME.test(scene.name) || `${scene.name}.scene.ts` !== f) throw new Error(`${f}: a scene's name must be its file name and match ${NAME}`)
    out.push(scene)
  }
  return out
}

/** Frames until two in a row are the same (events may still be landing). */
async function settle(setup: TestRendererSetup, app: App): Promise<SnapFrame> {
  app.changed()
  let last = ""
  let frame: SnapFrame | undefined
  for (let i = 0; i < 20; i++) {
    await setup.renderOnce()
    frame = captureGrid(setup)
    const text = JSON.stringify(frame)
    if (text === last) return frame
    last = text
    await Bun.sleep(50)
  }
  throw new Error("the frame never settled")
}

/** Plays `scene` with `server` (fake-claude next to it) and returns its `.snap` text. */
export async function play(server: string, scene: Scene): Promise<string> {
  const exe = process.platform === "win32" ? ".exe" : ""
  const temp = mkdtempSync(join(tmpdir(), "h7-snap-"))
  const world = acme(temp, join(dirname(server), `fake-claude${exe}`))
  let child: ReturnType<typeof Bun.spawn> | undefined
  const client = await connectOrStart({
    address: serverAddress(world.home),
    server,
    timeoutMs: 15_000,
    start: (path) => {
      child = Bun.spawn([path], {
        // Nothing of the machine's own: its home, Claude folder, zone.
        env: {
          ...process.env,
          HOME: world.user,
          USERPROFILE: world.user,
          H7_HOME: world.home,
          CLAUDE_CONFIG_DIR: world.claudeDir,
          TZ: "UTC",
          LANG: "C.UTF-8",
        },
        stdio: ["ignore", "ignore", "ignore"],
        windowsHide: true,
      })
    },
  })
  let clock = BASE
  let turns = 0
  client.onEvent((m) => {
    if (m.event.kind === "turn_ended") turns++
  })
  try {
    const app = new App(client, { cwd: world.cwd, version: "0.0.0", home: world.user, now: () => clock })
    await app.open()
    const [cols, rows] = scene.size
    const setup = await testRender(() => <Window app={app} />, { width: cols, height: rows })
    try {
      const until = async (done: () => boolean, what: string, ms = 15_000) => {
        const deadline = Date.now() + ms
        while (!done()) {
          if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
          await Bun.sleep(10)
        }
      }
      const stage: Stage = {
        app,
        type: (text) => {
          for (const c of text) app.key(char(c))
          app.changed()
        },
        press: (k) => {
          app.key(k)
          app.changed()
        },
        send: async (text) => {
          const before = turns
          stage.type(text)
          stage.press(key("enter"))
          await until(() => turns > before && !app.session?.busy, `the turn after "${text}"`)
        },
        until,
        advance: (ms) => {
          clock += ms
          app.changed()
        },
      }
      await scene.play(stage)
      return writeSnap(scene.name, await settle(setup, app), scene.mask ?? [])
    } finally {
      setup.renderer.destroy()
    }
  } finally {
    await client.request({ type: "server.stop" }).catch(() => {})
    client.close()
    if (child && child.exitCode === null) child.kill()
    await child?.exited
    rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
}
