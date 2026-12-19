// The form piece: each field kind shown as words, edited here, the keys,
// the unsaved-close guard, secrets never shown, and what a redraw keeps.

import { expect, test } from "bun:test"

import type { FormField } from "../src/protocol"
import { type FormPiece, type FormView, adoptForm, formKey, formPaste, joinItems, parseText, shown, splitItems } from "../src/state/form"
import { formScreen } from "../src/ui/form"
import { plain } from "../src/view/text"

const field = (id: string, kind: FormField["kind"], value: unknown, more: Partial<FormField> = {}): FormField => ({
  id,
  label: id,
  kind,
  value,
  default: null,
  ...more,
})

const piece = (fields: FormField[], more: Partial<FormPiece> = {}): FormPiece => ({
  kind: "form",
  key: "settings:demo",
  title: "demo settings",
  fields,
  rev: "r1",
  ...more,
})

const fields: FormField[] = [
  field("on", { type: "toggle" }, true, { label: "Show the model", default: true }),
  field("every", { type: "number", min: 0, max: 600, integer: true }, 4, { help: "Seconds between words." }),
  field("id", { type: "text", pattern: "[0-9]{0,20}" }, null, { optional: true, label: "Discord application id" }),
  field("summary", { type: "choice", options: [{ value: "off", label: "Off" }, { value: "words", label: "Words" }] }, "off"),
  field("words", { type: "text_list" }, ["one", "two"]),
  field("token", { type: "text" }, { set: true }, { secret: true }),
  field("deep", { type: "toggle" }, false, { advanced: true, group: "more" }),
]

const view = (): FormView => adoptForm(undefined, piece(fields), "u1")
const text = (v: FormView, columns = 80, rows = 24) => formScreen(v, columns, rows).lines.map(plain)

test("each kind is shown as words, and a secret never as its value", () => {
  expect(shown(fields[0]!, true)).toBe("on")
  expect(shown(fields[0]!, false)).toBe("off")
  expect(shown(fields[2]!, null)).toBe("unset")
  expect(shown(fields[3]!, "words")).toBe("Words")
  expect(shown(fields[4]!, ["one", "two"])).toBe("one, two")
  expect(shown(fields[5]!, { set: true })).toBe("set (in secrets.toml)")
  expect(shown(fields[5]!, { set: false })).toBe("not set")
  const all = text(view()).join("\n")
  expect(all).toContain("Show the model")
  expect(all).toContain("unset")
  expect(all).not.toContain("deep")
})

test("the arrows move, enter flips a toggle and a choice steps", () => {
  const v = view()
  expect(v.selected).toBe("on")
  formKey(v, "enter")
  expect(v.edits.get("on")).toBe(false)
  // Back to what the server has: no edit.
  formKey(v, "space")
  expect(v.edits.has("on")).toBe(false)
  formKey(v, "down")
  formKey(v, "down")
  formKey(v, "down")
  expect(v.selected).toBe("summary")
  formKey(v, "right")
  expect(v.edits.get("summary")).toBe("words")
  formKey(v, "right")
  expect(v.edits.has("summary")).toBe(false)
})

test("text is edited in a box, checked, then kept or dropped", () => {
  const v = view()
  formKey(v, "down")
  formKey(v, "enter")
  expect(v.editing).toEqual({ id: "every", text: "4", start: "4" })
  expect(text(v).join("\n")).toContain("edit")
  formKey(v, "backspace")
  for (const c of "x") formKey(v, c, c)
  formKey(v, "enter")
  expect(v.hint).toBe("not a number")
  expect(v.editing).toBeDefined()
  formKey(v, "backspace")
  for (const c of "700") formKey(v, c, c)
  formKey(v, "enter")
  expect(v.hint).toBe("at most 600")
  for (let i = 0; i < 3; i++) formKey(v, "backspace")
  for (const c of "12") formKey(v, c, c)
  formKey(v, "enter")
  expect(v.editing).toBeUndefined()
  expect(v.edits.get("every")).toBe(12)
  // Esc while editing drops only that edit.
  formKey(v, "enter")
  formKey(v, "9", "9")
  formKey(v, "esc")
  expect(v.edits.get("every")).toBe(12)
})

