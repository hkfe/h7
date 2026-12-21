// Components wave C, forms: Form, TextField, NumberField, Toggle and
// Select (design §6.2), after the v1 settings form (`ui/form.ts`). `./node`
// lays them out; here they become rows, and here is how keys edit them.
//
// A field is one row, its label then its value, and under it the rest of
// a multiline text, its `error`, and its `help` while it has the focus:
//
//   ▌ Name       Ada
//     Dark mode  off
//                taken
//
// A Form's fields are its children, also inside Rows, Columns, Stacks and
// Boxes; their labels line up. Under them are its submit button and keys:
//
//      Save   ctrl+s submit · esc cancel
//
// Fields are two-way, as a collection's `selected` is: a key sets
// `value` in the client's copy of the tree (`KeyResult.set`) and sends it,
// `change` with the new value (a Toggle sends `toggle`); the server echoes
// the value it keeps. Text is sent as it is typed.
//
// The focus is the client's: `RenderOptions.focus` and `KeyOptions.focus`
// name the node that has it, and a key that moves it says where it went
// (`KeyResult.focus`). In a Form, tab and shift+tab (and down and up) move
// it through the fields and then the button, which is the Form itself;
// with no focus set, the first field has it. A Tabs, List, Table or Tree in
// a Form is a stop too, and so are the fields it draws, after it; a Tabs
// there switches with left and right, so tab moves on. ctrl+s sends
// the Form's `submit` (its OnSubmit), as enter on the button does; esc
// sends its `key` event with `esc` (its OnCancel) when its `cancel` is
// set, and otherwise is not the Form's. Enter in a one-line field moves on.

import type { ViewNode } from "../protocol"
import type { KeyResult } from "./collections"
import { drawnAs } from "./components"
import { type Line, type Style, cutTo, graphemes, oneRow, plain, span, width } from "./text"

/** The field components. */
export const FIELDS: readonly string[] = ["TextField", "NumberField", "Toggle", "Select"]

/** The nodes a Form looks into for its fields. */
const LAYOUT: ReadonlySet<string> = new Set(["Row", "Column", "Stack", "Box"])

/** The most cells a label column takes, its two spaces after it included. */
export const MAX_LABEL = 24

/** Before a field's label: its focus mark, or nothing. */
const MARK = 2

type Props = Record<string, unknown>
type Did = Omit<KeyResult, "path">

const isObj = (v: unknown): v is Props => v !== null && typeof v === "object" && !Array.isArray(v)
const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined)
const str = (v: unknown): string => (typeof v === "string" ? v : "")

const T3: Style = { fg: "t3" }
const VALUE: Style = { fg: "t0" }

/** The cells a field's label wants: its text and two spaces. */
export function labelWidth(p: Props): number {
  return width(oneRow(str(p.label))) + 2
}

/** A number as a person writes it: no float noise (`0.3`, not `0.30000000000000004`). */
function numberText(v: number): string {
  return String(Number(v.toPrecision(12)))
}

/** The end of `text` that fits in `cells`, with `…` before it when cut. */
function tail(text: string, cells: number): string {
  if (width(text) <= cells) return text
  const out: string[] = []
  let used = 1
  for (const c of graphemes(text).reverse()) {
    if (used + width(c) > cells) break
    used += width(c)
    out.unshift(c)
  }
  return `…${out.join("")}`
}

/** How a field is drawn: with the focus, its label column, without colour. */
export interface Look {
  focused: boolean
  /** The label column's cells (a Form's, so labels line up); default the field's own. */
  label?: number
  mono: boolean
}

/** The cursor after a field's text. */
function cursor(mono: boolean): Line {
  return [mono ? span("_") : span(" ", { bg: "cursor" })]
}

