// The window's keys on every layout and system, and that the list of keys
// says all of them and no other.

import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { boxKey, closesPicker, closesShortcuts, closesTasks, copyKey, isScroll, foldKey, keyNames, listStep, placeOf, pluginKey, type Pressed, recentAt, reloads, resizeOf, SHORTCUTS, windowKey, withCommand } from "../src/ui/keys"

const press = (key: string, more: Partial<Pressed> = {}): Pressed => ({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, ...more })
const ctrl = (key: string, more: Partial<Pressed> = {}) => press(key, { ctrlKey: true, ...more })
const cmd = (key: string, more: Partial<Pressed> = {}) => press(key, { metaKey: true, ...more })

/** The names of the keys in the list, as a KeyboardEvent has them. */
const NAMED: Record<string, string> = { left: "ArrowLeft", right: "ArrowRight", up: "ArrowUp", down: "ArrowDown", pgup: "PageUp", pgdn: "PageDown", home: "Home", end: "End", tab: "Tab", esc: "Escape", enter: "Enter", plus: "+", minus: "-" }

/** The presses that `ctrl+shift+tab` or `ctrl+1-9` names. */
function pressesOf(name: string): Pressed[] {
  const parts = name.split("+")
  const last = parts.pop()!
  const held = { ctrlKey: parts.includes("ctrl"), metaKey: parts.includes("cmd"), altKey: parts.includes("alt"), shiftKey: parts.includes("shift") }
  const range = /^(\d)-(\d)$/.exec(last)
  if (!range) return [press(NAMED[last] ?? last, held)]
  const [from, to] = [Number(range[1]), Number(range[2])]
  return Array.from({ length: to - from + 1 }, (_, i) => press(String(from + i), { ...held, code: `Digit${from + i}` }))
}

const said = (e: Pressed) => JSON.stringify([e.key, e.ctrlKey, e.metaKey, e.altKey, e.shiftKey])

test("every key in the list works", () => {
  for (const mac of [false, true]) {
    for (const row of SHORTCUTS.filter((row) => !row.by)) {
      for (const name of keyNames(row, mac)) for (const e of pressesOf(name)) expect([name, windowKey(e, true)]).not.toEqual([name, undefined])
    }
  }
})

/** What other files hear, by the name their rows give. */
const HEARD: Record<string, (e: Pressed, mac: boolean) => unknown> = { "sidebar.tsx": listStep, "home.tsx": recentAt, "context.tsx": copyKey, "composer.tsx": boxKey, "swarm.tsx": foldKey }

test("every key in the list that another file hears works there, and that file asks for it", () => {
  for (const mac of [false, true]) {
    for (const row of SHORTCUTS.filter((row) => row.by)) {
      const hears = HEARD[row.by!]!
      expect(readFileSync(join(import.meta.dir, "../src/ui", row.by!), "utf8")).toMatch(new RegExp(`${hears.name}\\((e|event)\\)`))
      // Enter presses a row, which is a button, and shift+Enter writes a line: the webview does that.
      for (const name of keyNames(row, mac)) for (const e of ["enter", "shift+enter"].includes(name) ? [] : pressesOf(name)) expect([name, hears(e, mac)]).not.toEqual([name, undefined])
    }
  }
  expect([copyKey(ctrl("a")), copyKey(cmd("c")), copyKey(press("F10", { shiftKey: true })), copyKey(press("ContextMenu")), copyKey(press("F10"))]).toEqual(["all", "copy", "menu", "menu", undefined])
  expect([1, 4, 5].map((n) => recentAt(press("¡", { code: `Digit${n}`, altKey: true }), false))).toEqual([0, 3, undefined])
  expect([foldKey(press("ArrowRight")), foldKey(press("ArrowLeft")), foldKey(cmd("ArrowLeft"))]).toEqual([true, false, undefined])
  expect([listStep(press("ArrowDown")), listStep(press("End")), listStep(ctrl("ArrowDown"))]).toEqual([1, Infinity, undefined])
})

test("the keys of one row do one thing, or the two its words name", () => {
  const does = (what: string) => {
    const row = SHORTCUTS.find((row) => row.what.includes(what))!
    return row.keys.flatMap(pressesOf).map((e) => windowKey(e, true))
  }
  expect(does("waits for you")).toEqual(["waiting"])
  expect(does("next thread that")).toEqual(["waiting"])
  expect(does("the previous thread")).toEqual(["previous-thread", "previous-thread"])
  expect(does("start of the chat")).toEqual(["start", "start"])
  expect(does("end of the chat")).toEqual(["end", "end"])
  expect(does("by a page")).toEqual(["page-up", "page-down"])
  expect(does("three lines")).toEqual(["line-up", "line-down"])
  expect(does("in a subagent: the one")).toEqual(["previous", "next"])
  expect(does("this list")).toEqual(["keys", "keys", "keys"])
})