test("an optional field left empty is unset, and a list is split on commas", () => {
  expect(parseText(fields[2]!, "")).toEqual({ value: null })
  expect(parseText(fields[2]!, "12a")).toEqual({ error: "does not match [0-9]{0,20}" })
  expect(parseText(fields[4]!, " a , b,,c ")).toEqual({ value: ["a", "b", "c"] })
  expect(parseText(fields[4]!, "")).toEqual({ value: [] })
})

test("ctrl+s sends the changed values only; r resets one field", () => {
  const v = view()
  expect(formKey(v, "ctrl+s")).toEqual({ kind: "none" })
  expect(v.hint).toBe("nothing changed")
  formKey(v, "enter")
  expect(formKey(v, "ctrl+s")).toEqual({ kind: "reply", op: { kind: "save" }, values: { on: false } })
  expect(formKey(v, "r")).toEqual({ kind: "reply", op: { kind: "reset", field: "on" } })
  expect(v.edits.size).toBe(0)
})

test("esc with unsaved edits asks first", () => {
  const v = view()
  expect(formKey(v, "esc")).toEqual({ kind: "close" })
  formKey(v, "enter")
  expect(formKey(v, "esc")).toEqual({ kind: "none" })
  expect(text(v).join("\n")).toContain("esc again to discard")
  expect(formKey(v, "esc")).toEqual({ kind: "close" })
})

test("a secret cannot be edited here", () => {
  const v = view()
  for (let i = 0; i < 5; i++) formKey(v, "down")
  expect(v.selected).toBe("token")
  formKey(v, "enter")
  expect(v.editing).toBeUndefined()
  expect(v.hint).toBe("a secret is set in secrets.toml")
  expect(formKey(v, "r")).toEqual({ kind: "none" })
})

test("a shows the advanced fields, under their group", () => {
  const v = view()
  formKey(v, "a")
  const all = text(v).join("\n")
  expect(all).toContain("more")
  expect(all).toContain("deep")
  expect(all).toContain("advanced")
})

test("a redraw keeps the selection and the edits the server does not hold", () => {
  const v = view()
  formKey(v, "enter") // on -> false
  formKey(v, "down")
  formKey(v, "enter")
  formKey(v, "backspace")
  for (const c of "9") formKey(v, c, c)
  formKey(v, "enter") // every -> 9
  // The server saved `on` but refused `every`.
  const next = piece(
    fields.map((f) => (f.id === "on" ? { ...f, value: false } : f.id === "every" ? { ...f, error: "too slow" } : f)),
    { rev: "r2" },
  )
  const again = adoptForm(v, next, "u2")
  expect(again.uiId).toBe("u2")
  expect(again.selected).toBe("every")
  expect([...again.edits]).toEqual([["every", 9]])
  const all = text(again).join("\n")
  expect(all).toContain("error: too slow")
  expect(all).toContain("1 value was not saved")
})

test("the note shows when nothing is pending", () => {
  const v = adoptForm(undefined, piece(fields, { note: "saved" }), "u1")
  expect(text(v)[2]).toBe(" saved")
})

test("a long form keeps the selected field in sight", () => {
  const many = Array.from({ length: 40 }, (_, i) => field(`f${i}`, { type: "toggle" }, false))
  const v = adoptForm(undefined, piece(many), "u1")
  for (let i = 0; i < 30; i++) formKey(v, "down")
  const lines = text(v, 60, 12)
  expect(lines.length).toBeLessThanOrEqual(10)
  expect(lines.some((l) => l.includes("f30"))).toBe(true)
})

