import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { devDeclared } from "../src/connection/declare"
import { devScript } from "../src/dev"
import { devLabel, tabTitle, topLine } from "../src/ui/chrome"
import { plain } from "../src/view/text"
import { world } from "./helpers"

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

test("a dev window is labelled; a real one is not", () => {
  expect(devLabel({})).toBeUndefined()
  expect(devLabel({ H7_DEV: "1" })).toBe("dev")
  expect(devLabel({ H7_DEV: "1", H7_DEV_LABEL: "dev main@abc1234" })).toBe("dev main@abc1234")
  expect(devLabel({ H7_DEV: "1", H7_DEV_LABEL: "main@abc1234" })).toBe("dev main@abc1234")
  // No control characters reach the terminal.
  expect(devLabel({ H7_DEV: "1", H7_DEV_LABEL: "dev x\u001b[2Jy" })).toBe("dev x[2Jy")
  expect(devDeclared({})).toBeUndefined()
  expect(devDeclared({ H7_DEV: "1", H7_DEV_LABEL: "dev main@abc1234" })).toBe("dev main@abc1234")
})

test("the top line and the tab say dev, with the branch and commit", async () => {
  const w = await world()
  try {
    const dev = "dev main@abc1234"
    expect(plain(topLine(w.app, 100, Date.now(), dev))).toStartWith(" h7.dev   dev main@abc1234 ")
    expect(plain(topLine(w.app, 100, Date.now(), undefined))).not.toContain("dev main")
    expect(tabTitle(w.app, dev)).toBe("h7 dev")
    expect(tabTitle(w.app, undefined)).toBe("h7")
  } finally {
    await w.close()
  }
})