/** A field's value, `room` cells at most, and the rows of text under its first (a multiline text's). */
function valueOf(t: string, p: Props, room: number, look: Look): { first: Line; more: Line[] } {
  const typing = look.focused ? cursor(look.mono) : []
  switch (t) {
    case "TextField": {
      const value = str(p.value)
      const lines = p.multiline === true ? value.replace(/\r/g, "").split("\n") : [oneRow(value)]
      if (value === "") {
        const placeholder = oneRow(str(p.placeholder))
        return { first: [...typing, ...(placeholder ? [span(cutTo(placeholder, room - typing.length), T3)] : [])], more: [] }
      }
      // While typed in, the end shows; the cursor is after the last line.
      const last = lines.length - 1
      const shown = (l: string, i: number): Line =>
        look.focused && i === last ? [span(tail(oneRow(l), room - 1), VALUE), ...typing] : [span(cutTo(oneRow(l), room), VALUE)]
      return { first: shown(lines[0]!, 0), more: lines.slice(1).map((l, i) => shown(l, i + 1)) }
    }
    case "NumberField": {
      const n = num(p.value)
      return { first: [span(cutTo(n === undefined ? "" : numberText(n), room - typing.length), VALUE), ...typing], more: [] }
    }
    case "Toggle":
      return { first: p.value === true ? [span("on", { fg: "ok" })] : [span("off", T3)], more: [] }
    case "Select": {
      const value = str(p.value)
      if (value === "") return { first: [span("none", T3)], more: [] }
      const label = optionsOf(p.options).find((o) => o.value === value)?.label ?? value
      return { first: [span(cutTo(label, room), VALUE)], more: [] }
    }
    default:
      return { first: [], more: [] }
  }
}

/** The rows of field `t`, `w` wide, at most `most`. */
export function fieldRows(t: string, p: Props, w: number, most: number, look: Look): Line[] {
  if (most <= 0) return []
  const label = look.label ?? labelWidth(p)
  const room = Math.max(0, w - MARK - label)
  const { first, more } = valueOf(t, p, room, look)
  const name = cutTo(str(p.label), Math.max(0, label - 2))
  const rows: Line[] = [
    [
      look.focused ? span("▌ ", { fg: "accent" }) : span("  "),
      span(name, look.focused ? { fg: "t0b", bold: true } : { fg: "t1" }),
      span(" ".repeat(Math.max(0, label - width(name)))),
      ...first,
    ],
  ]
  const pad = span(" ".repeat(MARK + label))
  const under = (text: string, style?: Style): Line => [pad, span(cutTo(text, room), style)]
  for (const line of more) rows.push([pad, ...line])
  const error = oneRow(str(p.error))
  if (error) rows.push(under(error, { fg: "err" }))
  const help = oneRow(str(p.help))
  if (help && look.focused) rows.push(under(help, T3))
  return rows.slice(0, most)
}

/** The columns field `t` wants: its label column, then its value. */
export function measureField(t: string, p: Props, label?: number): number {
  const cells = label ?? labelWidth(p)
  const look: Look = { focused: false, label: cells, mono: false }
  const { first, more } = valueOf(t, p, Number.MAX_SAFE_INTEGER, look)
  const extra = [...more.map(plain), oneRow(str(p.error)), oneRow(str(p.help))].map((l) => width(l))
  return MARK + cells + Math.max(width(plain(first)), ...extra)
}

/** A Select's options; an entry that is not `{value, label}` strings is skipped. */
function optionsOf(v: unknown): { value: string; label: string }[] {
  if (!Array.isArray(v)) return []
  return v.flatMap((o) => (isObj(o) && typeof o.value === "string" && typeof o.label === "string" ? [{ value: o.value, label: o.label }] : []))
}

// Form

/** A field of a Form: its path and node. */
export interface Stop {
  path: number[]
  node: ViewNode
}

const kidsOf = (node: ViewNode): ViewNode[] => (Array.isArray(node.c) ? node.c.filter(isObj) : []) as ViewNode[]
const propsOf = (node: ViewNode): Props => (isObj(node.p) ? node.p : {})

/**
 * The fields of the Form at `path`, in order: its shown children and
 * theirs, through layout nodes. With `into`, the stops of its keys: a node
 * `into` gives the children it draws for (a collection) is a stop too, and
 * those children are walked after it.
 */
