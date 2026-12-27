// Pictures and long pastes: what becomes a chip, each limit, what is sent,
// and the marks in the text staying whole. Mostly the TUI's attach.test.ts
// and composer.test.ts.

import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"

import {
  attachmentsOf,
  type Chip,
  dimensions,
  type Draft,
  EMPTY,
  marks,
  markAt,
  MAX_IMAGE_BYTES,
  MAX_IMAGE_SIDE,
  MAX_IMAGES,
  MAX_MESSAGE,
  meansText,
  mended,
  messageOf,
  NO_PICTURE,
  pasted,
  type Picture,
  pictured,
  pictureOf,
  present,
  previewOf,
  readPicture,
  settle,
  sniff,
  tooBig,
} from "../src/state/attachments"

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3])
const JPEG = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 9, 9])
const base64 = (bytes: Uint8Array) => Buffer.from(bytes).toString("base64")
const png: Picture = { media_type: "image/png", data: base64(PNG) }
const jpeg: Picture = { media_type: "image/jpeg", data: base64(JPEG) }

/** `draft` with `chip` at its end. */
const plus = (draft: Draft, chip: Chip): Draft => ({ text: draft.text + chip.mark, chips: [...draft.chips, chip] })
const typed = (draft: Draft, text: string): Draft => ({ ...draft, text: draft.text + text })
const paste = (draft: Draft, text: string): Draft => plus(draft, pasted(draft, text)!)
const lines = (n: number, word = "line") => Array.from({ length: n }, (_, i) => `${word} ${i}`).join("\n")

/** A file of `size` bytes that starts as `start` does. */
const large = (start: Uint8Array, size: number) => {
  const bytes = new Uint8Array(size)
  bytes.set(start)
  return bytes
}

/** The start of a PNG of that many pixels. */
const pngOf = (width: number, height: number) => {
  const bytes = new Uint8Array(33)
  bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52])
  new DataView(bytes.buffer).setUint32(16, width)
  new DataView(bytes.buffer).setUint32(20, height)
  return bytes
}

