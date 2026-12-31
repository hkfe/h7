// The catalog wiring: the pickers, the `/` menu and the labels are drawn
// from what the server lists (PARITY-DESIGN: the server owns every list),
// and a key whose action the server did not list does nothing.

import { afterEach, expect, test } from "bun:test"

import type { ActionId } from "@h7/client"

import type { CatalogPick, Request, Server } from "../src/connection/port"
import { DEFAULT_KEYS } from "../src/input/actions"
import { char, ctrl, key, type Key } from "../src/input/key"
import { catalogWorld, changedUntil, demo, hasText, press, type, waitFor, type World } from "./helpers"

let w: World | undefined
afterEach(async () => {
  await w?.close()
  w = undefined
})

/** The key the TUI binds to `action` over the composer, as a key press (`alt+m`). */
function keyOf(action: ActionId): Key {
  const name = DEFAULT_KEYS.composer[action]?.[0]
  const m = name ? /^alt\+(.)$/.exec(name) : null
  if (!m) throw new Error(`no alt key for ${action}`)
  return char(m[1]!, { alt: true })
}


/** The type of every request the app sends from now on. */
function requests(world: World): string[] {
  const sent: string[] = []
  const request = world.client.request.bind(world.client)
  world.client.request = ((r: Request) => {
    sent.push(r.type)
    return request(r)
  }) as typeof world.client.request
  return sent
}

/** True when `actual` has every value `wanted` has (as toMatchObject checks). */
function holds(actual: unknown, wanted: object): boolean {
  const have = (actual ?? {}) as Record<string, unknown>
  return Object.entries(wanted).every(([k, v]) => (typeof v === "object" && v !== null ? holds(have[k], v) : have[k] === v))
}

/** A pick action, the keys that choose in its picker, what it sends, and the labels after. */
type PickRow = { action: ActionId; keys: string[]; pick: CatalogPick; label: object }

test.each<PickRow>([
  // The effort picker starts on the thread's value (the default, medium): down is high.
  { action: "actions.pick_effort", keys: ["down"], pick: { options: { effort: "high" } }, label: { options: { effort: "high", mode: "default" } } },
  // A model: the provider and the model's id, its options left to the server.
  { action: "actions.pick_model", keys: ["down"], pick: { provider: "claude", model: "claude-sonnet-5", options: {}, keepLogin: true }, label: { model: "sonnet 5" } },
  // The mode, found by the label the server gives it.
  { action: "actions.pick_mode", keys: ["p", "l", "a", "n"], pick: { options: { mode: "plan" } }, label: { options: { mode: "plan mode" } } },
])("the $action key opens its picker, a pick is catalog.select, and the labels follow the server's selection", async ({ action, keys, pick, label }) => {
  w = await catalogWorld()
  const thread = w.app.session!.session_id
  press(w.app, keyOf(action))
  expect(w.app.picker?.kind).toBe("option")
  for (const k of keys) press(w.app, k === "down" ? "down" : char(k))
  press(w.app, "enter")
  expect(w.app.picker).toBeUndefined()
  await w.until(() => holds(w!.app.selectionLabels(), label))
  expect(w.server.catalog.selects).toEqual([{ thread, pick }])
  expect(w.app.selectionLabels()).toMatchObject(label)
})

test("a pick the server refuses shows the server's reason", async () => {
  w = await catalogWorld()
  w.server.catalog.refuse.set("effort", "effort is fixed for this model")
  press(w.app, keyOf("actions.pick_effort"))
  press(w.app, "down")
  press(w.app, "enter")
  await changedUntil(w.app, () => hasText(w!.app, "effort is fixed for this model"))
  expect(w.app.selectionLabels().options).toMatchObject({ effort: "medium" })
})

test("the settings form saves a changed setting with catalog.set, and the server's next list drops the edit", async () => {
  w = await catalogWorld()
  press(w.app, keyOf("actions.open_settings"))
  expect(w.app.settings?.form.options.map((o) => o.id)).toEqual(["theme"])
  press(w.app, "enter")
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.app.settings!.form.changes()).toEqual([{ id: "theme", value: "light" }])
  press(w.app, ctrl("s"))
  // The server's new list holds the value: the form has no edit left.
  await w.until(() => w!.app.settings!.form.changes().length === 0)
  expect(w.server.catalog.sets).toEqual([{ id: "theme", value: "light" }])
  press(w.app, "escape")
  expect(w.app.settings).toBeUndefined()
})

