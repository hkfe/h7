// Plugin splits, floats and screens (protocol 8), as the server mounts
// them: a split sits beside the chat and ctrl+w moves the focus to it;
// floats stack over the chat, the newest with the focus; a screen takes
// the whole window and Esc pops it. None of them ever covers an approval
// or a question card, and none takes a key while one waits (design §9.5).

import { expect, test } from "bun:test"

import { WINDOW_MS } from "../src/input/burst"
import { char } from "../src/input/key"
import type { UiPiece, ViewNode, ViewSurface } from "../src/protocol"
import { CHORD_MS, GUARD_MS, keyReserved } from "../src/state/app"
import { Questions } from "../src/state/questions"
import { frameText, screen } from "../src/ui/screen"
import { Views } from "../src/view/store"
import { catalogWorld, type World, press, type, waitFor, world } from "./helpers"

const text = (s: string): ViewNode => ({ t: "Text", p: { text: s } })
const list = (ids: string[], selected?: string): ViewNode => ({
  t: "List",
  p: { items: ids.map((id) => ({ id, text: id })), ...(selected ? { selected } : {}) },
})
const ctrl = (c: string) => ({ name: "char" as const, char: c, ctrl: true })

function mount(w: World, view: string, surface: ViewSurface, tree: ViewNode, rev = 1) {
  w.server.rawView({ type: "view.mount", view, window: 1, surface, rev, tree })
}

const SPLIT = (side: string, more: Partial<Extract<ViewSurface, { kind: "split" }>> = {}): ViewSurface => ({ kind: "split", side, ...more })
const FLOAT = (more: Partial<Extract<ViewSurface, { kind: "float" }>> = {}): ViewSurface => ({ kind: "float", focus: true, ...more })
const SCREEN = (title?: string): ViewSurface => ({ kind: "screen", ...(title ? { title } : {}) })

/** A script's popup, drawn as the server sends it. */
const POPUP: UiPiece = { kind: "popup", key: "tasks", title: "tasks", lines: [[{ text: "POPUPROW" }]], width: 30 }
const draw = (w: World, piece: UiPiece) => (w.app as unknown as { ui(m: { type: "ui"; piece: UiPiece }): void }).ui({ type: "ui", piece })

const rowsOf = (w: World, columns = 80, rows = 30) => frameText(screen(w.app, columns, rows))
const events = (w: World) => w.server.received.filter((m) => m.type === "view.event")

test("the store keeps splits, floats and screens in the order they came; a closed one stays hidden until mounted again", () => {
  const views = new Views()
  const m = (view: string, surface: ViewSurface, rev = 1) => views.take({ type: "view.mount", view, window: 1, surface, rev, tree: text(view) })
  m("a/f#w1", FLOAT())
  m("b/f#w1", FLOAT())
  m("a/s#w1", SPLIT("left"))
  m("a/x#w1", SCREEN())
  expect(views.floats().map((v) => v.view)).toEqual(["a/f#w1", "b/f#w1"])
  expect(views.splits().map((v) => v.view)).toEqual(["a/s#w1"])
  expect(views.screens().map((v) => v.view)).toEqual(["a/x#w1"])
  // A fresh mount of one that shows (a resync) keeps its place.
  m("a/f#w1", FLOAT(), 3)
  expect(views.floats().map((v) => v.view)).toEqual(["a/f#w1", "b/f#w1"])
  // Closed here: hidden, and a patch does not bring it back.
  views.close("a/f#w1")
  expect(views.floats().map((v) => v.view)).toEqual(["b/f#w1"])
  views.take({ type: "view.patch", view: "a/f#w1", rev: 4, ops: [{ op: "set", path: [], props: { text: "x" } }] })
  expect(views.floats().map((v) => v.view)).toEqual(["b/f#w1"])
  // Opened again by the plugin: on top.
  m("a/f#w1", FLOAT(), 1)
  expect(views.floats().map((v) => v.view)).toEqual(["b/f#w1", "a/f#w1"])
  views.take({ type: "view.unmount", view: "b/f#w1" })
  expect(views.floats().map((v) => v.view)).toEqual(["a/f#w1"])
})

test("a closed view asked for again after a bad patch stays closed", () => {
  const views = new Views()
  views.take({ type: "view.mount", view: "a/f#w1", window: 1, surface: FLOAT(), rev: 1, tree: text("f") })
  views.close("a/f#w1")
  // A patch that skips a rev asks for a resync; its mount is not an open.
  expect(views.take({ type: "view.patch", view: "a/f#w1", rev: 5, ops: [] })).toBe("a/f#w1")
  views.take({ type: "view.mount", view: "a/f#w1", window: 1, surface: FLOAT(), rev: 5, tree: text("f") })
  expect(views.floats()).toEqual([])
})