test("every key that works is in the list", () => {
  const listed = new Set([false, true].flatMap((mac) => SHORTCUTS.flatMap((row) => keyNames(row, mac))).flatMap(pressesOf).map(said))
  // cmd in place of ctrl is the row's, whatever the system.
  const inList = (e: Pressed) => listed.has(said(e))
  const keys = ["abcdefghijklmnopqrstuvwxyz[]?/.,;-='`\\ ".split(""), Object.values(NAMED), ["F1", "F2", "F5", "ArrowLeft", "ArrowRight", "Delete", "Backspace"]].flat()
  const digits = Array.from({ length: 10 }, (_, n) => ({ key: String(n), code: `Digit${n}` }))
  for (const { key, code } of [...keys.map((key) => ({ key, code: undefined })), ...digits]) {
    for (let held = 0; held < 16; held++) {
      const e = press(key, { code, ctrlKey: !!(held & 1), metaKey: !!(held & 2), altKey: !!(held & 4), shiftKey: !!(held & 8) })
      if (windowKey(e, true) === undefined) continue
      // A sign may take shift or AltGr to type: it is the sign that counts.
      const plain = key === "=" ? press("+", { ctrlKey: e.ctrlKey, metaKey: e.metaKey }) : "[]?/+".includes(key) ? { ...e, altKey: false, shiftKey: false, ctrlKey: e.ctrlKey && !e.altKey } : key === "Escape" ? press(key) : e
      expect([said(e), inList(plain)]).toEqual([said(e), true])
    }
  }
})

test("ctrl everywhere, cmd too where the TUI's keys are, and never both", () => {
  for (const [key, what] of [["r", "chats"], ["b", "threads"], ["t", "tasks"], ["l", "panels"], ["/", "keys"]] as const) {
    expect(windowKey(ctrl(key), false)).toBe(what)
    expect(windowKey(cmd(key), false)).toBe(what)
    expect(windowKey(ctrl(key, { metaKey: true }), false)).toBeUndefined()
  }
  // Caps lock.
  expect(windowKey(ctrl("T"), false)).toBe("tasks")
  expect(windowKey(ctrl("n"), false)).toBe("waiting")
  expect([windowKey(cmd("n"), false), windowKey(ctrl("N", { shiftKey: true }), false)]).toEqual(["new-thread", "new-thread"])
})

test("a digit goes by its place: a French keyboard types it with shift", () => {
  expect(windowKey(ctrl("1", { code: "Digit1" }), false)).toBe("thread-1")
  expect(windowKey(cmd("&", { code: "Digit1" }), false)).toBe("thread-1")
  expect(windowKey(ctrl("ç", { code: "Digit9" }), false)).toBe("thread-9")
  expect(windowKey(cmd("à", { code: "Digit0" }), false)).toBe("usual-size")
  // A picture of the screen, on a Mac.
  expect(windowKey(cmd("#", { code: "Digit3", shiftKey: true }), false)).toBeUndefined()
  expect([placeOf("thread-3"), placeOf("threads"), placeOf("start")]).toEqual([3, undefined, undefined])
})

test("a layout with no Latin letters goes by the key's place, one with them by the letter", () => {
  expect(windowKey(ctrl("е", { code: "KeyT" }), false)).toBe("tasks")
  expect(windowKey(ctrl("ρ", { code: "KeyR" }), false)).toBe("chats")
  expect(windowKey(ctrl("т", { code: "KeyN" }), false)).toBe("waiting")
  expect(windowKey(press("х", { code: "BracketLeft" }), true)).toBe("previous")
  expect(windowKey(press("؟", { code: "Slash", shiftKey: true }), false)).toBe("keys")
  // Dvorak: the key at R types a p.
  expect(windowKey(ctrl("p", { code: "KeyR" }), false)).toBeUndefined()
  expect(windowKey(ctrl("r", { code: "KeyO" }), false)).toBe("chats")
  expect(reloads(ctrl("к", { code: "KeyR" }))).toBe(true)
})

test("a German keyboard has the slash on shift+7", () => {
  expect(windowKey(ctrl("/", { code: "Digit7", shiftKey: true }), false)).toBe("keys")
})

test("the text's size: plus with or without its shift, on the number pad, and on a French keyboard", () => {
  const does = (e: Pressed) => resizeOf(windowKey(e, false))
  for (const e of [ctrl("=", { code: "Equal" }), ctrl("+", { code: "Equal", shiftKey: true }), cmd("+", { code: "NumpadAdd" })]) expect(does(e)).toBe(1)
  expect([does(ctrl("-", { code: "Minus" })), does(cmd("0", { code: "Digit0" })), does(ctrl("0", { code: "Numpad0" })), does(ctrl("t"))]).toEqual([-1, 0, 0, undefined])
  // There the minus is on the 6, and nowhere else on a laptop.
  expect(does(ctrl("-", { code: "Digit6" }))).toBe(-1)
  expect(windowKey(ctrl("(", { code: "Digit5" }), false)).toBe("thread-5")
  // A Czech keyboard has the plus on the 1; its size keys are others. A Swiss one types it with shift.
  expect(windowKey(ctrl("+", { code: "Digit1" }), false)).toBe("thread-1")
  expect(does(ctrl("+", { code: "Digit1", shiftKey: true }))).toBe(1)
  // A German's shift+0.
  expect(does(ctrl("=", { code: "Digit0", shiftKey: true }))).toBeUndefined()
})

