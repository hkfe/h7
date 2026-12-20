// What scripts draw: screens, popups, bound keys, idle and ticks, spinners.

import { afterEach, expect, test } from "bun:test"

import type { Script } from "../mock/server"
import type { Span, UiPiece } from "../src/protocol"
import { GUARD_MS } from "../src/state/app"
import { keyName, keyReserved } from "../src/state/keys"
import { ctrl } from "../src/input/key"
import { frame, frameText, screen } from "../src/ui/screen"
import { spinnerFrame } from "../src/ui/spinner"
import { type World, demo, press, type, waitFor, world } from "./helpers"

let w: World | undefined
afterEach(async () => {
  await w?.close()
  w = undefined
})

const s = (text: string, fg?: string, more: object = {}): Span => ({ text, style: { ...(fg ? { fg } : {}), ...more } })

const dash: UiPiece = {
  kind: "screen",
  key: "agents",
  lines: [[s(" h7.dev", "accent", { bold: true }), s("  agents")], [s("─".repeat(40), "hair")], [s("  1  "), s("⠋", "agent", { spin: true }), s(" running")]],
  hint: [s(" esc ", "t0", { bold: true }), s(" chat", "t3")],
  tick_ms: 1000,
}
const tasks: UiPiece = {
  kind: "popup",
  key: "tasks",
  title: "tasks",
  right: "1/3",
  footer: "↑↓ move · ctrl+t close",
  lines: [[s("   ✓ plan", "ok")], [s("▌", "accent"), s("  ○ build")], [s("   ○ ship")]],
  width: 30,
}
const script: Script = {
  ...demo,
  ui: [{ kind: "keys", bindings: [{ key: "ctrl+b", description: "agents" }, { key: "ctrl+t", description: "tasks" }, { key: "idle", description: "screensaver", after_ms: 300000 }] }],
  keys: {
    "ctrl+b": [dash],
    "ctrl+t": [tasks],
    "agents:esc": [{ kind: "close", key: "agents" }],
    "tasks:esc": [{ kind: "close", key: "tasks" }],
  },
}

const keysSent = (w: World) => w.server.keys.map((k) => (k.type === "ui.key" ? `${k.view ? `${k.view}:` : ""}${k.key}` : ""))

test("keys are named as scripts name them", () => {
  expect(keyName(ctrl("b"))).toBe("ctrl+b")
  expect(keyName({ name: "escape" })).toBe("esc")
  expect(keyName({ name: "tab", shift: true })).toBe("shift+tab")
  expect(keyName({ name: "char", char: "s" })).toBe("s")
  expect(keyName({ name: "up" })).toBe("up")
})

test("a bound key H7 does not use goes to the scripts; their screen takes the window and its keys", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "hi")
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the screen")
  // The draft is untouched; ctrl+b did not reach the composer.
  expect(w.app.composer.text()).toBe("hi")
  const sc = screen(w.app, 60, 10, 0)
  const rows = frameText(sc)
  expect(rows[0]).toBe(" h7.dev  agents")
  expect(rows[2]).toBe(`  1  ${spinnerFrame(0)} running`)
  expect(rows[9]).toBe(" esc  chat")
  expect(rows.slice(3, 9).every((r) => r === "")).toBe(true)
  expect(sc.cursor).toBeUndefined()
  expect(frame(sc)[2]![1]!.style?.fg).toBe("agent")
  // Its keys go to it, with the window's size.
  press(w.app, { name: "char", char: "s" })
  press(w.app, "escape")
  await waitFor(() => w!.app.screens.size === 0, "the screen to close")
  const sent = w.server.keys.filter((k) => k.type === "ui.key")
  expect(keysSent(w)).toEqual(["ctrl+b", "agents:s", "agents:esc"])
  expect(sent[1]).toMatchObject({ columns: 60, rows: 10, view: "agents" })
  expect(shown(w)[0]).toStartWith(" h7.dev")
})

test("a key H7 uses itself never goes to the scripts", async () => {
  w = await world({ ...script, ui: [{ kind: "keys", bindings: [{ key: "ctrl+r", description: "mine" }] }] })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("r"))
  await waitFor(() => w!.app.picker !== undefined, "the chat picker")
  expect(keysSent(w)).toEqual([])
})

