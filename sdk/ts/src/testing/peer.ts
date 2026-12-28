// The node side of client links, in memory, for tests of the SDK and of
// its users. Not exported from "@h7/client": import "@h7/client/testing".

import { Address } from "../address.js"
import { type Envelope, envelope, type Kind } from "../envelope.js"
import { MsgIdGen } from "../msgid.js"
import { wireConfig } from "../wire/config.js"
import { type Conn, memPair } from "../wire/conn.js"
import type { DialFn } from "../wire/dialer.js"
import { acceptHandshake, CLIENT_FEATURES, nodeHello, type Peer } from "../wire/handshake.js"
import { Inbox } from "../wire/inbox.js"
import { newSeed, type Signer, signerFromSeed } from "../wire/keys.js"
import { Link } from "../wire/link.js"
import { Outbox } from "../wire/outbox.js"

export interface PeerHandler {
  onEnvelope(env: Envelope, peer: TestPeer, from: Peer): void
}

const CFG = wireConfig({ handshakeTimeoutMs: 2000 })

export class TestPeer {
  readonly gen = new MsgIdGen()
  readonly received: Envelope[] = []
  handler: PeerHandler | undefined
  admit: (peer: Peer) => boolean = () => true
  hold: (env: Envelope) => boolean = () => false
  /** The features this node lists in its hello reply; a change applies to the next connection. */
  features: string[] = [...CLIENT_FEATURES]
  readonly dial: DialFn
  private readonly live = new Set<{ conn: Conn; link: Link; outbox: Outbox }>()
  // Declared after gen: field initializers run in declaration order.
  private readonly inbox = new Inbox(CFG, this.gen)

  private constructor(
    readonly node: Address,
    private readonly key: Signer,
  ) {
    this.dial = async () => {
      const [client, server] = memPair()
      void this.accept(server)
      return client
    }
  }

  static async create(node: Address = Address.parse("h7://you/laptop")): Promise<TestPeer> {
    return new TestPeer(node, await signerFromSeed(newSeed()))
  }

  /** This node's public key: what a client expects (ConnectOptions.server). */
  get publicKey(): Uint8Array {
    return this.key.publicKey
  }

  get connections(): number {
    return this.live.size
  }

  send(env: Envelope): void {
    for (const l of this.live) {
      l.outbox.push(env)
      l.link.kick()
    }
  }

  reply(to: Envelope, kind: Kind, payload: Uint8Array, from: Address = to.to): Envelope {
    const env = envelope(kind, from, to.from, payload, this.gen, { cause: to.id })
    this.send(env)
    return env
  }

  async drop(): Promise<void> {
    await Promise.all([...this.live].map((l) => l.conn.close()))
  }

  private async accept(conn: Conn): Promise<void> {
    const peer = await acceptHandshake(conn, nodeHello(this.node, this.key, this.features), CFG.handshakeTimeoutMs, (p) => this.admit(p), this.gen).catch(() => undefined)
    if (!peer) return
    const outbox = new Outbox(CFG)
    const link = new Link({
      conn, peer, local: this.node, cfg: CFG, gen: this.gen, outbox, inbox: this.inbox,
      deliver: (env) => {
        if (this.hold(env)) return false
        this.received.push(env)
        queueMicrotask(() => this.handler?.onEnvelope(env, this, peer))
        return true
      },
    })
    const entry = { conn, link, outbox }
    this.live.add(entry)
    await link.start()
    this.live.delete(entry)
  }
}
