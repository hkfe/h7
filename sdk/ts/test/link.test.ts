import { expect, test } from "bun:test"

import { Address } from "../src/address"
import { envelope, type Envelope } from "../src/envelope"
import { H7Error } from "../src/errors"
import { MsgIdGen } from "../src/msgid"
import { AsyncQueue } from "../src/queue"
import { type Conn, memPair } from "../src/wire/conn"
import { wireConfig } from "../src/wire/config"
import { Dialer, type LinkStatus } from "../src/wire/dialer"
import { acceptHandshake, nodeHello } from "../src/wire/handshake"
import { Inbox } from "../src/wire/inbox"
import { newSeed, signerFromSeed } from "../src/wire/keys"
import { Link } from "../src/wire/link"
import { Outbox } from "../src/wire/outbox"

const NODE = Address.parse("h7://you/laptop")
const ME = Address.parse("h7://you/laptop/client/tui-1")
const GW = Address.parse("h7://you/laptop/gateway/main")
const cfg = wireConfig({ handshakeTimeoutMs: 1000, redialInitialMs: 5, redialMaxMs: 20 })

/** A node that accepts links over memPair and echoes every call's payload back as an event. */
async function echoNode(opts: { admit?: boolean; hold?: (env: Envelope) => boolean } = {}) {
  const key = await signerFromSeed(newSeed())
  const gen = new MsgIdGen()
  const conns: Conn[] = []
  const got: Envelope[] = []
  const outbox = new Outbox(cfg)
  const inbox = new Inbox(cfg, gen)
  const dial = async () => {
    const [c, s] = memPair()
    conns.push(s)
    void (async () => {
      const peer = await acceptHandshake(s, nodeHello(NODE, key), 1000, () => opts.admit ?? true, gen).catch(() => undefined)
      if (!peer) return
      outbox.reset()
      const link: Link = new Link({
        conn: s, peer, local: NODE, cfg, gen, outbox, inbox,
        deliver: (env) => {
          if (opts.hold?.(env)) return false
          got.push(env)
          if (env.kind === "call") {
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
  return { dial, conns, got, drop: () => Promise.all(conns.splice(0).map((c) => c.close())) }
}

async function client(dial: () => Promise<Conn>, maxRedials?: number) {
  const events = new AsyncQueue<Envelope>()
  const statuses: LinkStatus[] = []
  const d = new Dialer({
    endpoint: "mem:", addr: ME, signer: await signerFromSeed(newSeed()), dial, cfg,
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

test("a deliver that throws ends the link with protocol and the dialer redials", async () => {
  const node = await echoNode()
  let boom = true
  const events = new AsyncQueue<Envelope>()
  const statuses: LinkStatus[] = []
  const d = new Dialer({
    endpoint: "mem:",
    addr: ME,
    signer: await signerFromSeed(newSeed()),
    dial: node.dial,
    cfg,
    deliver: (env) => {
      if (boom) {
        boom = false
        throw new Error("handler broke")
      }
      return events.push(env)
    },
  })
  d.status.connect((s) => statuses.push(s))
  const ups: boolean[] = []
  d.connected.connect((c) => ups.push(c.first))
  await d.start()
  d.send(envelope("call", ME, GW, Uint8Array.of(9), d.gen))
  // The echo is redelivered by the node's outbox on the next connection.
  expect((await events.next())?.payload).toEqual(Uint8Array.of(9))
  expect(statuses).toContain("down")
  expect(ups).toEqual([true, false])
  await d.close()
})
