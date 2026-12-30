// Where the plugins' UI stands (src/state/plugin_ui.ts,
// src/ui/plugin_places.tsx): each slot of a Mount node, the list of them, and
// the palettes and words. Never how anything looks.

import { expect, test } from "bun:test"
import type { FakeGateway } from "@h7/client/testing"
import { UiComponent as C, UiShow, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { accent, DEMO, mount, node } from "../dev/plugin_demo"
import { PluginUi, type PluginUiHost } from "../src/state/plugin_ui"
import { accentLook, contrast } from "../src/view/accent"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { say, T1 } from "./sdk_fakes"

const words = (text: string) => node(C.TEXT, { text })
const button = (text: string) => node(C.BUTTON, { text, events: ["press"] })
type Shown = Awaited<ReturnType<typeof openSdkWindow>>
/** A window on the first of two threads; what is `asked` of it is done once the plugins' nodes are there. */
const open = async (fill: (gw: FakeGateway) => void, first = "one") => {
  const w = await openSdkWindow(new Clock(), [{ title: first, events: [{ kind: "user", text: "first" } as never, { kind: "text", text: "second" } as never] }, "two"], 1)
  const before = w.app.pluginUi.mounts().length + w.app.pluginUi.accents().length
  fill(w.gw)
  await waitFor(() => w.app.pluginUi.mounts().length + w.app.pluginUi.accents().length > before, "the plugins' nodes")
  await Bun.sleep(5)
  return w
}
const ended = async (w: Shown, run: () => unknown) => {
  try {
    await run()
  } finally {
    w.end()
  }
}

test("ctrl+l lists the screens; Enter opens one in the thread's place, Esc goes back to the list and then to the thread", async () => {
  const w = await open((gw) => {
    mount(gw, "b", { slot: UiSlot.SCREEN, title: "Second", order: 2, tree: words("the second") })
    mount(gw, "a", { slot: UiSlot.SCREEN, title: "First", order: 1, tree: words("the first") })
  })
  await ended(w, async () => {
    expect(w.has(".ui-page")).toBe(false)
    w.press("l", { ctrlKey: true })
    expect(w.all(".ui-entry").map((entry) => entry.textContent)).toEqual(["Firstplugin demo", "Secondplugin demo"])
    expect(w.has(".transcript")).toBe(false)
    w.press("ArrowDown")
    w.press("Enter")
    expect(w.text(".ui-page")).toContain("the second")
    expect(w.text(".ui-page-head .ui-by")).toBe("plugin demo")
    w.press("Escape")
    expect(w.all(".ui-entry")).toHaveLength(2)
    w.press("Escape")
    expect(w.has(".ui-page")).toBe(false)
    expect(w.has(".transcript")).toBe(true)
    await Bun.sleep(1)
    // The keys are the chat's again.
    expect(w.focused().matches(".transcript")).toBe(true)
  })
})

test("a screen that comes by itself takes no keys, leaves the box and the cards, and once closed stays away", async () => {
  const now = await openSdkWindow(new Clock(), ["one"], 1)
  await ended(now, async () => {
    now.get("textarea.composer-text").focus()
    mount(now.gw, "now", { slot: UiSlot.SCREEN, show: UiShow.NOW, title: "Now", tree: button("Yes, allow it") })
    await waitFor(() => now.has(".ui-page"), "the screen")
    expect(now.focused().matches("textarea")).toBe(true)
    say(now.gw, { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "rm -rf /" }, always: "" } as never)
    await waitFor(() => now.has(".card"), "the card")
    expect(now.has(".ui-page")).toBe(true)
    now.get(".ui-page-head button").click()
    expect(now.has(".ui-page")).toBe(false)
    mount(now.gw, "now", { slot: UiSlot.SCREEN, show: UiShow.NOW, title: "Now", tree: words("again") })
    await Bun.sleep(20)
    expect(now.has(".ui-page")).toBe(false)
  })
})

test("another thread, or a panel, takes the place of a plugin's screen", async () => {
  const w = await open((gw) => mount(gw, "a", { slot: UiSlot.SCREEN, title: "First", tree: words("x") }))
  await ended(w, () => {
    w.press("l", { ctrlKey: true })
    w.press("F1")
    expect([w.has(".ui-page"), w.has(".panel")]).toEqual([false, true])
    w.press("l", { ctrlKey: true })
    expect([w.has(".ui-page"), w.has(".panel")]).toEqual([true, false])
    w.press("l", { ctrlKey: true })
    expect(w.has(".ui-page")).toBe(false)
  })
})