test.each<{ name: string; close: Key }>([
  { name: "esc", close: key("escape") },
  { name: "ctrl+c", close: ctrl("c") },
])("$name with unsaved edits asks first, and a second $name closes the settings form", async ({ close }) => {
  w = await catalogWorld()
  press(w.app, keyOf("actions.open_settings"))
  press(w.app, "enter")
  press(w.app, "down")
  press(w.app, "enter")
  press(w.app, close)
  expect(w.app.settings?.form.changes()).toEqual([{ id: "theme", value: "light" }])
  press(w.app, close)
  expect(w.app.settings).toBeUndefined()
  expect(w.server.catalog.sets).toEqual([])
})

test("ctrl+c closes the settings form and does not stop the turn", async () => {
  w = await catalogWorld()
  const id = w.app.session!.session_id
  w.server.record(id, { busy: true })
  await changedUntil(w.app, () => w!.app.session?.busy === true)
  const sent = requests(w)
  press(w.app, keyOf("actions.open_settings"))
  press(w.app, ctrl("c"))
  expect(w.app.settings).toBeUndefined()
  expect(sent).toEqual([])
  expect(w.app.session?.busy).toBe(true)
})

test("a server rewrite of the commands list redraws the menu in the server's order, keeping the highlighted row", async () => {
  w = await catalogWorld()
  type(w.app, "/")
  const listed = w.app.commandList()
  const names = listed.map((c) => c.name)
  expect(w.app.menu()!.map((c) => c.name)).toEqual(names)
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe(names[1]!)
  await w.written(() => w!.server.catalog.writeCommands([...listed].reverse()))
  expect(w.app.menu()!.map((c) => c.name)).toEqual([...names].reverse())
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe(names[1]!)
})

/** A key whose action the server did not list, pressed over `draft`. */
type UnlistedRow = { name: string; key: Key; draft: string }

test.each<UnlistedRow>([
  { name: "ctrl+r (recent chats)", key: ctrl("r"), draft: "" },
  { name: "alt+m (pick model)", key: keyOf("actions.pick_model"), draft: "" },
  { name: "? (shortcuts)", key: char("?"), draft: "" },
  { name: "enter (send)", key: key("enter"), draft: "hi" },
])("$name does nothing when the server did not list its action", async ({ key: k, draft }) => {
  w = await catalogWorld({ ...demo, without: ["actions.v1"] })
  type(w.app, draft)
  const sent = requests(w)
  press(w.app, k)
  expect(w.app.picker).toBeUndefined()
  expect(w.app.composer.text()).toBe(draft)
  expect(sent.filter((t) => t === "session.send" || t === "command.run" || t === "chats.list")).toEqual([])
})

test("a plain character is still text when the server lists no actions", async () => {
  w = await catalogWorld({ ...demo, without: ["actions.v1"] })
  type(w.app, "hi")
  expect(w.app.composer.text()).toBe("hi")
})

test("an action piece naming an action the server did not list opens nothing", async () => {
  w = await catalogWorld({ ...demo, without: ["actions.v1"] })
  w.app.runAction("actions.pick_model")
  w.app.runAction("actions.open_settings")
  expect(w.app.picker).toBeUndefined()
  expect(w.app.settings).toBeUndefined()
})

test("the model picker shows the backends that are off under the models, each with how to turn it on", async () => {
  w = await catalogWorld()
  const off = { id: "codex", name: "Codex", enabled: false, experimental: true, why: "experimental: set enabled = true under [backends.codex] in config.toml" }
  const on = { id: "claude", name: "Claude Code", enabled: true }
  ;(w.client as Server).backends = async () => [on, off]
  w.app.runAction("actions.pick_model")
  await waitFor(() => w!.app.picker?.kind === "option" && w!.app.picker.off !== undefined, "the backends that are off")
  expect(w.app.picker?.kind === "option" ? w.app.picker.off : undefined).toEqual([off])
  // An effort picker lists no backends.
  press(w.app, key("escape"))
  w.app.runAction("actions.pick_effort")
  expect(w.app.picker?.kind === "option" ? w.app.picker.off : "none").toBeUndefined()
})
