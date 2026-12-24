// What goes with a message besides what is typed: pictures, and long pastes
// folded away. In the text box each is a mark (`[Image #1]`, `[Pasted 12
// lines]`) that stands for it. The limits are the TUI's
// (clients/tui/src/input/attach.ts), which are the server's.

import type { Attachment } from "../protocol"

/** A picture as the protocol takes it: its media type and its bytes, base64. */
export interface Picture {
  media_type: string
  data: string
}

/** What a mark in the text stands for. No two in a draft have the same mark. */
export type Chip = { readonly mark: string } & ({ readonly kind: "image"; readonly image: Picture } | { readonly kind: "text"; readonly text: string })

/** What is written and not sent yet. Never changed in place: an edit makes another. */
export interface Draft {
  readonly text: string
  /** Those whose mark is no longer in the text do not go, but stay: undoing the edit brings them back. */
  readonly chips: readonly Chip[]
  /**
   * It was sent once under this id, and nobody knows whether it went. Sent
   * again as it is, in that thread, it keeps the id, and the server sends
   * it at most once. An edit drops it.
   */
  readonly sent?: { readonly session_id: string; readonly id: string }
}

/** A message as it goes: long pastes put in, the pictures in the order of their marks. */
export interface Message {
  text: string
  pictures: Picture[]
}

export const EMPTY: Draft = { text: "", chips: [] }

/** The largest picture, as base64. */
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024
/** The most pixels a picture may have on a side. */
export const MAX_IMAGE_SIDE = 8000
export const MAX_IMAGES = 10
/** The most a message takes: its text as JSON, and its pictures' base64. */
export const MAX_MESSAGE = 12 * 1024 * 1024

/** A paste of more lines, or of more characters, is folded into a mark. */
const PASTE_LINES = 10
const PASTE_CHARS = 1000

/** Where a chip's mark stands in the text: `[from, to)`. */
export interface Mark {
  readonly from: number
  readonly to: number
  readonly chip: Chip
}

/** The marks in the text, in order. A chip stands at the first place its mark is: a copy of it later is text. */
export function marks(draft: Draft): Mark[] {
  return draft.chips
    .map((chip) => ({ chip, from: draft.text.indexOf(chip.mark) }))
    .filter(({ from }) => from >= 0)
    .map(({ chip, from }) => ({ chip, from, to: from + chip.mark.length }))
    .sort((a, b) => a.from - b.from)
}

/** The chips still in the text, in the order of their marks. */
export const present = (draft: Draft): Chip[] => marks(draft).map(({ chip }) => chip)

export const isEmpty = (draft: Draft) => draft.text.trim() === ""

/** Line ends as `\n`, and no control character but that and a tab. */
export function clean(text: string): string {
  return text.replace(/\r\n?/g, "\n").replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f]/g, "")
}

/** The message `draft` is: a picture's mark stays in the text, as Claude is told of it by that. */
export function messageOf(draft: Draft): Message {
  const found = marks(draft)
  let text = ""
  let at = 0
  // In one pass: a pasted text may have a mark's words in it.
  for (const { from, to, chip } of found) {
    text += draft.text.slice(at, from) + (chip.kind === "text" ? chip.text : chip.mark)
    at = to
  }
  text = clean(text + draft.text.slice(at)).trimEnd()
  return { text, pictures: found.flatMap(({ chip }) => (chip.kind === "image" ? [chip.image] : [])) }
}

/** As the request carries them. */
export const attachmentsOf = (pictures: readonly Picture[]): Attachment[] => pictures.map(({ media_type, data }) => ({ kind: "image", media_type, data }))

/** Why `message` cannot go, if it cannot. */
export function tooBig({ text, pictures }: Message): string | undefined {
  if (pictures.length > MAX_IMAGES) return `${pictures.length} images: a message takes at most ${MAX_IMAGES}`
  const size = new TextEncoder().encode(JSON.stringify(text)).length + pictures.reduce((sum, { data }) => sum + data.length, 0)
  if (size <= MAX_MESSAGE) return undefined
  return `This message is ${(size / 1024 / 1024).toFixed(1)} MB: a message can be at most 12 MB, images included`
}

/** The mark `base` makes, with a number if `draft` has it already. */
function markOf(draft: Draft, base: string): string {
  const taken = (mark: string) => draft.text.includes(mark) || draft.chips.some((chip) => chip.mark === mark)
  let mark = `[${base}]`
  for (let n = 2; taken(mark); n++) mark = `[${base} #${n}]`
  return mark
}

