// A snapshot scene: a fresh world, a window, and what to do in it before
// the frame is taken. Scenes never sleep: they wait on the app's state.

import type { Prop } from "@h7/client"
import type { Key } from "../src/input/key"
import type { LimitsEvent, SwappedEvent } from "../src/connection/port"
import type { Chat, Event } from "../src/model"
import type { App } from "../src/state/app"
import type { FakeAccounts } from "../test/sdk_fakes"
import type { Mask } from "./grid"

export interface Scene {
  /** Also the file name: ^[a-z0-9-]{1,40}$. */
  name: string
  size: [cols: number, rows: number]
  /** Cells left out of comparisons (an escape hatch, printed by h7-snap check). */
  mask?: Mask[]
  /** The chats the server lists, instead of the world's `CHATS`. */
  chats?: Chat[]
  play(s: Stage): Promise<void>
}

/**
 * The window over the SDK's FakeGateway: the scene is the server. It puts
 * entries in the open thread's log and sets state-tree nodes, as the 0.6
 * server's thread actor and replicator would.
 */
export interface Stage {
  app: App
  /** Types `text`, one key a character. */
  type(text: string): void
  press(k: Key): void
  /** Puts one event in the open thread's log. */
  say(...events: (Event | LimitsEvent | SwappedEvent)[]): void
  /** Sets one property of a state-tree node (a thread's under that thread). */
  set(node: string, type: string, prop: string, value: Prop): void
  /** The accounts the server lists (`book.changed()` once they are set) and what it answers to a move. */
  book: FakeAccounts
  /** What each login last reported of its limits. */
  limits: Map<string, LimitsEvent>
  /** Waits until `done()` (polling the app, never a fixed time). */
  until(done: () => boolean, what: string, ms?: number): Promise<void>
  /** Moves the window's clock on. */
  advance(ms: number): void
  /** Takes the frame now, as `<name>.<label>.snap`. */
  snap(label: string): Promise<void>
}
