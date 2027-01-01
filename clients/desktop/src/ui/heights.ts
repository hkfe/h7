// The arithmetic of a long transcript of which only a part is drawn: how
// high each block is, measured once it was drawn and guessed until then,
// and so which blocks are near the screen.

import type { Block } from "../view/transcript"

/** Blocks from `first` up to, not with, `end`. */
export interface Range {
  first: number
  end: number
}

/** How many blocks lie between two ranges; 0 when they touch. */
export const apart = (a: Range, b: Range) => Math.max(0, a.first - b.end, b.first - a.end)

/** Characters in a line of the column, about. */
const LINE_CHARS = 84
const LINE_HEIGHT = 22
const TOOL_HEIGHT = 24
/** Thoughts and notices are smaller: more fits in a line, and it is lower. */
const SMALL_CHARS = 97
const SMALL_HEIGHT = 20
/** The room between blocks. */
const GAP = 10
/** Around your message: above its band, and inside it. */
const USER_ROOM = 10 + 2 * 6

const textHeight = (text: string, chars = LINE_CHARS, height = LINE_HEIGHT) => {
  // Counted, not split: an answer may be long, and this runs for every block.
  let lines = 1
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1)) lines++
  return Math.max(lines, Math.ceil(text.length / chars)) * height
}

/** How high `block` may be, before it was ever drawn. */
export function guess(block: Block): number {
  if (block.folded) return TOOL_HEIGHT + GAP
  let height = GAP
  for (const item of block.items) {
    switch (item.kind) {
      case "user":
        // Folded when long.
        height += Math.min(USER_LINES + 1, textHeight(item.text) / LINE_HEIGHT) * LINE_HEIGHT + USER_ROOM
        break
      case "assistant":
        height += textHeight(item.text)
        break
      case "notice":
        height += textHeight(item.text, SMALL_CHARS, SMALL_HEIGHT)
        break
      case "thinking":
      case "route":
        height += SMALL_HEIGHT
        break
      default:
        height += TOOL_HEIGHT
    }
  }
  return height
}

export class Heights {
  private blocks: readonly Block[] = []
  private index = new Map<string, number>()
  private measured = new Map<string, number>()
  private guessed = new Map<string, { block: Block; height: number }>()
  /** Where each block starts, and after the last where it ends; none until asked for. */
  private tops: Float64Array | undefined

  /** The blocks are these now; what was measured of those that stay is kept. */
  set(blocks: readonly Block[]) {
    this.blocks = blocks
    this.index = new Map(blocks.map((block, i) => [block.key, i]))
    this.tops = undefined
  }

  get count(): number {
    return this.blocks.length
  }

  /** The place of block `key` in the list. */
  at(key: string): number | undefined {
    return this.index.get(key)
  }

  key(i: number): string {
    return this.blocks[i]!.key
  }

  /** Block `key` was drawn `height` high, with the room under it; true when that is news. */
  measure(key: string, height: number): boolean {
    const was = this.measured.get(key)
    if (was !== undefined && Math.abs(was - height) < 0.5) return false
    this.measured.set(key, height)
    this.tops = undefined
    return true
  }

  /** The column is another width: every height is unknown again. */
  forget() {
    this.measured.clear()
    this.tops = undefined
  }

  /** Where block `i` starts; `count`: where the last ends. */
  top(i: number): number {
    return this.all()[i]!
  }

  get total(): number {
    return this.top(this.count)
  }

  /** The block at height `y`: the first above it all, the last below. */
  find(y: number): number {
    const tops = this.all()
    let low = 0
    let high = Math.max(0, this.count - 1)
    while (low < high) {
      const middle = (low + high + 1) >> 1
      if (tops[middle]! <= y) low = middle
      else high = middle - 1
    }
    return low
  }

  /**
   * The blocks that show between `y` and `y + height`, and `more` above and
   * below it. `keep`: a block that is among them in any case, the one `y`
   * was reckoned from: while its height is a guess, `y` may be far below
   * it, and only a block that is drawn is ever measured.
   */
  range(y: number, height: number, more: number, keep?: number): Range {
    if (this.count === 0) return { first: 0, end: 0 }
    // From the screen's real place in the list: a guess may put it past the end.
    const from = Math.max(0, Math.min(y, this.total - height))
    const first = this.find(from - more)
    const end = this.find(from + height + more) + 1
    return keep === undefined ? { first, end } : { first: Math.min(first, keep), end: Math.max(end, keep + 1) }
  }

  private all(): Float64Array {
    if (this.tops) return this.tops
    const tops = new Float64Array(this.count + 1)
    this.blocks.forEach((block, i) => {
      tops[i + 1] = tops[i]! + (this.measured.get(block.key) ?? this.guessOf(block))
    })
    return (this.tops = tops)
  }

  private guessOf(block: Block): number {
    const known = this.guessed.get(block.key)
    if (known?.block === block) return known.height
    const height = guess(block)
    this.guessed.set(block.key, { block, height })
    return height
  }
}

/** Your message shows this many lines until it is opened. */
export const USER_LINES = 8

/** `text` to its `USER_LINES`th line, as wide as the column, and how many lines more there are. */
export function foldMessage(text: string): { text: string; more: number } {
  const lines = text.replace(/\n$/, "").split("\n")
  const rows = lines.map((line) => Math.max(1, Math.ceil(line.length / LINE_CHARS)))
  const total = rows.reduce((sum, n) => sum + n, 0)
  if (total <= USER_LINES) return { text: lines.join("\n"), more: 0 }
  const kept: string[] = []
  let left = USER_LINES
  for (let i = 0; left > 0; i++) {
    const line = lines[i]!
    // By code points, so no character is cut in two.
    kept.push(rows[i]! <= left ? line : [...line].slice(0, left * LINE_CHARS).join(""))
    left -= rows[i]!
  }
  return { text: kept.join("\n"), more: total - USER_LINES }
}
