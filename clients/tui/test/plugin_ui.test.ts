// Plugin UI (spec 9.6) in the TUI: which event a key sends, where the
// focus goes, when a screen or a toast shows and goes, and the accents.
// Never how anything looks.

import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { UiEventReplySchema, UiEventRequestSchema } from "@h7/client/pb/h7/svc/plugin_pb"
import { AccentKind, UiComponent as C, UiNodeSchema, UiShow, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { char } from "../src/input/key"
import { GUARD_MS } from "../src/state/app"
import { IDLE_SCREEN_MS, TOAST_SHOW_MS } from "../src/state/plugin_ui"
import { changedUntil, press, type, waitFor } from "./helpers"
import { say, sdkWorld, T1 } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof sdkWorld>> | undefined
afterEach(() => {
  w?.close()
  w = undefined
})
type World = NonNullable<typeof w>

const PLUGIN = "h7://you/laptop/plugin/demo"
const M = `${PLUGIN}/ui/main`
const CATALOG = "h7://you/laptop/catalog/main"
const node = (n: MessageInitShape<typeof UiNodeSchema>) => toBinary(UiNodeSchema, create(UiNodeSchema, n))

/** A screen with one of each input, in this order of stops. */
const INPUTS = [
  node({ path: "", depth: 0, component: C.STACK }),
  node({ path: "0", depth: 1, component: C.TEXT, text: "not a stop" }),
  node({ path: "1", depth: 1, component: C.BUTTON, text: "Go", events: ["press"] }),
  node({ path: "2", depth: 1, component: C.TOGGLE, label: "Auto", on: true, events: ["toggle"] }),
  node({ path: "3", depth: 1, component: C.SELECT, label: "Target", items: [{ id: "a" }, { id: "b" }], selected: "a", events: ["select"] }),
  node({ path: "4", depth: 1, component: C.LIST, items: [{ id: "x" }, { id: "y" }], selected: "x", events: ["select", "press"] }),
  node({ path: "5", depth: 1, component: C.INPUT, label: "Note", events: ["change", "submit"] }),
  node({ path: "6", depth: 1, component: C.BUTTON, text: "No handler" }),
  node({ path: "7", depth: 1, component: C.FORM, options: ["demo.region", "other.x"], submit: "Save", events: ["submit"] }),
]

async function mount(world: World, address: string, slot: UiSlot, nodes: Uint8Array[], extra: Record<string, unknown> = {}) {
  world.gw.set(address, "Mount", "slot", slot)
  for (const [k, v] of Object.entries(extra)) world.gw.set(address, "Mount", k, v as never)
  world.gw.set(address, "Mount", "nodes", nodes)
  await changedUntil(world.app, () => world.app.uiMounts().some((m) => m.address === address && m.root !== undefined))
}

/** The events the demo plugin got, as `mount path kind value thread`; `handled` is what it answers. */
function events(world: World, handled = true): string[] {
  const got: string[] = []
  world.gw.handle("demo", "ui_event", (args) => {
    const r = fromBinary(UiEventRequestSchema, args)
    got.push(`${r.mount} ${r.path} ${r.kind} ${r.value} ${r.thread ?? ""}`.trim())
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled }))
  })
  return got
}

/** alt+l, past the guard, then enter on row `row` of the list. */
function openListed(world: World, row = 0) {
  press(world.app, char("l", { alt: true }))
  world.advance(GUARD_MS)
  for (let i = 0; i < row; i++) press(world.app, "down")
  press(world.app, "enter")
}

const focus = (world: World, address = M) => world.app.mountFocus(address).focus

test("a listed screen is in the alt+l list; enter opens it on its first input, esc goes back to the list", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS, { title: "Demo" })
  openListed(w)
  expect(w.app.browserMount()?.address).toBe(M)
  expect(focus(w)).toBe("1")
  press(w.app, "escape")
  expect(w.app.panelBrowser?.shown).toBeUndefined()
  expect(w.app.browserMount()).toBeUndefined()
})

test("tab and shift+tab move the focus over the inputs that answer events, round", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS)
  openListed(w)
  const seen = [focus(w)]
  for (let i = 0; i < 6; i++) {
    press(w.app, "tab")
    seen.push(focus(w))
  }
  expect(seen).toEqual(["1", "2", "3", "4", "5", "7", "7#submit"])
  press(w.app, "tab")
  expect(focus(w)).toBe("1")
  press(w.app, { name: "tab", shift: true })
  expect(focus(w)).toBe("7#submit")
})

test("each input sends its event to the mount's own plugin, about the thread shown", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS)
  const got = events(w)
  openListed(w)
  press(w.app, "enter") // button
  press(w.app, "tab")
  press(w.app, char(" ")) // toggle
  press(w.app, "tab")
  press(w.app, "right") // select
  press(w.app, "tab")
  press(w.app, "down") // list row
  press(w.app, "enter")
  press(w.app, "tab")
  type(w.app, "hi") // input
  press(w.app, "enter")
  press(w.app, "tab")
  press(w.app, "tab")
  press(w.app, "enter") // form submit
  await waitFor(() => got.length === 9, "the events")
  expect(got).toEqual([
    `main 1 press  ${T1}`,
    `main 2 toggle false ${T1}`,
    `main 3 select b ${T1}`,
    `main 4 select y ${T1}`,
    `main 4 press y ${T1}`,
    `main 5 change h ${T1}`,
    `main 5 change hi ${T1}`,
    `main 5 submit  ${T1}`,
    `main 7 submit  ${T1}`,
  ])
})

