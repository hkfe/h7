// Length-delimited frames for the pipe (Plan 3 decision 1): an unsigned
// LEB128 varint length, then the envelope bytes.

import { H7Error } from "./errors.js"
import { Codes } from "./gen/errors.js"

const MAX_VARINT = 10

export function encodeFrame(msg: Uint8Array): Uint8Array {
  const head: number[] = []
  let n = msg.length
  while (n >= 0x80) {
    head.push((n % 0x80) | 0x80)
    n = Math.floor(n / 0x80)
  }
  head.push(n)
  const out = new Uint8Array(head.length + msg.length)
  out.set(head)
  out.set(msg, head.length)
  return out
}

/**
 * Reads frames out of a byte stream cut anywhere. Chunks are kept as they
 * came and each byte is copied once, into the frame it belongs to, so a
 * large frame read in many small chunks costs its size, not its square.
 * Chunks are retained: do not reuse a buffer after pushing it.
 */
export class FrameReader {
  private chunks: Uint8Array[] = []
  private total = 0
  /** The head frame's varint length and body length, once read. */
  private head: { varint: number; body: number } | undefined

  constructor(private readonly maxFrame: number) {}

  /** Adds bytes and returns every frame now whole, in order. */
  push(chunk: Uint8Array): Uint8Array[] {
    if (chunk.length > 0) {
      this.chunks.push(chunk)
      this.total += chunk.length
    }
    const out: Uint8Array[] = []
    for (;;) {
      if (!this.head) {
        this.head = this.readHead()
        if (!this.head) return out
      }
      if (this.total < this.head.varint + this.head.body) return out
      this.take(this.head.varint)
      out.push(this.take(this.head.body))
      this.head = undefined
    }
  }

  /** The varint at the front, if it is whole; throws if it is broken or too large. */
  private readHead(): { varint: number; body: number } | undefined {
    let len = 0
    let i = 0
    for (const c of this.chunks) {
      for (const b of c) {
        if (i === MAX_VARINT - 1 && b > 1) throw H7Error.sdk(Codes.SDK_BAD_FRAME, "a frame length longer than 64 bits")
        len += (b & 0x7f) * 2 ** (7 * i)
        i++
        if ((b & 0x80) === 0) {
          if (len > this.maxFrame) throw H7Error.sdk(Codes.SDK_FRAME_TOO_LARGE, `${len} bytes, the limit is ${this.maxFrame}`)
          return { varint: i, body: len }
        }
        if (i >= MAX_VARINT) throw H7Error.sdk(Codes.SDK_BAD_FRAME, "a frame length longer than 10 bytes")
      }
    }
    return undefined
  }

  /** Removes the first `n` bytes (n <= total) and returns them as one array. */
  private take(n: number): Uint8Array {
    const out = new Uint8Array(n)
    let at = 0
    while (at < n) {
      const c = this.chunks[0] as Uint8Array
      const k = Math.min(c.length, n - at)
      out.set(c.subarray(0, k), at)
      at += k
      if (k === c.length) this.chunks.shift()
      else this.chunks[0] = c.subarray(k)
    }
    this.total -= n
    return out
  }
}
