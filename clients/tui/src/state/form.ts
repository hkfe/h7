// A settings form (the `form` piece) as the window holds it: typed fields
// it edits itself, then sends back with `ui.form.reply`. The server checks
// every value again; the limits here are hints. States are words (`on`,
// `off`, `unset`). `ui/form` draws it.

import type { FieldKind, FormField, FormOp, UiPiece } from "../protocol"

export type FormPiece = Extract<UiPiece, { kind: "form" }>

/** A value a field holds: a boolean, number, string, list of strings, or null (unset). */
export type FieldValue = unknown

/** A form as this window shows it. */
export interface FormView {
  piece: FormPiece
  /** The item's id, which the reply names. */
  uiId: string
  /** The selected field's id. */
  selected?: string
  /** Values changed here and not saved yet, by field id. */
  edits: Map<string, FieldValue>
  /** The field whose text is being edited, the text so far, and the text it opened with. */
  editing?: { id: string; text: string; start: string }
  /** Advanced fields show. */
  advanced: boolean
  /** Esc was pressed with unsaved edits: a second one discards them. */
  closing: boolean
  /** A hint about the last key (`not a number`, ...). */
  hint?: string
}

/** What a key in a form asks the window to do. */
export type FormAction =
  | { kind: "none" }
  | { kind: "reply"; op: FormOp; values?: Record<string, FieldValue> }
  | { kind: "close" }

const same = (a: FieldValue, b: FieldValue) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null)

/** The server's note for a form that changed elsewhere: what was typed here is dropped. */
export const STALE = "h7/stale_form"

/**
 * The form a new piece makes, keeping what the old one (same key) had:
 * the selection, the advanced toggle, a field being typed in, and the
 * edits the server's values do not already hold (a save that worked
 * clears them; one refused keeps them). A form that changed elsewhere
 * keeps none: they were based on values no longer there.
 */
export function adoptForm(old: FormView | undefined, piece: FormPiece, uiId: string): FormView {
  const stale = piece.note?.startsWith(STALE) ?? false
  const view: FormView = {
    piece,
    uiId,
    selected: old?.selected,
    edits: new Map(),
    advanced: old?.advanced ?? false,
    closing: false,
  }
  const editable = (id: string) => {
    const field = piece.fields.find((f) => f.id === id)
    return field !== undefined && !field.secret ? field : undefined
  }
  for (const [id, value] of stale ? [] : (old?.edits ?? [])) {
    const field = editable(id)
    if (field && !same(field.value, value)) view.edits.set(id, value)
  }
  if (old?.editing && !stale && editable(old.editing.id)) view.editing = old.editing
  const shown = visible(view)
  if (!shown.some((f) => f.id === view.selected)) view.selected = shown[0]?.id
  return view
}

/** The fields that show: all, or all but the advanced ones. */
export function visible(view: FormView): FormField[] {
  return view.piece.fields.filter(
    (f) => view.advanced || !f.advanced || view.edits.has(f.id) || f.error || f.id === view.selected,
  )
}

/** A field's value as the form shows it: the edit, else the server's. */
export function current(view: FormView, field: FormField): FieldValue {
  return view.edits.has(field.id) ? view.edits.get(field.id) : field.value
}

/** A value as words: `on`, `off`, `unset`, `a, b`, a choice's label. */
export function shown(field: FormField, value: FieldValue): string {
  if (field.secret) {
    const set = typeof value === "object" && value !== null && (value as { set?: boolean }).set
    return set ? "set (in secrets.toml)" : "not set"
  }
  if (value === null || value === undefined) return "unset"
  const kind = field.kind
  if (kind.type === "toggle") return value ? "on" : "off"
  if (Array.isArray(value)) return value.length === 0 ? "none" : value.map(String).join(", ")
  if (kind.type === "choice") return kind.options.find((o) => o.value === value)?.label ?? String(value)
  return String(value)
}

