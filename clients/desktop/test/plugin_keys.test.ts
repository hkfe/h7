// The keys plugins bind: src/state/plugin_keys.ts, and the window that hears
// them, over the SDK's FakeGateway. Which presses the core lets through is
// tested in src-tauri/src/wire/gate.rs.

import { afterEach, expect, test } from "bun:test"
import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { ActionMode, ActionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import { IntentKind, Outcome, ViewKind } from "@h7/client/pb/h7/svc/intents_pb"
import { KeyReplySchema, KeyRequestSchema } from "@h7/client/pb/h7/svc/plugin_pb"
import { UiComponent as C, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { mount, node } from "../dev/plugin_demo"
import { keyOf } from "../src/state/plugin_keys"
import { type Pressed, pluginKey } from "../src/ui/keys"
import { waitFor } from "./helpers"
import { Clock, openSdkWindow } from "./page"
import { NODE, T1 } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof openSdkWindow>>
afterEach(() => w?.end())

type Key = [id: string, keys: string[], more?: { mode?: ActionMode; source?: string }]

/** A window on a thread, whose plugins bind `keys`; `ran` has what they were asked. */
async function world(...keys: Key[]) {
  w = await openSdkWindow(new Clock(), ["one"], 1)
  const ran: string[] = []
  for (const plugin of ["demo", "other"]) {
    w.gw.handle(plugin, "key", (args) => {
      const { action, thread } = fromBinary(KeyRequestSchema, args)
      expect(thread).toBe(T1)
      ran.push(`${plugin} ${action}`)
      return toBinary(KeyReplySchema, create(KeyReplySchema, { ran: true }))
    })
  }
  const actions = keys.map(([id, keys, { mode = ActionMode.GLOBAL, source = `plugin:${id.split(".")[0]}` } = {}]) => toBinary(ActionSchema, create(ActionSchema, { id, keys, mode, source, label: id, doc: `does ${id}` })))
  w.gw.set(`${NODE}/catalog/main`, "Catalog", "actions", actions as never)
  await waitFor(() => w.app.pluginUi.actions().length === keys.filter(([, , more]) => more?.source !== "builtin").length, "the actions")
  return { ran, ranAll: (count: number) => waitFor(() => ran.length >= count, `${count} keys`) }
}
const box = () => w.get(".composer-text")
const settled = () => Bun.sleep(15)

test("keys have one name, however a plugin writes them", () => {
  expect(["Ctrl+G", "alt+ctrl+k", "S", "s", "ctrl+S", "Shift+F6", "Escape", "ctrl++", "+", "ctrl+plus", "pgdn", "?"].map(keyOf)).toEqual(["ctrl+g", "ctrl+alt+k", "shift+s", "s", "ctrl+s", "shift+f6", "esc", "ctrl++", "+", "ctrl++", "pagedown", "?"])
  expect(["<leader>g", "cmd+g", "", "ctrl+", "ctrl+nothing"].map(keyOf)).toEqual([undefined, undefined, undefined, undefined, undefined])
})

test("a press has the name a plugin gives it, on every system", () => {
  const press = (key: string, more: Partial<Pressed> = {}): Pressed => ({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, ...more })
  const name = (e: Pressed, mac = false, altGraph = false) => pluginKey(e, altGraph, mac)
  expect(name(press("g", { ctrlKey: true }))).toBe("ctrl+g")
  expect(name(press("G", { shiftKey: true }))).toBe("shift+g")
  expect(name(press("?", { shiftKey: true }))).toBe("?")
  expect(name(press("F6"))).toBe("f6")
  // A Mac types something else with option.
  expect(name(press("©", { altKey: true, code: "KeyG" }), true)).toBe("alt+g")
  expect(name(press("Dead", { altKey: true, code: "KeyU" }), true)).toBe("alt+u")
  // Not cmd, not AltGr, not a dead key, not an input method's, not ctrl alone.
  expect(name(press("g", { metaKey: true, ctrlKey: true }), true)).toBeUndefined()
  expect(name(press("€", { ctrlKey: true, altKey: true }), false, true)).toBeUndefined()
  expect([name(press("Dead")), name(press("g", { ctrlKey: true, isComposing: true })), name(press("Control", { ctrlKey: true }))]).toEqual([undefined, undefined, undefined])
})

test("a plugin's key runs once, also while a message is written, and does what the plugin answers", async () => {
  const { ran, ranAll } = await world(["demo.jump", ["ctrl+g"]])
  box().focus()
  expect(w.press("g", { ctrlKey: true, code: "KeyG" }).defaultPrevented).toBe(true)
  w.press("g", { ctrlKey: true, code: "KeyG", repeat: true })
  await ranAll(1)
  await settled()
  expect(ran).toEqual(["demo jump"])
  mount(w.gw, "status", { slot: UiSlot.SCREEN, title: "Status", tree: node(C.TEXT, { text: "all is well" }) })
  w.gw.handle("demo", "key", () => toBinary(KeyReplySchema, create(KeyReplySchema, { ran: true, reply: { outcome: Outcome.HANDLED, intents: [{ id: "plugin/1", kind: IntentKind.OPEN, view: { kind: ViewKind.MOUNT, plugin: "demo", mount: "status" } }] } })))
  w.press("g", { ctrlKey: true, code: "KeyG" })
  await waitFor(() => w.has(".ui-page") && w.text(".ui-page").includes("all is well"), "the panel")
})

test("the app's own keys, those that edit text, and another plugin's are never a plugin's", async () => {
  const { ran, ranAll } = await world(
    ["demo.a", ["ctrl+b", "ctrl+t", "ctrl+3", "s", "S", "space", "enter", "ctrl+c", "ctrl+z", "f1", "pgup", "<leader>g"]],
    ["demo.b", ["ctrl+g"]],
    ["other.c", ["Ctrl+G", "alt+k"]],
    ["demo.d", ["ctrl+u"], { mode: ActionMode.SURFACE }],
    ["actions.e", ["ctrl+e"], { source: "builtin" }],
  )
  box().focus()
  const typed = w.press("s")
  expect(typed.defaultPrevented).toBe(false)
  for (const key of ["u", "e", "z"]) w.press(key, { ctrlKey: true })
  w.press("g", { ctrlKey: true })
  w.press("k", { altKey: true, code: "KeyK" })
  await ranAll(2)
  await settled()
  expect(ran).toEqual(["demo b", "other c"])
  // ctrl+t is the app's: its tasks.
  w.press("t", { ctrlKey: true })
  expect(w.has(".panel")).toBe(true)
  // Under a panel no plugin's key runs.
  w.press("g", { ctrlKey: true })
  await settled()
  expect(ran).toHaveLength(2)
})

test("a chord waits for its next key, says which there are, and leaves no letter in the message", async () => {
  const { ran, ranAll } = await world(["demo.status", ["ctrl+g s"]], ["demo.tests", ["ctrl+g t"]])
  box().focus()
  w.press("g", { ctrlKey: true })
  expect(w.app.tells.now?.text).toBe("ctrl+g, then: s does demo.status, t does demo.tests")
  // Pressing shift on the way does not end it.
  w.press("Shift", { shiftKey: true })
  expect(w.press("t", { code: "KeyT" }).defaultPrevented).toBe(true)
  // Still held down: neither again nor as text.
  expect(w.press("t", { code: "KeyT", repeat: true }).defaultPrevented).toBe(true)
  await ranAll(1)
  expect(w.app.tells.now).toBeUndefined()
  expect(w.press("t", { code: "KeyT" }).defaultPrevented).toBe(false)
  // Another key ends it, and is no text; Esc ends it and nothing else.
  w.press("g", { ctrlKey: true })
  expect(w.press("x").defaultPrevented).toBe(true)
  expect(w.press("s").defaultPrevented).toBe(false)
  w.press("g", { ctrlKey: true })
  expect(w.press("Escape").defaultPrevented).toBe(true)
  expect(w.press("s").defaultPrevented).toBe(false)
  await settled()
  expect(ran).toEqual(["demo tests"])
  expect(w.calls).not.toContain("interrupt")
})

test("a key for the text box alone runs only there", async () => {
  const { ran, ranAll } = await world(["demo.fill", ["ctrl+g"], { mode: ActionMode.COMPOSER }])
  w.press("l", { ctrlKey: true })
  expect(w.press("g", { ctrlKey: true }).defaultPrevented).toBe(false)
  w.press("Escape")
  box().focus()
  w.press("g", { ctrlKey: true })
  await ranAll(1)
  await settled()
  expect(ran).toEqual(["demo fill"])
})

test("a key that fails says why, and the list of keys has the plugins' that work", async () => {
  await world(["demo.jump", ["ctrl+b", "ctrl+g"]], ["other.lost", ["ctrl+g"]])
  w.gw.handle("demo", "key", () => {
    throw Object.assign(new Error("the plugin stopped"), { code: "h7/plugin_stopped" })
  })
  w.press("g", { ctrlKey: true })
  await waitFor(() => w.app.tells.now?.level === "error", "why")
  w.press("F1")
  const said = w.text(".shortcuts")
  expect(said).toContain("does demo.jump plugin demo")
  expect(said).not.toContain("other.lost")
  // What the plugins bind may change while it is open.
  w.gw.set(`${NODE}/catalog/main`, "Catalog", "actions", [] as never)
  await waitFor(() => !w.text(".shortcuts").includes("demo.jump"), "the row gone")
})
