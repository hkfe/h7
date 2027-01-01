// 128-bit time-ordered message ids (spec 5): UUIDv7 as h7-kernel makes them
// (Plan 1A): 48 bits of unix ms, version 7, variant 10, then a 74-bit
// counter reseeded at random each millisecond and counted up within it, so
// one generator's ids strictly increase even if the clock goes back.

import { H7Error } from "./errors.js"
import { Codes } from "./gen/errors.js"

const MAX_MS = 2 ** 48 - 1
const COUNTER_END = 1n << 74n

export const NIL_ID = new Uint8Array(16)

export function randomBytes(n: number): Uint8Array {
  const b = new Uint8Array(n)
  crypto.getRandomValues(b)
  return b
}

export class MsgIdGen {
  private ms = -1
  private counter = 0n

  constructor(
    private readonly random: (n: number) => Uint8Array = randomBytes,
    /** Tests only: a smaller counter so the overflow can be reached. */
    private readonly counterEnd: bigint = COUNTER_END,
  ) {}

  next(nowMs: number = Date.now()): Uint8Array {
    const ms = Math.min(Math.max(0, Math.floor(nowMs)), MAX_MS)
    if (ms > this.ms) {
      this.ms = ms
      this.counter = this.seed()
    } else {
      this.counter += 1n
      if (this.counter >= this.counterEnd) {
        this.ms = Math.min(this.ms + 1, MAX_MS)
        this.counter = this.seed()
      }
    }
    const randA = this.counter >> 62n
    const randB = this.counter & ((1n << 62n) - 1n)
    let v = (BigInt(this.ms) << 80n) | (7n << 76n) | (randA << 64n) | (2n << 62n) | randB
    const out = new Uint8Array(16)
    for (let i = 15; i >= 0; i--) {
      out[i] = Number(v & 0xffn)
      v >>= 8n
    }
    return out
  }

  /** A random counter with its top bit clear, so a millisecond has room to count up. */
  private seed(): bigint {
    let v = 0n
    for (const b of this.random(10)) v = (v << 8n) | BigInt(b)
    return v & ((this.counterEnd >> 1n) - 1n)
  }
}

export function idHex(id: Uint8Array): string {
  return Array.from(id, (b) => b.toString(16).padStart(2, "0")).join("")
}

export function idFromHex(s: string): Uint8Array {
  if (!/^[0-9a-f]{32}$/.test(s)) throw H7Error.sdk(Codes.SDK_DECODE, `message id ${JSON.stringify(s)}`)
  return Uint8Array.from({ length: 16 }, (_, i) => Number.parseInt(s.slice(i * 2, i * 2 + 2), 16))
}

export function unixMs(id: Uint8Array): number {
  let ms = 0
  for (let i = 0; i < 6; i++) ms = ms * 256 + (id[i] ?? 0)
  return ms
}

export function compareIds(a: Uint8Array, b: Uint8Array): number {
  for (let i = 0; i < 16; i++) {
    const d = (a[i] ?? 0) - (b[i] ?? 0)
    if (d !== 0) return d < 0 ? -1 : 1
  }
  return 0
}
