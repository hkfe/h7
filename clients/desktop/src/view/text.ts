// Plugins' text, made safe to draw, and how many cells it takes: the page
// has no terminal to ask, and a Table's columns are as wide as their text.

/** Control characters, and the bidi controls that reorder what follows. */
const CONTROLS = /[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu

/** `text` safe to draw on one row: tabs become spaces and other control characters, newlines included, are dropped. */
export function oneRow(text: string): string {
  return text.replace(/\t/g, "    ").replace(CONTROLS, "")
}

/** What takes no cell of its own: marks on the letter before, joiners and other format characters. */
const NONE = /[\p{Mn}\p{Me}\p{Cf}\p{Cc}]/u
/** What is drawn two cells wide: East Asian letters and signs, and emoji. */
const WIDE = /[\u1100-\u115f\u2e80-\u303e\u3041-\ua4cf\ua960-\ua97f\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe6f\uff00-\uff60\uffe0-\uffe6\u{1f200}-\u{1f2ff}\u{20000}-\u{3fffd}]|\p{Emoji_Presentation}/u

/** The cells `text`, one row, takes in a monospace font; it is read only until it has `most`. */
export function width(text: string, most = Infinity): number {
  // Nearly all of it is this, and a table has thousands of cells.
  if (/^[\x20-\x7e]*$/.test(text)) return Math.min(most, text.length)
  let cells = 0
  let last = 0
  let joined = false
  for (const c of text) {
    if (cells >= most) return most
    if (c === "\u200d") joined = true
    // Asks for the picture of the sign before it.
    else if (c === "\ufe0f") {
      if (last === 1) cells += 1
      last = 2
    } else if (joined) joined = false
    else if (!NONE.test(c) && !(last === 2 && /\p{Emoji_Modifier}/u.test(c))) {
      last = WIDE.test(c) ? 2 : 1
      cells += last
    }
  }
  return Math.min(most, cells)
}

/** The style of text on rows of its own: a row is kept when it is empty, and what is too wide ends in `…`. */
export const ROWS: Record<string, string> = { "white-space": "pre", overflow: "hidden", "text-overflow": "ellipsis", "min-height": "1lh" }
