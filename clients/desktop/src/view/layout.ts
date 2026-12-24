// How a plugin view's sizes become CSS. A plugin counts in terminal cells:
// a column is `1ch` and a row `1lh` here, so a view needs a monospace font
// around it. The TUI shares room out itself (its `view/layout`); here the
// browser does, from the same claims: a fixed size, a share of the spare
// room, or what the child wants. Nothing here knows about components.

/** CSS properties by their CSS names, set through the DOM (the page's CSP allows no style in HTML). */
export type Style = Record<string, string>

/** The most cells a plugin's size, gap or padding asks for: more is this many. */
export const MAX_LENGTH = 10_000

/** The most rows a view is high, and anything in it. */
export const MAX_VIEW_ROWS = 1000

export type Align = "start" | "center" | "end"
export type Length = number | "fill" | "fit" | undefined

export const num = (v: unknown): number | undefined => (typeof v === "number" && Number.isFinite(v) ? v : undefined)
export const cells = (v: unknown): number => Math.min(MAX_LENGTH, Math.max(0, Math.floor(num(v) ?? 0)))

export function alignOf(v: unknown): Align | undefined {
  return v === "start" || v === "center" || v === "end" ? v : undefined
}

export function length(v: unknown): Length {
  if (v === "fill" || v === "fit") return v
  return num(v) === undefined ? undefined : cells(v)
}

export const columns = (n: number): string => `${n}ch`
export const rows = (n: number): string => `${Math.min(n, MAX_VIEW_ROWS)}lh`

/** A fixed height; the row a Text keeps when empty does not hold it open. */
export const fixedHeight = (n: number): Style => ({ height: rows(n), "min-height": "0" })

/** What a child asks its parent for. */
export interface Claim {
  width: Length
  height: Length
  /** Its weight in the spare room. */
  grow: number
}

/** The claim of a child with props `p`; `grow` is its weight when it names none. */
export function claimOf(p: Record<string, unknown>, grow: number): Claim {
  return { width: length(p.width), height: length(p.height), grow: Math.min(MAX_LENGTH, Math.max(0, num(p.grow) ?? grow)) }
}

/** A weight as `flex-grow`: under a sum of 1 CSS would leave part of the spare room, so all are made larger alike. */
const weight = (grow: number): number => grow * 1000

/** A child of a Row. Short of room the `last` one shrinks, and past that the Row's edge cuts what is over. */
export function inRow(c: Claim, last: boolean): Style {
  const shrink = last ? 1 : 0
  const out: Style = { "min-width": "0" }
  if (typeof c.width === "number") {
    out.width = columns(c.width)
    out.flex = `0 ${shrink} auto`
  } else {
    out.flex = c.width === "fill" ? `${weight(Math.max(1, c.grow))} ${shrink} 0%` : `${weight(c.grow)} ${shrink} auto`
  }
  return { ...out, ...sharedRows(c) }
}

/** A child of a Column or a Box. None shrinks: the edge cuts the last ones. */
export function inColumn(c: Claim, how: Align | undefined): Style {
  const out: Style = across(c, how, "align-self")
  if (typeof c.height === "number") return { ...out, ...fixedHeight(c.height), flex: "0 0 auto" }
  // `0%`, not `0`: in a Column as high as it needs, a percentage means the child's own height.
  if (c.height === "fill") return { ...out, "min-height": "0", flex: `${weight(Math.max(1, c.grow))} 0 0%` }
  return { ...out, flex: `${weight(c.grow)} 0 auto` }
}

/** A layer of a Stack: all layers are in the one cell of a grid. */
export function inStack(c: Claim, how: Align | undefined): Style {
  return { "grid-area": "1 / 1", ...across(c, how, "justify-self"), ...sharedRows(c) }
}

/** How wide a child of a Column or Stack is: its Width, else all the room (or what it wants, when aligned). */
function across(c: Claim, how: Align | undefined, self: "align-self" | "justify-self"): Style {
  const out: Style = { "min-width": "0", "max-width": "100%" }
  if (typeof c.width === "number") out.width = columns(c.width)
  const own = c.width !== "fill" && (c.width !== undefined || (how !== undefined && how !== "start"))
  out[self] = own ? (how ?? "start") : "stretch"
  return out
}

/** The height of a child that shares its rows with others: `fill` is all the rows they take. */
function sharedRows(c: Claim): Style {
  if (typeof c.height === "number") return fixedHeight(c.height)
  return c.height === "fill" ? { "align-self": "stretch" } : {}
}