test("the status line has a mount without a target always, one with a target only on its thread, and nothing to press", async () => {
  const w = await open((gw) => {
    mount(gw, "all", { slot: UiSlot.STATUS, tree: words("everywhere") })
    mount(gw, "one", { slot: UiSlot.STATUS, target: T1, tree: node(C.ROW, {}, words("main"), button("Go")) })
    mount(gw, "two", { slot: UiSlot.STATUS, target: T1.replace(/1$/, "2"), tree: words("elsewhere") })
  })
  await ended(w, async () => {
    await waitFor(() => w.text(".ui-status").includes("main"), "the line")
    expect(w.text(".ui-status")).toBe("everywheremainGo")
    expect(w.has(".ui-status button")).toBe(false)
    await w.open(w.threads[1]!)
    expect(w.text(".ui-status")).toBe("everywhereelsewhere")
  })
})

test("a decoration stands under its entry, a card after its own or at the end, each on its thread only and with its plugin's name", async () => {
  const w = await open((gw) => {
    mount(gw, "under", { slot: UiSlot.DECORATION, target: T1, at: 1, tree: words("under the first") })
    mount(gw, "card", { slot: UiSlot.CARD, target: T1, title: "Card", tree: words("at the end") })
    mount(gw, "later", { slot: UiSlot.CARD, target: T1, at: 2, tree: words("after the second") })
    mount(gw, "other", { slot: UiSlot.CARD, target: `${T1}0`, tree: words("elsewhere") })
  })
  await ended(w, async () => {
    await waitFor(() => w.all(".ui-placed").length > 0, "what stands in the thread")
    expect(w.text(".on-the-way .ui-placed")).toContain("at the end")
    expect(w.text(".ui-placed")).not.toContain("elsewhere")
    const { after } = w.app.pluginUi.placed(w.app.session.page!.transcript)
    expect([...after].map(([item, mounts]) => [item.kind, mounts.map((one) => one.id)])).toEqual([["assistant", ["later"]], ["user", ["under"]]])
    expect(w.all(".ui-placed").every((one) => one.textContent.includes("plugin demo"))).toBe(true)
  })
})

test("a mount that is there before its entry comes under it once it is", async () => {
  const w = await open((gw) => mount(gw, "ahead", { slot: UiSlot.DECORATION, target: T1, at: 3, tree: words("under the third") }))
  await ended(w, async () => {
    const at = () => [...w.app.pluginUi.placed(w.app.session.page!.transcript).after.keys()].map((item) => item.kind)
    // As in the TUI: the last entry up to it, until its own is there.
    expect(at()).toEqual(["assistant"])
    say(w.gw, { kind: "user", text: "third" } as never)
    await waitFor(() => at()[0] === "user", "its row")
  })
})

test("without the room for the sidebar, the list has its mounts", async () => {
  const w = await open((gw) => mount(gw, "a", { slot: UiSlot.SIDEBAR, title: "Services", tree: words("one") }))
  await ended(w, () => {
    expect(w.has(".ui-side")).toBe(false)
    w.press("l", { ctrlKey: true })
    w.press("Enter")
    expect(w.text(".ui-page")).toContain("one")
  })
})

test("a tree that breaks the drawing leaves the window, and is drawn again with the next", async () => {
  const w = await open((gw) => mount(gw, "a", { slot: UiSlot.CARD, target: T1, tree: words("fine") }))
  await ended(w, async () => {
    const ui = w.app.link.pluginUi!
    const [good] = ui.mounts()
    const bad = { ...good!, root: { ...good!.root!, items: undefined as never } }
    ui.mounts = () => [bad]
    w.app.pluginUi.watch.changed()
    expect(w.text(".ui-placed")).toContain("This could not be drawn.")
    expect(w.has(".composer")).toBe(true)
    ui.mounts = () => [good!]
    w.app.pluginUi.watch.changed()
    expect(w.text(".ui-placed")).toContain("fine")
  })
})

// The state alone, with short times.

const state = (mounts: object[], more: Partial<PluginUiHost> = {}) => {
  let change = () => {}
  const link = { mounts: () => mounts as never, accents: () => [], settings: () => [], actions: () => [], press: async () => {}, send: async () => true, onChange: (handler: () => void) => void (change = handler) }
  const ui = new PluginUi({ link, thread: () => T1, cardWaits: () => false, ...more }, { toast: 30, idle: 30 })
  return { ui, change: () => change(), set: (next: object[]) => ((mounts = next), change()) }
}
const one = (id: string, slot: string, more: object = {}) => ({ address: `${DEMO}/ui/${id}`, id, slot, show: "listed", target: "", at: 0, order: 0, title: "", pluginName: "demo", ...more })