describe("a picture", () => {
  test("is known by its bytes, not by its name", async () => {
    expect(sniff(PNG)).toBe("image/png")
    expect(sniff(JPEG)).toBe("image/jpeg")
    expect(sniff(new TextEncoder().encode("GIF89a"))).toBe("image/gif")
    expect(sniff(new TextEncoder().encode("RIFF1234WEBPVP8 "))).toBe("image/webp")
    expect(sniff(new TextEncoder().encode("RIFF1234WAVE"))).toBeUndefined()
    expect(await readPicture(new File([PNG], "notes.txt", { type: "text/plain" }))).toEqual(png)
    for (const wrong of ["hello", "", "<svg xmlns='http://www.w3.org/2000/svg'/>"]) {
      expect(await readPicture(new File([wrong], "a.png", { type: "image/png" }))).toBe(NO_PICTURE)
    }
  })

  test("goes as base64 of all its bytes, in no matter how many parts", () => {
    for (const size of [11, 12, 13, 0x6000 - 1, 0x6000, 0x6000 + 1, 100_000]) {
      const bytes = large(PNG, size).map((b, i) => (i < 24 ? b : (i * 31) & 255))
      expect((pictureOf(bytes) as Picture).data).toBe(base64(bytes))
    }
  })

  test("is at most 5 MiB as base64: 3.75 MB", async () => {
    const most = (MAX_IMAGE_BYTES / 4) * 3
    expect((pictureOf(large(PNG, most)) as Picture).data.length).toBe(MAX_IMAGE_BYTES)
    expect(typeof pictureOf(large(PNG, most + 1))).toBe("string")
    expect(pictureOf(large(PNG, Math.round(4.4 * 1024 * 1024)))).toBe("that image is 4.4 MB: images can be at most 3.75 MB")
  })

  test("a large file is refused by its start and size, not read whole", async () => {
    let read = 0
    const file = (start: Uint8Array) =>
      ({
        size: 9 * 1024 ** 3,
        slice: () => new Blob([start.slice()]),
        arrayBuffer: async () => {
          read++
          return new ArrayBuffer(0)
        },
      }) as unknown as Blob
    expect(await readPicture(file(PNG))).toContain("images can be at most 3.75 MB")
    expect(await readPicture(file(new Uint8Array(16)))).toBe(NO_PICTURE)
    expect(read).toBe(0)
  })

  test("a file that cannot be read says so", async () => {
    const gone = { size: 9, slice: () => ({ arrayBuffer: () => Promise.reject(new Error("it is gone")) }) } as unknown as Blob
    expect(await readPicture(gone)).toBe("could not read that file: it is gone")
  })

  test("is at most 8000 pixels wide and high", () => {
    expect(pictureOf(pngOf(9000, 10))).toBe("that image is 9000x10 pixels: images can be at most 8000 pixels on a side")
    expect(typeof pictureOf(pngOf(10, MAX_IMAGE_SIDE + 1))).toBe("string")
    expect(typeof pictureOf(pngOf(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE))).toBe("object")
    const gif = new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x50, 0x1f, 0x02, 0x00])
    expect(dimensions(gif, "image/gif")).toEqual([8016, 2])
    // SOI, an APP0 segment, then SOF0 with height 9001 and width 20.
    const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xc0, 0x00, 0x11, 8, 0x23, 0x29, 0x00, 0x14, 3, 0, 0])
    expect(dimensions(jpeg, "image/jpeg")).toEqual([20, 9001])
    expect(typeof pictureOf(jpeg)).toBe("string")
    const webp = (kind: string, at: number, bytes: number[]) => {
      const file = new Uint8Array(30)
      file.set(new TextEncoder().encode(`RIFF1234WEBP${kind}`))
      file.set(bytes, at)
      return dimensions(file, "image/webp")
    }
    expect(webp("VP8 ", 26, [0x40, 0x1f, 0x02, 0x00])).toEqual([8000, 2])
    expect(webp("VP8L", 21, [0x3f, 0x1f, 0x00, 0x00])).toEqual([8000, 1])
    expect(webp("VP8X", 24, [0x40, 0x1f, 0x00, 0x01, 0x00, 0x00])).toEqual([8001, 2])
    // Too short to tell: the server says what it thinks of it.
    expect(dimensions(PNG, "image/png")).toBeUndefined()
  })

  test("shows from an address the page's policy allows", () => {
    expect(previewOf(png)).toBe(`data:image/png;base64,${png.data}`)
    const { app } = JSON.parse(readFileSync(join(import.meta.dir, "../src-tauri/tauri.conf.json"), "utf8"))
    for (const policy of [app.security.csp, app.security.devCsp]) expect(policy).toMatch(/img-src 'self' data:/)
    // Else the webview takes a drop, and the page never hears of it.
    for (const window of app.windows) expect(window.dragDropEnabled).toBe(false)
  })
})

