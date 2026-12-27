// Plays one snapshot scene: the real TUI, drawn by OpenTUI's test
// renderer (no terminal, no window), against the real h7-server and
// fake-claude, in a fresh world (snap/world.ts) on a clock that only the
// scene moves. Returns the frame as `.snap` text.

import { existsSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"

import type { TestRendererSetup } from "@opentui/core/testing"
import { testRender } from "@opentui/solid"

import { serverAddress } from "./v05/address"
import { Client } from "./v05/client"
import { connectOrStart } from "../src/connection/start"
import { char, key } from "../src/input/key"
import { App } from "../src/state/app"
import { Window } from "../src/ui/window"
import { type SnapFrame, captureGrid, writeSnap } from "./grid"
import type { Scene, Stage } from "./scene"
import { BASE, type World, acme } from "./world"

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

/**
 * On Windows the folder shows with `\` (`~\work\acme-api`); the baselines
 * are drawn with `/`, so every system compares against the same ones.
 */
// ponytail: every `\` on screen, not only the folder's; give Windows its own baselines if a scene ever draws a real `\`.
function posixSeparators(frame: SnapFrame): SnapFrame {
  if (process.platform !== "win32") return frame
  for (const row of frame.cells) for (const cell of row) if (cell.text === "\\") cell.text = "/"
  return frame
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

/** `promise`, or an error after `ms`. */
async function within<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`no answer in ${ms} ms`)), ms)
  })
  try {
    return await Promise.race([promise, late])
  } finally {
    clearTimeout(timer)
  }
}

/** Plays `scene` with `server` (fake-claude next to it) and returns its `.snap` text. */
export async function play(serverPath: string, scene: Scene): Promise<string> {
  const [frame] = await playWindows(serverPath, scene, acme)
  return frame!.text
}

/** A frame a scene drew: `suffix` is `` for the first window's last frame, `.2` on for the other windows', `.<label>` for one taken on the way. */
export interface Frame {
  suffix: string
  text: string
}

/** What a scene's world may not set in the server's environment: the stage sets it. The same list as h7-qa's `OWN_ENV` (devtools/h7-qa/src/spawn.rs). */
export const STAGE_ENV = [
  "HOME",
  "USERPROFILE",
  "H7_HOME",
  "CLAUDE_CONFIG_DIR",
  "CODEX_HOME",
  "H7_LOCK_DIR",
  "H7_DISCORD_IPC",
  "H7_NOTIFY_SINK",
  "H7_NOTIFY",
  "H7_TRACE_DIR",
  "H7_TEST_V1_PLUGINS",
  "H7_PLUGIN_INDEX",
  "TZ",
  "LANG",
]

/** Variables only a testkit server reads (h7-qa's `TESTKIT_ENV`): only a scenario sets them, never the environment the stage runs in. */
export const TESTKIT_ENV = ["H7_TEST_CLOCK", "H7_TEST_SEED", "H7_CHAOS"]

/** Variables that tune any server's timing or start (h7-qa's `TUNING_ENV`): a scenario may set them, the stage's own environment never does. */
export const TUNING_ENV = ["H7_IDLE_TIMEOUT_MS", "H7_PLUGIN_BUDGET_MS", "H7_PLUGIN_CALL_WAIT_MS", "H7_OUTBOX_STALL_MS", "H7_FOLDER_IDLE_SECS", "H7_CLAUDE_INITIALIZE"]

/** A label for a frame taken on the way: not all digits, which name the other windows' frames (`.2`). */
export const LABEL = /^(?![0-9]+$)[a-z0-9-]{1,20}$/

/** `env` without the variables the stage keeps to itself or leaves to the scenario, in any case. */
export function inherited(env: Record<string, string | undefined>): Record<string, string | undefined> {
  const own = [...STAGE_ENV, ...TESTKIT_ENV, ...TUNING_ENV]
  return Object.fromEntries(Object.entries(env).filter(([k]) => !own.includes(k.toUpperCase())))
}

/**
 * Plays `scene` in the world `make` makes and returns the frames of each
 * window: the first, then those the scene opened, in order; then those
 * the scene took on the way (`Stage.snap`).
 */
