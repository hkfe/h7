import { expect, test } from "bun:test"

import { followEvent, RESUBSCRIBE_MS } from "../src/client/events"
import { H7Error } from "../src/errors"
import type { Transport } from "../src/gen/transport"
import { fakeClock } from "../src/testing/clock"

/** A Transport whose subscribe streams a test ends, and whose events it sends. */
function setup() {
  const opens: { what: string; end: (e?: H7Error) => void }[] = []
  let fn: ((p: Uint8Array) => void) | undefined
  const none = async (): Promise<Uint8Array> => new Uint8Array()
  const t: Transport = {
    call: none,
    invoke: none,
    fire: () => {},
    listen: () => () => {},
    subscribe: (_s, _e, f) => {
      fn = f
      return () => (fn = undefined)
    },
    stream: (service, method, args) => {
      let end!: (e?: H7Error) => void
      const ended = new Promise<IteratorResult<Uint8Array>>((resolve, reject) => (end = (e) => (e ? reject(e) : resolve({ done: true, value: undefined }))))
      opens.push({ what: `${service} ${method} ${new TextDecoder().decode(args)}`, end })
      return { [Symbol.asyncIterator]: () => ({ next: () => ended, return: async () => (end(), { done: true, value: undefined }) }) }
    },
  }
  const clock = fakeClock()
  const seen: string[] = []
  const stop = followEvent(t, "accounts", "changed", () => seen.push("event"), () => seen.push("again"), clock)
  return { opens, clock, seen, stop, send: () => fn?.(new Uint8Array()) }
}

test("an event of a service arrives while its subscribe stream is open", () => {
  const w = setup()
  expect(w.opens.map((o) => o.what)).toEqual(["accounts subscribe changed"])
  w.send()
  expect(w.seen).toEqual(["event"])
  w.stop()
  w.send()
  expect(w.seen).toEqual(["event"])
})

test("a subscription that ended is opened again, except one that was refused or stopped", async () => {
  const rows: [string, H7Error | undefined, number | undefined][] = [
    ["a new connection", H7Error.sdk("h7/sdk_reconnected"), 0],
    ["a clean end", undefined, RESUBSCRIBE_MS],
    ["refused", H7Error.sdk("h7/sdk_decode"), undefined],
  ]
  for (const [name, end, after] of rows) {
    const w = setup()
    w.opens[0]!.end(end)
    await Bun.sleep(0)
    expect(w.clock.pending, name).toBe(after === undefined ? 0 : 1)
    if (after !== undefined) w.clock.advance(after)
    expect(w.seen, name).toEqual(after === undefined ? [] : ["again"])
    expect(w.opens.length, name).toBe(after === undefined ? 1 : 2)
    w.stop()
    await Bun.sleep(0)
    expect(w.clock.pending, name).toBe(0)
  }
})
