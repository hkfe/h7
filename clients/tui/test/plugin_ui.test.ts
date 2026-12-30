// Plugin UI (spec 9.6) in the TUI: which event a key sends, where the
// focus goes, when a screen or a toast shows and goes, and the accents.
// Never how anything looks.

import { afterEach, expect, test } from "bun:test"

import { create, fromBinary, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { CommandSchema, OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { UiEventReplySchema, UiEventRequestSchema } from "@h7/client/pb/h7/svc/plugin_pb"
import { AccentKind, UiComponent as C, UiMotion, UiNodeSchema, UiShow, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { uiTree } from "@h7/client"

import { char } from "../src/input/key"
import { type AccentPicks, fileAccentStore } from "../src/state/accent_store"
import { GUARD_MS } from "../src/state/app"
import { IDLE_SCREEN_MS, MountFocus, TOAST_SHOW_MS } from "../src/state/plugin_ui"
import { mountScreen, sidebarRows, statusSegments } from "../src/ui/mounts"
import { drawUi } from "../src/ui/plugin_ui"
import { Animator, FALLBACK_MOTION } from "../src/view/motion"
import { FALLBACK } from "../src/view/palette"
import { plain } from "../src/view/text"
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
  expect(w.app.uiBrowser?.shown).toBeUndefined()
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

/** A sidebar mount with one button and one input. */
const SIDE = `${PLUGIN}/ui/side`
const SIDE_NODES = [
  node({ path: "", depth: 0, component: C.STACK }),
  node({ path: "0", depth: 1, component: C.BUTTON, text: "Go", events: ["press"] }),
  node({ path: "1", depth: 1, component: C.INPUT, label: "Note", events: ["submit"] }),
]

test("a sidebar mount with an input is in the alt+l list; enter gives it the keys and esc gives them back", async () => {
  w = await sdkWorld()
  await mount(w, SIDE, UiSlot.SIDEBAR, SIDE_NODES, { title: "Side" })
  const got = events(w)
  openListed(w)
  expect(w.app.uiBrowser).toBeUndefined()
  expect(w.app.inlineMount).toBe(SIDE)
  expect(focus(w, SIDE)).toBe("0")
  press(w.app, "enter")
  press(w.app, "tab")
  type(w.app, "x")
  press(w.app, "enter")
  await waitFor(() => got.length === 2, "the events")
  expect(got).toEqual([`side 0 press  ${T1}`, `side 1 submit  ${T1}`])
  // The input is the mount's: the composer got nothing.
  expect(w.app.composer.text()).toBe("")
  press(w.app, "escape")
  expect(w.app.inlineMount).toBeUndefined()
  type(w.app, "y")
  expect(w.app.composer.text()).toBe("y")
})

test("a mount outside a screen with no input, or on another thread, is not in the alt+l list", async () => {
  w = await sdkWorld()
  await mount(w, `${PLUGIN}/ui/plain`, UiSlot.SIDEBAR, [node({ path: "", depth: 0, component: C.TEXT, text: "hi" })])
  await mount(w, `${PLUGIN}/ui/card`, UiSlot.CARD, SIDE_NODES, { target: "h7://you/laptop/thread/other" })
  expect(w.app.inlineMounts()).toEqual([])
  await mount(w, `${PLUGIN}/ui/mine`, UiSlot.CARD, SIDE_NODES, { target: T1 })
  expect(w.app.inlineMounts().map((m) => m.id)).toEqual(["mine"])
})

test("a toast that has the keys stays past its time until it gives them back", async () => {
  w = await sdkWorld()
  const T = `${PLUGIN}/ui/t`
  await mount(w, T, UiSlot.TOAST, SIDE_NODES)
  openListed(w)
  expect(w.app.inlineMount).toBe(T)
  w.advance(TOAST_SHOW_MS * 2)
  expect(w.app.toastsShown().map((t) => t.mount.id)).toEqual(["t"])
  press(w.app, "escape")
  expect(w.app.toastsShown()).toEqual([])
})

test("an unmounted mount gives the keys back", async () => {
  w = await sdkWorld()
  await mount(w, SIDE, UiSlot.SIDEBAR, SIDE_NODES)
  openListed(w)
  expect(w.app.inlineMount).toBe(SIDE)
  w.gw.remove(SIDE, "Mount")
  await changedUntil(w.app, () => w!.app.uiMounts().length === 0)
  expect(w.app.inlineMount).toBeUndefined()
})

/** A palette accent `id` of the demo plugin. */
async function palette(world: World, id: string, color: string) {
  const A = `${PLUGIN}/accent/${id}`
  world.gw.set(A, "Accent", "kind", AccentKind.PALETTE)
  world.gw.set(A, "Accent", "label", id)
  world.gw.set(A, "Accent", "colors", [{ tone: "accent", color }])
  await changedUntil(world.app, () => world.app.pluginAccents().some((a) => a.id === id && a.colors.accent === color))
}

/** A store in memory, with what it saved. */
function memoryStore(start: AccentPicks = {}) {
  const saved: AccentPicks[] = []
  let now = start
  return {
    saved,
    load: () => now,
    save: (p: AccentPicks) => {
      now = p
      saved.push(p)
    },
  }
}

test("an accent picked is saved by its plugin and id, and picked again is saved as none", async () => {
  const store = memoryStore()
  w = await sdkWorld({ accentStore: store })
  await palette(w, "dusk", "#123456")
  openListed(w)
  press(w.app, "enter")
  expect(store.saved).toEqual([{ palette: "demo/dusk" }, {}])
})

test("a saved pick applies once its accent comes", async () => {
  w = await sdkWorld({ accentStore: memoryStore({ palette: "demo/dusk" }) })
  const before = w.app.palette.accent
  await palette(w, "other", "#654321")
  expect(w.app.palette.accent).toBe(before)
  await palette(w, "dusk", "#123456")
  expect(w.app.palette.accent).toBe("#123456")
})

test("the file store keeps picks across windows and reads a missing or broken file as none", () => {
  const dir = mkdtempSync(join(tmpdir(), "h7-accents-"))
  try {
    const path = join(dir, "tui", "accents.json")
    expect(fileAccentStore(path).load()).toEqual({})
    fileAccentStore(path).save({ palette: "themes/ember", words: "working/calm" })
    expect(fileAccentStore(path).load()).toEqual({ palette: "themes/ember", words: "working/calm" })
    writeFileSync(path, "{not json")
    expect(fileAccentStore(path).load()).toEqual({})
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

/** A screen whose one child is a scroll of `n` buttons. */
function scrolled(n: number) {
  return [
    node({ path: "", depth: 0, component: C.SCROLL }),
    ...Array.from({ length: n }, (_, i) => node({ path: String(i), depth: 1, component: C.BUTTON, text: `b${i}`, events: ["press"] })),
  ].map((b) => fromBinary(UiNodeSchema, b))
}

test("a scroll node shows at most its rows and keeps the focus in them", () => {
  const root = uiTree(scrolled(20))!
  const look = (focus: string) => ({ mount: { root } as never, focus, scrollRows: 4 })
  const drawn = drawUi(root, 30, look("17"))
  expect(drawn.lines.length).toBe(4)
  expect(drawn.stops.has("17")).toBe(true)
  expect(drawn.stops.has("0")).toBe(false)
})

test("page keys move the scroll the focus is in, and the focus is followed again once it moves", async () => {
  w = await sdkWorld()
  const nodes = scrolled(20).map((n) => toBinary(UiNodeSchema, n))
  await mount(w, M, UiSlot.SCREEN, nodes)
  openListed(w)
  const f: MountFocus = w.app.mountFocus(M)
  press(w.app, "pagedown")
  expect(f.scrolls.get("")).toBe(10)
  expect(f.top).toBe(0)
  expect(f.follow).toBe(false)
  press(w.app, "tab")
  expect(f.follow).toBe(true)
})

const notices = (world: World) => world.app.transcript.items.flatMap((i) => (i.kind === "notice" ? [i.text] : []))

test("a plugin UI component this window does not know shows one notice, however often it is drawn", async () => {
  w = await sdkWorld()
  const world = w
  const odd = [node({ path: "", depth: 0, component: 99 as C, fallback: "a gauge" })]
  await mount(world, M, UiSlot.SIDEBAR, odd)
  await changedUntil(world.app, () => notices(world).some((n) => n.includes("does not know")))
  world.app.uiMounts()
  await mount(world, M, UiSlot.SIDEBAR, odd, { title: "again" })
  expect(notices(world).filter((n) => n.includes("does not know"))).toEqual([`a plugin sent a UI component this window does not know (99) at ${M}: it shows the plugin's fallback`])
})

test("every motion preset moves on the frame clock, and holds still under reduced motion", () => {
  for (const motion of [UiMotion.SPIN, UiMotion.TWINKLE, UiMotion.PULSE, UiMotion.SWEEP]) {
    const root = uiTree([
      fromBinary(UiNodeSchema, node({ path: "", depth: 0, component: C.STACK })),
      fromBinary(UiNodeSchema, node({ path: "0", depth: 1, component: C.TEXT, text: "Indexing the workspace", motion })),
      fromBinary(UiNodeSchema, node({ path: "1", depth: 1, component: C.BADGE, text: "4 done", motion })),
    ])!
    const { lines } = drawUi(root, 40, { mount: { root } as never })
    for (const reduced of [false, true]) {
      const animator = new Animator()
      animator.begin(1000)
      animator.lines(lines, "screen", { ...FALLBACK_MOTION, reduced }, FALLBACK)
      expect([UiMotion[motion], reduced, animator.next !== undefined]).toEqual([UiMotion[motion], reduced, !reduced])
    }
  }
})

test("the motion.reduced setting holds the window's animations still, and turning it off lets them move", async () => {
  w = await sdkWorld()
  const reduced = (value?: string) =>
    toBinary(OptionSchema, create(OptionSchema, { id: "motion.reduced", label: "Reduced motion", kind: OptionKind.TOGGLE, enabled: true, default: "false", source: "builtin", ...(value ? { value } : {}) }))
  expect(w.app.motion.reduced).toBe(false)
  w.gw.set(CATALOG, "Catalog", "settings", [reduced("true")])
  await changedUntil(w.app, () => w!.app.motion.reduced)
  w.gw.set(CATALOG, "Catalog", "settings", [reduced()])
  await changedUntil(w.app, () => !w!.app.motion.reduced)
})

test("a text with no motion is still", () => {
  const root = uiTree([fromBinary(UiNodeSchema, node({ path: "", depth: 0, component: C.TEXT, text: "plain" }))])!
  const animator = new Animator()
  animator.begin(0)
  animator.lines(drawUi(root, 40, { mount: { root } as never }).lines, "screen", FALLBACK_MOTION, FALLBACK)
  expect(animator.next).toBeUndefined()
})

test("a mount whose draw failed shows why under its last good tree, and stops once it draws", async () => {
  w = await sdkWorld()
  const world = w
  const tree = [node({ path: "", depth: 0, component: C.TEXT, text: "last good" })]
  await mount(world, M, UiSlot.SIDEBAR, tree, { problem: "Motion is one of spin, pulse, sweep or twinkle" })
  const shown = () => sidebarRows(world.app, 60, 40).map(plain).join("\n")
  await changedUntil(world.app, () => shown().includes("could not draw"))
  expect(shown()).toContain("last good")
  expect(shown()).toContain("could not draw: Motion is one of spin")
  await mount(world, M, UiSlot.SIDEBAR, tree, { problem: "" })
  await changedUntil(world.app, () => !shown().includes("could not draw"))
})

test("a screen whose draw failed shows why", async () => {
  w = await sdkWorld()
  await mount(w, M, UiSlot.SCREEN, INPUTS, { problem: "boom" })
  const m = w.app.uiMounts().find((x) => x.address === M)!
  const { hint } = mountScreen(w.app, m, undefined, 80, 24, "back")
  expect(hint.map(plain).join("\n")).toContain("could not draw: boom")
})

test("a status mount with a target shows only while that thread is on screen", async () => {
  w = await sdkWorld()
  const world = w
  const badge = (text: string) => [node({ path: "", depth: 0, component: C.BADGE, text })]
  await mount(world, `${PLUGIN}/ui/any`, UiSlot.STATUS, badge("everywhere"))
  await mount(world, `${PLUGIN}/ui/here`, UiSlot.STATUS, badge("this thread"), { target: T1 })
  await mount(world, `${PLUGIN}/ui/there`, UiSlot.STATUS, badge("other thread"), { target: "h7://you/laptop/thread/2" })
  const shown = statusSegments(world.app).map((l) => plain(l).trim())
  expect(shown).toEqual(["everywhere", "this thread"])
})

// /manager ran, the server answered with no text, and nothing showed: the
// Plugins panel it fills opened only from the alt+l list.
test("a plugin command that shows no text opens that plugin's panel; another plugin's command opens none", async () => {
  w = await sdkWorld()
  const world = w
  const row = (name: string, source: string) => toBinary(CommandSchema, create(CommandSchema, { name, description: `the ${name} command`, source }))
  world.gw.set(CATALOG, "Catalog", "commands", [row("demo", "plugin:demo"), row("other", "plugin:other")])
  await changedUntil(world.app, () => world.app.commandList().some((c) => c.name === "demo"))
  const panel = `${PLUGIN}/ui/panel.plugins`
  await mount(world, panel, UiSlot.SCREEN, INPUTS, { title: "Plugins", show: UiShow.LISTED })
  // A plain mount of the plugin is not its panel.
  await mount(world, M, UiSlot.SCREEN, INPUTS, { title: "Demo", show: UiShow.LISTED })
  const run = (line: string) => {
    world.advance(GUARD_MS)
    type(world.app, line)
    press(world.app, "enter")
  }
  run("/other")
  await Bun.sleep(20)
  expect(world.app.uiBrowser).toBeUndefined()
  run("/demo")
  await waitFor(() => world.app.browserMount()?.address === panel, "the panel")
  expect(focus(world, panel)).toBe("1")
  press(world.app, "escape")
  expect(world.app.browserMount()).toBeUndefined()
})