export function formFields(
  form: ViewNode,
  path: number[],
  known: ReadonlySet<string>,
  into?: (t: string, node: ViewNode) => readonly number[] | undefined,
): Stop[] {
  const out: Stop[] = []
  const walk = (node: ViewNode, at: number[], only?: readonly number[]) => {
    kidsOf(node).forEach((c, i) => {
      if (only && !only.includes(i)) return
      const p = propsOf(c)
      if (p.visible === false) return
      const t = drawnAs(typeof c.t === "string" ? c.t : "", p, known)
      const inner = into?.(t, c)
      if (FIELDS.includes(t)) out.push({ path: [...at, i], node: c })
      else if (LAYOUT.has(t)) walk(c, [...at, i])
      else if (inner) {
        out.push({ path: [...at, i], node: c })
        walk(c, [...at, i], inner)
      }
    })
  }
  walk(form, path)
  return out
}

/** A Form's label column: its widest label, at most `MAX_LABEL` and half of `w`. */
export function formLabel(fields: Stop[], w = Number.MAX_SAFE_INTEGER): number {
  const widest = Math.max(0, ...fields.map((f) => labelWidth(propsOf(f.node))))
  return Math.min(widest, MAX_LABEL, Math.max(MARK, Math.floor(w / 2)))
}

/** A Form's keys: esc only when it has a cancel. */
const hintsOf = (p: Props): [string, string][] => [["ctrl+s", "submit"], ...(p.cancel === true ? [["esc", "cancel"] as [string, string]] : [])]

/** A Form's last row: its submit button, then its keys, which go when there is no room. */
export function footerLine(p: Props, focused: boolean, w: number, mono: boolean): Line {
  const label = oneRow(str(p.submit_label)) || "Submit"
  const button = mono ? `[${label}]` : ` ${label} `
  const head: Line = [
    focused ? span("▌ ", { fg: "accent" }) : span("  "),
    span(button, focused ? { fg: "t0b", bg: "sel_bg", bold: true } : { fg: "t1", bg: "head_bg", bold: true }),
  ]
  const used = width(plain(head))
  const all = hintsOf(p)
  for (let n = all.length; n > 0; n--) {
    const hints: Line = [span("  ")]
    all.slice(0, n).forEach(([k, what], i) => {
      if (i > 0) hints.push(span(" · ", T3))
      hints.push(span(k, { fg: "t1", bold: true }), span(` ${what}`, T3))
    })
    if (used + width(plain(hints)) <= w) return [...head, ...hints]
  }
  return head
}

/** The columns a Form's last row wants. */
export function footerWidth(p: Props): number {
  return width(plain(footerLine(p, false, Number.MAX_SAFE_INTEGER, false)))
}

// Keys

const same = (a: readonly number[], b: readonly number[]) => a.length === b.length && a.every((x, i) => b[i] === x)

/** The text a key types: one character, a space for `space`; none for a named or ctrl key. */
function typed(key: string): string | undefined {
  if (key === "space") return " "
  return graphemes(key).length === 1 && !/\p{Cc}/u.test(key) ? key : undefined
}

const change = (value: unknown): Did => ({ set: { value }, event: { event: "change", value } })