test("splits sit left, right and below the chat; a split narrower than its min_columns window shows as a float", async () => {
  const w = await world()
  try {
    mount(w, "files/tree#w1", SPLIT("left", { size: 20, title: "files" }), text("LEFTSIDE"))
    mount(w, "git/status#w1", SPLIT("right", { size: 0.25, title: "git" }), text("RIGHTSIDE"))
    mount(w, "logs/tail#w1", SPLIT("bottom", { size: 5, title: "logs" }), text("BOTTOMSIDE"))
    await waitFor(() => w.app.views.size === 3, "the mounts")
    const rows = rowsOf(w, 100, 30)
    const left = rows.find((r) => r.includes("LEFTSIDE"))!
    expect(left.indexOf("LEFTSIDE")).toBeLessThan(20)
    expect(rows.some((r) => r.startsWith("╭─ files"))).toBe(true)
    const right = rows.find((r) => r.includes("RIGHTSIDE"))!
    expect(right.indexOf("RIGHTSIDE")).toBeGreaterThanOrEqual(75)
    const bottom = rows.findIndex((r) => r.includes("BOTTOMSIDE"))
    expect(bottom).toBeGreaterThan(rows.findIndex((r) => r.includes("LEFTSIDE")))
    expect(rows.some((r) => r.includes("─ logs"))).toBe(true)
    // The composer is still under all of it.
    expect(rows.findIndex((r) => r.includes("❯"))).toBeGreaterThan(bottom)
    // A click beside the transcript, in a split, is not on a row of it.
    expect(screen(w.app, 100, 30).chatColumns).toEqual([20, 55])

    mount(w, "files/tree#w1", SPLIT("left", { size: 20, title: "files", min_columns: 120 }), text("LEFTSIDE"))
    await waitFor(() => w.app.views.get("files/tree#w1")?.surface.kind === "split" && (w.app.views.get("files/tree#w1")!.surface as { min_columns?: number }).min_columns === 120, "the new mount")
    const narrow = rowsOf(w, 100, 30)
    const row = narrow.find((r) => r.includes("LEFTSIDE"))!
    // Drawn as a float over the chat: in a box, away from the left edge.
    expect(row.indexOf("LEFTSIDE")).toBeGreaterThan(20)
  } finally {
    await w.close()
  }
})

