// What the user does in a plugin's UI on H7 0.6 goes to that plugin with
// `plugin.ui_event`, once, and what did not get there is said.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"
import { afterEach, beforeEach, expect, test } from "bun:test"
import { UiEventReplySchema, UiEventRequestSchema } from "@h7/client/pb/h7/svc/plugin_pb"
import { UiComponent as C, UiSlot } from "@h7/client/pb/h7/svc/plugins_pb"

import { mount, node, type Tree } from "../dev/plugin_demo"
import { waitFor } from "./helpers"
import { Clock, type Element, openSdkWindow } from "./page"
import { say, T1 } from "./sdk_fakes"

let w: Awaited<ReturnType<typeof openSdkWindow>>
let got: string[]
/** What the plugin answers. */
let handled: boolean

beforeEach(async () => {
  w = await openSdkWindow(new Clock(), ["one"], 1)
  got = []
  handled = true
  w.gw.handle("demo", "ui_event", (args) => {
    const { mount, path, kind, value, thread } = fromBinary(UiEventRequestSchema, args)
    got.push([mount, path, kind, value].join(" ").trim())
    expect(thread).toBe(T1)
    return toBinary(UiEventReplySchema, create(UiEventReplySchema, { handled }))
  })
})
afterEach(() => w.end())

/** Draws `tree` in a card at the end of the thread. */
const card = async (tree: Tree) => {
  const before = w.app.pluginUi.mounts()
  mount(w.gw, "main", { slot: UiSlot.CARD, title: "Demo", target: T1, tree })
  await waitFor(() => w.app.pluginUi.mounts() !== before && w.has(".ui-placed"), "the card")
  await Bun.sleep(5)
}
const sent = (count: number) => waitFor(() => got.length >= count, `${count} events, not ${got.join(", ")}`)
const items = [{ id: "a", label: "Alpha" }, { id: "b", label: "Beta" }, { id: "c", label: "Gamma" }]
/** The browser's `change`, as from a list or a tick. */
const change = (element: Element, more: object) => {
  Object.assign(element, more)
  element.handlers.get("change")!({ target: element, currentTarget: element } as never)
}

test("a button is pressed once, also with Enter held down, and says it was not taken", async () => {
  await card(node(C.STACK, {}, node(C.TEXT, { text: "x" }), node(C.BUTTON, { text: "Go", events: ["press"] })))
  w.get(".ui-button").focus()
  w.press("Enter")
  w.press("Enter", { repeat: true })
  await sent(1)
  await Bun.sleep(5)
  expect(got).toEqual(["main 1 press"])
  handled = false
  w.press("Enter")
  await waitFor(() => w.text(".ui-placed").includes("demo did not take that press"), "the note")
  // The next one starts anew.
  handled = true
  w.press("Enter")
  await waitFor(() => !w.text(".ui-placed").includes("did not take"), "the note gone")
})

test("a toggle and a choice show at once what was chosen, and as before when it was not taken", async () => {
  await card(node(C.STACK, {}, node(C.TOGGLE, { label: "Watch", events: ["toggle"] }), node(C.SELECT, { items, selected: "a", events: ["select"] })))
  handled = false
  change(w.get(".ui-toggle input"), { checked: true })
  await sent(1)
  await waitFor(() => w.text(".ui-placed").includes("did not take that toggle"), "the note")
  change(w.get("select"), { value: "2" })
  expect(w.get("select").value).toBe("2")
  await sent(2)
  await waitFor(() => w.get("select").value === "0", "the choice as it was")
  expect(got).toEqual(["main 0 toggle true", "main 1 select c"])
})

test("in a list the arrows select, Enter and a press open", async () => {
  await card(node(C.LIST, { items, selected: "a", events: ["select", "press"] }))
  w.get(".ui-list").focus()
  w.press("ArrowDown")
  w.press("Enter")
  await sent(2)
  expect(got).toEqual(["main  select b", "main  press b"])
  w.all(".ui-item")[2]!.click()
  await sent(4)
  expect(got.slice(2)).toEqual(["main  select c", "main  press c"])
})

test("tabs go to another by the arrows and a press", async () => {
  await card(node(C.TABS, { items: items.slice(0, 2), selected: "a", events: ["select"] }, node(C.TEXT, { text: "one" }), node(C.TEXT, { text: "two" })))
  expect(w.text('[role="tabpanel"]')).toBe("one")
  w.get('.ui-tab-row button[aria-selected="true"]').focus()
  w.press("ArrowRight")
  await sent(1)
  expect(got).toEqual(["main  select b"])
  // It is the plugin that shows the other.
  expect(w.text('[role="tabpanel"]')).toBe("one")
})

test("a field sends what is typed, keeps it while older values come back, and takes the plugin's own", async () => {
  const field = (text: string) => card(node(C.INPUT, { text, events: ["change", "submit"] }))
  await field("")
  const box = w.get(".ui-field input")
  box.focus()
  w.write("a")
  w.write("ab")
  w.write("abc")
  await sent(3)
  await field("ab")
  expect(w.get(".ui-field input")).toBe(box)
  expect(w.focused()).toBe(box)
  expect(box.value).toBe("abc")
  w.press("Enter", { isComposing: true })
  w.press("Enter")
  await sent(4)
  expect(got).toEqual(["main  change a", "main  change ab", "main  change abc", "main  submit"])
  // Sent, the plugin empties it.
  await field("")
  expect(box.value).toBe("")
})

test("a field without a handler takes nothing, and one that hears no change says nothing of it", async () => {
  await card(node(C.STACK, {}, node(C.INPUT, { label: "Read" }), node(C.INPUT, { label: "Write", events: ["change"] })))
  const [read, write] = w.all(".ui-field input")
  expect(read!.attributes.has("readonly")).toBe(true)
  handled = false
  write!.focus()
  w.write("hunter2")
  await sent(1)
  await Bun.sleep(5)
  expect(w.text(".ui-placed")).not.toContain("did not take")
  expect(w.text(".ui-placed")).not.toContain("hunter2")
})

test("what fails is said with the server's words", async () => {
  w.gw.handle("demo", "ui_event", () => {
    throw Object.assign(new Error("the plugin stopped"), { code: "h7/plugin_stopped" })
  })
  await card(node(C.BUTTON, { text: "Go", events: ["press"] }))
  w.get(".ui-button").click()
  await waitFor(() => w.has('.ui-placed [role="alert"]'), "the note")
  expect(w.text('.ui-placed [role="alert"]')).not.toBe("")
})

test("the keys in a plugin's card are its own: Esc gives them back and stops no turn", async () => {
  await card(node(C.INPUT, { events: ["change"] }))
  say(w.gw, { kind: "user", text: "go" } as never)
  w.get(".ui-field input").focus()
  w.press("Escape")
  await Bun.sleep(5)
  expect(w.calls).not.toContain("interrupt")
  expect(w.focused().matches("input")).toBe(false)
})

test("the list takes the keys to a card that has something to answer", async () => {
  await card(node(C.BUTTON, { text: "Go", events: ["press"] }))
  w.press("l", { ctrlKey: true })
  // The thread is not there while the list is: the card is drawn in its place.
  w.press("Enter")
  w.press("Enter")
  await sent(1)
  expect(got).toEqual(["main  press"])
})
