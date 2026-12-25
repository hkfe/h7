import { expect, test } from "bun:test"

import { H7Error } from "../src/errors"
import { encodeFrame, FrameReader } from "../src/frame"

test("frames are a varint length then the bytes, read across any split", () => {
  const a = new Uint8Array(300).fill(7)
  const b = Uint8Array.of(1, 2)
  const all = new Uint8Array([...encodeFrame(a), ...encodeFrame(b), ...encodeFrame(new Uint8Array())])
  expect(all[0]).toBe(0xac)
  expect(all[1]).toBe(0x02)
  for (const cut of [1, 2, 3, 150, 302, all.length]) {
    const r = new FrameReader(1 << 20)
    const got = [...r.push(all.slice(0, cut)), ...r.push(all.slice(cut))]
    expect(got).toEqual([a, b, new Uint8Array()])
  }
})

test("a frame over the limit or a broken length is a coded error", () => {
  const r = new FrameReader(10)
  expect(() => r.push(encodeFrame(new Uint8Array(11)))).toThrow(H7Error)
  const s = new FrameReader(10)
  try {
    s.push(new Uint8Array(11).fill(0xff))
    throw new Error("read a broken varint")
  } catch (e) {
    expect((e as H7Error).code).toBe("h7/sdk_bad_frame")
  }
})