/** The chip a paste of `text` is folded into; none for a short one, which goes in as it is. */
export function pasted(draft: Draft, raw: string): Chip | undefined {
  const text = clean(raw)
  const lines = text.replace(/\n$/, "").split("\n").length
  const chars = [...text].length
  if (lines <= PASTE_LINES && chars <= PASTE_CHARS) return undefined
  return { kind: "text", mark: markOf(draft, lines > 1 ? `Pasted ${lines} lines` : `Pasted ${chars} chars`), text }
}

/** The chip of a picture. */
export function pictured(draft: Draft, image: Picture): Chip {
  let n = 1
  while (draft.text.includes(`[Image #${n}]`) || draft.chips.some((chip) => chip.mark === `[Image #${n}]`)) n++
  return { kind: "image", mark: `[Image #${n}]`, image }
}

/** Why a file that is no picture cannot go. */
export const NO_PICTURE = "that is not a PNG, JPEG, GIF or WebP image"

/** A picture's media type from its first bytes. */
export function sniff(bytes: Uint8Array): string | undefined {
  const starts = (...b: number[]) => b.every((v, i) => bytes[i] === v)
  if (starts(0x89, 0x50, 0x4e, 0x47)) return "image/png"
  if (starts(0xff, 0xd8, 0xff)) return "image/jpeg"
  if (starts(0x47, 0x49, 0x46, 0x38)) return "image/gif"
  if (starts(0x52, 0x49, 0x46, 0x46) && bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50) return "image/webp"
  return undefined
}

/** A picture's width and height from its header, if it can tell. */
export function dimensions(bytes: Uint8Array, media_type: string): [number, number] | undefined {
  const at = (i: number) => bytes[i] ?? 0
  const be16 = (i: number) => (at(i) << 8) | at(i + 1)
  const le16 = (i: number) => at(i) | (at(i + 1) << 8)
  const be32 = (i: number) => ((at(i) << 24) >>> 0) + (at(i + 1) << 16) + (at(i + 2) << 8) + at(i + 3)
  const le24 = (i: number) => at(i) | (at(i + 1) << 8) | (at(i + 2) << 16)
  switch (media_type) {
    case "image/png":
      // The IHDR chunk comes first: width and height at 16 and 20.
      return bytes.length >= 24 ? [be32(16), be32(20)] : undefined
    case "image/gif":
      return bytes.length >= 10 ? [le16(6), le16(8)] : undefined
    case "image/webp": {
      const kind = String.fromCharCode(at(12), at(13), at(14), at(15))
      if (kind === "VP8 " && bytes.length >= 30) return [le16(26) & 0x3fff, le16(28) & 0x3fff]
      if (kind === "VP8L" && bytes.length >= 25) {
        const b = (at(21) | (at(22) << 8) | (at(23) << 16) | (at(24) << 24)) >>> 0
        return [(b & 0x3fff) + 1, ((b >>> 14) & 0x3fff) + 1]
      }
      if (kind === "VP8X" && bytes.length >= 30) return [le24(24) + 1, le24(27) + 1]
      return undefined
    }
    case "image/jpeg": {
      // Markers to the first start of frame (SOF0-SOF15 but DHT, JPG and DAC).
      let i = 2
      while (i + 9 < bytes.length) {
        if (at(i) !== 0xff) return undefined
        const marker = at(i + 1)
        if (marker === 0xff) {
          i++
          continue
        }
        if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) return [be16(i + 7), be16(i + 5)]
        // Markers without a length.
        if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd9)) {
          i += 2
          continue
        }
        i += 2 + be16(i + 2)
      }
      return undefined
    }
    default:
      return undefined
  }
}

/** Why a picture of `size` bytes is too large, if it is. */
function overSize(size: number): string | undefined {
  if (Math.ceil(size / 3) * 4 <= MAX_IMAGE_BYTES) return undefined
  return `that image is ${(size / 1024 / 1024).toFixed(1)} MB: images can be at most ${((MAX_IMAGE_BYTES / 4) * 3) / 1024 / 1024} MB`
}

function base64(bytes: Uint8Array): string {
  // In parts: a call takes only so many arguments. Each is whole threes, so no `=` comes inside.
  const PART = 0x6000
  let out = ""
  for (let i = 0; i < bytes.length; i += PART) out += btoa(String.fromCharCode(...bytes.subarray(i, i + PART)))
  return out
}

