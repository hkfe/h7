import { describe, expect, test } from "bun:test"

import { KeyEvent, parseKeypress } from "@opentui/core"

import { fromTerminal } from "../src/input/terminal"

function keyOf(bytes: string, useKittyKeyboard = true) {
  const parsed = parseKeypress(bytes, { useKittyKeyboard })
  if (!parsed) throw new Error(`no key in ${JSON.stringify(bytes)}`)
  return fromTerminal(new KeyEvent(parsed))
}

describe("terminal keys", () => {
  // Ctrl+Enter steers only where the terminal reports it (kitty protocol).
  test("CSI 13;5u is Ctrl+Enter", () => {
    expect(keyOf("\x1b[13;5u")).toMatchObject({ name: "enter", ctrl: true })
  })

  test("a plain Enter has no Ctrl", () => {
    expect(keyOf("\r")).toMatchObject({ name: "enter", ctrl: false })
  })

  // A legacy terminal sends Ctrl+Enter as a line feed: a new line.
  test("a line feed is a new line", () => {
    expect(keyOf("\n", false)).toEqual({ name: "char", char: "\n" })
  })
})