/** What `key` does to field `t` with props `p`; `undefined` if it does not take the key. */
export function fieldKey(t: string, p: Props, key: string): Did | undefined {
  switch (t) {
    case "TextField": {
      const value = str(p.value)
      if (key === "backspace") return value === "" ? {} : change(graphemes(value).slice(0, -1).join(""))
      if (key === "enter") return p.multiline === true ? change(`${value}\n`) : undefined
      const c = typed(key)
      return c === undefined ? undefined : change(value + c)
    }
    case "NumberField": {
      const value = num(p.value) ?? 0
      const text = numberText(value)
      const min = num(p.min)
      const max = num(p.max)
      const within = (n: number) => Math.max(min ?? -Infinity, Math.min(max ?? Infinity, n))
      const to = (next: number): Did => (next === value || !Number.isFinite(next) ? {} : change(next))
      if (/^[0-9]$/.test(key)) {
        // A digit moves away from 0: past max (or below a negative min) it
        // stops there; a number still on its way up to min is let be.
        let next = Number(text === "0" ? key : text + key)
        if (max !== undefined && next > max) next = max
        if (min !== undefined && next < min && next < 0) next = min
        return to(next)
      }
      if (key === "backspace") {
        const rest = text.slice(0, -1)
        return to(rest === "" || rest === "-" ? 0 : Number(rest))
      }
      // A sign for 0 is no change, so never -0.
      if (key === "-") return value === 0 ? {} : to(within(-value))
      // A NumberField holds a number, not text, so a typed "5." cannot be
      // kept: the point is taken and changes nothing; step keys reach fractions.
      if (key === ".") return {}
      if (key !== "left" && key !== "right") return undefined
      const step = (num(p.step) ?? 0) > 0 ? (p.step as number) : 1
      return to(within(Number((value + (key === "right" ? step : -step)).toPrecision(12))))
    }
    case "Toggle": {
      if (key !== "space" && key !== " " && key !== "enter") return undefined
      const value = p.value !== true
      return { set: { value }, event: { event: "toggle", value } }
    }
    case "Select": {
      const options = optionsOf(p.options)
      if (options.length === 0 || !["left", "right", "space", " ", "enter"].includes(key)) return undefined
      const at = options.findIndex((o) => o.value === p.value)
      const to = at < 0 ? 0 : (at + (key === "left" ? options.length - 1 : 1)) % options.length
      return to === at ? {} : change(options[to]!.value)
    }
    default:
      return undefined
  }
}

/**
 * What `key` does in the Form at `path` with `fields`, the focus on
 * `focus`: a move of the focus, a submit or cancel, or the focused
 * field's edit; `undefined` if the Form does not take the key.
 */
export function formKey(
  path: number[],
  fields: Stop[],
  focus: readonly number[] | undefined,
  key: string,
  cancel = false,
): KeyResult | undefined {
  // The button, the Form itself, is the last stop.
  const stops = [...fields.map((f) => f.path), path]
  const last = stops.length - 1
  switch (key) {
    case "ctrl+s":
      return { path, event: { event: "submit" } }
    case "esc":
      return cancel ? { path, event: { event: "key", value: "esc" } } : undefined
  }
  // With no focus set the first of its own fields has it, as it is drawn
  // (not a collection, nor a field under one), else the button; with the
  // focus inside the Form but on none of its stops, tab moves to the first
  // stop and shift+tab to the last, and no field takes a key.
  const own = (f: Stop, i: number) =>
    FIELDS.includes(f.node.t) && !fields.slice(0, i).some((o) => o.path.length < f.path.length && same(o.path, f.path.slice(0, o.path.length)))
  const first = fields.findIndex(own)
  const at = focus === undefined ? (first < 0 ? last : first) : stops.findIndex((s) => same(s, focus))
  if (at < 0) {
    if (key === "tab") return { path, focus: stops[0]! }
    if (key === "shift+tab") return { path, focus: stops[last]! }
    return undefined
  }
  const go = (to: number): KeyResult => (to === at ? { path } : { path, focus: stops[to]! })
  switch (key) {
    case "tab":
      return go((at + 1) % stops.length)
    case "shift+tab":
      return go((at + last) % stops.length)
    case "down":
      return go(Math.min(last, at + 1))
    case "up":
      return go(Math.max(0, at - 1))
  }
  if (at === last) return key === "enter" || key === "space" || key === " " ? { path, event: { event: "submit" } } : undefined
  const field = fields[at]!
  const did = fieldKey(field.node.t, propsOf(field.node), key)
  if (did) return { path: field.path, ...did }
  return key === "enter" ? go(at + 1) : undefined
}

/** Whether `path` is a field's or Form's stop that has the focus: `focus` itself. */
export function hasFocus(path: readonly number[], focus: readonly number[] | undefined): boolean {
  return focus !== undefined && same(path, focus)
}
