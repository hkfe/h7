import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { Signal } from "../src/signal"
import { envelope, type Envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { AsyncQueue } from "../src/queue"
import { type Conn, memPair } from "../src/wire/conn"
import { type WireConfig, wireConfig } from "../src/wire/config"
import { Dialer, type LinkStatus } from "../src/wire/dialer"
import { acceptHandshake, clientHello, dialHandshake, nodeHello } from "../src/wire/handshake"
import { Inbox } from "../src/wire/inbox"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { Link, type LinkEnd } from "../src/wire/link"
import { Outbox } from "../src/wire/outbox"

const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")
const GW = Address.parse("h7://you/laptop/gateway/main")
const cfg = wireConfig({ handshakeTimeoutMs: 1000, redialInitialMs: 5, redialMaxMs: 20 })

/**
 * A node that accepts links over memPair and echoes every call's payload
 * back as an event from the call's target. `opts` is read on every dial;
 * `silent` connections finish the handshake and then never answer.
 */
async function echoNode(opts: { admit?: boolean; hold?: (env: Envelope) => boolean; silent?: () => boolean } = {}) {
  const key = await signerFromSeed(newSeed())
  const gen = new MsgIdGen()
  const conns: Conn[] = []
  const got: Envelope[] = []
  const outbox = new Outbox(cfg)
  const inbox = new Inbox(cfg, gen)
  let dials = 0
  const dial = async () => {
    dials++
    const [c, s] = memPair()
    conns.push(s)
    void (async () => {
      const peer = await acceptHandshake(s, nodeHello(NODE, key), 1000, () => opts.admit ?? true, gen).catch(() => undefined)
      if (!peer || opts.silent?.()) return
      outbox.reset()
      const link: Link = new Link({
        conn: s, peer, local: NODE, cfg, gen, outbox, inbox,
        deliver: (env) => {
          if (opts.hold?.(env)) return false
          got.push(env)
          if (env.kind === "call") {
            outbox.push(envelope("event", env.to, env.from, env.payload, gen, { cause: env.id }))
            queueMicrotask(() => link.kick())
          }
          return true
        },
      })
      await link.start()
    })()
    return c
  }
  return { dial, conns, got, dials: () => dials, drop: () => Promise.all(conns.splice(0).map((c) => c.close())) }
}

async function client(dial: () => Promise<Conn>, maxRedials?: number, wire: WireConfig = cfg) {
  const events = new AsyncQueue<Envelope>()
  const statuses: LinkStatus[] = []
  const d = new Dialer({
    endpoint: "mem:", addr: ME, signer: await signerFromSeed(newSeed()), dial, cfg: wire,
    deliver: (env) => events.push(env),
    ...(maxRedials === undefined ? {} : { maxRedials }),
  })
  d.status.connect((s) => statuses.push(s))
  return { d, events, statuses }
}

test("a dialer links, sends, and gets the answer", async () => {
  const node = await echoNode()
  const { d, events, statuses } = await client(node.dial)
  const peer = await d.start()
  expect(peer.addr.toString()).toBe("h7://you/laptop")
  d.send(envelope("call", ME, GW, Uint8Array.of(7), d.gen))
  const back = await events.next()
  expect(back?.payload).toEqual(Uint8Array.of(7))
  expect(statuses).toEqual(["connecting", "up"])
  await d.close()
  expect(d.state).toBe("closed")
})

test("after a drop the dialer reconnects and resends what was not acked, once", async () => {
  let holding = true
  const node = await echoNode({ hold: () => holding })
  const { d, events, statuses } = await client(node.dial)
  const ups: boolean[] = []
  d.connected.connect((c) => ups.push(c.first))
  await d.start()
  d.send(envelope("call", ME, GW, Uint8Array.of(1), d.gen))
  await Bun.sleep(30)
  holding = false
  await node.drop()
  expect((await events.next())?.payload).toEqual(Uint8Array.of(1))
  expect(ups).toEqual([true, false])
  expect(statuses).toContain("down")
  expect(node.got.length).toBe(1)
  await d.close()
})

test("the first dial's failure rejects start; a refusal is final", async () => {
  const nobody = await client(async () => {
    throw H7Error.sdk("h7/sdk_closed", "nothing listens")
  })
  await expect(nobody.d.start()).rejects.toThrow("nothing listens")
  const node = await echoNode({ admit: false })
  const refused = await client(node.dial)
  const gone: string[] = []
  refused.d.gone.connect((e) => gone.push(e.code))
  try {
    await refused.d.start()
    throw new Error("linked while refused")
  } catch (e) {
    expect((e as H7Error).code).toBe("h7/wire_not_admitted")
  }
  expect(refused.d.state).toBe("closed")
  // Before the first connection a failure rejects start(); gone stays quiet.
  expect(gone).toEqual([])
})

test("after the first connection, maxRedials failed redials give up", async () => {
  const node = await echoNode()
  let fail = false
  const { d } = await client(async () => {
    if (fail) throw H7Error.sdk("h7/sdk_closed", "down")
    return node.dial()
  }, 2)
  const gone = d.gone.next()
  await d.start()
  fail = true
  await node.drop()
  expect((await gone).code).toBe("h7/sdk_closed")
  expect(d.state).toBe("closed")
})

test("an envelope from an address the node does not speak for ends the link", async () => {
  const key = await signerFromSeed(newSeed())
  const gen = new MsgIdGen()
  let server: Conn | undefined
  const { d, statuses } = await client(async () => {
    const [c, s] = memPair()
    server = s
    // The dialer redials this broken node until close, which can close a
    // conn mid-handshake; that rejection is expected, not a test failure.
    void acceptHandshake(s, nodeHello(NODE, key), 1000, () => true, gen)
      .then(() => s.send(envelope("event", Address.parse("h7://other/box/gateway/main"), ME, new Uint8Array(), gen)))
      .catch(() => {})
    return c
  })
  await d.start()
  for (let i = 0; i < 50 && !statuses.includes("down"); i++) await Bun.sleep(5)
  expect(statuses).toContain("down")
  expect(server).toBeDefined()
  await d.close()
})

test("close during the first dial rejects start instead of hanging", async () => {
  let release!: () => void
  const held = new Promise<void>((r) => {
    release = r
  })
  const node = await echoNode()
  const { d } = await client(async () => {
    await held
    return node.dial()
  })
  const started = d.start()
  await Bun.sleep(5)
  await d.close()
  release()
  await expect(started).rejects.toThrow("closed before the first connection")
  expect(d.state).toBe("closed")
  expect(() => d.send(envelope("call", ME, GW, new Uint8Array(), d.gen))).toThrow()
})

/** Runs `body` with Signal.onError collecting into the returned array. */
async function catchingErrors(body: (errors: unknown[]) => Promise<void>) {
  const errors: unknown[] = []
  const was = Signal.onError
  Signal.onError = (e) => void errors.push(e)
  try {
    await body(errors)
  } finally {
    Signal.onError = was
  }
}

async function until(cond: () => boolean, ms = 1000) {
  for (let waited = 0; !cond() && waited < ms; waited += 5) await Bun.sleep(5)
}

test("a deliver that always throws on one envelope is reported and dropped; the link stays up", async () => {
  await catchingErrors(async (errors) => {
    const node = await echoNode()
    const events = new AsyncQueue<Envelope>()
    const statuses: LinkStatus[] = []
    let poisoned = 0
    const d = new Dialer({
      endpoint: "mem:",
      addr: ME,
      signer: await signerFromSeed(newSeed()),
      dial: node.dial,
      cfg,
      deliver: (env) => {
        if (env.payload[0] === 1) {
          poisoned++
          throw new Error("handler broke")
        }
        return events.push(env)
      },
    })
    d.status.connect((s) => statuses.push(s))
    const ups: boolean[] = []
    d.connected.connect((c) => ups.push(c.first))
    await d.start()
    d.send(envelope("call", ME, GW, Uint8Array.of(1), d.gen))
    d.send(envelope("call", ME, Address.parse("h7://you/laptop/gateway/two"), Uint8Array.of(2), d.gen))
    expect((await events.next())?.payload).toEqual(Uint8Array.of(2))
    await until(() => errors.length > 0)
    await Bun.sleep(30)
    expect((errors[0] as Error).message).toBe("handler broke")
    expect(ups).toEqual([true])
    expect(statuses).toEqual(["connecting", "up"])
    expect(poisoned).toBe(1)
    // It was acked, so the node does not resend it on the next connection.
    await node.drop()
    await until(() => ups.length === 2)
    await Bun.sleep(30)
    expect(ups).toEqual([true, false])
    expect(poisoned).toBe(1)
    await d.close()
  })
})

test("close during the handshake closes the pending conn and rejects start at once", async () => {
  // A node that takes the conn and never answers the hello.
  const { d } = await client(async () => memPair()[0])
  const started = d.start()
  await Bun.sleep(20)
  const t0 = Date.now()
  await d.close()
  await expect(started).rejects.toThrow("closed before the first connection")
  expect(Date.now() - t0).toBeLessThan(500)
  expect(d.state).toBe("closed")
})

test("send while close is still running is refused, not silently lost", async () => {
  const node = await echoNode()
  const { d } = await client(node.dial)
  await d.start()
  const closing = d.close()
  expect(() => d.send(envelope("call", ME, GW, new Uint8Array(), d.gen))).toThrow("closed")
  await closing
})

test("a fatal refusal after the first connection fires gone and stops redialing", async () => {
  const opts: { admit?: boolean } = {}
  const node = await echoNode(opts)
  const { d } = await client(node.dial)
  const gone = d.gone.next()
  await d.start()
  opts.admit = false
  await node.drop()
  expect((await gone).code).toBe("h7/wire_not_admitted")
  const dials = node.dials()
  expect(dials).toBe(2)
  await Bun.sleep(60)
  expect(node.dials()).toBe(dials)
  expect(d.state).toBe("closed")
})

test("no ack within ackTimeoutMs ends the link; the dialer redials and resends", async () => {
  // The first connection is silent, the second one echoes.
  let links = 0
  const node = await echoNode({ silent: () => links++ === 0 })
  const { d, events, statuses } = await client(node.dial, undefined, wireConfig({ ...cfg, ackTimeoutMs: 50 }))
  await d.start()
  d.send(envelope("call", ME, GW, Uint8Array.of(5), d.gen))
  expect((await events.next())?.payload).toEqual(Uint8Array.of(5))
  expect(statuses).toEqual(["connecting", "up", "down", "connecting", "up"])
  expect(node.got.length).toBe(1)
  await d.close()
})

/** A handshaken memPair: the client's conn and peer, and the node's conn. */
async function linkedPair() {
  const gen = new MsgIdGen()
  const [c, s] = memPair()
  const [peer] = await Promise.all([
    dialHandshake(c, clientHello(ME, await signerFromSeed(newSeed())), 1000, gen),
    acceptHandshake(s, nodeHello(NODE, await signerFromSeed(newSeed())), 1000, () => true, gen),
  ])
  const link = (conn: Conn = c) =>
    new Link({ conn, peer, local: ME, cfg, gen, outbox: new Outbox(cfg), inbox: new Inbox(cfg, gen), deliver: () => true })
  return { c, s, peer, gen, link }
}

for (const [name, bad] of [
  ["a different envelope version", (peer: { ver: number }, gen: MsgIdGen) => envelope("event", GW, ME, new Uint8Array(), gen, { ver: peer.ver + 1 })],
  ["a grant reference", (_: { ver: number }, gen: MsgIdGen) => envelope("event", GW, ME, new Uint8Array(), gen, { grant: { kind: "ref", ref: 1n } })],
  ["a target outside this client", (_: { ver: number }, gen: MsgIdGen) => envelope("event", GW, Address.parse("h7://you/laptop/client/other"), new Uint8Array(), gen)],
] as const) {
  test(`an inbound envelope with ${name} ends the link with protocol`, async () => {
    const { s, peer, gen, link } = await linkedPair()
    const l = link()
    const done = l.start()
    await s.send(bad(peer, gen))
    const end: LinkEnd = await done
    expect(end.reason).toBe("protocol")
    expect(end.error?.code).toBe("h7/sdk_protocol")
  })
}

test("a recv error ends the link with protocol and keeps the error", async () => {
  const { c, link } = await linkedPair()
  const coded = await link({ ...c, recv: () => Promise.reject(H7Error.sdk("h7/sdk_bad_frame")) }).start()
  expect(coded.reason).toBe("protocol")
  expect(coded.error?.code).toBe("h7/sdk_bad_frame")
  const { c: c2, link: link2 } = await linkedPair()
  const raw = await link2({ ...c2, recv: () => Promise.reject(new TypeError("bad bytes")) }).start()
  expect(raw.reason).toBe("protocol")
  expect(raw.error?.code).toBe("h7/sdk_protocol")
  expect(raw.error?.causeText).toBe("TypeError: bad bytes")
})
