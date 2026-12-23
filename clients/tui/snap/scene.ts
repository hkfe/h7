// A snapshot scene: a fresh world, a window, and what to do in it before
// the frame is taken. Scenes never sleep: they wait on the app's state.

import type { App } from "../src/state/app"
import type { Key } from "../src/input/key"
import type { Mask } from "./grid"

export interface Scene {
  /** Also the file name: ^[a-z0-9-]{1,40}$ */
  name: string
  size: [cols: number, rows: number]
  world: "acme"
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
}
