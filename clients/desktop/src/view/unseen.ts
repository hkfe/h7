// Text that is to be judged (a command, a file's name) with what draws as
// nothing, or as something else, drawn as an escape (`\t`, `<U+202E>`), and an
// approval's input part by part, for its card.
// The rules are the TUI's (view/text.ts and state/pager.ts).

/**
 * Tabs and other controls, bidi controls, zero-width and other format
 * characters, variation selectors, Hangul fillers and all else Unicode says
 * may be ignored, line and paragraph separators. Not those an emoji is
 * drawn with: U+FE0F after a pictograph, and a joiner between two.
 */
const UNSEEN =
  /(?!(?<=\p{Extended_Pictographic})\uFE0F)(?!(?<=\p{Extended_Pictographic}\uFE0F?\p{Emoji_Modifier}?)\u200D(?=\p{Extended_Pictographic}))[\p{Cc}\p{Cf}\p{Default_Ignorable_Code_Point}\u2028\u2029]/gu

/** Blanks that are no plain space, and a Braille cell with no dots: two words to the eye, one to a shell. */
const BLANKS = /[\u00a0\u1680\u2000-\u200a\u202f\u205f\u3000\u2800]/u
const UNSEEN_EXACT = new RegExp(`${UNSEEN.source}|${BLANKS.source}`, "gu")

/** What turns the order of the text after it. */
const TURNS = "\\u202a-\\u202e\\u2066-\\u2069"
const TURNING = new RegExp(`[${TURNS}]`, "gu")
const NOT_IN_A_LINE = new RegExp(`[\\p{Cc}${TURNS}]`, "gu")

/** Those that go into a copy without a sign of them. Not white space, the end of a keycap, or a joiner in a script whose letters it shapes (Persian, Hindi). */
const HIDDEN = new RegExp(`(?![\\t\\n\\r]|\\uFE0F\\u20E3|(?<=(?!\\p{Script=Latin})[\\p{L}\\p{M}])[\\u200c\\u200d])${UNSEEN.source}`, "u")

/** Whether `text` holds a character that does not show. */
export const hidesSome = (text: string): boolean => HIDDEN.test(text)

/** `text` read in the order it is written: what is seen is what is copied. */
export const straight = (text: string): string => text.replace(TURNING, "")

/** A title or a name to read, in one line and in its own order. Never for what is sent back. */
export const oneLine = (text: string): string => text.replace(NOT_IN_A_LINE, (c) => (/\s/.test(c) ? " " : ""))

/** How the lines of `text` end, if that is not only in a line feed: a card shows them all alike. None for a text of one line. */
export function lineEndings(text: string): "LF" | `CRLF${string}` | undefined {
  const all = text.split("\n").length - 1
  const crlf = text.split("\r\n").length - 1
  if (all === 0) return undefined
  if (crlf === 0) return "LF"
  return crlf === all ? "CRLF" : `CRLF on ${crlf} of ${all} lines`
}

/** A piece of text; `escape`: it stands for a character that does not show. */
export interface Seen {
  text: string
  escape: boolean
  /** Of an escape: the characters it stands for, which is what a copy of it gives. */
  was?: string
}

const escapeOf = (c: string) =>
  c === "\t" ? "\\t" : c === "\r" ? "\\r" : `<U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}>`

/**
 * `text` with an escape for each character that does not show, and for each
 * space that ends a line. Line breaks stay. `exact`: a command or a path,
 * where also a blank that is no plain space, and a CR that ends a line, are
 * other than they look; prose has both.
 */
export function reveal(text: string, exact = false): Seen[] {
  const unseen = exact ? UNSEEN_EXACT : UNSEEN
  const out: Seen[] = []
  const add = (piece: string, was?: string) => {
    const last = out.at(-1)
    if (piece === "") return
    if (last?.escape !== (was !== undefined)) return void out.push(was === undefined ? { text: piece, escape: false } : { text: piece, escape: true, was })
    last.text += piece
    if (was !== undefined) last.was += was
  }
  const lines = (exact ? text : text.replace(/\r\n/g, "\n")).split("\n")
  lines.forEach((line, i) => {
    if (i > 0) add("\n")
    // From the end: a regex looks through the rest of a long run of spaces for each of them.
    let end = line.length
    while (end > 0 && line[end - 1] === " ") end--
    let from = 0
    for (const found of line.slice(0, end).matchAll(unseen)) {
      add(line.slice(from, found.index))
      add(escapeOf(found[0]), found[0])
      from = found.index + found[0].length
    }
    add(line.slice(from, end))
    add("<U+0020>".repeat(line.length - end), line.slice(end))
  })
  return out
}

/** `text` in one line, with the escapes in it: for a tooltip, or where they have no colour of their own. */
export const revealed = (text: string): string =>
  reveal(text.trim())
    .map((piece) => piece.text)
    .join("")

/** One part of an input: a key of it with its value; no name for what the tool works on, or an input that is no record. */
export interface Part {
  name?: string
  text: string
  /** A command or a path: see `reveal`. */
  exact?: boolean
  /** What the text does not show: how its lines end, or that a number in it is not exact. */
  note?: string
}

/** What a tool works on: shown first, and without its name. */
const MAIN = ["command", "file_path", "notebook_path", "plan", "url", "query", "pattern", "description"]

/** Keys whose every character counts; in a plan or a question a no-break space is only good typing. */
const EXACT = new Set(["command", "file_path", "notebook_path", "path", "cwd", "url", "pattern", "glob"])

const written = (value: unknown): string => (typeof value === "string" ? value : (JSON.stringify(value, null, 2) ?? String(value)))

/**
 * Whether `value` has a whole number too large for JavaScript to hold: the
 * page reads 1234567890123456789 as ..800, while the tool gets what was
 * sent.
 */
export function inexact(value: unknown): boolean {
  if (typeof value === "number") return Number.isInteger(value) ? !Number.isSafeInteger(value) : !Number.isFinite(value)
  return typeof value === "object" && value !== null && Object.values(value).some(inexact)
}

const NOT_EXACT = "A number here is too large for this window to show exactly: its last digits may be others."

/** All of `input`, part by part; `drawn`: keys the card shows another way. */
export function parts(input: unknown, drawn: readonly string[] = []): Part[] {
  if (input === undefined || input === null) return []
  if (typeof input !== "object" || Array.isArray(input)) return [{ text: written(input), ...(inexact(input) && { note: NOT_EXACT }) }]
  const given = Object.entries(input).filter(([key]) => !drawn.includes(key))
  const main = MAIN.find((key) => given.some(([k, v]) => k === key && typeof v === "string" && v !== ""))
  const part = (key: string, value: unknown): Part => {
    const text = written(value)
    if (inexact(value)) return { text, ...(EXACT.has(key) && { exact: true }), note: NOT_EXACT }
    if (EXACT.has(key)) return { text, exact: true }
    const endings = lineEndings(text)
    return endings?.startsWith("CRLF") ? { text, note: `line endings: ${endings}` } : { text }
  }
  const rest = given.filter(([key]) => key !== main).map(([name, value]) => ({ name, ...part(name, value) }))
  return main === undefined ? rest : [part(main, (input as Record<string, unknown>)[main]), ...rest]
}
