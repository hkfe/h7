// One page's WebSocket, bridged to its own connection to h7-server's pipe
// or socket (docs/design/web-client.md, "Browser <-> gateway"). One text
// message is one protocol message; the gateway adds the hello's nonce,
// checks the server's proof, and refuses `server.stop` and `debug.*`.

import { randomBytes } from "node:crypto"
import { connect as netConnect, type Socket } from "node:net"

import type { WebSocket } from "ws"

import { serverProof } from "../../../protocol/ts/address.ts"
import { encode, LineReader } from "../../../protocol/ts/lines.ts"
import { reachOrStart, START_TIMEOUT_MS, type StartOptions } from "../../../protocol/ts/start.ts"
import { forwarded } from "../src/core/allowed.ts"

/** Close codes (`CLOSE` in src/core/client.ts). */
export const CLOSE = {
  serverClosed: 4000,
  notHello: 4001,
  unreachable: 4500,
  proof: 4502,
  binary: 1003,
  tooLarge: 1009,
  goingAway: 1001,
} as const

export interface BridgeOptions {
  /** The pipe (Windows) or socket path of the home's server. */
  address: string
  /** The home's server key: the server must prove it knows it. Never sent anywhere. */
  key: string
  /** Start h7-server when nothing listens (false: `/ws?start=0`, only wait for one). */
  start: boolean
  /** How the server is started, its path, log and wait (protocol/ts/start.ts). */
  starting?: Omit<StartOptions, "address">
  /** Where the gateway's own lines go (stderr). */
  say?: (line: string) => void
}

/** Opens the pipe or socket at `address`; no hello. */
export function openPipe(address: string): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = netConnect(address)
    socket.once("connect", () => {
      socket.removeListener("error", reject)
      resolve(socket)
    })
    socket.once("error", reject)
  })
}

/** A close reason fits in 123 bytes of UTF-8. */
export function clipReason(reason: string): string {
  let out = reason
  while (Buffer.byteLength(out, "utf8") > 123) out = out.slice(0, -2) + "…"
  return out
}

/**
 * Requests a page may not make: everything outside the v1 allowlist
 * (`V1_REQUESTS` in src/core/allowed.ts), so `server.stop`, `debug.*`,
 * `session.close`, and any request type added to the protocol later.
 */
export function refused(type: string): boolean {
  return !forwarded(type)
}

/**
 * The hello as forwarded: the gateway's nonce, and `declaration.kind` set
 * to "web" whatever the page sent, so a page cannot pass itself off as
 * another kind of client.
 */
export function webHello(m: Message, nonce: string): Message {
  const sent = m.declaration
  const declaration =
    typeof sent === "object" && sent !== null && !Array.isArray(sent)
      ? { ...(sent as Record<string, unknown>), kind: "web" }
      : {
          kind: "web",
          name: "h7-web",
          version: "unknown",
          platform: { os: "unknown", arch: "unknown", runtime: "browser" },
          caps: [],
          instance: randomBytes(8).toString("hex"),
        }
  return { ...m, nonce, declaration }
}

type Message = { type: string; id?: unknown; [key: string]: unknown }

/** A protocol message, or why not: not one JSON object (`bad`), or an object with no string type (`untyped`, with its id). */
function parse(text: string): { m: Message } | { bad: true; id?: unknown } {
  let value: unknown
  try {
    value = JSON.parse(text)
  } catch {
    return { bad: true }
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) return { bad: true }
  const m = value as Message
  return typeof m.type === "string" ? { m } : { bad: true, id: m.id }
}

function asMessage(text: string): Message | undefined {
  const parsed = parse(text)
  return "m" in parsed ? parsed.m : undefined
}

