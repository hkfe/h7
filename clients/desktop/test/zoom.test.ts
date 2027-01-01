// The size of the window's contents: step by step, within its limits, and
// kept for the next start.

import { afterEach, beforeEach, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { Tells } from "../src/state/tells"
import { keptSize, resize, restoreSize, SIZES } from "../src/state/zoom"
import { noNative } from "./sdk_fakes"

let kept: Map<string, string>
let set: number[]
let tells: Tells
const native = { ...noNative, zoom: async (percent: number) => void set.push(percent) }

beforeEach(async () => {
  kept = new Map()
  set = []
  tells = new Tells()
  Object.assign(globalThis, { localStorage: { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) } })
  // A window that starts now.
  await restoreSize(native)
})
afterEach(() => {
  tells.clear()
  Reflect.deleteProperty(globalThis, "localStorage")
})

test("a press goes one size on, also before the last was answered, and stops at the ends", async () => {
  await Promise.all([resize({ native, tells }, 1), resize({ native, tells }, 1)])
  expect(set).toEqual([110, 125])
  expect(tells.now?.text).toBe("Size 125%")
  for (let i = 0; i < SIZES.length; i++) await resize({ native, tells }, 1)
  expect(keptSize()).toBe(200)
  for (let i = 0; i < SIZES.length; i++) await resize({ native, tells }, -1)
  expect(keptSize()).toBe(80)
  await resize({ native, tells }, 0)
  expect([keptSize(), set.at(-1)]).toEqual([100, 100])
})

test("the next start has the size of the last, and nothing else that is kept there", async () => {
  await restoreSize(native)
  expect(set).toEqual([])
  await resize({ native, tells }, 1)
  await restoreSize(native)
  expect(set).toEqual([110, 110])
  kept.forEach((_, key) => kept.set(key, "5000"))
  expect(keptSize()).toBe(100)
})

test("a press goes on from this window's size, whatever another window kept", async () => {
  kept.forEach((_, key) => kept.delete(key))
  await resize({ native, tells }, 1)
  const [key] = kept.keys()
  kept.set(key!, "175")
  await resize({ native, tells }, -1)
  expect([set.at(-1), keptSize()]).toEqual([100, 100])
})

test("a size the core refuses is told, and not kept", async () => {
  await resize({ native: { ...native, zoom: () => Promise.reject(new Error("no")) }, tells }, 1)
  expect([keptSize(), tells.now?.level]).toEqual([100, "warn"])
})

test("the ends are the core's limits", () => {
  const core = readFileSync(join(import.meta.dir, "../src-tauri/src/commands.rs"), "utf8")
  expect(core).toContain(`= ${SIZES[0]}..=${SIZES.at(-1)};`)
})