test("a binding for a key the cards, lists or composer use (tab, shift+tab, esc, a character) never fires", async () => {
  const taken = ["tab", "shift+tab", "esc", "enter", "y", "1"].map((key) => ({ key, description: "mine" }))
  w = await world({ ...script, ui: [{ kind: "keys", bindings: taken }] })
  await waitFor(() => w!.app.bindings.length > 0 && w!.app.commands.length > 0, "the bindings and commands")
  type(w.app, "/mod")
  press(w.app, "tab")
  expect(w.app.composer.text()).toBe("/model ")
  type(w.app, "y1")
  press(w.app, { name: "tab", shift: true })
  await Bun.sleep(50)
  expect(keysSent(w)).toEqual([])
  expect(w.app.composer.text()).toBe("/model y1")
  for (const key of ["tab", "shift+tab", "esc", "enter", "up", "y", "1", "?"]) expect(keyReserved(key)).toBe(true)
  for (const key of ["ctrl+b", "f2", "alt+x", "shift+up"]) expect(keyReserved(key)).toBe(false)
})

test("a popup sits at the right over the bottom of the chat, the chat still showing to its left", async () => {
  w = await world(script)
  type(w.app, "hello")
  press(w.app, "enter")
  await waitFor(() => w!.turns() > 0, "the turn")
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("t"))
  await waitFor(() => w!.app.popups.size > 0, "the popup")
  const rows = shown(w, 60, 16)
  const top = rows.findIndex((r) => r.includes("┌─ tasks"))
  // 30 wide, two columns from the right edge.
  const pad = " ".repeat(28)
  expect(rows[top]).toBe(`${pad}┌─ tasks ────────────── 1/3 ─┐`)
  expect(rows.slice(top + 1, top + 5)).toEqual([
    `${pad}│${"   ✓ plan".padEnd(28)}│`,
    `${pad}│${"▌  ○ build".padEnd(28)}│`,
    `${pad}│${"   ○ ship".padEnd(28)}│`,
    `${pad}└─── ↑↓ move · ctrl+t close ─┘`,
  ])
  // Just over the working line and the composer.
  expect(rows[top + 5]).toMatch(/^ ✓ Worked for/)
  expect(rows[top + 6]).toMatch(/^┌─+┐$/)
  // The chat shows to its left.
  expect(rows.slice(0, top).join("\n")).toContain("hello")
  press(w.app, "down")
  press(w.app, "escape")
  await waitFor(() => w!.app.popups.size === 0, "the popup to close")
  expect(keysSent(w)).toEqual(["ctrl+t", "tasks:down", "tasks:esc"])
})

test("idle goes once after after_ms without input; a screen gets a tick every tick_ms", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  const t0 = w.app.now()
  w.app.timers(t0)
  expect(w.app.timers(t0 + 299000)).toBeLessThanOrEqual(1000)
  expect(keysSent(w)).toEqual([])
  w.app.timers(t0 + 300500)
  w.app.timers(t0 + 400000)
  await waitFor(() => keysSent(w!).length === 1, "idle")
  expect(keysSent(w)).toEqual(["idle"])
  // A key starts the wait again.
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the screen")
  const t1 = w.app.now()
  w.app.timers(t1)
  w.app.timers(t1 + 500)
  w.app.timers(t1 + 1000)
  w.app.timers(t1 + 2100)
  await waitFor(() => keysSent(w!).filter((k) => k === "agents:tick").length === 2, "two ticks")
  expect(keysSent(w).filter((k) => k === "idle")).toHaveLength(1)
})

// The idle key went to a thread shown only on the way, and the thread
// the move ended on never got it.
test("the idle key waits while a move is on its way", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  const app = w.app as unknown as { transit: number }
  const t0 = w.app.now()
  w.app.timers(t0)
  app.transit = 1
  w.app.timers(t0 + 400000)
  app.transit = 0
  w.app.timers(t0 + 400001)
  await Bun.sleep(20)
  expect(keysSent(w)).toEqual([])
  w.app.timers(t0 + 700500)
  await waitFor(() => keysSent(w!).length === 1, "idle")
  expect(keysSent(w)).toEqual(["idle"])
})