test("a form that changed elsewhere drops what was typed here and says so", () => {
  const v = view()
  formKey(v, "enter")
  const again = adoptForm(v, piece(fields, { rev: "r2", note: "h7/stale_form: config.toml changed elsewhere; reloaded, nothing saved" }), "u1")
  expect(again.edits.size).toBe(0)
  expect(text(again).join("\n")).toContain("changed elsewhere")
})

test("a redraw keeps the text being typed, but not in a field now secret", () => {
  const v = view()
  formKey(v, "down")
  formKey(v, "enter")
  formKey(v, "7", "7")
  const again = adoptForm(v, piece(fields, { note: "saved" }), "u1")
  expect(again.editing).toEqual({ id: "every", text: "47", start: "4" })
  const secret = fields.map((f) => (f.id === "every" ? { ...f, secret: true } : f))
  const locked = adoptForm(v, piece(secret), "u1")
  expect(locked.editing).toBeUndefined()
})

test("accepting a list unchanged is no edit, and a paste goes into the box", () => {
  const v = view()
  for (let i = 0; i < 4; i++) formKey(v, "down")
  expect(v.selected).toBe("words")
  formKey(v, "enter")
  formKey(v, "enter")
  expect(v.edits.size).toBe(0)
  expect(formPaste(v, "x")).toBe(false)
  formKey(v, "enter")
  expect(formPaste(v, ", three\n")).toBe(true)
  formKey(v, "enter")
  expect(v.edits.get("words")).toEqual(["one", "two", "three"])
})

// A v0.3.0 list such as [working] words = ["Ready, set", "Go"] must come
// back whole after an edit, not split at the comma inside an item.
test("a list item holding a comma goes in quotes and survives an edit", () => {
  const items = ["Ready, set", "Go", '"quoted"', " padded "]
  expect(joinItems(items)).toBe('"Ready, set", Go, """quoted""", " padded "')
  expect(splitItems(joinItems(items))).toEqual(items)
  expect(splitItems(' a , "b, c" ,, "" , d')).toEqual(["a", "b, c", "d"])
  expect(splitItems('"unclosed, x')).toEqual(["unclosed, x"])

  const v = adoptForm(undefined, piece([field("words", { type: "text_list" }, ["Ready, set", "Go"])]), "u1")
  formKey(v, "enter")
  expect(v.editing?.text).toBe('"Ready, set", Go')
  expect(formPaste(v, ", Think")).toBe(true)
  formKey(v, "enter")
  expect(v.edits.get("words")).toEqual(["Ready, set", "Go", "Think"])
})

test("an advanced field reverted while advanced fields hide keeps its place", () => {
  const v = view()
  formKey(v, "a")
  formKey(v, "end")
  expect(v.selected).toBe("deep")
  formKey(v, "enter")
  formKey(v, "a")
  formKey(v, "enter")
  expect(v.edits.size).toBe(0)
  // r is about the field still selected, not the first one.
  expect(formKey(v, "r")).toEqual({ kind: "reply", op: { kind: "reset", field: "deep" } })
})

test("a whole number past what is exact is refused", () => {
  const big = field("big", { type: "number", integer: true }, 1)
  expect(parseText(big, "9007199254740993")).toEqual({ error: "too large" })
})

test("the edit box shows whole on a short window, and wide text keeps the cursor inside", () => {
  const v = view()
  formKey(v, "down")
  formKey(v, "enter")
  const short = formScreen(v, 72, 9)
  expect(short.cursor).toBeDefined()
  expect(short.lines.map(plain).join("\n")).toContain("4")
  formPaste(v, "界".repeat(20) + "Z")
  const narrow = formScreen(v, 40, 24)
  expect(narrow.cursor![0]).toBeLessThan(40)
  expect(narrow.lines.map(plain).join("\n")).toContain("Z")
})

test("a narrow window keeps room for values", () => {
  const all = text(view(), 24).join("\n")
  expect(all).toContain("on")
})
