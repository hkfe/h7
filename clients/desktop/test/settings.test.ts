// The settings page on H7 0.6 (ui/settings.tsx, state/settings.ts): the
// window over the 0.6 adapter over the SDK's FakeGateway. What the core asks
// first and what it refuses is tested in src-tauri/src/wire/settings.rs.

import { afterEach, expect, test } from "bun:test"
import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"
import { H7Error } from "@h7/client"
import { OptionKind, OptionSchema } from "@h7/client/pb/h7/svc/catalog_pb"
import type { FakeGateway } from "@h7/client/testing"

import { waitFor } from "./helpers"
import { Clock, type Element, openSdkWindow } from "./page"
import { NODE } from "./sdk_fakes"

type Given = MessageInitShape<typeof OptionSchema>
const plugin = (name: string, more: Given): Given => ({ source: `plugin:${name}`, ...more })
const LIST: Given[] = [
  { id: "thinking.summary", label: "Thinking summary", kind: OptionKind.CHOICE, default: "visible", choices: ["visible", "off"].map((value) => ({ value, label: `the ${value}` })) },
  { id: "motion.reduced", label: "Reduced motion", kind: OptionKind.TOGGLE, default: "false" },
  plugin("approvals", { id: "deny", label: "Deny", kind: OptionKind.TEXT, list: true, value: "Bash(rm *)" }),
  plugin("dispatch", { id: "agent_mode", label: "Agent mode", kind: OptionKind.CHOICE, value: "default", default: "bypassPermissions", choices: ["bypassPermissions", "default"].map((value) => ({ value, label: value })) }),
  plugin("notifications", { id: "after", label: "Seconds", kind: OptionKind.NUMBER, value: "20", default: "15", help: "Whoever watches answers sooner." }),
  plugin("chat", { id: "token", label: "Token", kind: OptionKind.TEXT, secret: true }),
  plugin("chat", { id: "off", label: "Off", kind: OptionKind.TOGGLE, enabled: false, reason: "The plugin is not running." }),
]

let w: Awaited<ReturnType<typeof openSdkWindow>>
afterEach(() => w.end())

const list = (gw: FakeGateway, given: Given[]) => gw.set(`${NODE}/catalog/main`, "Catalog", "settings", given.map((o) => toBinary(OptionSchema, create(OptionSchema, { enabled: true, source: "builtin", ...o }))) as never)

async function open() {
  w = await openSdkWindow(new Clock(), ["one"], 1)
  list(w.gw, LIST)
  await waitFor(() => w.app.settings.list.length === LIST.length, "the settings")
  w.press(",", { ctrlKey: true })
}
const row = (label: string): Element => w.all(".setting").find((one) => one.querySelector("label")!.textContent === label)!
const control = (label: string) => row(label).querySelector("input, textarea, select")!
const button = (label: string, says: string) => row(label).querySelectorAll("button").find((one) => one.textContent === says)
const sent = () => w.calls.filter((call) => /^(set|secret) /.test(call))
const settled = () => Bun.sleep(5)
const change = (label: string, to: Record<string, unknown>) => {
  const box = Object.assign(control(label), to)
  ;(box as unknown as { handlers: Map<string, (e: unknown) => void> }).handlers.get("change")!({ currentTarget: box, target: box })
}

test("ctrl+, shows H7's settings and then each plugin's, in the server's words; Esc closes them", async () => {
  await open()
  expect(w.all(".settings h3").map((h) => h.textContent)).toEqual(["H7", "approvals", "dispatch", "notifications", "chat"])
  expect(w.all(".setting label").map((l) => l.textContent)).toEqual(LIST.map((one) => one.label!))
  expect(row("Seconds").textContent).toContain("Whoever watches answers sooner.")
  expect(row("Off").textContent).toContain("The plugin is not running.")
  expect(control("Off").attributes.has("disabled")).toBe(true)
  w.press("Escape")
  expect(w.has(".settings")).toBe(false)
})