export function bridge(ws: WebSocket, options: BridgeOptions) {
  const say = options.say ?? (() => undefined)
  let pipe: Socket | undefined
  let done = false
  /** hello: waiting for the page's hello; proving: sent, waiting for a hello_ok with the right proof. */
  let state: "hello" | "proving" | "open" = "hello"
  let hello: { id: unknown; nonce: string; line: string; sent: boolean } | undefined
  /** What the page sent after its hello, held until the server has proved it is ours. */
  let held: string[] = []
  const reader = new LineReader()

  const close = (code: number, reason: string) => {
    if (done) return
    done = true
    pipe?.destroy()
    if (ws.readyState === ws.OPEN || ws.readyState === ws.CONNECTING) ws.close(code, clipReason(reason))
  }

  const toPage = (message: object) => {
    if (ws.readyState === ws.OPEN) ws.send(JSON.stringify(message))
  }

  const flush = () => {
    if (!pipe || done) return
    if (hello && !hello.sent) {
      hello.sent = true
      pipe.write(hello.line)
    }
    if (state !== "open") return
    for (const line of held) pipe.write(line)
    held = []
  }

  const fromServer = (line: string) => {
    if (state === "open") {
      if (ws.readyState === ws.OPEN) ws.send(line)
      return
    }
    // Until the proof checks out, nothing the program on the pipe says reaches the page but its answer to the hello.
    const m = asMessage(line)
    if (!m || !hello || m.id !== hello.id) return
    if (m.type === "error") {
      if (ws.readyState === ws.OPEN) ws.send(line)
      return
    }
    if (m.type !== "hello_ok") return
    if (m.proof !== serverProof(options.key, hello.nonce)) {
      say(`h7 web: the program on ${options.address} is not your h7-server (it does not know your H7 home's server-key)`)
      return close(CLOSE.proof, "the program on the H7 pipe is not your h7-server")
    }
    state = "open"
    if (ws.readyState === ws.OPEN) ws.send(line)
    flush()
  }

  ws.on("message", (data, binary) => {
    if (done) return
    if (binary) return close(CLOSE.binary, "text messages only")
    const text = (Array.isArray(data) ? Buffer.concat(data) : Buffer.isBuffer(data) ? data : Buffer.from(data)).toString("utf8")
    const parsed = parse(text)
    if (!("m" in parsed)) {
      const id = parsed.id === undefined ? {} : { id: parsed.id }
      return toPage({ type: "error", ...id, code: "bad_request", message: "not a protocol message (one JSON object with a type)" })
    }
    const m = parsed.m
    if (state === "hello") {
      if (m.type !== "hello") return close(CLOSE.notHello, "the first message must be hello")
      // A fresh nonce, whatever the page sent: the gateway checks the proof.
      const nonce = randomBytes(16).toString("hex")
      hello = { id: m.id, nonce, line: encode(webHello(m, nonce)), sent: false }
      state = "proving"
      return flush()
    }
    if (m.type === "hello") return close(CLOSE.notHello, "hello was already said")
    if (refused(m.type)) {
      return toPage({ type: "error", id: m.id, code: "forbidden", message: `${m.type} is not available from the web client` })
    }
    held.push(encode(m))
    flush()
  })

  // A message over the limit (1009) or a broken frame: ws closes the socket and says why there.
  ws.on("error", () => undefined)

  ws.on("close", () => {
    done = true
    pipe?.end()
    pipe?.destroy()
  })

  const connect = () => openPipe(options.address)
  const reach = options.start
    ? reachOrStart({ address: options.address, ...options.starting }, connect)
    : // After `h7 stop` the page asks not to start one: only wait for a server to appear.
      reachOrStart({ address: options.address, timeoutMs: options.starting?.timeoutMs ?? START_TIMEOUT_MS, start: () => undefined }, connect)

  reach.then(
    (socket) => {
      if (done) return void socket.destroy()
      pipe = socket
      socket.on("data", (chunk: Buffer) => {
        let lines: string[]
        try {
          lines = reader.push(chunk)
        } catch (error) {
          return close(CLOSE.serverClosed, (error as Error).message)
        }
        for (const line of lines) {
          if (done) return
          fromServer(line)
        }
      })
      socket.on("error", (error) => close(CLOSE.serverClosed, `h7-server connection: ${error.message}`))
      socket.on("close", () => close(CLOSE.serverClosed, "h7-server closed the connection"))
      flush()
    },
    (error: Error) => {
      if (done) return
      say(`h7 web: ${error.message}`)
      close(CLOSE.unreachable, error.message)
    },
  )
}
