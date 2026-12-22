// Transitions between the states a script sends: a screen or popup with a
// `transition` blends from what it showed to its new lines over `ms`, on
// the TUI's frame clock, so a few states a second (the screensaver's
// generations) look continuous.
//
// `dissolve`: each changed cell switches at its own moment in the
// transition, and in braille each of its eight dots does, so a pattern
// grows and wanes dot by dot; colours blend all the while. `fade`: a
// changed cell fades out, then its new text fades in; a cell coming from
// or going to blank fades over the whole time.

import type { Transition } from "../protocol"
import { type Line, type Span, type Style, graphemes, width } from "../view/text"
import { type Motion, colour, ease, fgOf } from "./motion"
import { type Palette, mix } from "./theme"

/** One column: its text (`""` for the second half of a wide character) and style. */
interface Cell {
  ch: string
  style?: Style
}

const BLANK: Cell = { ch: " " }

/** `line` as one cell per column. */
export function cellsOf(line: Line): Cell[] {
  const out: Cell[] = []
  for (const s of line) {
    for (const ch of graphemes(s.text)) {
      out.push({ ch, style: s.style })
      if (width(ch) === 2) out.push({ ch: "", style: s.style })
    }
  }
  return out
}

const sameStyle = (a?: Style, b?: Style): boolean =>
  a === b ||
  (a?.fg === b?.fg &&
    a?.bg === b?.bg &&
    !!a?.bold === !!b?.bold &&
    !!a?.dim === !!b?.dim &&
    !!a?.italic === !!b?.italic &&
    !!a?.underline === !!b?.underline &&
    !!a?.strike === !!b?.strike &&
    a?.link === b?.link &&
    a?.action === b?.action &&
    a?.anim === b?.anim)

/** Cells back to spans, neighbours of one style joined. */
export function lineOf(cells: Cell[]): Line {
  const out: Span[] = []
  for (const cell of cells) {
    const last = out[out.length - 1]
    if (last && sameStyle(last.style, cell.style)) last.text += cell.ch
    else out.push(cell.style ? { text: cell.ch, style: cell.style } : { text: cell.ch })
  }
  return out
}

const isBraille = (ch: string) => ch.length === 1 && ch.charCodeAt(0) >= 0x2800 && ch.charCodeAt(0) <= 0x28ff
const dotsOf = (ch: string) => (isBraille(ch) ? ch.charCodeAt(0) - 0x2800 : 0)

/** A fixed moment in 0..1 for cell (`row`, `col`) and its dot `dot`, scattered evenly. */
export function moment(row: number, col: number, dot = 0): number {
  let h = Math.imul(row + 1, 0x27d4eb2d) ^ Math.imul(col + 1, 0x165667b1) ^ Math.imul(dot + 1, 0x9e3779b1)
  h = Math.imul(h ^ (h >>> 15), 0x85ebca6b)
  h ^= h >>> 13
  return (h >>> 0) / 0x100000000
}