/** The text a field's value is edited as. */
function editText(field: FormField, value: FieldValue): string {
  if (value === null || value === undefined) return ""
  if (Array.isArray(value)) return joinItems(value.map(String))
  return String(value)
}

/** A list as `a, b`: an item with a comma, a quote at its start or spaces
 * at its ends goes in double quotes (`"Ready, set"`), a quote in it doubled. */
export function joinItems(items: string[]): string {
  return items
    .map((item) => (/,|^"|^\s|\s$/.test(item) ? `"${item.replaceAll('"', '""')}"` : item))
    .join(", ")
}

/** `a, "b, c"` as its items, the reverse of {@link joinItems}: empty and
 * blank items are dropped. */
export function splitItems(text: string): string[] {
  const items: string[] = []
  let at = 0
  while (at <= text.length) {
    while (at < text.length && /\s/.test(text[at]!)) at++
    let item = ""
    if (text[at] === '"') {
      at++
      while (at < text.length) {
        if (text[at] === '"' && text[at + 1] === '"') {
          item += '"'
          at += 2
        } else if (text[at] === '"') {
          at++
          break
        } else item += text[at++]!
      }
      // Anything after the closing quote, up to the comma, belongs to it.
      const comma = text.indexOf(",", at)
      const end = comma === -1 ? text.length : comma
      item += text.slice(at, end).trimEnd()
      at = end
      if (item !== "") items.push(item)
    } else {
      const comma = text.indexOf(",", at)
      const end = comma === -1 ? text.length : comma
      item = text.slice(at, end).trim()
      at = end
      if (item !== "") items.push(item)
    }
    at++
  }
  return items
}

/** Edited text as a value, or why it cannot be one. */
export function parseText(field: FormField, text: string): { value: FieldValue } | { error: string } {
  const kind: FieldKind = field.kind
  const trimmed = text.trim()
  if (trimmed === "" && field.optional && kind.type !== "text_list" && kind.type !== "multi") return { value: null }
  switch (kind.type) {
    case "number": {
      const n = Number(trimmed)
      if (trimmed === "" || !Number.isFinite(n)) return { error: "not a number" }
      if (kind.integer && !Number.isInteger(n)) return { error: "a whole number" }
      if (kind.integer && !Number.isSafeInteger(n)) return { error: "too large" }
      if (kind.min !== undefined && n < kind.min) return { error: `at least ${kind.min}` }
      if (kind.max !== undefined && n > kind.max) return { error: `at most ${kind.max}` }
      return { value: n }
    }
    case "text_list":
    case "multi": {
      const items = splitItems(trimmed)
      if (kind.type === "text_list" && kind.max_items !== undefined && items.length > kind.max_items) {
        return { error: `at most ${kind.max_items}` }
      }
      if (kind.type === "multi") {
        const bad = items.find((i) => !kind.options.some((o) => o.value === i))
        if (bad !== undefined) return { error: `${bad} is not one of ${kind.options.map((o) => o.value).join(", ")}` }
      }
      return { value: items }
    }
    case "text": {
      if (kind.max_len !== undefined && [...text].length > kind.max_len) return { error: `at most ${kind.max_len} characters` }
      if (kind.pattern) {
        try {
          if (!new RegExp(`^(?:${kind.pattern})$`, "u").test(text)) return { error: `does not match ${kind.pattern}` }
        } catch {
          // A pattern this window cannot read: the server checks it.
        }
      }
      return { value: text }
    }
    case "choice":
      if (!kind.free && !kind.options.some((o) => o.value === trimmed)) return { error: "not one of the choices" }
      return { value: trimmed }
    default:
      return { value: text }
  }
}

/** Keys a form takes, as named by the window: `up`, `enter`, `ctrl+s`, `r`. */
export function formKey(view: FormView, key: string, char?: string): FormAction {
  view.hint = undefined
  if (view.editing) return editKey(view, key, char)
  const fields = visible(view)
  const at = Math.max(0, fields.findIndex((f) => f.id === view.selected))
  const field = fields[at]
  if (key !== "esc") view.closing = false
  switch (key) {
    case "up":
      if (at > 0) view.selected = fields[at - 1]!.id
      return { kind: "none" }
    case "down":
      if (at < fields.length - 1) view.selected = fields[at + 1]!.id
      return { kind: "none" }
    case "home":
      view.selected = fields[0]?.id
      return { kind: "none" }
    case "end":
      view.selected = fields[fields.length - 1]?.id
      return { kind: "none" }
    case "ctrl+s": {
      if (view.edits.size === 0) {
        view.hint = "nothing changed"
        return { kind: "none" }
      }
      return { kind: "reply", op: { kind: "save" }, values: Object.fromEntries(view.edits) }
    }
    case "esc":
      if (view.edits.size > 0 && !view.closing) {
        view.closing = true
        return { kind: "none" }
      }
      return { kind: "close" }
    case "a":
      view.advanced = !view.advanced
      if (!visible(view).some((f) => f.id === view.selected)) view.selected = visible(view)[0]?.id
      return { kind: "none" }
    case "r":
      if (!field || field.secret) return { kind: "none" }
      view.edits.delete(field.id)
      return { kind: "reply", op: { kind: "reset", field: field.id } }
    case "enter":
    case "space":
    case " ":
    case "left":
    case "right":
      if (field) return change(view, field, key)
      return { kind: "none" }
  }
  return { kind: "none" }
}

/** Enter, space or an arrow on a field: a toggle flips, a fixed choice moves, the rest open for editing. */
function change(view: FormView, field: FormField, key: string): FormAction {
  if (field.secret) {
    view.hint = "a secret is set in secrets.toml"
    return { kind: "none" }
  }
  const value = current(view, field)
  const kind = field.kind
  const set = (v: FieldValue) => {
    if (same(v, field.value)) view.edits.delete(field.id)
    else view.edits.set(field.id, v)
  }
  if (kind.type === "toggle") {
    set(!value)
    return { kind: "none" }
  }
  if (kind.type === "choice" && !kind.free && kind.options.length > 0) {
    const values: FieldValue[] = kind.options.map((o) => o.value)
    if (field.optional) values.unshift(null)
    const i = values.findIndex((v) => same(v, value))
    const step = key === "left" ? -1 : 1
    set(values[(i + step + values.length) % values.length])
    return { kind: "none" }
  }
  if (key === "left" || key === "right") return { kind: "none" }
  const text = editText(field, value)
  view.editing = { id: field.id, text, start: text }
  return { kind: "none" }
}

/** A key while a field's text is edited: enter keeps it, esc drops it. */
function editKey(view: FormView, key: string, char?: string): FormAction {
  const editing = view.editing!
  const field = view.piece.fields.find((f) => f.id === editing.id)
  if (!field) {
    view.editing = undefined
    return { kind: "none" }
  }
  if (key === "esc") view.editing = undefined
  else if (key === "enter" && editing.text === editing.start) view.editing = undefined
  else if (key === "enter") {
    const parsed = parseText(field, editing.text)
    if ("error" in parsed) view.hint = parsed.error
    else {
      if (same(parsed.value, field.value)) view.edits.delete(field.id)
      else view.edits.set(field.id, parsed.value)
      view.editing = undefined
    }
  } else if (key === "backspace") editing.text = [...editing.text].slice(0, -1).join("")
  else if (key === "space") editing.text += " "
  else if (char !== undefined && [...key].length === 1) editing.text += char
  return { kind: "none" }
}

/** Pasted text into the field being typed in (one line); false when none is. */
export function formPaste(view: FormView, text: string): boolean {
  if (!view.editing) return false
  view.editing.text += [...text].filter((c) => !/\p{Cc}/u.test(c)).join("")
  return true
}
