// The form fields of a view, and the Form around them. The page makes real
// controls of the fields, so that an input method, the clipboard and a
// screen reader work as in any other; the TUI edits by keys, one at a time.
//
// So here a field's own keys (letters, arrows, Backspace, Tab) are the
// control's. What is left, as in the TUI: Enter in a field of one line goes
// on to the next, Enter turns a Toggle, ctrl+s sends the Form's `submit`
// and esc its `key` event `esc`, when it has a cancel.

import type { ViewNode } from "../protocol"
import type { KeyResult } from "./collections"
import { drawnAs } from "./components"
import { num } from "./layout"
import { oneRow, width } from "./text"

/** The field components. */
export const FIELDS: readonly string[] = ["TextField", "NumberField", "Toggle", "Select"]

/** The nodes a Form looks into for its fields. */
const LAYOUT: ReadonlySet<string> = new Set(["Row", "Column", "Stack", "Box"])

/** The most cells a Form's label column takes. */
export const MAX_LABEL = 24

type Props = Record<string, unknown>

interface Base {
  label: string
  help?: string
  error?: string
}

/** A field as its control needs it, its props checked. */
export type Field = Base &
  (
    | { kind: "text"; value: string; placeholder?: string; multiline: boolean }
    | { kind: "number"; value: number | undefined; min?: number; max?: number; step?: number }
    | { kind: "toggle"; value: boolean }
    /** A value that is no option's is `value` all the same: the control shows it as it is. */
    | { kind: "select"; value: string | undefined; options: { value: string; label: string }[] }
  )

const str = (v: unknown): string => (typeof v === "string" ? v : "")
/** One row of text; none when it is empty. */
const row = (v: unknown): string | undefined => oneRow(str(v)) || undefined

/** Text over lines without the control characters a text box cannot show; `\r\n` is one line break. */
const lines = (text: string): string => text.replace(/\r\n?/g, "\n").replace(/[^\P{Cc}\n\t]/gu, "")

/** A number as a person writes it: no float noise (`0.3`, not `0.30000000000000004`). */
const tidy = (v: number): number => Number(v.toPrecision(12))

/** Component `t` with props `p` as a field; `undefined` for another component. */
export function fieldOf(t: string, p: Props): Field | undefined {
  const base: Base = { label: oneRow(str(p.label)) }
  const [help, error] = [row(p.help), row(p.error)]
  if (help) base.help = help
  if (error) base.error = error
  switch (t) {
    case "TextField": {
      const multiline = p.multiline === true
      const placeholder = row(p.placeholder)
      return { ...base, kind: "text", value: multiline ? lines(str(p.value)) : oneRow(str(p.value)), multiline, ...(placeholder ? { placeholder } : {}) }
    }
    case "NumberField": {
      const [value, min, max, step] = [num(p.value), num(p.min), num(p.max), num(p.step)]
      return {
        ...base,
        kind: "number",
        value: value === undefined ? undefined : tidy(value),
        ...(min === undefined ? {} : { min }),
        ...(max === undefined ? {} : { max }),
        ...(step !== undefined && step > 0 ? { step } : {}),
      }
    }
    case "Toggle":
      return { ...base, kind: "toggle", value: p.value === true }
    case "Select":
      return { ...base, kind: "select", value: str(p.value) || undefined, options: optionsOf(p.options) }
    default:
      return undefined
  }
}

/** A Select's options, each value once; an entry that is not `{value, label}` strings is skipped. */
function optionsOf(v: unknown): { value: string; label: string }[] {
  if (!Array.isArray(v)) return []
  const seen = new Set<string>()
  return v.flatMap((o: unknown) => {
    const { value, label } = (o ?? {}) as Props
    if (typeof value !== "string" || typeof label !== "string" || seen.has(value)) return []
    seen.add(value)
    return [{ value, label: oneRow(label) }]
  })
}

/** What an edit of the field at `path` does: a Toggle sends `toggle`, the others `change`. */
export function edited(path: number[], field: Field, value: string | number | boolean): KeyResult {
  // Pasted text can hold what no key types.
  if (field.kind === "text") value = field.multiline ? lines(String(value)) : String(value).replace(/\t/g, " ").replace(/\p{Cc}/gu, "")
  return { path, set: { value }, event: { event: field.kind === "toggle" ? "toggle" : "change", value } }
}

/**
 * The number typed into NumberField `field`; `undefined` while it is none
 * (`-`, or nothing), and nothing is sent. Past `max`, or below a negative
 * `min`, it stops there. A number still on its way up to `min` is let be,
 * until it is `done` (the control lost the focus, or Enter).
 */
