// A snapshot scene: a fresh world, a window, and what to do in it before
// the frame is taken. Scenes never sleep: they wait on the app's state.

import type { App } from "../src/state/app"
import type { Key } from "../src/input/key"
import type { Mask } from "./grid"
import type { World } from "./world"

export interface Scene {
  /** Also the file name: ^[a-z0-9-]{1,40}$ (a golden scene's is `golden-<area>-<name>`). */
  name: string
  size: [cols: number, rows: number]
  /** `golden`: the world of a golden capture's scenario (snap/golden.ts). */
  world: "acme" | "golden"
  /** A golden scene's first window opens in this folder of the work folder. */
  cwd?: string
  /** The stored chat the first window opens (default: a new chat), as its scenario's `session.open` with `chat_id`. */
  chat?: string
  /**
   * Faults for fake-claude (`fake-claude.chaos.json` in the project
   * folder): `pause_after_lines` holds the turn running for the frame.
   */
  chaos?: Record<string, number>
  /** Cells left out of comparisons (an escape hatch, printed by h7-snap check). */
  mask?: Mask[]
  /** The test plugin's row decorations (`H7_TEST_DECORATIONS`), as h7-server's test file lists them. */
  decorations?: unknown[]
  play(s: Stage): Promise<void>
}

export interface Stage {
  app: App
  /** Types `text`, one key a character. */
  type(text: string): void
  press(k: Key): void
  /** Types `text`, presses Enter and waits for the turn to end. */
  send(text: string): Promise<void>
  /** Waits until `done()` (polling the app, never a fixed time). */
  until(done: () => boolean, what: string, ms?: number): Promise<void>
  /** Moves the window's clock on. */
  advance(ms: number): void
  world: World
  /** Another window on the same server, in `cwd`; its frame is taken too, after this one's. */
  window(cwd: string): Promise<Stage>
  /** Takes the first window's frame now, as `<name>.<label>.snap` (a golden scene's moment on the way: a pending card). */
  snap(label: string): Promise<void>
}

/**
 * Waits until the status line shows each of `parts`: a v1 plugin's piece
 * or the status plugin's v2 segment. Both come after the turn's events,
 * the segment a moment later (its plugin's VM draws it), so a frame taken
 * at the turn's end waits for it.
 */
export async function statusShows(s: Stage, ...parts: string[]) {
  const line = () => JSON.stringify([...s.app.segments.values(), ...s.app.views.segments("status")])
  await s.until(() => parts.every((p) => line().includes(p)), `the status line's ${parts.join(" and ")}`)
}
