// The WebSocket bridge (Plan 3 Task 7): ws://<host:port>/h7, one binary
// message per encoded envelope, no length prefix. Text, oversized or
// unreadable messages close the connection. Works wherever a global
// WebSocket exists (Bun, Node, browsers).

import { decodeEnvelope, encodeEnvelope, type Envelope } from "../envelope.js"
import { H7Error } from "../errors.js"
import { AsyncQueue } from "../queue.js"
import { DEFAULT_WIRE, type WireConfig } from "./config.js"
import { type Conn, INBOX_CAP, queueConn } from "./conn.js"
import { Codes } from "../gen/errors.js"

// Close codes for messages this client refuses. WebSocket.close accepts
// only 1000 and 3000-4999 from a client, so these are application codes
// mirroring 1003 (unsupported data), 1009 (too big), 1002 (protocol) and 1008
// (policy: a flood past the unread limit).
const CLOSE_TEXT = 4003
const CLOSE_TOO_LARGE = 4009
const CLOSE_UNREADABLE = 4002
const CLOSE_PROTOCOL = 4008

export function wsUrl(endpoint: string): string {
  if (endpoint.startsWith("ws://") || endpoint.startsWith("wss://")) return endpoint
  if (endpoint.startsWith("ws:")) return `ws://${endpoint.slice(3)}/h7`
  throw H7Error.sdk(Codes.SDK_CLOSED, `${endpoint} is not a WebSocket endpoint`)
}

/** The bytes of a binary message, or undefined if it is not one. */
function binary(data: unknown): Uint8Array | undefined {
  if (data instanceof ArrayBuffer) return new Uint8Array(data)
  if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength)
  return undefined
}

export async function dialWs(endpoint: string, cfg: WireConfig = DEFAULT_WIRE): Promise<Conn> {
  const url = wsUrl(endpoint)
  const ws = new WebSocket(url)
  ws.binaryType = "arraybuffer"
  const incoming = new AsyncQueue<Envelope>(INBOX_CAP)
  let closedBy: H7Error | undefined
  const fail = (code: number, reason: string, why: H7Error) => {
    closedBy ??= why
    incoming.close()
    try {
      ws.close(code, reason)
    } catch {
      // Already closing; the queue is closed either way.
    }
  }
  // Handlers go on before the open resolves, so no message can arrive unseen.
  ws.onmessage = (ev: { data: unknown }) => {
    if (incoming.closed) return
    if (typeof ev.data === "string") return fail(CLOSE_TEXT, "text messages are not envelopes", H7Error.sdk(Codes.SDK_BAD_FRAME, "a text message"))
    const bytes = binary(ev.data)
    if (!bytes) return fail(CLOSE_UNREADABLE, "unreadable message", H7Error.sdk(Codes.SDK_BAD_FRAME, "not a binary message"))
    if (bytes.length > cfg.maxFrame) {
      return fail(CLOSE_TOO_LARGE, "message over the size limit", H7Error.sdk(Codes.SDK_FRAME_TOO_LARGE, `${bytes.length} bytes, the limit is ${cfg.maxFrame}`))
    }
    let env: Envelope
    try {
      env = decodeEnvelope(bytes)
    } catch (e) {
      return fail(CLOSE_UNREADABLE, "unreadable envelope", e instanceof H7Error ? e : H7Error.sdk(Codes.SDK_DECODE, String(e)))
    }
    if (!incoming.push(env)) fail(CLOSE_PROTOCOL, "too many unread messages", H7Error.sdk(Codes.SDK_PROTOCOL, `more than ${INBOX_CAP} envelopes unread`))
  }
  await new Promise<void>((resolve, reject) => {
    const refused = () => {
      incoming.close()
      reject(H7Error.sdk(Codes.SDK_CLOSED, `cannot open ${url}`))
    }
    ws.onopen = () => resolve()
    ws.onerror = refused
    ws.onclose = refused
  })
  ws.onclose = () => incoming.close()
  ws.onerror = () => incoming.close()
  return queueConn(
    { transport: "ws", remote: url },
    async (env) => {
      const bytes = encodeEnvelope(env)
      if (bytes.length > cfg.maxFrame) throw H7Error.sdk(Codes.SDK_FRAME_TOO_LARGE, `${bytes.length} bytes, the limit is ${cfg.maxFrame}`)
      if (ws.readyState !== WebSocket.OPEN) throw H7Error.sdk(Codes.SDK_CLOSED)
      // Typed for the DOM too, where send takes only ArrayBuffer-backed views.
      ws.send(bytes as Uint8Array<ArrayBuffer>)
    },
    incoming,
    () => {
      try {
        ws.close(1000)
      } catch {
        // Already closed.
      }
    },
    () => closedBy,
  )
}