// The screensaver came up while the user read with the wheel or waited
// on a box, and covered the box.
test("the wheel counts as input for the idle key", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  const t0 = w.app.now()
  w.app.timers(t0)
  w.advance(200000)
  w.app.wheel("down")
  w.app.timers(t0 + 300500)
  expect(keysSent(w)).toEqual([])
  w.app.timers(t0 + 500500)
  await waitFor(() => keysSent(w!).length === 1, "idle")
  expect(keysSent(w)).toEqual(["idle"])
})

let madeUp = 1000
function serverSays(w: World, event: import("../src/protocol").Event) {
  const app = w.app as unknown as { event(m: { type: "event"; session_id: string; seq: number; event: unknown }): void }
  app.event({ type: "event", session_id: w.app.session!.session_id, seq: ++madeUp, event })
}

test("a box for the user closes the idle key's screen, and holds the idle key while it waits", async () => {
  w = await world({ ...script, keys: { ...script.keys, idle: [dash] } })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  const t0 = w.app.now()
  w.app.timers(t0)
  w.app.timers(t0 + 300500)
  await waitFor(() => w!.app.screens.size > 0, "the idle screen")
  serverSays(w, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls" } })
  expect(w.app.screens.size).toBe(0)
  expect(w.app.cards).toHaveLength(1)
  await waitFor(() => keysSent(w!).includes("agents:close"), "the close")
  // While the box waits, the idle key does not go again.
  w.app.timers(t0 + 300500)
  w.app.timers(t0 + 900000)
  expect(keysSent(w).filter((k) => k === "idle")).toHaveLength(1)
})

test("a status segment's spin span turns", async () => {
  w = await world({ ...script, keys: { "ctrl+b": [{ kind: "status", key: "z", text: "", spans: [s("⠋", "agent", { spin: true }), s(" 2 agents", "t2")] }] } })
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.segments.size > 0, "the segment")
  const at = (now: number) => frameText(screen(w!.app, 60, 12, now))[11]!
  expect(at(0)).toEndWith(`${spinnerFrame(0)} 2 agents`)
  expect(at(400)).toEndWith(`${spinnerFrame(400)} 2 agents`)
  expect(spinnerFrame(0)).not.toBe(spinnerFrame(400))
  // The frame clock comes back for the next spinner frame, 80 ms on (the home screen's light rests till 6000).
  screen(w.app, 60, 12, 3010)
  expect(w.app.animator.next).toBe(3040)
})

const shown = (w: World, columns = 60, rows = 16) => frameText(screen(w.app, columns, rows))

test("Ctrl+C closes a script's screen, even with chat text selected, and does not quit", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  const copied: string[] = []
  w.app.selection = { text: () => "selected", clear: () => {}, copy: (t) => (copied.push(t), true) }
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the screen")
  press(w.app, ctrl("c"))
  expect(w.app.screens.size).toBe(0)
  expect(w.app.quit).toBe(false)
  expect(copied).toEqual([])
})

// R2-1: Ctrl+C closed the popup in the window only; the script drew it
// again on the next change, and it took keys even where it did not show.
test("Ctrl+C on a popup tells its script, which then forgets it", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("t"))
  await waitFor(() => w!.app.popups.size > 0, "the popup")
  press(w.app, ctrl("c"))
  expect(w.app.popups.size).toBe(0)
  await waitFor(() => keysSent(w!).length === 2, "the close")
  expect(keysSent(w)).toEqual(["ctrl+t", "tasks:close"])
})

// P1: a popup hidden under a card took keys the moment the card was
// answered, so a reflex Enter went to it. Driven in the real order: the
// card waits, the popup opens under it, the card is answered.
test("a popup under a card takes no keys, and none for a second once it shows", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w!.app.cards.length > 0, "the approval")
  press(w.app, ctrl("t"))
  await waitFor(() => w!.app.popups.size > 0, "the popup")
  // The card takes the keys; the popup does not show.
  expect(w.app.pluginOnTop()).toBeUndefined()
  expect(shown(w).some((r) => r.includes("┌─ tasks"))).toBe(false)
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "y" })
  expect(w.app.cards).toEqual([])
  expect(w.app.pluginOnTop()).toBe("tasks")
  expect(shown(w).some((r) => r.includes("┌─ tasks"))).toBe(true)
  // A reflex Enter or typing right after does not reach it.
  press(w.app, "enter")
  type(w.app, "q")
  w.advance(GUARD_MS)
  type(w.app, "x")
  await waitFor(() => keysSent(w!).includes("tasks:x"), "the key")
  expect(keysSent(w).filter((k) => k.startsWith("tasks:"))).toEqual(["tasks:x"])
})

