// The dialer's reconnect rules (Plan 12 Task 7): redial backoff doubles
// from redialInitialMs and caps at redialMaxMs, resets after a good
// connection, maxRedials gives up with a coded error, a fatal refusal
// never redials, and the outbox and inbox survive reconnects so what was
// queued or unacked is written again, in order, and delivered once.
//
// Timings are real (the dialer sleeps with setTimeout), so the delays are
// small (5 to 40 ms) and checked within 40%, plus a few ms of slack on the
// upper side for a busy box.

import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { type Envelope, envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { AsyncQueue } from "../src/queue"
import { wireConfig, type WireConfig } from "../src/wire/config"
import { type Conn, memPair } from "../src/wire/conn"
import { Dialer, type DialFn, FATAL_CODES, type LinkStatus } from "../src/wire/dialer"
import { acceptHandshake, nodeHello } from "../src/wire/handshake"
import { Inbox } from "../src/wire/inbox"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { Link } from "../src/wire/link"
import { Outbox } from "../src/wire/outbox"

const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")
const GW = Address.parse("h7://you/laptop/gateway/main")
const INITIAL = 5
const MAX = 40
const cfg = wireConfig({ handshakeTimeoutMs: 1000, redialInitialMs: INITIAL, redialMaxMs: MAX })

const SLACK_MS = 4

function near(got: number, want: number): boolean {
  return got >= want * 0.6 && got <= want * 1.4 + SLACK_MS
}

async function until(what: string, f: () => boolean, ms = 2000): Promise<void> {
  const end = performance.now() + ms
  while (!f()) {
    if (performance.now() > end) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(1)
  }
}

interface NodeOpts {
  admit?: () => boolean
  /** Return false to refuse (busy), "drop" to deliver and then cut the connection before the ack. */
  deliver?: (env: Envelope) => boolean | "drop"
  /** Connection n (0 first, decided at dial time) handshakes and then never answers anything. */
  silent?: (n: number) => boolean
  echo?: boolean
}

/**
 * A node over memPair whose outbox and inbox outlive its connections, as
 * the real gateway's session does: a resent envelope is a duplicate to it.
 */
async function testNode(cfgIn: WireConfig, opts: NodeOpts = {}) {
  const key = await signerFromSeed(newSeed())
  const gen = new MsgIdGen()
  const conns: Conn[] = []
  const got: Envelope[] = []
  const acks: string[] = []
  const silentSeen: Envelope[] = []
  const outbox = new Outbox(cfgIn)
  const inbox = new Inbox(cfgIn, gen)
  let dials = 0
  const dial = async (): Promise<Conn> => {
    const [c, s] = memPair()
    const quiet = opts.silent?.(dials++) ?? false
    conns.push(s)
    void (async () => {
      const peer = await acceptHandshake(s, nodeHello(NODE, key), 1000, () => opts.admit?.() ?? true, gen).catch(() => undefined)
      if (!peer) return
      if (quiet) {
        for (;;) {
          const env = await s.recv()
          if (!env) return
          silentSeen.push(env)
        }
      }
      // Count the acks this node got onto the wire, per cause.
      const send = s.send.bind(s)
      const counted: Conn = {
        info: s.info,
        send: async (env) => {
          await send(env)
          if (env.kind === "ack" && env.cause) acks.push(Buffer.from(env.cause).toString("hex"))
        },
        recv: () => s.recv(),
        close: () => s.close(),
      }
      outbox.reset()
      const link: Link = new Link({
        conn: counted, peer, local: NODE, cfg: cfgIn, gen, outbox, inbox,
        deliver: (env) => {
          const verdict = opts.deliver?.(env) ?? true
          if (verdict === false) return false
          got.push(env)
          if (verdict === "drop") void s.close()
          if (opts.echo && env.kind === "call") {
            outbox.push(envelope("event", GW, env.from, env.payload, gen, { cause: env.id }))
            queueMicrotask(() => link.kick())
          }
          return true
        },
      })
      await link.start()
    })()
    return c
  }
  return { dial, conns, got, acks, silentSeen, drop: () => Promise.all(conns.splice(0).map((c) => c.close())) }
}

/** A DialFn that records when each attempt started and fails while `failing()` says so. */
function scripted(ok: () => Promise<Conn>, failing: () => boolean, err = () => H7Error.sdk("h7/sdk_closed", "nothing listens")) {
  const at: number[] = []
  const dial: DialFn = async () => {
    at.push(performance.now())
    if (failing()) throw err()
    return ok()
  }
  return { dial, at }
}

async function client(dial: DialFn, extra: { cfg?: WireConfig; maxRedials?: number } = {}) {
  const events = new AsyncQueue<Envelope>()
  const statuses: LinkStatus[] = []
  const firsts: boolean[] = []
  const gone: H7Error[] = []
  const d = new Dialer({
    endpoint: "mem:", addr: ME, signer: await signerFromSeed(newSeed()), dial, cfg: extra.cfg ?? cfg,
    deliver: (env) => events.push(env),
    ...(extra.maxRedials === undefined ? {} : { maxRedials: extra.maxRedials }),
  })
  d.status.connect((s) => statuses.push(s))
  d.connected.connect((c) => firsts.push(c.first))
  d.gone.connect((e) => gone.push(e))
  return { d, events, statuses, firsts, gone }
}

function gaps(at: number[]): number[] {
  return at.slice(1).map((t, i) => t - (at[i] as number))
}

test("redial delays double from redialInitialMs and cap at redialMaxMs", async () => {
  const node = await testNode(cfg)
  let failing = false
  const s = scripted(node.dial, () => failing)
  const { d, firsts } = await client(s.dial)
  await d.start()
  failing = true
  const before = s.at.length
  await node.drop()
  // Six failed redials: 5, 10, 20, 40, 40 ms apart (doubling, then capped).
  await until("six failed redials", () => s.at.length >= before + 6)
  failing = false
  await until("the reconnect", () => firsts.length === 2)
  const g = gaps(s.at.slice(before, before + 7))
  const want = [INITIAL, INITIAL * 2, INITIAL * 4, MAX, MAX, MAX]
  for (let i = 0; i < want.length; i++) {
    if (!near(g[i] as number, want[i] as number)) throw new Error(`gap ${i}: ${g.map((x) => x.toFixed(1))} vs ${want}`)
  }
  await d.close()
})

test("the backoff starts again from redialInitialMs after a good connection", async () => {
  const node = await testNode(cfg)
  let failing = false
  const s = scripted(node.dial, () => failing)
  const { d, firsts } = await client(s.dial)
  await d.start()
  for (let round = 0; round < 2; round++) {
    failing = true
    const before = s.at.length
    await node.drop()
    await until(`round ${round}: five failed redials`, () => s.at.length >= before + 5)
    failing = false
    await until(`round ${round}: the reconnect`, () => firsts.length === round + 2)
    const g = gaps(s.at.slice(before, before + 3))
    // The first two gaps of each round are 5 and 10 ms, never the 40 ms the last round reached.
    if (!near(g[0] as number, INITIAL) || !near(g[1] as number, INITIAL * 2)) {
      throw new Error(`round ${round}: gaps ${g.map((x) => x.toFixed(1))}`)
    }
  }
  await d.close()
})

test("maxRedials failed redials in a row give up: gone with a coded error, status closed", async () => {
  const node = await testNode(cfg)
  let failing = false
  const s = scripted(node.dial, () => failing, () => H7Error.sdk("h7/sdk_closed", "down for good"))
  const { d, statuses, gone } = await client(s.dial, { maxRedials: 3 })
  const goneNext = d.gone.next()
  await d.start()
  failing = true
  const before = s.at.length
  await node.drop()
  const err = await goneNext
  expect(err).toBeInstanceOf(H7Error)
  expect(err.code).toBe("h7/sdk_closed")
  expect(err.message).toContain("down for good")
  expect(d.state).toBe("closed")
  expect(statuses.at(-1)).toBe("closed")
  // "give up when this many redials in a row fail": three attempts, no more.
  expect(s.at.length - before).toBe(3)
  await Bun.sleep(MAX * 3)
  expect(s.at.length - before).toBe(3)
  expect(gone.length).toBe(1)
  expect(() => d.send(envelope("call", ME, GW, new Uint8Array(), d.gen))).toThrow()
})

test("a failed redial between good connections does not count toward maxRedials", async () => {
  const node = await testNode(cfg)
  let failsLeft = 0
  const s = scripted(node.dial, () => failsLeft-- > 0)
  const { d, firsts, gone } = await client(s.dial, { maxRedials: 2 })
  await d.start()
  for (let round = 0; round < 3; round++) {
    // One failure short of giving up, every time.
    failsLeft = 1
    await node.drop()
    await until(`round ${round}: the reconnect`, () => firsts.length === round + 2)
  }
  expect(gone).toEqual([])
  expect(d.state).toBe("up")
  await d.close()
})

test("a fatal handshake refusal after the first connection never redials", async () => {
  expect(FATAL_CODES.has("h7/wire_not_admitted")).toBe(true)
  let admit = true
  const node = await testNode(cfg, { admit: () => admit })
  const s = scripted(node.dial, () => false)
  const { d, statuses } = await client(s.dial)
  const goneNext = d.gone.next()
  await d.start()
  admit = false
  const before = s.at.length
  await node.drop()
  const err = await goneNext
  expect(err.code).toBe("h7/wire_not_admitted")
  expect(d.state).toBe("closed")
  expect(statuses.at(-1)).toBe("closed")
  await Bun.sleep(MAX * 3)
  expect(s.at.length - before).toBe(1)
})

test("the first start() rejects with the first dial's error and never redials", async () => {
  const boom = H7Error.sdk("h7/sdk_closed", "no server yet")
  const s = scripted(async () => {
    throw new Error("unreachable")
  }, () => true, () => boom)
  const { d, statuses, gone } = await client(s.dial, { maxRedials: 5 })
  let caught: unknown
  try {
    await d.start()
  } catch (e) {
    caught = e
  }
  expect(caught).toBe(boom)
  expect(d.state).toBe("closed")
  expect(statuses).toEqual(["connecting", "closed"])
  await Bun.sleep(MAX * 2)
  expect(s.at.length).toBe(1)
  expect(gone).toEqual([])
})

test("a non-H7 dial failure still rejects start with a coded error", async () => {
  const s = scripted(async () => {
    throw new Error("unreachable")
  }, () => true, () => new TypeError("socket hang up") as unknown as H7Error)
  const { d } = await client(s.dial)
  let caught: unknown
  try {
    await d.start()
  } catch (e) {
    caught = e
  }
  expect(caught).toBeInstanceOf(H7Error)
  expect((caught as H7Error).code).toBe("h7/sdk_closed")
  expect((caught as H7Error).message).toContain("socket hang up")
})

test("status goes connecting, up, down, connecting, up; connected says first, then not", async () => {
  const node = await testNode(cfg)
  const { d, statuses, firsts } = await client(node.dial)
  const peers: string[] = []
  d.connected.connect((c) => peers.push(c.peer.addr.toString()))
  const peer = await d.start()
  expect(peer.addr.toString()).toBe("h7://you/laptop")
  expect(d.peer?.addr.toString()).toBe("h7://you/laptop")
  expect(statuses).toEqual(["connecting", "up"])
  await node.drop()
  await until("the reconnect", () => firsts.length === 2)
  expect(statuses).toEqual(["connecting", "up", "down", "connecting", "up"])
  expect(firsts).toEqual([true, false])
  expect(peers).toEqual(["h7://you/laptop", "h7://you/laptop"])
  await d.close()
  expect(statuses.at(-1)).toBe("closed")
  expect(d.state).toBe("closed")
})

test("envelopes queued while down are written after the reconnect, in order, and acked once each", async () => {
  const node = await testNode(cfg, { echo: true })
  let hold: Promise<void> | undefined
  let release!: () => void
  const dial: DialFn = async () => {
    if (hold) await hold
    return node.dial()
  }
  const { d, events, firsts, statuses } = await client(dial)
  await d.start()
  hold = new Promise((r) => {
    release = r
  })
  await node.drop()
  await until("the dialer to notice", () => statuses.includes("down"))
  const sent: Envelope[] = []
  for (let i = 1; i <= 8; i++) {
    const env = envelope("call", ME, GW, Uint8Array.of(i), d.gen)
    sent.push(env)
    d.send(env)
  }
  await Bun.sleep(20)
  expect(node.got.length).toBe(0)
  release()
  await until("the reconnect", () => firsts.length === 2)
  const back: number[] = []
  for (let i = 0; i < 8; i++) back.push((await events.next())?.payload[0] ?? -1)
  expect(back).toEqual([1, 2, 3, 4, 5, 6, 7, 8])
  expect(node.got.map((e) => e.payload[0])).toEqual([1, 2, 3, 4, 5, 6, 7, 8])
  const ids = sent.map((e) => Buffer.from(e.id).toString("hex"))
  await until("every ack", () => ids.every((id) => node.acks.includes(id)))
  for (const id of ids) expect(node.acks.filter((a) => a === id).length).toBe(1)
  await d.close()
})

test("an envelope delivered but not acked before a drop is resent and the peer's inbox drops the copy", async () => {
  let cut = true
  const node = await testNode(cfg, {
    echo: true,
    deliver: () => {
      if (!cut) return true
      cut = false
      return "drop"
    },
  })
  const { d, events, firsts } = await client(node.dial)
  await d.start()
  const env = envelope("call", ME, GW, Uint8Array.of(42), d.gen)
  d.send(env)
  await until("the reconnect", () => firsts.length === 2)
  const back = await events.next()
  expect(back?.payload).toEqual(Uint8Array.of(42))
  // Delivered once; the resent copy was a duplicate and only acked.
  expect(node.got.length).toBe(1)
  const id = Buffer.from(env.id).toString("hex")
  await until("the ack", () => node.acks.includes(id))
  expect(node.acks.filter((a) => a === id).length).toBe(1)
  // Nothing more arrives: the echo was delivered to the client once.
  await Bun.sleep(30)
  expect(events.size).toBe(0)
  await d.close()
})

test("an ack timeout drops the link, and the dialer reconnects and resends", async () => {
  const ackCfg = wireConfig({ handshakeTimeoutMs: 1000, redialInitialMs: INITIAL, redialMaxMs: MAX, ackTimeoutMs: 60 })
  const node = await testNode(ackCfg, { echo: true, silent: (n) => n === 0 })
  const { d, events, statuses, firsts } = await client(node.dial, { cfg: ackCfg })
  await d.start()
  const sentAt = performance.now()
  d.send(envelope("call", ME, GW, Uint8Array.of(9), d.gen))
  await until("the drop", () => statuses.includes("down"), 3000)
  const droppedAfter = performance.now() - sentAt
  expect(droppedAfter).toBeGreaterThanOrEqual(60 * 0.6)
  expect(droppedAfter).toBeLessThan(60 * 1.4 + 200)
  await until("the reconnect", () => firsts.length === 2, 3000)
  expect((await events.next())?.payload).toEqual(Uint8Array.of(9))
  expect(node.silentSeen.map((e) => e.payload[0])).toEqual([9])
  expect(node.got.map((e) => e.payload[0])).toEqual([9])
  await d.close()
})

test("close while redialing stops the dialer for good", async () => {
  const node = await testNode(cfg)
  let failing = false
  const s = scripted(node.dial, () => failing)
  const { d, statuses, gone } = await client(s.dial)
  await d.start()
  failing = true
  await node.drop()
  await until("a failed redial", () => statuses.filter((x) => x === "down").length >= 2)
  await d.close()
  const n = s.at.length
  await Bun.sleep(MAX * 3)
  expect(s.at.length).toBe(n)
  expect(d.state).toBe("closed")
  expect(gone).toEqual([])
})