test("a letter with ctrl or cmd is heard on every layout, and with nothing else held", () => {
  expect([ctrl("a"), cmd("A"), ctrl("ф", { code: "KeyA" })].map((e) => withCommand(e, "a"))).toEqual([true, true, true])
  expect([press("a"), ctrl("a", { shiftKey: true }), ctrl("a", { altKey: true }), ctrl("q", { code: "KeyA" })].map((e) => withCommand(e, "a"))).toEqual([false, false, false, false])
})

test("AltGr types, it is no ctrl", () => {
  const altGr = { ctrlKey: true, altKey: true }
  for (const [key, code] of [["r", "KeyR"], ["t", "KeyT"], ["@", "Digit2"], ["€", "KeyE"]] as const) expect(windowKey(press(key, { ...altGr, code }), false)).toBeUndefined()
  expect(windowKey(press("[", { ...altGr, code: "Digit8" }), true)).toBe("previous")
})

test("in a text box what it types and what moves its caret is its own", () => {
  for (const key of ["?", "[", "]", "/", "a", "Home", "End", "Escape", "ArrowUp", "ArrowDown", "Enter", "Tab", " "]) expect([key, windowKey(press(key), true, true)]).toEqual([key, undefined])
  for (const key of ["ArrowUp", "ArrowDown", "Home", "End"]) expect(windowKey(ctrl(key), true, true)).toBeUndefined()
  // On a Mac: the start and end of the line, delete to its end, up, forward.
  for (const key of ["a", "e", "k", "p", "f"]) expect(windowKey(ctrl(key), true, true)).toBeUndefined()
  for (const key of ["a", "c", "v", "x", "z", "ArrowUp", "ArrowDown"]) expect(windowKey(cmd(key), true, true)).toBeUndefined()
  // The bars name these, and the TUI's input lets them by too.
  expect([ctrl("t"), ctrl("b"), ctrl("n"), press("PageUp"), press("F1")].map((e) => windowKey(e, true, true))).toEqual(["tasks", "threads", "waiting", "page-up", "keys"])
})

test("nothing is a key of the window while a character is composed", () => {
  const composing = { isComposing: true }
  for (const e of [ctrl("t", composing), press("F1", composing), press("PageUp", composing), press("Escape", composing), press("?", composing)]) expect(windowKey(e, true)).toBeUndefined()
  for (const closes of [closesPicker, closesTasks, closesShortcuts]) expect(closes(press("Escape", composing))).toBe(false)
})

test("the key that opened a panel closes it, but not while it is still held down", () => {
  expect([closesTasks(ctrl("t")), closesTasks(press("Escape")), closesTasks(press("F1"))]).toEqual([true, true, false])
  expect([closesShortcuts(press("F1")), closesShortcuts(press("?")), closesShortcuts(ctrl("t"))]).toEqual([true, true, false])
  expect(closesTasks(ctrl("t", { repeat: true }))).toBe(false)
  expect(closesPicker(ctrl("r", { repeat: true }))).toBe(false)
})

test("the scrolling keys are told from the others", () => {
  expect(isScroll("page-up")).toBe(true)
  expect(isScroll("end")).toBe(true)
  expect(isScroll("next")).toBe(false)
  expect(isScroll("thread-1")).toBe(false)
})

test("a Mac's list says cmd where cmd works", () => {
  const row = SHORTCUTS.find((row) => row.what === "this thread's tasks")!
  expect([keyNames(row, true), keyNames(row, false)]).toEqual([["cmd+t"], ["ctrl+t"]])
  const waits = SHORTCUTS.find((row) => row.what.includes("waits for you"))!
  expect(keyNames(waits, true)).toEqual(["ctrl+n"])
})

test("a Mac's list has no key the system takes, and those it has for the ends of the chat", () => {
  const all = SHORTCUTS.flatMap((row) => keyNames(row, true))
  for (const taken of ["ctrl+up", "ctrl+down"]) expect(all).not.toContain(taken)
  expect(SHORTCUTS.flatMap((row) => keyNames(row, false))).toContain("ctrl+up")
  expect([windowKey(cmd("ArrowUp"), false), windowKey(cmd("ArrowDown"), false)]).toEqual(["start", "end"])
  expect(all).toEqual(expect.arrayContaining(["cmd+up", "cmd+down"]))
})

test("a key by the name a plugin's view has for it", () => {
  const named = (key: string, more: Partial<Pressed> = {}) => pluginKey({ key, code: "", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...more } as Pressed)
  expect(["ArrowDown", "PageUp", "Enter", "Escape", "Tab", " ", "r"].map((key) => named(key))).toEqual(["down", "pageup", "enter", "esc", "tab", "space", "r"])
  expect(named("Tab", { shiftKey: true })).toBe("shift+tab")
  expect(named("G", { shiftKey: true })).toBe("G")
  expect(named("r", { ctrlKey: true })).toBeUndefined()
  expect(named("F5")).toBeUndefined()
  // A name that every object has.
  expect(named("constructor")).toBeUndefined()
})
