// The Conn contract (src/wire/conn.ts): every transport, and the mem fake,
// registers these cases with connContract(name, makePair). A transport's
// test file calls it once; the cases are the same for all of them.

import { expect, test } from "bun:test"

import { Address } from "../../src/address"
import { envelope } from "../../src/envelope"
import { MsgIdGen } from "../../src/msgid"
import type { Conn } from "../../src/wire/conn"

/** Two connected ends. Each call returns a fresh pair. */
export type MakePair = () => Promise<[Conn, Conn]> | [Conn, Conn]

export function connContract(name: string, makePair: MakePair): void {
  const gen = new MsgIdGen()
  const a = Address.parse("h7://o/n/client/c")
  const b = Address.parse("h7://o/n")
  const env = (from: Address, to: Address, byte: number) => envelope("event", from, to, Uint8Array.of(byte), gen)

  test(`${name}: envelopes arrive in order both ways`, async () => {
    const [x, y] = await makePair()
    for (let i = 0; i < 3; i++) await x.send(env(a, b, i))
    await y.send(env(b, a, 9))
    expect((await y.recv())?.payload).toEqual(Uint8Array.of(0))
    expect((await y.recv())?.payload).toEqual(Uint8Array.of(1))
    expect((await y.recv())?.payload).toEqual(Uint8Array.of(2))
    expect((await x.recv())?.payload).toEqual(Uint8Array.of(9))
    await x.close()
    await y.close()
  })

  test(`${name}: recv is undefined once the peer closed`, async () => {
    const [x, y] = await makePair()
    await x.close()
    expect(await y.recv()).toBeUndefined()
    await y.close()
  })

  test(`${name}: send rejects after close`, async () => {
    const [x, y] = await makePair()
    await x.close()
    await expect(x.send(env(a, b, 0))).rejects.toThrow()
    await y.close()
  })
}