describe("a message", () => {
  test("keeps a picture's mark in its text, and has the pictures in the order of the marks", () => {
    let draft = plus(typed(EMPTY, "compare "), pictured(EMPTY, png))
    draft = plus(typed(draft, " and "), pictured(draft, jpeg))
    expect(draft.text).toBe("compare [Image #1] and [Image #2]")
    expect(messageOf(draft)).toEqual({ text: draft.text, pictures: [png, jpeg] })
    expect(messageOf({ ...draft, text: "[Image #2] before [Image #1]" }).pictures).toEqual([jpeg, png])
    expect(attachmentsOf([png])).toEqual([{ kind: "image", media_type: "image/png", data: png.data }])
  })

  test("a chip whose mark is gone does not go, and comes back with it", () => {
    const draft = plus(EMPTY, pictured(EMPTY, png))
    const without = { ...draft, text: "none" }
    expect(present(without)).toEqual([])
    expect(messageOf(without).pictures).toEqual([])
    // Its number is not given again: undo could bring it back beside another.
    expect(pictured(without, jpeg).mark).toBe("[Image #2]")
    expect(messageOf({ ...without, text: draft.text }).pictures).toEqual([png])
  })

  test("a mark written twice stands for its picture or paste once", () => {
    const draft = paste(EMPTY, lines(12))
    expect(messageOf(typed(draft, ` ${draft.text}`)).text).toBe(`${lines(12)} [Pasted 12 lines]`)
    const picture = plus(EMPTY, pictured(EMPTY, png))
    expect(messageOf(typed(picture, picture.text)).pictures).toEqual([png])
  })

  test("takes at most ten images", () => {
    expect(tooBig({ text: "hi", pictures: Array(MAX_IMAGES).fill(png) })).toBeUndefined()
    expect(tooBig({ text: "hi", pictures: Array(MAX_IMAGES + 1).fill(png) })).toBe("11 images: a message takes at most 10")
  })

  test("takes at most 12 MB, images included, its text as JSON", () => {
    const shot = { media_type: "image/png", data: "A".repeat(5_600_000) }
    expect(tooBig({ text: "see", pictures: [shot, shot] })).toBeUndefined()
    expect(tooBig({ text: "see", pictures: [shot, shot, shot] })).toBe("This message is 16.0 MB: a message can be at most 12 MB, images included")
    // The two quotes count.
    expect(tooBig({ text: "x".repeat(MAX_MESSAGE - 2), pictures: [] })).toBeUndefined()
    expect(tooBig({ text: "x".repeat(MAX_MESSAGE - 1), pictures: [] })).toContain("at most 12 MB")
    expect(tooBig({ text: "é".repeat(MAX_MESSAGE / 2), pictures: [] })).toContain("at most 12 MB")
  })
})

describe("a paste", () => {
  test("of more than ten lines or a thousand characters is folded, and sent as it was", () => {
    expect(pasted(EMPTY, lines(10))).toBeUndefined()
    expect(pasted(EMPTY, `${lines(10)}\n`)).toBeUndefined()
    expect(pasted(EMPTY, lines(11))?.mark).toBe("[Pasted 11 lines]")
    expect(pasted(EMPTY, "x".repeat(1000))).toBeUndefined()
    expect(pasted(EMPTY, "x".repeat(1001))?.mark).toBe("[Pasted 1001 chars]")
    // As the user counts them.
    expect(pasted(EMPTY, "😀".repeat(1000))).toBeUndefined()
    const draft = typed(paste(typed(EMPTY, "see "), lines(12)), " there")
    expect(draft.text).toBe("see [Pasted 12 lines] there")
    expect(messageOf(draft)).toEqual({ text: `see ${lines(12)} there`, pictures: [] })
  })

  test("two alike have marks of their own", () => {
    const draft = paste(paste(EMPTY, lines(12, "a")), lines(12, "b"))
    expect(draft.text).toBe("[Pasted 12 lines][Pasted 12 lines #2]")
    expect(messageOf(draft).text).toBe(lines(12, "a") + lines(12, "b"))
  })

  test("with another's mark in its words keeps those words", () => {
    const first = `${lines(12)}\nsee [Pasted 11 lines]`
    const draft = paste(typed(paste(EMPTY, first), " "), lines(11, "b"))
    expect(draft.text).toBe("[Pasted 13 lines] [Pasted 11 lines]")
    expect(messageOf(draft).text).toBe(`${first} ${lines(11, "b")}`)
  })

  test("has the line ends of this system or another as one, and no control characters", () => {
    expect(pasted(EMPTY, lines(12).replaceAll("\n", "\r\n"))).toMatchObject({ mark: "[Pasted 12 lines]", text: lines(12) })
    expect(messageOf({ text: "x\x1b[31my\x07\b\x7f\tz\r\nw", chips: [] }).text).toBe("x[31my\tz\nw")
  })

  test("that has files too is text only when a program gave a picture of its text", () => {
    // A spreadsheet's cells, a file in a file manager, a picture in a page.
    expect(meansText(["text/plain", "text/html", "Files"], "a\tb")).toBe(true)
    expect(meansText(["text/plain", "Files"], "shot.png")).toBe(false)
    expect(meansText(["text/html", "Files"], "")).toBe(false)
  })
})