test("a switch and a choice are saved at once, a number once Enter is pressed", async () => {
  await open()
  change("Reduced motion", { checked: true })
  change("Thinking summary", { value: "off" })
  control("Seconds").focus()
  w.write("7")
  expect(sent()).toEqual(["set motion.reduced true", "set thinking.summary off"])
  w.press("Enter")
  await settled()
  expect(sent().at(-1)).toBe("set after 7")
  // Until the server's list has it, and then what that has.
  expect(control("Seconds").value).toBe("7")
  list(w.gw, LIST.map((one) => (one.id === "after" ? { ...one, value: "8" } : one)))
  await waitFor(() => control("Seconds").value === "8", "the server's value")
  button("Seconds", "Use the default")!.click()
  await settled()
  expect(sent().at(-1)).toBe("set after ")
})

test("a list has an item a line, and what was typed outlives the page of settings", async () => {
  await open()
  control("Deny").focus()
  w.write("Bash(rm *)\n\n Write(a, b) ")
  // Enter makes a line here.
  w.press("Enter")
  expect(sent()).toEqual([])
  w.app.settings.watch.changed()
  w.press(",", { ctrlKey: true })
  expect(w.has(".settings")).toBe(false)
  w.press(",", { ctrlKey: true })
  expect(control("Deny").value).toBe("Bash(rm *)\n\n Write(a, b) ")
  button("Deny", "Save")!.click()
  await settled()
  expect(sent()).toEqual(["set deny Bash(rm *)\nWrite(a, b)"])
})

test("what the user declined or the server refused is said at its setting, and what was typed stays", async () => {
  await open()
  const answers = [new H7Error("h7/denied", "refused by the desktop app: declined in the system's dialog"), new H7Error("h7/catalog_bad_value", "after takes a number")]
  w.ports.set = async () => {
    throw answers.shift()!
  }
  change("Reduced motion", { checked: true })
  await settled()
  expect(row("Reduced motion").textContent).toContain("Not changed: you said no in the system's dialog.")
  expect((control("Reduced motion") as unknown as { checked: boolean }).checked).toBe(false)
  control("Seconds").focus()
  w.write("soon")
  w.press("Enter")
  await settled()
  expect(row("Seconds").textContent).toContain("after takes a number")
  expect(control("Seconds").value).toBe("soon")
  control("Seconds").focus()
  // The first Esc drops it, the next closes.
  w.press("Escape")
  expect(control("Seconds").value).toBe("20")
  expect(w.has(".settings")).toBe(true)
})

test("the mode without approvals is not offered, also not as a default to go back to", async () => {
  await open()
  const options = row("Agent mode").querySelectorAll("option")
  expect(options.map((one) => [one.textContent, one.attributes.has("disabled")])).toEqual([
    ["bypassPermissions (only in the terminal)", true],
    ["default", false],
  ])
  expect(button("Agent mode", "Use the default")).toBeUndefined()
})

test("a secret is sent once, and neither the page nor the state has it after", async () => {
  await open()
  let answer = () => {}
  w.ports.setSecret = (...given) => (w.calls.push(`secret ${given.join(" ")}`), new Promise<void>((resolve) => (answer = resolve)))
  expect(control("Token").attributes.get("type")).toBe("password")
  control("Token").focus()
  w.write("s3cret")
  w.press("Enter")
  // Gone from the box before the system's dialog is answered.
  expect(control("Token").value).toBe("")
  const { settings } = w.app
  const kept = () => JSON.stringify([settings, "drafts", "sent", "saids"].flatMap((name) => (typeof name === "string" ? [...((settings as never)[name] as Map<string, unknown>)] : [])))
  expect(kept()).not.toContain("s3cret")
  answer()
  await settled()
  expect(sent()).toEqual(["secret chat token s3cret"])
  expect(row("Token").textContent).toContain("Stored")
  expect(w.text(".settings") + kept()).not.toContain("s3cret")
  // Never by the way of the others.
  settings.type(settings.get("token")!, "s3cret")
  await settings.set(settings.get("token")!, "s3cret")
  expect(sent()).toHaveLength(1)
  expect(kept()).not.toContain("s3cret")
  button("Token", "Remove")!.click()
  expect(sent().at(-1)).toBe("secret chat token ")
  answer()
})
