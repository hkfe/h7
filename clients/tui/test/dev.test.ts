import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { devScript } from "../src/dev"

function checkout(): string {
  const root = mkdtempSync(join(tmpdir(), "h7-dev-"))
  mkdirSync(join(root, "devtools", "dev"), { recursive: true })
  writeFileSync(join(root, "devtools", "dev", "dev.py"), "")
  return root
}

test("H7_CHECKOUT names the checkout", () => {
  const root = checkout()
  const home = mkdtempSync(join(tmpdir(), "h7-home-"))
  expect(devScript({ H7_CHECKOUT: root, H7_HOME: home }, null)).toBe(join(root, "devtools", "dev", "dev.py"))
})

test("else the clone install.py built this H7 from", () => {
  const root = checkout()
  const home = mkdtempSync(join(tmpdir(), "h7-home-"))
  writeFileSync(join(home, "install.json"), JSON.stringify({ mode: "source", clone: root }))
  expect(devScript({ H7_HOME: home }, null)).toBe(join(root, "devtools", "dev", "dev.py"))
})

test("an H7 from a release archive, outside the sources, has none", () => {
  const home = mkdtempSync(join(tmpdir(), "h7-home-"))
  writeFileSync(join(home, "install.json"), JSON.stringify({ mode: "release" }))
  expect(devScript({ H7_HOME: home }, null)).toBeUndefined()
})