/** The picture `bytes` are, or why it cannot go. Nothing is made smaller, as in the TUI. */
export function pictureOf(bytes: Uint8Array): Picture | string {
  const media_type = sniff(bytes)
  if (!media_type) return NO_PICTURE
  const over = overSize(bytes.length)
  if (over !== undefined) return over
  const size = dimensions(bytes, media_type)
  if (size && Math.max(...size) > MAX_IMAGE_SIDE) return `that image is ${size[0]}x${size[1]} pixels: images can be at most ${MAX_IMAGE_SIDE} pixels on a side`
  return { media_type, data: base64(bytes) }
}

/** The picture in `file`, or why it cannot go. By its bytes, not by its name. */
export async function readPicture(file: Blob): Promise<Picture | string> {
  try {
    // First what tells it is one, and its size: a film dropped by mistake is not read whole.
    if (!sniff(new Uint8Array(await file.slice(0, 16).arrayBuffer()))) return NO_PICTURE
    return overSize(file.size) ?? pictureOf(new Uint8Array(await file.arrayBuffer()))
  } catch (error) {
    return `could not read that file: ${(error as Error).message}`
  }
}

/** A picture as an address the content security policy lets the page show. */
export const previewOf = (picture: Picture) => `data:${picture.media_type};base64,${picture.data}`

// The marks in a text box, which knows nothing of them: the caret never stops
// inside one, and an edit takes it whole. Broken, it would lose what it stands for.

/** What is selected; the caret when both are the same. */
export interface Selected {
  readonly start: number
  readonly end: number
}

/**
 * `now` with no end of it inside a mark. `was`: before a key moved it, so
 * one that stepped into a mark goes on to its other side; none when the
 * pointer did it: the caret then goes to the nearer side, a selection takes
 * in the whole mark.
 */
export function settle(found: readonly Mark[], now: Selected, was?: Selected): Selected {
  const inside = (at: number) => found.find(({ from, to }) => at > from && at < to)
  const across = (mark: Mark, before: number | undefined) => (before === mark.from ? mark.to : before === mark.to ? mark.from : undefined)
  if (now.start === now.end) {
    const mark = inside(now.start)
    if (!mark) return now
    // The end of the selection the key moved is not known: either may be it.
    const to = across(mark, was?.start) ?? across(mark, was?.end) ?? (now.start - mark.from < mark.to - now.start ? mark.from : mark.to)
    return { start: to, end: to }
  }
  const [first, last] = [inside(now.start), inside(now.end)]
  const start = first ? (across(first, was?.start) ?? first.from) : now.start
  const end = last ? (across(last, was?.end) ?? last.to) : now.end
  return start <= end ? { start, end } : { start: end, end: end }
}

/** The mark that a deletion at the caret takes whole. */
export const markAt = (found: readonly Mark[], caret: number, back: boolean): Mark | undefined =>
  found.find(({ from, to }) => (back ? caret > from && caret <= to : caret >= from && caret < to))

/**
 * An edit made `text` of the draft and broke a mark (a line deleted from
 * its middle, words dropped into it): what to put in the place of what part
 * of `text`, so that the mark is gone whole, or whole beside what came.
 */
export function mended(draft: Draft, text: string): { from: number; to: number; put: string } | undefined {
  const old = draft.text
  const broken = marks(draft).filter(({ chip }) => !text.includes(chip.mark))
  if (broken.length === 0) return undefined
  const most = Math.min(old.length, text.length)
  let head = 0
  while (head < most && old[head] === text[head]) head++
  let tail = 0
  while (tail < most - head && old[old.length - 1 - tail] === text[text.length - 1 - tail]) tail++
  /** What was taken out of the old text; what came in its place is `text` from `head` to `text.length - tail`. */
  const cut = { from: head, to: old.length - tail }
  const came = text.slice(head, text.length - tail)
  if (cut.from === cut.to) {
    // Nothing was taken out: something came into the middle of one.
    const mark = broken.find(({ from, to }) => from < head && to > head)
    return mark && { from: mark.from, to: mark.to + came.length, put: mark.chip.mark + came }
  }
  const touched = broken.filter(({ from, to }) => from < cut.to && to > cut.from)
  if (touched.length === 0) return undefined
  const from = Math.min(cut.from, touched[0]!.from)
  const to = Math.max(cut.to, touched.at(-1)!.to)
  if (from === cut.from && to === cut.to) return undefined
  return { from, to: to + text.length - old.length, put: came }
}

/**
 * Whether a paste that has files and text is meant as text: a program that
 * copies a table gives a picture of it too. A file copied in a file manager
 * has its name as text, but no HTML; a picture in a page has HTML, but no text.
 */
export const meansText = (types: readonly string[], text: string) => text !== "" && types.includes("text/html")
