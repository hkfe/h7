// Properties of the line reader and encoder, over many random
// inputs from a fixed seed (a failure names its seed and case, so it can
// be replayed): any split of the bytes gives the same lines, and what
// `encode` writes is one line the reader gives back.

import { describe, expect, test } from "bun:test"

import { encode } from "../src/connection/lines"
import { LineReader } from "./socket"

const RUNS = 300

/** A small seeded random source (mulberry32). */
function random(seed: number) {
  let a = seed >>> 0
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  const int = (lo: number, hi: number) => lo + Math.floor(next() * (hi - lo + 1))
  const pick = <T>(items: readonly T[]): T => items[int(0, items.length - 1)]!
  return { next, int, pick }
}

type Random = ReturnType<typeof random>

/** Text of 1 to 3 bytes a character, emoji, CR inside, never a line break. */
const PIECES = ["a", "Z", "0", " ", '"', "\\", "{", "}", "é", "ß", "€", "中", "😀", "👩‍💻", "\r", "\t", "\u0000", "\uFFFD"] as const

function text(r: Random, min = 0): string {
  let out = ""
  const n = r.int(min, 24)
  for (let i = 0; i < n; i++) out += r.pick(PIECES)
  return out
}

/** `bytes` cut at random places (inside characters too). */
function split(r: Random, bytes: Buffer): Buffer[] {
  const parts: Buffer[] = []
  let at = 0
  while (at < bytes.length) {
    const size = r.next() < 0.2 ? 0 : r.int(1, 9)
    parts.push(bytes.subarray(at, at + size))
    at += size
  }
  return parts
}

describe("line reader properties", () => {
  test("any split of the bytes gives the same lines", () => {
    for (let seed = 1; seed <= RUNS; seed++) {
      const r = random(seed)
      const lines: string[] = []
      let wire = ""
      for (let n = r.int(0, 6), i = 0; i < n; i++) {
        // A line that ends in CR would read as CRLF; an empty one is skipped.
        let line = text(r, 1)
        if (line.endsWith("\r")) line += "x"
        lines.push(line)
        wire += line + (r.next() < 0.5 ? "\r\n" : "\n")
      }
      // Bytes after the last line break wait for the rest.
      const open = r.next() < 0.5 ? text(r, 1) : ""
      const reader = new LineReader()
      const got = split(r, Buffer.from(wire + open)).flatMap((part) => reader.push(part))
      expect({ seed, got }).toEqual({ seed, got: lines })
      if (open && !open.endsWith("\r")) expect({ seed, rest: reader.push(Buffer.from("\n")) }).toEqual({ seed, rest: [open] })
    }
  })

  test("empty lines are skipped, wherever they are", () => {
    for (let seed = 1; seed <= RUNS; seed++) {
      const r = random(seed)
      const lines = Array.from({ length: r.int(1, 5) }, () => `{"n":${r.int(0, 99)}}`)
      const wire = lines.map((l) => "\n".repeat(r.int(0, 2)) + l + (r.next() < 0.5 ? "\r\n" : "\n")).join("")
      const reader = new LineReader()
      const got = split(r, Buffer.from(wire)).flatMap((part) => reader.push(part))
      expect({ seed, got }).toEqual({ seed, got: lines })
    }
  })
})

describe("encode properties", () => {
  /** Strings with lone halves of surrogate pairs and line breaks in them. */
  function odd(r: Random): string {
    const extra = ["\n", "\r\n", "\u2028", "\uD83D", "\uDE00", "\uD83D\uDE00", "\uDBFF", "\uDC00x"] as const
    let out = ""
    for (let n = r.int(0, 12), i = 0; i < n; i++) out += r.next() < 0.5 ? r.pick(PIECES) : r.pick(extra)
    return out
  }

  test("a message is one line the reader gives back, lone surrogates as U+FFFD", () => {
    for (let seed = 1; seed <= RUNS; seed++) {
      const r = random(seed)
      const value = odd(r)
      const line = encode({ type: "session.send", id: seed, session_id: "s1", text: value })
      expect(line.endsWith("\n")).toBe(true)
      expect(line.slice(0, -1).includes("\n")).toBe(false)
      const reader = new LineReader()
      const got = split(r, Buffer.from(line)).flatMap((part) => reader.push(part))
      expect(got.length).toBe(1)
      const back = JSON.parse(got[0]!) as { text: string }
      const fixed = value.replace(/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g, "\uFFFD")
      expect({ seed, text: back.text }).toEqual({ seed, text: fixed })
      // Valid UTF-8 both ways: nothing was lost to a replacement on the wire.
      expect(Buffer.from(got[0]!, "utf8").toString("utf8")).toBe(got[0]!)
    }
  })
})