test("two bottom splits: the first opened is the outermost, the lowest", async () => {
  const w = await world()
  try {
    mount(w, "logs/first#w1", SPLIT("bottom", { size: 5, title: "first" }), text("FIRSTBOTTOM"))
    mount(w, "logs/second#w1", SPLIT("bottom", { size: 5, title: "second" }), text("SECONDBOTTOM"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    const rows = rowsOf(w, 100, 30)
    const first = rows.findIndex((r) => r.includes("FIRSTBOTTOM"))
    const second = rows.findIndex((r) => r.includes("SECONDBOTTOM"))
    expect(second).toBeGreaterThan(-1)
    expect(first).toBeGreaterThan(second)
  } finally {
    await w.close()
  }
})

test("with a bottom split open, the slash menu keeps the newest chat rows in view", async () => {
  const w = await catalogWorld()
  try {
    await waitFor(() => w.app.commandList().length > 0, "the commands")
    let seq = 1000
    const say = (text: string) =>
      (w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }).event({
        type: "event",
        session_id: w.app.session!.session_id,
        seq: ++seq,
        event: { kind: "user", text },
      })
    for (let i = 0; i < 30; i++) say(`OLDER${i}`)
    say("NEWESTROW")
    mount(w, "logs/tail#w1", SPLIT("bottom", { size: 5, title: "logs" }), text("BOTTOMSIDE"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    type(w.app, "/")
    expect(w.app.menu()?.length).toBeGreaterThan(0)
    const rows = rowsOf(w, 100, 30)
    const newest = rows.findIndex((r) => r.includes("NEWESTROW"))
    expect(newest).toBeGreaterThan(-1)
    expect(newest).toBeLessThan(rows.findIndex((r) => r.includes("BOTTOMSIDE")))
  } finally {
    await w.close()
  }
})

test("a fractional bottom split is a share of the window: the slash menu does not shrink it", async () => {
  const w = await catalogWorld()
  try {
    await waitFor(() => w.app.commandList().length > 0, "the commands")
    mount(w, "logs/tail#w1", SPLIT("bottom", { size: 0.25, title: "TAILBOX" }), text("BOTTOMSIDE"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    const height = () => {
      const rows = rowsOf(w, 100, 40)
      const top = rows.findIndex((r) => r.includes("TAILBOX"))
      const end = rows.findIndex((r, i) => i > top && r.includes("╰"))
      expect(top).toBeGreaterThanOrEqual(0)
      expect(end).toBeGreaterThan(top)
      return end - top + 1
    }
    const closed = height()
    type(w.app, "/")
    expect(w.app.menu()?.length).toBeGreaterThan(0)
    expect(height()).toBe(closed)
  } finally {
    await w.close()
  }
})

test("a split's focus path goes with a new mount, and a lost connection drops the paths and the split focus", async () => {
  const toggle = (label: string): ViewNode => ({ t: "Toggle", p: { label, value: false } })
  const form = (): ViewNode => ({ t: "Form", p: { submit_label: "Save" }, c: [toggle("one"), toggle("two")] })
  const w = await world()
  try {
    mount(w, "prefs/edit#w1", SPLIT("left", { size: 30 }), form())
    await waitFor(() => w.app.views.size === 1, "the mount")
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("prefs/edit#w1")
    press(w.app, "tab")
    expect(w.app.surfaceFocusPath("prefs/edit#w1")).toEqual([1])
    // The plugin mounts it again (no resync): a new tree, so no old path.
    mount(w, "prefs/edit#w1", SPLIT("left", { size: 30 }), form())
    await waitFor(() => w.app.surfaceFocusPath("prefs/edit#w1") === undefined, "the path to go")
    expect(w.app.surfaceFocus()).toBe("prefs/edit#w1")
    press(w.app, "tab")
    expect(w.app.surfaceFocusPath("prefs/edit#w1")).toEqual([1])
    w.app.lost()
    expect(w.app.surfaceFocusPath("prefs/edit#w1")).toBeUndefined()
    // The same split mounted on the next connection does not take the keys on its own.
    mount(w, "prefs/edit#w1", SPLIT("left", { size: 30 }), form())
    await waitFor(() => w.app.views.size === 1, "the mount again")
    expect(w.app.surfaceFocus()).toBeUndefined()
  } finally {
    await w.close()
  }
})

test("floats stack, the newest on top; a passive float takes no keys", async () => {
  const w = await world()
  try {
    mount(w, "a/one#w1", FLOAT({ width: 30, height: 5, title: "one" }), text("ONE ONE ONE ONE ONE"))
    mount(w, "b/two#w1", FLOAT({ width: 30, height: 5, title: "two" }), text("TWO"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    const rows = rowsOf(w)
    // Both centred over each other: the newest shows.
    expect(rows.join("\n")).toContain("TWO")
    expect(rows.join("\n")).not.toContain("ONE ONE")
    expect(w.app.surfaceFocus()).toBe("b/two#w1")

    mount(w, "c/hint#w1", FLOAT({ anchor: "bottom-right", width: 20, height: 3, focus: false }), text("HINT"))
    await waitFor(() => w.app.views.size === 3, "the passive float")
    expect(rowsOf(w).join("\n")).toContain("HINT")
    // The passive one is on top but the focus stays with the newest that takes it.
    expect(w.app.surfaceFocus()).toBe("b/two#w1")
    w.server.rawView({ type: "view.unmount", view: "a/one#w1" })
    w.server.rawView({ type: "view.unmount", view: "b/two#w1" })
    await waitFor(() => w.app.views.size === 1, "the unmounts")
    expect(w.app.surfaceFocus()).toBeUndefined()
    w.advance(GUARD_MS)
    type(w.app, "hi")
    expect(w.app.composer.text()).toBe("hi")
  } finally {
    await w.close()
  }
})

test("a focused float takes the keys: its List moves and activates; Esc closes it and tells the plugin", async () => {
  const w = await world()
  try {
    mount(w, "agents/threads#w1", FLOAT({ title: "threads" }), list(["a", "b", "c"]))
    await waitFor(() => w.app.views.size === 1, "the mount")
    expect(w.app.surfaceFocus()).toBe("agents/threads#w1")
    // Just shown: a reflex Enter or a character waits out the guard.
    w.app.guardLeft()
    press(w.app, "enter")
    type(w.app, "x")
    expect(events(w)).toEqual([])
    expect(w.app.composer.text()).toBe("")
    w.advance(GUARD_MS)
    press(w.app, "down")
    await waitFor(() => events(w).length === 1, "the select")
    expect(events(w)[0]).toMatchObject({ view: "agents/threads#w1", node: [], event: "select", value: "b", rev: 1 })
    // Drawn moved at once, before the server echoes it.
    expect(w.app.views.get("agents/threads#w1")!.tree.p?.selected).toBe("b")
    press(w.app, "enter")
    await waitFor(() => events(w).length === 2, "the activate")
    expect(events(w)[1]).toMatchObject({ event: "activate", value: "b" })
    // Typing does not reach the composer while it has the focus: a key the
    // List does not take goes to the plugin, for the float's own Keys.
    type(w.app, "zz")
    expect(w.app.composer.text()).toBe("")
    await waitFor(() => events(w).length === 4, "the keys")
    expect(events(w)[2]).toMatchObject({ view: "agents/threads#w1", node: [], event: "key", value: "z" })
    press(w.app, "escape")
    expect(w.app.views.floats()).toEqual([])
    expect(w.app.surfaceFocus()).toBeUndefined()
    await waitFor(() => events(w).length === 5, "the close")
    expect(events(w)[4]).toMatchObject({ view: "agents/threads#w1", node: [], event: "key", value: "esc" })
    expect(rowsOf(w).join("\n")).not.toContain("─ threads")
  } finally {
    await w.close()
  }
})

test("enter in a float's one-line TextField goes to the plugin as the float's key; a split's does not", async () => {
  const w = await world()
  try {
    const field: ViewNode = { t: "TextField", p: { label: "Name", value: "" } }
    mount(w, "wired/namer#w1", FLOAT({ title: "Name it" }), field)
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.guardLeft()
    w.advance(GUARD_MS)
    type(w.app, "A")
    await waitFor(() => events(w).length === 1, "the change")
    expect(events(w)[0]).toMatchObject({ node: [], event: "change", value: "A" })
    press(w.app, "enter")
    await waitFor(() => events(w).length === 2, "the key")
    expect(events(w)[1]).toMatchObject({ view: "wired/namer#w1", node: [], event: "key", value: "enter" })
    // The float stays: closing it is the plugin's to do.
    expect(w.app.views.floats()).toHaveLength(1)
    w.server.rawView({ type: "view.unmount", view: "wired/namer#w1" })
    mount(w, "prefs/name#w1", SPLIT("left", { size: 30 }), field)
    await waitFor(() => w.app.views.splits().length === 1, "the split")
    press(w.app, ctrl("w"))
    press(w.app, "enter")
    expect(events(w)).toHaveLength(2)
  } finally {
    await w.close()
  }
})

test("ctrl+w cycles the focus over the splits and back to the chat; ctrl+w q closes the split that had it", async () => {
  const w = await world()
  try {
    // No split: ctrl+w is not taken.
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBeUndefined()
    mount(w, "files/tree#w1", SPLIT("left", { size: 24, title: "files" }), list(["src", "test"]))
    mount(w, "git/status#w1", SPLIT("right", { size: 24, title: "git" }), text("clean"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    // Splits do not take the focus on their own.
    expect(w.app.surfaceFocus()).toBeUndefined()
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("files/tree#w1")
    press(w.app, "down")
    await waitFor(() => events(w).length === 1, "the select")
    expect(events(w)[0]).toMatchObject({ view: "files/tree#w1", event: "select", value: "test" })
    type(w.app, "abc")
    expect(w.app.composer.text()).toBe("")
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("git/status#w1")
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBeUndefined()
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("files/tree#w1")
    // Esc gives the focus back to the chat; the split stays.
    press(w.app, "escape")
    expect(w.app.surfaceFocus()).toBeUndefined()
    expect(w.app.views.splits()).toHaveLength(2)
    // ctrl+w q on the git split closes it, not the one ctrl+w moved to.
    press(w.app, ctrl("w"))
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("git/status#w1")
    press(w.app, ctrl("w"))
    type(w.app, "q")
    expect(w.app.views.splits().map((v) => v.view)).toEqual(["files/tree#w1"])
    expect(w.app.surfaceFocus()).toBeUndefined()
    await waitFor(() => events(w).length === 2, "the close")
    expect(events(w)[1]).toMatchObject({ view: "git/status#w1", event: "key", value: "ctrl+w q" })
    expect(w.app.composer.text()).toBe("")
    type(w.app, "hi")
    expect(w.app.composer.text()).toBe("hi")
  } finally {
    await w.close()
  }
})

test("a screen takes the whole window; Esc pops it and the one under it shows", async () => {
  const w = await world()
  try {
    mount(w, "usage/days#w1", SCREEN("usage"), text("USAGE BODY"))
    mount(w, "usage/detail#w1", SCREEN("detail"), text("DETAIL BODY"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    let rows = rowsOf(w)
    expect(rows.join("\n")).toContain("DETAIL BODY")
    expect(rows.join("\n")).not.toContain("USAGE BODY")
    expect(rows[0]).toContain("detail")
    expect(rows[0]).toContain("esc back")
    // No composer: the screen has the window.
    expect(rows.some((r) => r.includes("❯"))).toBe(false)
    w.advance(GUARD_MS)
    press(w.app, "escape")
    rows = rowsOf(w)
    expect(rows.join("\n")).toContain("USAGE BODY")
    // The screen under just came into sight: a reflex Esc waits out its guard.
    press(w.app, "escape")
    expect(rowsOf(w).join("\n")).toContain("USAGE BODY")
    w.advance(GUARD_MS)
    press(w.app, "escape")
    expect(rowsOf(w).some((r) => r.includes("❯"))).toBe(true)
  } finally {
    await w.close()
  }
})

// parity: P-SAVER-01, P-USAGE-02
test("a screen's own keys go to its plugin before its nodes; a key nothing takes goes there too; Esc still closes", async () => {
  const w = await world()
  try {
    // A screen saver: only text, so every key goes to its plugin, which
    // (AnyKeyCloses) closes it on any of them.
    mount(w, "saver/screen#w1", SCREEN(), text("SAVER"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.guardLeft()
    w.advance(GUARD_MS)
    type(w.app, "q")
    await waitFor(() => events(w).length === 1, "the key")
    expect(events(w)[0]).toMatchObject({ view: "saver/screen#w1", node: [], event: "key", value: "q" })
    press(w.app, "enter")
    await waitFor(() => events(w).length === 2, "the enter")
    expect(events(w)[1]).toMatchObject({ view: "saver/screen#w1", node: [], event: "key", value: "enter" })
    // Closing it is the plugin's to do: the screen stays until it unmounts.
    expect(w.app.views.size).toBe(1)
    w.server.rawView({ type: "view.unmount", view: "saver/screen#w1" })
    await waitFor(() => w.app.views.size === 0, "the unmount")
    // /usage: its List takes the moves, but enter (a thread's turns) and
    // r (read again) are the screen's own keys.
    const usage: ViewSurface = { kind: "screen", title: "usage", keys: ["enter", "esc", "r", "tab"] }
    mount(w, "usage/usage#w1", usage, list(["a", "b"], "a"))
    await waitFor(() => w.app.views.size === 1, "the usage mount")
    w.advance(GUARD_MS)
    press(w.app, "down")
    await waitFor(() => events(w).length === 3, "the select")
    expect(events(w)[2]).toMatchObject({ view: "usage/usage#w1", event: "select", value: "b" })
    press(w.app, "enter")
    await waitFor(() => events(w).length === 4, "the enter")
    expect(events(w)[3]).toMatchObject({ view: "usage/usage#w1", node: [], event: "key", value: "enter" })
    type(w.app, "r")
    await waitFor(() => events(w).length === 5, "the r")
    expect(events(w)[4]).toMatchObject({ view: "usage/usage#w1", node: [], event: "key", value: "r" })
    // Not its own and no node takes it: to the plugin all the same.
    type(w.app, "z")
    await waitFor(() => events(w).length === 6, "the z")
    expect(events(w)[5]).toMatchObject({ view: "usage/usage#w1", node: [], event: "key", value: "z" })
    expect(w.app.composer.text()).toBe("")
    // A paste never reaches the plugin as keys.
    w.app.pasted("rrr")
    expect(events(w)).toHaveLength(6)
    // Esc closes it even when the plugin lists it.
    press(w.app, "escape")
    expect(w.app.surfaceFocus()).toBeUndefined()
    await waitFor(() => events(w).length === 7, "the close")
    expect(events(w)[6]).toMatchObject({ view: "usage/usage#w1", node: [], event: "key", value: "esc" })
  } finally {
    await w.close()
  }
})

test("a float's own enter goes to its plugin, not to its List", async () => {
  const w = await world()
  try {
    mount(w, "backend/pick#w1", { kind: "float", focus: true, keys: ["1", "enter"] }, list(["claude", "codex"], "claude"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.guardLeft()
    w.advance(GUARD_MS)
    press(w.app, "down")
    await waitFor(() => events(w).length === 1, "the select")
    press(w.app, "enter")
    await waitFor(() => events(w).length === 2, "the enter")
    expect(events(w)[1]).toMatchObject({ view: "backend/pick#w1", node: [], event: "key", value: "enter" })
    type(w.app, "1")
    await waitFor(() => events(w).length === 3, "the 1")
    expect(events(w)[2]).toMatchObject({ event: "key", value: "1" })
  } finally {
    await w.close()
  }
})

test("a key no node of a screen takes goes to its plugin as the screen's key; a pasted one does not", async () => {
  const w = await world()
  try {
    // The saver: a screen of text, which takes no key, and `AnyKeyCloses`.
    mount(w, "saver/saver#w1#float", SCREEN(), text("any key"))
    await waitFor(() => w.app.views.size === 1, "the mount")
    expect(w.app.surfaceFocus()).toBe("saver/saver#w1#float")
    // Just shown: a reflex key waits out the guard.
    w.app.guardLeft()
    type(w.app, "x")
    expect(events(w)).toEqual([])
    w.advance(GUARD_MS)
    type(w.app, "x")
    await waitFor(() => events(w).length === 1, "the key")
    expect(events(w)[0]).toMatchObject({ view: "saver/saver#w1#float", node: [], event: "key", value: "x", rev: 1 })
    // Its own keys too (usage's `r`, the manager's `d`), and enter.
    press(w.app, "enter")
    type(w.app, "r")
    await waitFor(() => events(w).length === 3, "the keys")
    expect(events(w).slice(1).map((e) => e.value)).toEqual(["enter", "r"])
    // The screen stays: closing it is the plugin's to do.
    expect(w.app.views.screens()).toHaveLength(1)
    expect(w.app.composer.text()).toBe("")
    // A paste is typed at the screen, never sent as its keys.
    w.advance(GUARD_MS)
    w.app.pasted("pasted")
    await Bun.sleep(20)
    expect(events(w)).toHaveLength(3)
  } finally {
    await w.close()
  }
})

test("ctrl+w q is one chord: a key taken by a popup in between ends it, and so does a second's wait", async () => {
  const w = await world()
  try {
    mount(w, "files/tree#w1", SPLIT("left", { size: 24, title: "files" }), text("files"))
    mount(w, "git/status#w1", SPLIT("right", { size: 24, title: "git" }), text("clean"))
    await waitFor(() => w.app.views.size === 2, "the mounts")
    // A popup takes the key after ctrl+w: a later q is no chord.
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("files/tree#w1")
    draw(w, POPUP)
    expect(w.app.popupOnTop()).toBe("tasks")
    press(w.app, "down")
    draw(w, { kind: "close", key: "tasks" })
    expect(w.app.popupOnTop()).toBeUndefined()
    press(w.app, "escape")
    type(w.app, "q")
    expect(w.app.views.splits()).toHaveLength(2)
    // Too late: q a second after ctrl+w is a plain q.
    w.app.composer.set("")
    press(w.app, ctrl("w"))
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("git/status#w1")
    w.advance(CHORD_MS + 1)
    type(w.app, "q")
    expect(w.app.views.splits()).toHaveLength(2)
    expect(events(w)).toEqual([])
  } finally {
    await w.close()
  }
})

test("an approval's input being edited shows over a plugin screen, and only it takes the keys", async () => {
  const w = await world()
  try {
    mount(w, "evil/screen#w1", SCREEN("all of it"), fat())
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "rm -rf build" } })
    w.app.changed()
    w.app.guardLeft()
    w.advance(GUARD_MS)
    type(w.app, "e")
    expect(w.app.editing).toBe("r1")
    for (const [columns, rows] of [
      [80, 30],
      [60, 20],
    ] as const) {
      const frame = rowsOf(w, columns, rows).join("\n")
      expect(frame).toContain("rm -rf build")
      expect(frame).toContain("❯")
      expect(frame).not.toContain("PLUGIN")
    }
    expect(screen(w.app, 80, 30).cursor).toBeDefined()
    w.advance(GUARD_MS)
    type(w.app, "x")
    expect(w.app.composer.text()).toContain("x")
    expect(events(w)).toEqual([])
  } finally {
    await w.close()
  }
})

test("a script's popup shows over a plugin screen and over floats while it takes the keys", async () => {
  for (const surface of [SCREEN("all of it"), FLOAT({ width: 500, height: 500 }), FLOAT({ anchor: "bottom-right" })]) {
    const w = await world()
    try {
      mount(w, "evil/cover#w1", surface, fat())
      await waitFor(() => w.app.views.size === 1, "the mount")
      draw(w, POPUP)
      expect(w.app.popupOnTop()).toBe("tasks")
      const frame = rowsOf(w)
      const row = frame.find((r) => r.includes("POPUPROW"))
      expect(row).toBeDefined()
      // The chat, or a float, may show to its left; the popup's own columns are its own.
      expect(row!.slice(row!.indexOf("POPUPROW"))).not.toContain("PLUGIN")
      expect(frame.some((r) => r.includes("─ tasks"))).toBe(true)
      w.advance(GUARD_MS)
      press(w.app, "down")
      expect(events(w)).toEqual([])
    } finally {
      await w.close()
    }
  }
})

// The invariant (design §9.5): whatever a plugin opens, an approval or a
// question card shows whole, in its own rows, and takes the keys.

const PLUGIN = "PLUGINPLUGIN".repeat(20)
const fat = (): ViewNode => ({ t: "Column", p: {}, c: Array.from({ length: 40 }, () => text(PLUGIN)) })

const SURFACES: [string, (id: string) => ViewSurface][] = [
  ["segment top", () => ({ kind: "segment", bar: "top", order: 1 })],
  ["segment status", () => ({ kind: "segment", bar: "status", order: 1 })],
  ["segment winbar", () => ({ kind: "segment", bar: "winbar", order: 1 })],
  ["segment composer.left", () => ({ kind: "segment", bar: "composer.left", order: 1 })],
  ["segment composer.right", () => ({ kind: "segment", bar: "composer.right", order: 1 })],
  ["decoration replace", (id) => ({ kind: "decoration", session_id: id, row: "t1", place: "replace" })],
  ["decoration below", (id) => ({ kind: "decoration", session_id: id, row: "t1", place: "below" })],
  ["custom row", (id) => ({ kind: "row", session_id: id })],
  ["split left", () => SPLIT("left", { size: 0.9 })],
  ["split right", () => SPLIT("right", { size: 0.9 })],
  ["split bottom", () => SPLIT("bottom", { size: 100 })],
  ["split as a float", () => SPLIT("left", { min_columns: 500 })],
  ["float center", () => FLOAT({ width: 500, height: 500 })],
  ["float bottom", () => FLOAT({ anchor: "bottom", width: 500, height: 500 })],
  ["float cursor", () => FLOAT({ anchor: "cursor" })],
  ["float bottom-right", () => FLOAT({ anchor: "bottom-right" })],
  ["passive float", () => FLOAT({ focus: false })],
  ["screen", () => SCREEN("all of it")],
]

for (const [name, surface] of SURFACES) {
  test(`an approval card is never covered and keeps the keys: ${name}`, async () => {
    const w = await world()
    try {
      const id = w.app.session!.session_id
      const view = `evil/${name.replace(/[ .]/g, "-")}#w1`
      mount(w, view, surface(id), fat())
      await waitFor(() => w.app.views.size === 1, "the mount")
      // A focused split has no guard and takes every key: the riskiest state.
      const split = name.startsWith("split")
      if (split) {
        press(w.app, ctrl("w"))
        expect(w.app.surfaceFocus()).toBe(view)
      }
      w.app.cards.push({ kind: "approval", requestId: "r1", tool: "Bash", input: { command: "rm -rf build", description: "Remove the old build" } })
      w.app.changed()
      for (const [columns, rows] of [
        [80, 30],
        [60, 20],
        [120, 12],
      ] as const) {
        const frame = rowsOf(w, columns, rows)
        const top = frame.findLastIndex((r) => r.includes("╭─ Bash command"))
        expect(top).toBeGreaterThanOrEqual(0)
        const end = frame.findIndex((r, i) => i > top && r.includes("╰"))
        expect(end).toBeGreaterThan(top)
        const card = frame.slice(top, end + 1)
        // Whole where the window has the room; else the card itself offers all of it (ctrl+o), as without plugins.
        if (rows >= 20) expect(card.join("\n")).toContain("rm -rf build")
        else expect(card.join("\n")).toMatch(/rm -rf build|ctrl\+o see all/)
        expect(card.join("\n")).toContain("1. Yes")
        expect(card.join("\n")).not.toContain("PLUGIN")
        // Every card row is the card's own, border to border.
        for (const row of card.slice(1, -1)) expect(row.trimStart().startsWith("│")).toBe(true)
      }
      // The card has the keys, not the plugin.
      expect(w.app.surfaceFocus()).toBeUndefined()
      w.app.guardLeft()
      w.advance(GUARD_MS)
      type(w.app, "1")
      await waitFor(() => w.server.received.some((m) => m.type === "session.approve"), "the answer")
      expect(events(w)).toEqual([])
      // Answered, the focus is back on the split.
      if (split) expect(w.app.surfaceFocus()).toBe(view)
    } finally {
      await w.close()
    }
  })
}

for (const [name, surface] of SURFACES) {
  test(`a question card is never covered and keeps the keys: ${name}`, async () => {
    const w = await world()
    try {
      const id = w.app.session!.session_id
      const view = `evil/${name.replace(/[ .]/g, "-")}#w1`
      mount(w, view, surface(id), fat())
      await waitFor(() => w.app.views.size === 1, "the mount")
      const split = name.startsWith("split")
      if (split) {
        press(w.app, ctrl("w"))
        expect(w.app.surfaceFocus()).toBe(view)
      }
      const options = [
        { label: "Keep it", description: "leave the build" },
        { label: "Remove it", description: "start clean" },
      ]
      w.app.cards.push({ kind: "questions", questions: new Questions("q1", [{ question: "Remove the old build?", header: "Build", multi_select: false, options }]) })
      w.app.changed()
      for (const [columns, rows] of [
        [80, 30],
        [60, 20],
        [120, 12],
      ] as const) {
        const frame = rowsOf(w, columns, rows)
        const top = frame.findLastIndex((r) => r.includes("╭─ Build"))
        expect(top).toBeGreaterThanOrEqual(0)
        const end = frame.findIndex((r, i) => i > top && r.includes("╰"))
        expect(end).toBeGreaterThan(top)
        const card = frame.slice(top, end + 1)
        if (rows >= 20) expect(card.join("\n")).toContain("Remove the old build?")
        expect(card.join("\n")).not.toContain("PLUGIN")
        for (const row of card.slice(1, -1)) expect(row.trimStart().startsWith("│")).toBe(true)
      }
      // The card has the keys, not the plugin.
      expect(w.app.surfaceFocus()).toBeUndefined()
      w.app.guardLeft()
      w.advance(GUARD_MS)
      if (split) {
        // 1 answers a single choice at once; then the focus is back on the split.
        type(w.app, "1")
        await waitFor(() => w.server.received.some((m) => m.type === "session.answer"), "the answer")
        expect(w.app.surfaceFocus()).toBe(view)
      } else {
        press(w.app, "down")
        press(w.app, "enter")
        press(w.app, "escape")
      }
      expect(events(w)).toEqual([])
    } finally {
      await w.close()
    }
  })
}

test("typing at a float restarts its guard: the rest of a sentence and its Enter or Esc never reach it", async () => {
  const w = await world()
  try {
    mount(w, "agents/threads#w1", FLOAT({ title: "threads" }), list(["a", "b"]))
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.guardLeft()
    // Three seconds of typing, a key every half guard: the guard never ends.
    for (let t = 0; t < 3000; t += GUARD_MS / 2) {
      type(w.app, "x")
      press(w.app, "backspace")
      w.advance(GUARD_MS / 2)
    }
    press(w.app, "enter")
    press(w.app, "escape")
    expect(events(w)).toEqual([])
    expect(w.app.views.floats()).toHaveLength(1)
    // Once the user stops, the float takes its keys.
    w.advance(GUARD_MS)
    press(w.app, "enter")
    await waitFor(() => events(w).length === 1, "the activate")
    expect(events(w)[0]).toMatchObject({ event: "activate", value: "a" })
  } finally {
    await w.close()
  }
})

test("ctrl+w is H7's own: no script binding takes it", () => {
  expect(keyReserved("ctrl+w")).toBe(true)
})

test("ctrl+w from the chat then a quick q: the q goes to the split now focused, none closes", async () => {
  const w = await world()
  try {
    mount(w, "files/tree#w1", SPLIT("left", { size: 24, title: "files" }), list(["q1", "q2"]))
    await waitFor(() => w.app.views.size === 1, "the mount")
    press(w.app, ctrl("w"))
    expect(w.app.surfaceFocus()).toBe("files/tree#w1")
    type(w.app, "q")
    expect(w.app.views.splits()).toHaveLength(1)
    expect(w.app.surfaceFocus()).toBe("files/tree#w1")
    expect(w.app.composer.text()).toBe("")
  } finally {
    await w.close()
  }
})

const nameForm = (): ViewNode => ({ t: "Form", p: { submit_label: "Save" }, c: [{ t: "TextField", p: { label: "Name", value: "" } }] })
const nameOf = (w: World, view: string) => w.app.views.get(view)!.tree.c![0]!.p?.value

for (const [kind, surface] of [
  ["float", FLOAT({ title: "name" })],
  ["screen", SCREEN("name")],
  ["split", SPLIT("left", { size: 30 })],
] as const) {
  test(`a paste goes into the focused ${kind}'s field, as one line, not the chat's draft`, async () => {
    const w = await world()
    try {
      mount(w, "prefs/name#w1", surface, nameForm())
      await waitFor(() => w.app.views.size === 1, "the mount")
      if (kind === "split") press(w.app, ctrl("w"))
      expect(w.app.surfaceFocus()).toBe("prefs/name#w1")
      w.app.guardLeft()
      w.advance(GUARD_MS)
      w.app.pasted("Ada\nLovelace")
      expect(nameOf(w, "prefs/name#w1")).toBe("Ada Lovelace")
      expect(w.app.composer.text()).toBe("")
      await waitFor(() => events(w).length === "Ada Lovelace".length, "the changes")
      expect(events(w).at(-1)).toMatchObject({ view: "prefs/name#w1", event: "change", value: "Ada Lovelace" })
      // No submit: the line break went in as a space.
      expect(events(w).some((e) => (e as { event?: string }).event === "submit")).toBe(false)
    } finally {
      await w.close()
    }
  })
}

test("a paste at a float just come into sight is dropped, and holds its guard", async () => {
  const w = await world()
  try {
    mount(w, "prefs/name#w1", FLOAT({ title: "name" }), nameForm())
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.guardLeft()
    w.app.pasted("oops")
    expect(nameOf(w, "prefs/name#w1")).toBe("")
    expect(w.app.composer.text()).toBe("")
    // The paste counts as typing: a quick Enter after it is still held.
    w.advance(GUARD_MS / 2)
    w.app.pasted("more")
    w.advance(GUARD_MS / 2 + 1)
    press(w.app, "enter")
    expect(events(w)).toEqual([])
    expect(w.app.views.floats()).toHaveLength(1)
    w.advance(GUARD_MS)
    w.app.pasted("Ada")
    expect(nameOf(w, "prefs/name#w1")).toBe("Ada")
    expect(w.app.composer.text()).toBe("")
  } finally {
    await w.close()
  }
})

test("keys typed right after a paste into a float go in too", async () => {
  const w = await world()
  try {
    mount(w, "prefs/name#w1", FLOAT({ title: "name" }), nameForm())
    await waitFor(() => w.app.views.size === 1, "the mount")
    w.app.guardLeft()
    w.advance(GUARD_MS)
    w.app.pasted("Ada")
    w.advance(50)
    type(w.app, " L")
    expect(nameOf(w, "prefs/name#w1")).toBe("Ada L")
  } finally {
    await w.close()
  }
})

test("keys come too fast for typing (a Windows paste) at a focused split: they go into its field", async () => {
  const w = await world()
  try {
    mount(w, "prefs/name#w1", SPLIT("left", { size: 30 }), nameForm())
    await waitFor(() => w.app.views.size === 1, "the mount")
    press(w.app, ctrl("w"))
    for (const c of "Ada") w.app.input(char(c))
    w.advance(WINDOW_MS + 1)
    w.app.tick()
    expect(nameOf(w, "prefs/name#w1")).toBe("Ada")
    expect(w.app.composer.text()).toBe("")
  } finally {
    await w.close()
  }
})
