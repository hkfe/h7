// The catalog wiring: the pickers, the `/` menu and the labels are drawn
// from what the server lists (PARITY-DESIGN: the server owns every list),
// and a key whose action the server did not list does nothing.

import { afterEach, expect, test } from "bun:test"

import { ctrl } from "../src/input/key"
import { demo, press, type, waitFor, type World, world } from "./helpers"

let w: World
afterEach(() => w?.close())

test("a pick sends catalog.select with the chosen value, and the labels follow the server's selection", async () => {
  w = await world()
  const thread = w.app.session!.session_id
  expect(w.app.selectedLabels()).toEqual({ model: "fable 5.2", mode: "default" })
  // The effort picker starts on the thread's value (the default, medium).
  w.app.runAction("ui.pick_effort")
  expect(w.app.picker?.kind).toBe("option")
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.app.picker).toBeUndefined()
  await waitFor(() => w.server.catalog.selects.length === 1, "the select")
  expect(w.server.catalog.selects[0]).toEqual({ thread, pick: { options: { effort: "high" } } })
  // A model: the provider and the model's id, its options left to the server.
  w.app.runAction("ui.pick_model")
  press(w.app, "down")
  press(w.app, "enter")
  await waitFor(() => w.server.catalog.selects.length === 2, "the model select")
  expect(w.server.catalog.selects[1]).toEqual({ thread, pick: { provider: "claude", model: "claude-sonnet-5", options: {} } })
  await waitFor(() => w.app.selectedLabels().model === "sonnet 5", "the model's label")
  // The mode, by the label the server gives it.
  w.app.runAction("ui.pick_mode")
  type(w.app, "plan")
  press(w.app, "enter")
  await waitFor(() => w.server.catalog.selects.length === 3, "the mode select")
  expect(w.server.catalog.selects[2]!.pick).toEqual({ options: { mode: "plan" } })
  await waitFor(() => w.app.selectedLabels().mode === "plan mode", "the mode's label")
})

test("the settings form saves a changed setting with catalog.set, and the server's next list drops the edit", async () => {
  w = await world()
  w.app.runAction("ui.open_settings")
  expect(w.app.settings?.form.options.map((o) => o.id)).toEqual(["theme"])
  press(w.app, "enter")
  press(w.app, "down")
  press(w.app, "enter")
  expect(w.app.settings!.form.changes()).toEqual([{ id: "theme", value: "light" }])
  press(w.app, ctrl("s"))
  await waitFor(() => w.server.catalog.sets.length === 1, "the save")
  expect(w.server.catalog.sets).toEqual([{ id: "theme", value: "light" }])
  await waitFor(() => w.app.settings!.form.changes().length === 0, "the edit dropped once the server holds it")
  press(w.app, "escape")
  expect(w.app.settings).toBeUndefined()
})

test("a server rewrite of the commands list redraws the menu in the server's order, keeping the highlighted row", async () => {
  w = await world()
  type(w.app, "/")
  const listed = w.app.commandList()
  const names = listed.map((c) => c.name)
  expect(w.app.menu()!.map((c) => c.name)).toEqual(names)
  press(w.app, "down")
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe(names[1]!)
  await w.written(() => w.server.catalog.writeCommands([...listed].reverse()))
  expect(w.app.menu()!.map((c) => c.name)).toEqual([...names].reverse())
  expect(w.app.menu()![w.app.menuSelected]!.name).toBe(names[1]!)
})

test("a key whose action the server did not list does nothing; a plain character is still text", async () => {
  w = await world({ ...demo, without: ["ui.v1"] })
  press(w.app, ctrl("r"))
  expect(w.app.picker).toBeUndefined()
  press(w.app, { name: "char", char: "?" })
  expect(w.app.composer.text()).toBe("")
  type(w.app, "hi")
  expect(w.app.composer.text()).toBe("hi")
  press(w.app, "enter")
  await Promise.resolve()
  expect(w.server.received.filter((m) => m.type === "session.send" || m.type === "command.run")).toEqual([])
  expect(w.app.composer.text()).toBe("hi")
})