test("enter on a form opens the settings form with only the mount's own plugin's settings", async () => {
  w = await sdkWorld()
  w.gw.set(CATALOG, "Catalog", "settings", [
    toBinary(OptionSchema, create(OptionSchema, { id: "demo.region", label: "Region", kind: OptionKind.TEXT, enabled: true, source: "plugin:demo" })),
    toBinary(OptionSchema, create(OptionSchema, { id: "other.x", label: "X", kind: OptionKind.TEXT, enabled: true, source: "plugin:other" })),
  ])
  await mount(w, M, UiSlot.SCREEN, [node({ path: "", depth: 0, component: C.FORM, options: ["demo.region", "other.x"] })])
  await changedUntil(w.app, () => (w!.app.server.catalog?.settings().length ?? 0) === 2)
  openListed(w)
  press(w.app, "enter")
  expect(w.app.settings?.form.options.map((o) => o.id)).toEqual(["demo.region"])
})

test("an event the plugin did not take shows under the screen until the next key", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS)
  events(w, false)
  openListed(w)
  press(w.app, "enter")
  await changedUntil(w.app, () => w!.app.mountFocus(M).note !== undefined)
  expect(w.app.mountFocus(M).note?.error).toBe(true)
  press(w.app, "tab")
  expect(w.app.mountFocus(M).note).toBeUndefined()
})

test("when the focused input goes, the focus moves to the first input left", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS)
  openListed(w)
  press(w.app, "tab")
  expect(focus(w)).toBe("2")
  await mount(w, M, UiSlot.SCREEN, [node({ path: "", depth: 0, component: C.STACK }), node({ path: "0", depth: 1, component: C.BUTTON, text: "Only", events: ["press"] })])
  await changedUntil(w.app, () => w!.app.uiMounts()[0]?.root?.children.length === 1)
  press(w.app, "pagedown")
  expect(focus(w)).toBe("0")
})

test("a screen shown now opens over the chat at once; esc closes it and it stays closed", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS, { show: UiShow.NOW })
  expect(w.app.nowMount()?.address).toBe(M)
  const got = events(w)
  press(w.app, "enter")
  await waitFor(() => got.length === 1, "the press")
  press(w.app, "escape")
  expect(w.app.nowMount()).toBeUndefined()
  await mount(w, M, UiSlot.SCREEN, INPUTS, { show: UiShow.NOW, title: "again" })
  expect(w.app.nowMount()).toBeUndefined()
})

test("an idle screen shows once the person has been idle a while, and the next key only closes it", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, [node({ path: "", depth: 0, component: C.TEXT, text: "zzz" })], { show: UiShow.IDLE })
  press(w.app, char("a"))
  w.app.timers()
  w.advance(IDLE_SCREEN_MS - 1)
  w.app.timers()
  expect(w.app.idleMount()).toBeUndefined()
  w.advance(1)
  w.app.timers()
  expect(w.app.idleMount()?.address).toBe(M)
  press(w.app, char("b"))
  expect(w.app.idleMount()).toBeUndefined()
  expect(w.app.composer.text()).toBe("a")
})

test("an idle screen does not show while a turn runs", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, [node({ path: "", depth: 0, component: C.TEXT, text: "zzz" })], { show: UiShow.IDLE })
  w.gw.set(T1, "Thread", "status", "running", T1)
  await changedUntil(w.app, () => w!.app.session?.busy === true)
  w.advance(IDLE_SCREEN_MS * 2)
  w.app.timers()
  expect(w.app.idleMount()).toBeUndefined()
})

test("a toast shows for a few seconds from when it came, then goes", async () => {
  w = await sdkWorld()
  await mount(w, `${PLUGIN}/ui/t`, UiSlot.TOAST, [node({ path: "", depth: 0, component: C.TEXT, text: "saved" })])
  expect(w.app.toastsShown().map((t) => t.mount.id)).toEqual(["t"])
  w.advance(TOAST_SHOW_MS)
  expect(w.app.toastsShown()).toEqual([])
})

test("a decoration's entry seq finds the transcript item that entry made", async () => {
  w = await sdkWorld()
  say(w.gw, { kind: "user", text: "first" })
  say(w.gw, { kind: "text", text: "answer" })
  await waitFor(() => w!.app.transcript.items.length === 2, "the transcript")
  // The log's entries are 1 and 2: each finds its own item; a later seq the last one before it.
  expect([1, 2, 9].map((s) => w!.app.transcript.itemAtSeq(s))).toEqual([0, 1, 1])
  expect(w.app.transcript.itemAtSeq(0)).toBeUndefined()
})

test("a palette or words accent picked from the alt+l list applies, and picked again goes", async () => {
  w = await sdkWorld()
  const A = `${PLUGIN}/accent/dusk`
  w.gw.set(A, "Accent", "kind", AccentKind.PALETTE)
  w.gw.set(A, "Accent", "label", "Dusk")
  w.gw.set(A, "Accent", "colors", [{ tone: "accent", color: "#123456" }])
  const B = `${PLUGIN}/accent/calm`
  w.gw.set(B, "Accent", "kind", AccentKind.WORDS)
  w.gw.set(B, "Accent", "words", ["Musing"])
  await changedUntil(w.app, () => w!.app.pluginAccents().length === 2 && w!.app.pluginAccents()[0]!.words.length === 1)
  const before = w.app.palette.accent
  // The list: the words (calm) and then the palette (dusk), by id.
  openListed(w, 1)
  expect(w.app.palette.accent).toBe("#123456")
  press(w.app, "up")
  press(w.app, "enter")
  expect(w.app.thinkingWord(0)).toBe("Musing")
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.app.palette.accent).toBe(before)
})
