// A connection: an ordered pipe of envelopes produced by a transport
// (Plan 3's Conn). memPair is the in-process pair the tests use.

import type { Envelope } from "../envelope.js"
import { H7Error } from "../errors.js"
import { AsyncQueue } from "../queue.js"
import { Codes } from "../gen/errors.js"

export interface ConnInfo {
  transport: string
  remote: string
}

export interface Conn {
  readonly info: ConnInfo
  /** Resolves once written; rejects with h7/sdk_closed after close. */
  send(env: Envelope): Promise<void>
  /** The next envelope, or undefined once the peer closed. */
  recv(): Promise<Envelope | undefined>
  close(): Promise<void>
  /** Why the link ended, if this side refused what the peer sent (a broken frame, an unreadable envelope). */
  readonly closedBy?: H7Error | undefined
}

/**
 * Most envelopes a transport holds unread. The lane window (64 per lane)
 * keeps a well-behaved server far below it; a server that floods past it
 * breaks the link protocol and the link closes (spec 5: mailboxes are bounded).
 */
export const INBOX_CAP = 4096

export function queueConn(
  info: ConnInfo,
  write: (env: Envelope) => Promise<void>,
  incoming: AsyncQueue<Envelope>,
  shut: () => void,
  why: () => H7Error | undefined = () => undefined,
): Conn {
  let closed = false
  return {
    info,
    get closedBy() {
      return why()
    },
    async send(env) {
      if (closed || incoming.closed) throw H7Error.sdk(Codes.SDK_CLOSED)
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

export function memPair(): [Conn, Conn] {
  const toA = new AsyncQueue<Envelope>()
  const toB = new AsyncQueue<Envelope>()
  const shut = () => {
    toA.close()
    toB.close()
  }
  const a = queueConn({ transport: "mem", remote: "b" }, async (env) => void toB.push(env), toA, shut)
  const b = queueConn({ transport: "mem", remote: "a" }, async (env) => void toA.push(env), toB, shut)
  return [a, b]
}