/** Cell `a` blended to cell `b`, `x` (eased, 0 to 1) of the way, at (`row`, `col`). */
function blendCell(a: Cell, b: Cell, x: number, kind: Transition["kind"], row: number, col: number, palette: Palette): Cell {
  if (x >= 1) return b
  const fa = fgOf(a.style, palette)
  const fb = fgOf(b.style, palette)
  const bg = colour("bg", palette)
  const blankA = a.ch === " " || a.ch === ""
  const blankB = b.ch === " " || b.ch === ""
  const tint = (cell: Cell, fg: string): Cell => ({ ch: cell.ch, style: { ...cell.style, fg } })
  if (a.ch === b.ch) return sameStyle(a.style, b.style) ? b : tint(b, mix(fa, fb, x, palette))
  if (kind === "dissolve") {
    if ((isBraille(a.ch) || blankA) && (isBraille(b.ch) || blankB) && !(blankA && blankB)) {
      // Dot by dot: each of the eight switches at its own moment.
      const from = dotsOf(a.ch)
      const to = dotsOf(b.ch)
      let bits = 0
      for (let d = 0; d < 8; d++) {
        const bit = 1 << d
        if ((x >= moment(row, col, d) ? to : from) & bit) bits |= bit
      }
      const fg = blankA ? fb : blankB ? fa : mix(fa, fb, x, palette)
      const style = (blankB ? a : b).style
      return { ch: bits === 0 ? " " : String.fromCharCode(0x2800 + bits), style: { ...style, fg } }
    }
    const shown = x >= moment(row, col) ? b : a
    return tint(shown, mix(fa, fb, x, palette))
  }
  // Fade: out, then in; from or to blank over the whole time.
  if (blankA) return tint(b, mix(bg, fb, x, palette))
  if (blankB) return x >= 1 ? b : tint(a, mix(fa, bg, x, palette))
  return x < 0.5 ? tint(a, mix(fa, bg, x * 2, palette)) : tint(b, mix(bg, fb, (x - 0.5) * 2, palette))
}

interface State {
  /** The lines last asked for, and as cells. */
  to: Line[]
  key: string
  cells: Cell[][]
  /** What showed when they changed, as cells; when, and how. */
  from: Cell[][]
  start: number
  transition?: Transition
}

export class Blends {
  private states = new Map<string, State>()

  /**
   * What `slot` shows at `now`: `lines`, or a blend towards them while a
   * transition from what it showed before runs. `need` hears that the
   * next frame differs.
   */
  show(
    slot: string,
    lines: Line[],
    transition: Transition | undefined,
    now: number,
    motion: Motion,
    palette: Palette,
    need: (ms: number) => void,
  ): Line[] {
    let state = this.states.get(slot)
    // The same lines as last frame (the piece did not change): nothing to compare.
    const key = state && lines === state.to ? state.key : JSON.stringify(lines)
    const moving = transition && !motion.reduced && transition.ms > 0
    if (!state) {
      state = { to: lines, key, cells: lines.map(cellsOf), from: [], start: now, transition: moving ? transition : undefined }
      this.states.set(slot, state)
    } else if (state.key !== key) {
      const blend = moving && !transition!.first_only
      // From what shows now, mid-blend or not.
      const from = blend ? this.cellsAt(state, now, motion, palette) : []
      state.to = lines
      state.key = key
      state.cells = lines.map(cellsOf)
      state.from = from
      state.start = now
      state.transition = blend ? transition : undefined
    }
    if (!state.transition) return lines
    const t = (now - state.start) / state.transition.ms
    if (t >= 1) {
      state.transition = undefined
      return lines
    }
    need(0)
    return this.cellsAt(state, now, motion, palette).map(lineOf)
  }

  /** The cells `state` shows at `now`. */
  private cellsAt(state: State, now: number, motion: Motion, palette: Palette): Cell[][] {
    const tr = state.transition
    if (!tr) return state.cells
    const t = (now - state.start) / tr.ms
    if (t >= 1) return state.cells
    const x = ease(motion, tr.ease, Math.max(0, t))
    const rows = Math.max(state.from.length, state.cells.length)
    const out: Cell[][] = []
    for (let r = 0; r < rows; r++) {
      const a = state.from[r] ?? []
      const b = state.cells[r] ?? []
      const row: Cell[] = []
      for (let c = 0; c < Math.max(a.length, b.length); c++) {
        row.push(blendCell(a[c] ?? BLANK, b[c] ?? BLANK, x, tr.kind, r, c, palette))
      }
      out.push(row)
    }
    return out
  }

  /** Forgets `slot`: it closed; when it opens again it is new. */
  forget(slot: string) {
    this.states.delete(slot)
  }

  /** Forgets every slot not in `keep`. */
  keepOnly(keep: (slot: string) => boolean) {
    for (const slot of this.states.keys()) if (!keep(slot)) this.states.delete(slot)
  }
}