export function numberFrom(field: Field & { kind: "number" }, text: string, done = false): number | undefined {
  const typed = text.trim() === "" ? Number.NaN : Number(text)
  if (!Number.isFinite(typed)) return undefined
  const { min, max } = field
  let value = tidy(typed)
  if (max !== undefined && value > max) value = max
  if (min !== undefined && value < min && (done || value < 0)) value = min
  // Never -0.
  return value + 0
}

// Form

/** A field of a Form, or a collection in it: its path and node. */
export interface Stop {
  path: number[]
  node: ViewNode
}

const isObj = (v: unknown): v is Props => v !== null && typeof v === "object" && !Array.isArray(v)
const kidsOf = (node: ViewNode): ViewNode[] => (Array.isArray(node.c) ? node.c.filter(isObj) : []) as ViewNode[]
const propsOf = (node: ViewNode): Props => (isObj(node.p) ? node.p : {})

/**
 * The fields of the Form at `path`, in order: its shown children and
 * theirs, through layout nodes. With `into`, the stops of the focus: a node
 * `into` gives the children it draws for (a collection) is a stop too, and
 * those children are walked after it.
 */
export function formFields(form: ViewNode, path: number[], known: ReadonlySet<string>, into?: (t: string, node: ViewNode) => readonly number[] | undefined): Stop[] {
  const out: Stop[] = []
  const walk = (node: ViewNode, at: number[], only?: ReadonlySet<number>) => {
    for (const [i, c] of kidsOf(node).entries()) {
      const p = propsOf(c)
      if ((only && !only.has(i)) || p.visible === false) continue
      const t = drawnAs(typeof c.t === "string" ? c.t : "", p, known)
      const inner = into?.(t, c)
      if (FIELDS.includes(t)) out.push({ path: [...at, i], node: c })
      else if (LAYOUT.has(t)) walk(c, [...at, i])
      else if (inner) {
        out.push({ path: [...at, i], node: c })
        walk(c, [...at, i], new Set(inner))
      }
    }
  }
  walk(form, path)
  return out
}

/** The cells of a Form's label column, so that its fields line up: its widest label, at most `MAX_LABEL`. */
export function formLabel(fields: readonly Stop[]): number {
  return fields.reduce((most, f) => Math.min(MAX_LABEL, Math.max(most, width(oneRow(str(propsOf(f.node).label))))), 0)
}

/** What a Form's submit button says. */
export const submitLabel = (p: Props): string => row(p.submit_label) ?? "Submit"

/** What the submit button of the Form at `path` does. */
export const submits = (path: number[]): KeyResult => ({ path, event: { event: "submit" } })

/** What the cancel button of the Form at `path` does. */
export const cancels = (path: number[]): KeyResult => ({ path, event: { event: "key", value: "esc" } })

/** The cancel button's place in its Form, where no child is. The submit button has the Form's own path. */
export const CANCEL = -1

const same = (a: readonly number[], b: readonly number[]) => a.length === b.length && a.every((x, i) => b[i] === x)

/** What `key` does to field `t` with props `p`, besides what its control does with it. */
export function fieldKey(t: string, p: Props, path: number[], key: string): KeyResult | undefined {
  return t === "Toggle" && key === "enter" ? edited(path, fieldOf(t, p)!, p.value !== true) : undefined
}

/**
 * What `key` does in the Form at `path` with stops `fields`, the focus on
 * `focus`: a submit, a cancel, or from a field of one line a move of the
 * focus to the next stop, last the submit button, which is the Form's path.
 */
export function formKey(path: number[], fields: readonly Stop[], focus: readonly number[] | undefined, key: string, cancel = false): KeyResult | undefined {
  // cmd is the same on a Mac, as for the window's own keys.
  if (key === "ctrl+s" || key === "cmd+s") return submits(path)
  if (key === "esc") return cancel ? cancels(path) : undefined
  if (focus && (key === "enter" || key === "space" || key === " ")) {
    if (same(focus, path)) return submits(path)
    if (cancel && same(focus, [...path, CANCEL])) return cancels(path)
  }
  const at = focus ? fields.findIndex((f) => same(f.path, focus)) : -1
  const field = fields[at]?.node
  if (key !== "enter" || !field) return undefined
  const line = field.t === "NumberField" || (field.t === "TextField" && propsOf(field).multiline !== true)
  return line ? { path, focus: fields[at + 1]?.path ?? path } : undefined
}