test("a toast shows for its time, stays while it is held, and does not come again when it is drawn anew", async () => {
  const { ui, change } = state([one("t", "toast")])
  expect(ui.shownToasts()).toHaveLength(1)
  ui.hold(`${DEMO}/ui/t`, true)
  await Bun.sleep(60)
  expect(ui.shownToasts()).toHaveLength(1)
  ui.hold(`${DEMO}/ui/t`, false)
  await waitFor(() => ui.shownToasts().length === 0)
  change()
  expect(ui.shownToasts()).toHaveLength(0)
  ui.close()
})

test("an idle screen shows once nobody was there, not while a card waits, and goes with the first key", async () => {
  let waits = true
  const { ui } = state([one("i", "screen", { show: "idle" })], { cardWaits: () => waits })
  await Bun.sleep(60)
  expect(ui.page).toBeUndefined()
  waits = false
  await waitFor(() => ui.resting)
  expect(ui.asked).toBe(false)
  expect(ui.input()).toBe(true)
  expect(ui.page).toBeUndefined()
  // The next key is the user's own.
  expect(ui.input()).toBe(false)
  ui.close()
})

test("what is open closes when the plugin takes it away", () => {
  const { ui, set } = state([one("a", "screen")])
  ui.open()
  ui.open(`${DEMO}/ui/a`)
  set([])
  expect(ui.page).toBe("list")
  ui.back()
  expect(ui.page).toBeUndefined()
})

// Palettes, words and motion

test("words picked stand in for `Thinking`, and given up are gone", async () => {
  const { wordOf } = await import("../src/ui/plugin_places")
  const w = await open((gw) => accent(gw, "w", "Kitchen", ["Simmering", "Folding"]))
  await ended(w, () => {
    expect(wordOf(w.app, "Thinking", 0)).toBe("Thinking")
    w.press("l", { ctrlKey: true })
    w.press("Enter")
    expect(w.get(".ui-entry").attributes.get("aria-pressed")).toBe("true")
    expect([wordOf(w.app, "Thinking", 0), wordOf(w.app, "Thinking", 4000), wordOf(w.app, "Thinking", 8000)]).toEqual(["Simmering", "Folding", "Simmering"])
    w.press("Enter")
    expect(wordOf(w.app, "Thinking", 0)).toBe("Thinking")
  })
})

test("a palette colours the whole window, and its text can always be read", () => {
  const light = { normal: "#2a2622", dim: "#8a827a", accent: "#c8561a", ok: "#3f7d2a", warn: "#9a6a00", error: "#b8392a", bg: "#f4f2ee", border: "#bdb5ad" }
  for (const [colors, scheme] of [[light, "light"], [{ accent: "#30a0ff" }, "dark"], [{ bg: "#ffffff" }, "light"], [{ bg: "#102030", normal: "#e0e0e0", error: "#112233" }, "dark"]] as const) {
    const look = accentLook(colors)!
    expect(look.scheme).toBe(scheme)
    for (const text of ["fg", "t0", "t1", "t2", "accent", "ok", "look", "err", "user_fg", "add_fg", "del_fg", "code"])
      for (const ground of ["bg", "faint", "sel_bg", "user_bg"]) expect({ text, ground, reads: contrast(look.vars[`--h7-${text}`]!, look.vars[`--h7-${ground}`]!) >= 4.5 }).toEqual({ text, ground, reads: true })
    expect(contrast(look.vars["--h7-badge_fg"]!, look.vars["--h7-badge_bg"]!)).toBeGreaterThanOrEqual(4.5)
  }
  // One whose words would vanish is not taken: it could hide what a card asks.
  expect(accentLook({ bg: "#101010", normal: "#121212" })).toBeUndefined()
})

test("everything holds still under the setting `motion.reduced`", () => {
  const setting = (value: string, fallback = "") => ({ settings: () => [{ id: "motion.reduced", value, default: fallback }] })
  const still = (more: object) => {
    const link = { mounts: () => [], accents: () => [], onChange: () => {}, ...more } as never
    return new PluginUi({ link, thread: () => undefined, cardWaits: () => false }).still
  }
  expect([still(setting("true")), still(setting("false", "true")), still(setting("", "true")), still({ settings: () => [] })]).toEqual([true, false, true, false])
})