describe("a mark in the text stays whole", () => {
  const draft: Draft = { text: "ab[Image #1]cd", chips: [pictured(EMPTY, png)] }
  const found = marks(draft)
  const [from, to] = [2, 12]
  const caret = (at: number) => ({ start: at, end: at })

  test("a key takes the caret over it, the pointer to its nearer side", () => {
    expect(found).toMatchObject([{ from, to }])
    expect(settle(found, caret(from + 1), caret(from))).toEqual(caret(to))
    expect(settle(found, caret(to - 1), caret(to))).toEqual(caret(from))
    // A word at a time, from either side.
    expect(settle(found, caret(from + 6), caret(from))).toEqual(caret(to))
    expect(settle(found, caret(to - 2), caret(to))).toEqual(caret(from))
    expect(settle(found, caret(from + 2))).toEqual(caret(from))
    expect(settle(found, caret(to - 2))).toEqual(caret(to))
    for (const at of [0, from, to, 14]) expect(settle(found, caret(at), caret(from))).toEqual(caret(at))
  })

  test("a selection takes it in whole, and lets go of it whole", () => {
    // shift and right, then back.
    expect(settle(found, { start: from, end: from + 1 }, caret(from))).toEqual({ start: from, end: to })
    expect(settle(found, { start: from, end: to - 1 }, { start: from, end: to })).toEqual(caret(from))
    // shift and left from its end.
    expect(settle(found, { start: to - 1, end: to }, caret(to))).toEqual({ start: from, end: to })
    // The pointer, from its middle to its middle.
    expect(settle(found, { start: from + 3, end: to - 3 })).toEqual({ start: from, end: to })
    expect(settle(found, { start: 0, end: 14 })).toEqual({ start: 0, end: 14 })
  })

  test("Backspace after it and Delete before it take it whole", () => {
    expect(markAt(found, to, true)?.chip.mark).toBe("[Image #1]")
    expect(markAt(found, from, false)?.chip.mark).toBe("[Image #1]")
    expect(markAt(found, from, true)).toBeUndefined()
    expect(markAt(found, to, false)).toBeUndefined()
    expect(markAt(found, 1, false)).toBeUndefined()
  })

  /** `text` once mended. */
  const mend = (of: Draft, text: string) => {
    const change = mended(of, text)
    return change ? text.slice(0, change.from) + change.put + text.slice(change.to) : text
  }

  test("an edit that broke it takes the rest of it too", () => {
    // To the start of a line that wrapped in it, to the end of one, and a part of it.
    expect(mend(draft, "ab[Imd")).toBe("abd")
    expect(mend(draft, "e #1]cd")).toBe("cd")
    expect(mend(draft, "ab[Im #1]cd")).toBe("abcd")
    // Replaced by words.
    expect(mend(draft, "ab[ImaNEW1]cd")).toBe("abNEWcd")
    const two: Draft = { text: "[Image #1]-[Image #2]", chips: [...draft.chips, pictured(draft, jpeg)] }
    expect(mend(two, "[Imagege #2]")).toBe("")
    expect(mend(two, "[Image #1]-[Ima")).toBe("[Image #1]-")
  })

  test("words that came into it go after it", () => {
    expect(mend(draft, "ab[ImaNEWge #1]cd")).toBe("ab[Image #1]NEWcd")
  })

  test("an edit beside it, or that took it whole, is left alone", () => {
    for (const text of ["ab[Image #1]cde", "[Image #1]cd", "abcd", "a", ""]) expect(mended(draft, text)).toBeUndefined()
    // Which of two brackets went is not to be told.
    const bracket: Draft = { text: "[[Image #1]", chips: draft.chips }
    expect(mended(bracket, "[Image #1]")).toBeUndefined()
  })
})
