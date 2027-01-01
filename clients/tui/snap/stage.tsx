// Plays one snapshot scene: the real TUI, drawn by OpenTUI's test
// renderer (no terminal, no window), over the real SdkServer and
// @h7/client against the SDK's FakeGateway, in a fresh world
// (snap/world.ts) on a clock that only the scene moves. The scene is the
// server: it writes the thread's log and the state tree. Returns the
// frame as `.snap` text.

import { readdirSync } from "node:fs"
import { join } from "node:path"

import { create } from "@bufbuild/protobuf"
import { Address } from "@h7/client"
import { IntentKind, IntentSchema, ViewKind } from "@h7/client/pb/h7/svc/intents_pb"
import { FakeGateway } from "@h7/client/testing"
import type { TestRendererSetup } from "@opentui/core/testing"
import { testRender } from "@opentui/solid"

import { withView } from "../mock/view"
import { SdkServer } from "../src/connection/sdk/server"
import type { Ports } from "../src/connection/sdk/types"
import { char } from "../src/input/key"
import { App } from "../src/state/app"
import { Window } from "../src/ui/window"
import { decoders, fakeClient, fakePorts, handled, say } from "../test/sdk_fakes"
import { type SnapFrame, captureGrid, writeSnap } from "./grid"
import type { Scene, Stage } from "./scene"
import { BASE, CHATS, CWD, HOME, NODE, THREAD } from "./world"

/** What a scene may be called (its file is `<name>.scene.ts`). */
export const NAME = /^[a-z0-9-]{1,40}$/
export const BASELINES = join(import.meta.dir, "baselines")
/** A label for a frame taken on the way. */
export const LABEL = /^[a-z0-9-]{1,20}$/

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
    await Bun.sleep(20)
  }
  throw new Error("the frame never settled")
}

/** A frame a scene drew: `suffix` is `` for the last frame, `.<label>` for one taken on the way. */
export interface Frame {
  suffix: string
  text: string
}

/** Plays `scene` and returns its last frame's `.snap` text. */
export async function play(scene: Scene): Promise<string> {
  const [frame] = await playFrames(scene)
  return frame!.text
}

/** Plays `scene` and returns its last frame, then those it took on the way (`Stage.snap`). */
export async function playFrames(scene: Scene): Promise<Frame[]> {
  const gw = await FakeGateway.create(Address.parse(NODE))
  const client = await fakeClient(gw)
  const chats = scene.chats ?? CHATS
  const fakes = fakePorts([])
  // As the server's built-in: /backend alone opens the backend picker.
  const runCommand: Ports["runCommand"] = async (req) =>
    handled(req.line === "/backend" ? { intents: [create(IntentSchema, { kind: IntentKind.OPEN, from: "server", view: { kind: ViewKind.PICKER, option: "backend" } })] } : {})
  const ports = { ...fakes, listChats: async () => chats, runCommand }
  const server = new SdkServer(client, ports, decoders, { home: HOME })
  let clock = BASE
  const app = new App(server, { cwd: CWD, home: HOME, version: "0.0.0", now: () => clock, random: () => 0, clipboard: async () => undefined, clipboardText: async () => undefined })
  // The scene's size from the start, as a real window's.
  app.size = { columns: scene.size[0], rows: scene.size[1] }
  // No motion: a frame never catches words still being revealed.
  app.motion = { ...app.motion, reduced: true }
  const [cols, rows] = scene.size
  let setup: TestRendererSetup | undefined
  try {
    await app.open()
    setup = await testRender(() => <Window app={app} />, { width: cols, height: rows })
    const taken: Frame[] = []
    const until = async (done: () => boolean, what: string, ms = 10_000) => {
      const deadline = Date.now() + ms
      while (!done()) {
        if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
        await Bun.sleep(5)
      }
    }
    const stage: Stage = {
      app,
      book: fakes.book,
      limits: fakes.limits,
      type: (text) => {
        for (const c of text) app.key(char(c))
        app.changed()
      },
      press: (k) => {
        app.key(k)
        app.changed()
      },
      say: (...events) => {
        // As the server logs them: a tool call or an approval with its view (thread 1.1).
        for (const e of events) say(gw, e.kind === "limits" || e.kind === "swapped" ? e : withView(e, CWD), THREAD)
      },
      set: (node, type, prop, value) => gw.set(node, type, prop, value, node.startsWith(THREAD) ? THREAD : undefined),
      until,
      advance: (ms) => {
        clock += ms
        app.changed()
      },
      snap: async (label) => {
        if (!LABEL.test(label)) throw new Error(`a frame's label must match ${LABEL}: ${label}`)
        if (taken.some((f) => f.suffix === `.${label}`)) throw new Error(`two frames labelled ${label}`)
        taken.push({ suffix: `.${label}`, text: writeSnap(scene.name, await settle(setup!, app), scene.mask ?? []) })
      },
    }
    await until(() => app.recent.length > 0, "the recent chats")
    await scene.play(stage)
    return [{ suffix: "", text: writeSnap(scene.name, await settle(setup, app), scene.mask ?? []) }, ...taken]
  } finally {
    setup?.renderer.destroy()
    await server.close()
  }
}