// G1: the guard ran while a screen hid the card, so it was over when the card showed.
test("a card hidden under a screen waits out its guard once the screen closes", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  type(w.app, "create a file")
  press(w.app, "enter")
  await waitFor(() => w!.app.cards.length > 0, "the approval")
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the screen")
  w.advance(5 * GUARD_MS)
  press(w.app, "escape")
  await waitFor(() => w!.app.screens.size === 0, "the screen to close")
  press(w.app, "enter")
  press(w.app, { name: "char", char: "y" })
  expect(w.app.cards).toHaveLength(1)
  w.advance(GUARD_MS)
  press(w.app, { name: "char", char: "y" })
  expect(w.app.cards).toEqual([])
})

// P4: Ctrl+C left the screen's tick behind, so a reopened screen ticked at once.
test("a screen closed with Ctrl+C and opened again starts its ticks afresh", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the screen")
  const t0 = w.app.now()
  w.app.timers(t0)
  press(w.app, ctrl("c"))
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the screen again")
  w.app.timers(t0 + 5000)
  await Bun.sleep(50)
  expect(keysSent(w)).toEqual(["ctrl+b", "agents:close", "ctrl+b"])
})

// X2: a popup left open over another chat acted for the chat it was opened on.
test("switching chats closes the popups of the chat left, and tells their scripts", async () => {
  w = await world(script)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  const left = w.app.session!.session_id
  press(w.app, ctrl("t"))
  await waitFor(() => w!.app.popups.size > 0, "the popup")
  await w.app.open("chat-1")
  expect(w.app.session!.session_id).not.toBe(left)
  expect(w.app.popups.size).toBe(0)
  await waitFor(() => keysSent(w!).includes("tasks:close"), "the close")
  const close = w.server.keys.find((k) => k.view === "tasks" && k.key === "close")
  expect(close?.session_id).toBe(left)
})

/** Hands the window a script's piece, as the server would. */
const draw = (w: World, piece: UiPiece) => (w.app as unknown as { ui(m: { type: "ui"; piece: UiPiece }): void }).ui({ type: "ui", piece })

test("a paste while a script's popup or screen is on top does not go into the composer", async () => {
  w = await world(script)
  type(w.app, "hi")
  draw(w, tasks)
  expect(w.app.popupOnTop()).toBe("tasks")
  w.app.pasted("pasted")
  expect(w.app.composer.text()).toBe("hi")
  draw(w, dash)
  w.app.pasted("pasted")
  expect(w.app.composer.text()).toBe("hi")
})

test("redrawing a popup keeps it under a newer one", async () => {
  w = await world(script)
  draw(w, tasks)
  draw(w, { ...tasks, key: "newer", title: "newer" })
  expect(w.app.popupOnTop()).toBe("newer")
  draw(w, { ...tasks, right: "2/3" })
  expect(w.app.popupOnTop()).toBe("newer")
  expect(w.app.popups.get("tasks")?.right).toBe("2/3")
  // A screen redrawn stays under a newer screen too.
  draw(w, dash)
  draw(w, { ...dash, key: "other" })
  draw(w, { ...dash, tick_ms: 500 })
  expect(w.app.pluginOnTop()).toBe("other")
})