export async function playWindows(serverPath: string, scene: Scene, make: (temp: string, fakeClaude: string) => World): Promise<Frame[]> {
  const exe = process.platform === "win32" ? ".exe" : ""
  // Absolute: the server works in its home, not here.
  const server = resolve(serverPath)
  const fake = join(dirname(server), `fake-claude${exe}`)
  if (!existsSync(fake)) throw new Error(`fake-claude is not built next to h7-server: ${fake}`)
  const temp = mkdtempSync(join(tmpdir(), "h7-snap-"))
  let child: ReturnType<typeof Bun.spawn> | undefined
  const clients: Client[] = []
  try {
    const world = make(temp, fake)
    if (scene.chaos) writeFileSync(join(world.cwd, "fake-claude.chaos.json"), JSON.stringify(scene.chaos))
    const decorations = join(temp, "decorations.json")
    if (scene.decorations) writeFileSync(decorations, JSON.stringify(scene.decorations))
    const connect = async () => {
      const client = await connectOrStart({
        address: serverAddress(world.home),
        connect: () => Client.connect(serverAddress(world.home)),
        server,
        timeoutMs: 15_000,
        start: (path) => {
          child = Bun.spawn([path], {
            // Nothing of the machine's own: its home, Claude folder, zone.
            env: {
              ...inherited(process.env),
              ...world.env,
              HOME: world.user,
              USERPROFILE: world.user,
              H7_HOME: world.home,
              CLAUDE_CONFIG_DIR: world.claudeDir,
              // Never the machine's own Codex settings or sign-in.
              CODEX_HOME: join(world.user, ".codex"),
              H7_LOCK_DIR: join(temp, "locks"),
              // Never a real Discord: a pipe nobody listens on.
              H7_DISCORD_IPC: join(world.claudeDir, "no-discord-ipc"),
              // No trace of the machine's own: empty is off.
              H7_TRACE_DIR: "",
              // A scene's scripts are plugin API v1 code, which 0.5.0 does not load: a test build loads them when told.
              H7_TEST_V1_PLUGINS: "load",
              // Never the real plugin registry: a folder that is not there.
              H7_PLUGIN_INDEX: join(temp, "no-index"),
              // Never a real notification, nor a note in the parent's sink:
              // an empty sink shows nothing.
              H7_NOTIFY_SINK: "",
              H7_NOTIFY: "off",
              // A host low on memory adds no status line segment to a frame.
              H7_TEST_MEMORY: "normal",
              ...(scene.decorations ? { H7_TEST_DECORATIONS: decorations } : {}),
              TZ: "UTC",
              LANG: "C.UTF-8",
            },
            stdio: ["ignore", "ignore", "ignore"],
            windowsHide: true,
          })
        },
      })
      clients.push(client)
      return client
    }
    let clock = BASE
    const until = async (done: () => boolean, what: string, ms = 15_000) => {
      const deadline = Date.now() + ms
      while (!done()) {
        if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
        await Bun.sleep(10)
      }
    }
    const apps: App[] = []
    const taken: Frame[] = []
    let snapFirst: ((label: string) => Promise<void>) | undefined
    /** A window in `cwd` (opening `chat`, else a new chat): its app, opened, and a stage for it. */
    const open = async (cwd: string, chat?: string): Promise<Stage> => {
      const client = await connect()
      let turns = 0
      client.onEvent((m) => {
        if (m.event.kind === "turn_ended") turns++
      })
      const app = new App(client, { cwd, version: "0.0.0", home: world.user, now: () => clock, random: () => 0 })
      // The scene's size from the start, as a real window's: its renderer
      // is only made after the scene plays (a `ui.key` says the size, a
      // list pages by it).
      app.size = { columns: scene.size[0], rows: scene.size[1] }
      await within(app.open(chat), 15_000)
      // The git plugin draws the branch once git has answered, which can be
      // after the first frames settle: a window in a repository waits for it.
      if (existsSync(join(cwd, ".git"))) await until(() => app.views.segments("top").length > 0, "the git branch at the top")
      apps.push(app)
      const stage: Stage = {
        app,
        world,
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
          for (const a of apps) a.changed()
        },
        window: (cwd) => open(cwd),
        snap: async (label) => {
          if (!LABEL.test(label)) throw new Error(`a frame's label must match ${LABEL} (all digits name the other windows): ${label}`)
          if (app !== apps[0] || !snapFirst) throw new Error("only the first window's frame is taken on the way")
          await snapFirst(label)
        },
      }
      return stage
    }
    const first = await open(world.cwd, scene.chat)
    const [cols, rows] = scene.size
    const frames: Frame[] = []
    const setup = await testRender(() => <Window app={first.app} />, { width: cols, height: rows })
    snapFirst = async (label) => {
      if (taken.some((f) => f.suffix === `.${label}`)) throw new Error(`two frames labelled ${label}`)
      taken.push({ suffix: `.${label}`, text: writeSnap(scene.name, posixSeparators(await settle(setup, first.app)), scene.mask ?? []) })
    }
    try {
      await scene.play(first)
      frames.push({ suffix: "", text: writeSnap(scene.name, posixSeparators(await settle(setup, first.app)), scene.mask ?? []) })
    } finally {
      setup.renderer.destroy()
    }
    // The other windows, one at a time.
    for (const [i, app] of apps.slice(1).entries()) {
      const other = await testRender(() => <Window app={app} />, { width: cols, height: rows })
      try {
        frames.push({ suffix: `.${i + 2}`, text: writeSnap(scene.name, posixSeparators(await settle(other, app)), scene.mask ?? []) })
      } finally {
        other.renderer.destroy()
      }
    }
    return [...frames, ...taken]
  } finally {
    // Each step bounded, and the folder goes whatever happened before.
    try {
      const [stopper] = clients
      if (stopper) await within(stopper.request({ type: "server.stop" }), 3_000).catch(() => {})
      for (const client of clients) client.close()
      if (child) {
        await within(child.exited, 5_000).catch(() => {})
        if (child.exitCode === null) {
          child.kill()
          await within(child.exited, 5_000).catch(() => {})
        }
      }
    } finally {
      rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
    }
  }
}
