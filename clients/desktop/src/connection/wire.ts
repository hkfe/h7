// The page's link to an H7 0.6 server, through the Rust core
// (src-tauri/src/wire/): a page cannot open a pipe, so each connection is
// the core's relay of whole envelopes (`wire_open`, `wire_send`,
// `wire_close`). The core keeps the app's client key: the signer here asks
// it to sign the handshake (`wire_sign`), which it does only for the
// link's own transcript. @h7/client runs on top: the handshake, acks,
// redials, the replica and the calls.

import { Channel, invoke } from "@tauri-apps/api/core"
import { Address, AsyncQueue, type Conn, type DialFn, decodeEnvelope, encodeEnvelope, type Envelope, H7Client, H7Error, refusalText, type Signer } from "@h7/client"

import { CLIENT_VERSION } from "./client"
import type { ServerLink } from "./link"
import { appAddressOf, servicePorts } from "./sdk/ports"
import { logDecoders } from "./sdk/decode"
import { SdkServer } from "./sdk/server"
import { openError } from "./tauri"

/** What `wire_open` tells of a link. */
export interface WireOpened {
  link: number
  /** `h7://<owner>/<node>`. */
  node: string
  /** This app's address on the node. */
  client: string
  /** The client key's public half, hex. */
  key: string
  /** The key was paired just now. */
  paired: boolean
  /** What a server the core started just now will not find; none if it started none. */
  lacks?: string[]
}

/** What the core's channel carries: an envelope from the server, then `closed` once. */
export type FromCore = { type: "frame"; data: string } | { type: "closed"; error?: string | null }

/** The core's four commands; the tests give a stand-in. */
export interface Core {
  open(start: boolean, on: (message: FromCore) => void): Promise<WireOpened>
  send(link: number, data: string): Promise<void>
  sign(link: number, msg: string): Promise<string>
  close(link: number): Promise<void>
}

export const tauriCore: Core = {
  // Refused as the 0.5 link's open is: an OpenError of the core's kind.
  open: (start, on) =>
    invoke<WireOpened>("wire_open", { start, onMessage: new Channel<FromCore>(on) }).catch((error: unknown) => {
      throw openError(error)
    }),
  send: (link, data) => invoke("wire_send", { link, data }),
  sign: (link, msg) => invoke("wire_sign", { link, msg }),
  close: (link) => invoke("wire_close", { link }),
}

/** About 10 minutes of redials at the SDK's 10 s backoff cap, as the TUI. */
export const REDIALS = 60

/** Most envelopes held unread (the SDK's INBOX_CAP). */
const INBOX_CAP = 4096

/** The refusals a running server gives a key it has not read (the TUI's NOT_PAIRED). */
const NOT_PAIRED: ReadonlySet<string> = new Set(["h7/wire_not_admitted", "h7/sdk_refused", "h7/client_unpaired"])

export function toBase64(bytes: Uint8Array): string {
  let text = ""
  for (let at = 0; at < bytes.length; at += 0x8000) text += String.fromCharCode(...bytes.subarray(at, at + 0x8000))
  return btoa(text)
}

export function fromBase64(data: string): Uint8Array {
  return Uint8Array.from(atob(data), (c) => c.charCodeAt(0))
}

function fromHex(hex: string): Uint8Array {
  return Uint8Array.from({ length: hex.length / 2 }, (_, i) => Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16))
}

/** One link the core opened, as the SDK's Conn. */
export async function openConn(core: Core, start: boolean): Promise<{ opened: WireOpened; conn: Conn }> {
  const incoming = new AsyncQueue<Envelope>(INBOX_CAP)
  let broken: H7Error | undefined
  const take = (message: FromCore) => {
    if (incoming.closed) return
    if (message.type === "closed") return incoming.close()
    try {
      if (!incoming.push(decodeEnvelope(fromBase64(message.data)))) {
        broken = H7Error.sdk("h7/sdk_protocol", `more than ${INBOX_CAP} envelopes unread`)
        incoming.close()
      }
    } catch (error) {
      broken = error instanceof H7Error ? error : H7Error.sdk("h7/sdk_decode", String(error))
      incoming.close()
    }
  }
  const opened = await core.open(start, take)
  const { link } = opened
  // One call at a time: the envelopes reach the core in the order they were sent.
  let tail: Promise<void> = Promise.resolve()
  const write = (env: Envelope) => {
    const sent = tail.then(() => core.send(link, toBase64(encodeEnvelope(env))))
    tail = sent.catch(() => {})
    return sent.catch((error: unknown) => {
      incoming.close()
      throw H7Error.sdk("h7/sdk_closed", String((error as { message?: unknown })?.message ?? error))
    })
  }
  const shut = () => void core.close(link).catch(() => {})
  return { opened, conn: queueOf(link, write, incoming, shut, () => broken) }
}

function queueOf(link: number, write: (env: Envelope) => Promise<void>, incoming: AsyncQueue<Envelope>, shut: () => void, why: () => H7Error | undefined): Conn {
  let closed = false
  return {
    info: { transport: "core", remote: `link ${link}` },
    get closedBy() {
      return why()
    },
    async send(env) {
      if (closed || incoming.closed) throw H7Error.sdk("h7/sdk_closed")
      await write(env)
    },
    recv: () => incoming.next(),
    async close() {
      if (closed) return
      closed = true
      incoming.close()
      shut()
    },
  }
}

/**
 * Connects the window: the first link tells who the app is on which node,
 * then @h7/client says the handshake on it and redials through the core.
 * Only the first link starts a server: a redial finds one, never starts
 * one, so `h7 stop` stays stopped while the window waits (an upgrade's
 * server is found; after the redials the window offers to start it).
 * `lacking` hears what a server the core started will not find.
 */
export async function connectWire(core: Core = tauriCore, lacking: (programs: string[]) => void = () => {}): Promise<ServerLink> {
  const first = await openConn(core, true)
  const { opened } = first
  if (opened.lacks) lacking(opened.lacks)
  /** The link the handshake is said on: the one dialed last. */
  let current = opened.link
  let spare: Conn | undefined = first.conn
  const dial: DialFn = async () => {
    const conn = spare
    spare = undefined
    if (conn) return conn
    const next = await openConn(core, false)
    current = next.opened.link
    if (next.opened.lacks) lacking(next.opened.lacks)
    return next.conn
  }
  const signer: Signer = {
    publicKey: fromHex(opened.key),
    sign: async (msg) => fromBase64(await core.sign(current, toBase64(msg))),
  }
  const node = Address.parse(opened.node)
  let client: H7Client
  try {
    client = await H7Client.connect({
      endpoint: "core:",
      client: Address.parse(opened.client),
      signer,
      name: "desktop",
      clientVersion: CLIENT_VERSION,
      dial,
      maxRedials: REDIALS,
      // Thread calls go to the thread's own address, not svc/thread.
      addressOf: appAddressOf(node),
    })
  } catch (error) {
    await spare?.close()
    const code = (error as { code?: unknown } | null)?.code
    if (opened.paired && typeof code === "string" && NOT_PAIRED.has(code)) {
      throw new Error("this app's key was just paired, but the running h7-server read its clients.toml before that: run h7 stop, then open the app again", { cause: error })
    }
    // A refusal is shown as the SDK words it (client parity): no words of the app's own.
    const text = error instanceof H7Error ? refusalText(error) : undefined
    if (text !== undefined) throw new Error(text, { cause: error })
    throw error
  }
  try {
    return new SdkServer(client, servicePorts(client), logDecoders())
  } catch (error) {
    void client.close()
    throw error
  }
}