const threads: UiPiece = {
  kind: "list",
  key: "threads",
  title: "threads",
  columns: [{ key: "name", min: 12, flex: true }],
  rows: [
    { id: "t:1", glyph: s("⠋"), cells: { name: [s("fix the crash")] } },
    { id: "h", heading: true, cells: { name: [s("other")] } },
    { id: "t:2", glyph: s("○"), cells: { name: [s("old refactor")] } },
  ],
  keys: [{ key: "enter", label: "open" }],
}
const listScript: Script = {
  ...demo,
  ui: [{ kind: "keys", bindings: [{ key: "ctrl+b", description: "threads" }, { key: "ctrl+t", description: "plan" }] }],
  keys: {
    "ctrl+b": [threads],
    "ctrl+t": [{ ...threads, key: "plan", title: "plan", placement: "popup", width: 30 }],
    "threads:enter": [{ kind: "close", key: "threads" }],
  },
}

test("a list takes the window; the arrows move its selection here, past headings; enter goes to the script with the row", async () => {
  w = await world(listScript)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("b"))
  await waitFor(() => w!.app.screens.size > 0, "the list")
  let rows = frameText(screen(w.app, 40, 8, 0))
  expect(rows[0]).toBe(" threads")
  expect(rows[2]).toStartWith("▌  ⠋ fix the crash")
  expect(rows[7]).toBe(" enter open")
  press(w.app, "down")
  rows = frameText(screen(w.app, 40, 8, 0))
  expect(rows[4]).toStartWith("▌  ○ old refactor")
  // Up and down never reached the script.
  expect(keysSent(w)).toEqual(["ctrl+b"])
  // A redraw keeps the selection.
  w.server.ui(threads)
  await Bun.sleep(20)
  expect(w.app.listOf("threads")?.selected).toBe("t:2")
  press(w.app, "enter")
  await waitFor(() => w!.app.screens.size === 0, "the list to close")
  const sent = w.server.keys.filter((k) => k.type === "ui.key")
  expect(sent[1]).toMatchObject({ view: "threads", key: "enter", row: "t:2" })
})

test("a list placed as a popup sits over the chat with its keys on the bottom edge", async () => {
  w = await world(listScript)
  await waitFor(() => w!.app.bindings.length > 0, "the bindings")
  press(w.app, ctrl("t"))
  await waitFor(() => w!.app.popups.size > 0, "the popup")
  const rows = frameText(screen(w.app, 60, 16, 0))
  const top = rows.findIndex((r) => r.includes("┌─ plan"))
  expect(top).toBeGreaterThan(0)
  expect(rows[top + 1]).toContain("│▌  ⠋ fix the crash")
  expect(rows[top + 4]).toMatch(/└─+ enter open ─┘$/)
})

const settings: UiPiece = {
  kind: "form",
  key: "settings:demo",
  title: "demo settings",
  rev: "r1",
  fields: [
    { id: "on", label: "Show the model", kind: { type: "toggle" }, value: true, default: true },
    { id: "every", label: "Every", kind: { type: "number", integer: true }, value: 4, default: 4 },
  ],
}

test("a form takes the window; edits stay here until ctrl+s sends the changed values", async () => {
  w = await world(demo)
  w.server.ui(settings)
  await waitFor(() => w!.app.screens.get("settings:demo")?.form !== undefined, "the form")
  let rows = frameText(screen(w.app, 72, 10, 0))
  expect(rows[0]).toBe(" demo settings")
  expect(rows[4]).toContain("Show the model")
  expect(rows[4]).toContain("on")
  expect(rows[9]).toContain("ctrl+s save")
  press(w.app, "enter")
  rows = frameText(screen(w.app, 72, 10, 0))
  expect(rows[4]).toContain("off")
  expect(rows[4]).toContain("changed")
  expect(w.server.received.filter((m) => m.type === "ui.form.reply")).toEqual([])
  press(w.app, ctrl("s"))
  await waitFor(() => w!.server.received.some((m) => m.type === "ui.form.reply"), "the save")
  const reply = w.server.received.find((m) => m.type === "ui.form.reply")
  expect(reply).toMatchObject({ ui_id: expect.any(String), rev: "r1", op: { kind: "save" }, values: { on: false } })
  // Ctrl+C closes it, and says so.
  press(w.app, ctrl("c"))
  expect(w.app.screens.size).toBe(0)
  await waitFor(() => w!.server.received.filter((m) => m.type === "ui.form.reply").length === 2, "the cancel")
  expect(w.server.received.filter((m) => m.type === "ui.form.reply")[1]).toMatchObject({ op: { kind: "cancel" } })
})
