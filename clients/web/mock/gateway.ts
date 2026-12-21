// A stand-in for `h7 web` and the h7-server behind it, for tests and
// `npm run dev`: the gateway's HTTP side as docs/design/web-client.md has
// it (Host and Origin checks, the token, /api/info, /ws, the built files)
// with a scripted server instead of the pipe. Never shipped.
//
// Runs under Node (type stripping: erasable TypeScript only, `.ts` in
// relative imports) and Bun alike.

import { createReadStream, statSync } from "node:fs"
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http"
import { extname, join, normalize, sep } from "node:path"
import { randomBytes } from "node:crypto"

import type { WebSocket } from "ws"

import { WebSocketServer } from "./ws.ts"
import { forwarded } from "../src/core/allowed.ts"
import type { ClientMessage, Event, ServerMessage, SessionInfo, UiPiece } from "../src/protocol.ts"

/** One stored thread: its session and transcript. */
export interface MockThread {
  session: SessionInfo
  transcript: Event[]
}

/** What the mock server knows and does. */
export interface MockScript {
  /** The folder `/api/info` names. */
  cwd?: string
  threads?: MockThread[]
  /** What `ui.load` gives (the theme, ...). */
  ui?: UiPiece[]
  /** The events a sent message plays, after its `user` event; `$TEXT` is the text sent. */
  reply?: Event[]
}

export interface MockOptions {
  /** 0 (the default) lets the system choose. */
  port?: number
  /** The per-run token; random by default. */
  token?: string
  script?: MockScript
  /** Serve this folder's files (the built app) for paths that are not the API. */
  root?: string
  /** Or hand other requests here (Vite's dev middleware). */
  fallback?: (req: IncomingMessage, res: ServerResponse) => void
  /** Delay between the events of a reply, ms. */
  stepMs?: number
  /** Tests: called with each client message; it is answered once this settles (later ones may be answered first). */
  hold?: (message: ClientMessage) => Promise<void> | void
  /** Tests: accept each upgrade, then close it at once with this code (4500: h7-server could not be reached). */
  closeWith?: number
}

export interface Mock {
  port: number
  token: string
  /** The link `h7 web` would print. */
  url: string
  server: Server
  /** Every client message received, in order. */
  received: ClientMessage[]
  /** Sends a server message to every open socket. */
  push(message: ServerMessage): void
  /** Closes every socket with `code` (a dropped server). */
  drop(code?: number, reason?: string): void
  close(): Promise<void>
}

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".json": "application/json",
  ".woff2": "font/woff2",
}

/** What the built app is served with: nothing from elsewhere, no framing. */
export const SECURITY_HEADERS: Record<string, string> = {
  "content-security-policy":
    "default-src 'self'; connect-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
  "x-content-type-options": "nosniff",
  "referrer-policy": "no-referrer",
  "x-frame-options": "DENY",
  "cache-control": "no-store",
}

/** The Host values the gateway on `port` answers to. */
export function allowedHosts(port: number): string[] {
  return [`127.0.0.1:${port}`, `localhost:${port}`]
}

/** The Origin values its WebSocket accepts. */
export function allowedOrigins(port: number): string[] {
  return allowedHosts(port).map((host) => `http://${host}`)
}

/** The token from a WebSocket's offered subprotocols, `h7.v1, h7.token.<t>`. */
export function offeredToken(header: string | undefined): { v1: boolean; token?: string } {
  const offered = (header ?? "").split(",").map((p) => p.trim())
  const token = offered.find((p) => p.startsWith("h7.token."))?.slice("h7.token.".length)
  return { v1: offered.includes("h7.v1"), token }
}

/** Equal strings in time that does not depend on where they differ. */
export function sameToken(a: string | undefined, b: string): boolean {
  if (a === undefined || a.length !== b.length) return false
  let diff = 0
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i)
  return diff === 0
}

/**
 * The decoded path of a request URL, or `undefined` when it cannot be parsed
 * or decoded (`/%E0`, `//[`): such a request gets 400. A throw here would
 * be uncaught in the request listener and end the process, and any web page
 * can make the browser send one (`<img src=http://127.0.0.1:<port>/%E0>`).
 */
/** Whether `path` is a file now; never throws (a path that vanishes or is locked is not). */
function isFile(path: string): boolean {
  try {
    return statSync(path).isFile()
  } catch {
    return false
  }
}

/**
 * Sends one built file. The 200 head goes out only once the file has opened;
 * a file that cannot be opened (gone, as when `npm run build` empties the
 * folder, or locked) answers 404 or 500, and an error after the head ends the
 * response. Never throws, so no request can stop the gateway.
 */
export function sendFile(file: string, req: IncomingMessage, res: ServerResponse): void {
  const stream = createReadStream(file)
  stream.on("error", (err: NodeJS.ErrnoException) => {
    if (res.headersSent) {
      res.destroy()
      return
    }
    const status = err.code === "ENOENT" || err.code === "ENOTDIR" || err.code === "EISDIR" ? 404 : 500
    res.writeHead(status, { "content-type": "text/plain", ...SECURITY_HEADERS }).end()
  })
  stream.on("open", () => {
    res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream", ...SECURITY_HEADERS })
    if (req.method === "HEAD") {
      stream.destroy()
      res.end()
      return
    }
    stream.pipe(res)
  })
  // A client that goes away early: close the file.
  res.on("close", () => stream.destroy())
}

export function requestPath(url: string | undefined): string | undefined {
  try {
    return decodeURIComponent(new URL(url ?? "/", "http://x").pathname)
  } catch {
    return undefined
  }
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms))

export const DEFAULT_REPLY: Event[] = [
  { kind: "status", mode: "default", busy: true },
  { kind: "text_delta", text: "Looking at " },
  { kind: "text_delta", text: "the folder." },
  { kind: "text", text: "Looking at the folder." },
  { kind: "tool_call", id: "t1", name: "Bash", input: { command: "ls -la" } },
  { kind: "approval_needed", request_id: "r1", tool: "Bash", input: { command: "ls -la" }, tool_use_id: "t1" },
  { kind: "tool_result", id: "t1", output: "README.md\nsrc\n", is_error: false },
  { kind: "text", text: "You said: $TEXT" },
  { kind: "turn_ended", usage: {}, cost_usd: 0, duration_ms: 1200, context_used: 1000, context_window: 200000 },
  { kind: "status", mode: "default", busy: false },
]

function session(id: string, title: string, cwd: string): SessionInfo {
  return { session_id: id, rev: 1, chat_id: `chat-${id}`, title, pinned: false, cwd, mode: "default", busy: false, waiting: false, attached_clients: 0 }
}

/** The ports `h7 web` tries without `--port`: 7700, then 7701 to 7709, then one the system picks (0). */
export const DEFAULT_PORTS: readonly number[] = [7700, 7701, 7702, 7703, 7704, 7705, 7706, 7707, 7708, 7709, 0]

/**
 * Whether a bind error moves on to the next port: the port is in use
 * (EADDRINUSE) or not permitted (EACCES; on Windows, ports in an excluded
 * range, which Hyper-V, WSL2 or Docker reserve and which change at boot).
 * Any other error is shown to the user as it is.
 */
export function tryNextPort(error: unknown): boolean {
  const code = (error as { code?: unknown } | null)?.code
  return code === "EADDRINUSE" || code === "EACCES"
}

/** `startMock` on the first of `ports` it can bind, as the gateway does without `--port`. */
export async function startMockOnPorts(ports: readonly number[], options: MockOptions = {}): Promise<Mock> {
  let last: unknown
  for (const port of ports) {
    try {
      return await startMock({ ...options, port })
    } catch (error) {
      if (!tryNextPort(error)) throw error
      last = error
    }
  }
  throw last ?? new Error("no port to try")
}

export async function startMock(options: MockOptions = {}): Promise<Mock> {
  const token = options.token ?? randomBytes(32).toString("base64url")
  const script = options.script ?? {}
  const cwd = script.cwd ?? "/home/you/project"
  const threads = new Map<string, MockThread>((script.threads ?? []).map((t) => [t.session.session_id, structuredClone(t)]))
  const seqs = new Map<string, number>()
  const received: ClientMessage[] = []
  const sockets = new Set<WebSocket>()
  const approvals = new Map<string, () => void>()
  let made = 0
  let port = 0

  // 16 MiB is the protocol's line limit; a bigger message closes with 1009.
  const wss = new WebSocketServer({ noServer: true, maxPayload: 16 * 1024 * 1024, handleProtocols: () => "h7.v1" })

  const hostOk = (req: IncomingMessage) => allowedHosts(port).includes(req.headers.host ?? "")

  const serveFile = (req: IncomingMessage, res: ServerResponse) => {
    if (options.fallback) return options.fallback(req, res)
    const root = options.root
    if (!root || (req.method !== "GET" && req.method !== "HEAD")) {
      res.writeHead(404).end()
      return
    }
    const path = requestPath(req.url)
    if (path === undefined) {
      res.writeHead(400).end()
      return
    }
    let file = normalize(join(root, path))
    if (!file.startsWith(normalize(root + sep)) && file !== normalize(root)) {
      res.writeHead(403).end()
      return
    }
    if (!isFile(file)) file = join(root, "index.html")
    sendFile(file, req, res)
  }

  const server = createServer((req, res) => {
    if (!hostOk(req)) {
      res.writeHead(421, { "content-type": "text/plain" }).end("wrong Host")
      return
    }
    const path = requestPath(req.url)
    if (path === undefined) {
      res.writeHead(400, { "content-type": "text/plain" }).end("bad request path")
      return
    }
    if (path === "/api" || path.startsWith("/api/")) {
      // Another site's page may not call the API (the token stops it too).
      const origin = req.headers.origin
      if (origin !== undefined && !allowedOrigins(port).includes(origin)) {
        res.writeHead(403, { "content-type": "text/plain" }).end("wrong Origin")
        return
      }
      // Every /api path wants the token, known or not: without it nothing
      // says which paths exist, and none falls through to index.html.
      const auth = req.headers.authorization ?? ""
      if (!sameToken(auth.startsWith("Bearer ") ? auth.slice(7) : undefined, token)) {
        res.writeHead(401, { "content-type": "text/plain", "cache-control": "no-store" }).end("bad token")
        return
      }
      if (path !== "/api/info") {
        res.writeHead(404, { "content-type": "text/plain", "cache-control": "no-store" }).end("no such API")
        return
      }
      res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" })
      res.end(JSON.stringify({ cwd, version: "dev" }))
      return
    }
    serveFile(req, res)
  })

  server.on("upgrade", (req, socket, head) => {
    const path = requestPath(req.url)
    // Vite's HMR socket, in dev: not ours.
    if (path !== "/ws" && path !== undefined && options.fallback) return
    const offered = offeredToken(req.headers["sec-websocket-protocol"] as string | undefined)
    const refuse = (status: string) => {
      socket.write(`HTTP/1.1 ${status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`)
      socket.destroy()
    }
    if (path === undefined) return refuse("400 Bad Request")
    if (path !== "/ws") return refuse("404 Not Found")
    if (!hostOk(req)) return refuse("421 Misdirected Request")
    if (!allowedOrigins(port).includes(req.headers.origin ?? "")) return refuse("403 Forbidden")
    if (!offered.v1 || !sameToken(offered.token, token)) return refuse("401 Unauthorized")
    wss.handleUpgrade(req, socket, head, (ws) => connected(ws))
  })

  const send = (ws: WebSocket, message: ServerMessage) => {
    if (ws.readyState === ws.OPEN) ws.send(JSON.stringify(message))
  }

  const event = (id: string, e: Event) => {
    const seq = (seqs.get(id) ?? 0) + 1
    seqs.set(id, seq)
    threads.get(id)?.transcript.push(e)
    for (const ws of sockets) send(ws, { type: "event", session_id: id, seq, event: e })
  }

  const sessions = () => [...threads.values()].map((t) => t.session)

  const play = async (id: string, text: string) => {
    event(id, { kind: "user", text })
    for (const step of script.reply ?? DEFAULT_REPLY) {
      await sleep(options.stepMs ?? 0)
      // The text goes in JSON-escaped (newlines, tabs, quotes and backslashes
      // stay as they were sent); a function replacer, so "$&" in it is literal.
      const escaped = JSON.stringify(text).slice(1, -1)
      const e = JSON.parse(JSON.stringify(step).replaceAll("$TEXT", () => escaped)) as Event
      event(id, e)
      if (e.kind === "approval_needed") {
        await new Promise<void>((resolve) => approvals.set(e.request_id, resolve))
        event(id, { kind: "approval_resolved", request_id: e.request_id })
      }
    }
  }

  const answer = (ws: WebSocket, m: ClientMessage) => {
    const ok = (result: unknown) => send(ws, { type: "ok", id: m.id, result })
    const fail = (code: "bad_request" | "not_found" | "forbidden", message: string) => send(ws, { type: "error", id: m.id, code, message })
    // The gateway's allowlist: a well-formed request that is not in v1 is
    // refused here and never forwarded (bad_request stays for malformed input).
    if (typeof (m as { type?: unknown }).type !== "string") return fail("bad_request", "a request needs a type")
    if (!forwarded(m.type)) return fail("forbidden", `${m.type} is not available from the web client`)
    switch (m.type) {
      case "hello":
        send(ws, { type: "hello_ok", id: m.id, protocol: 7, server_version: "dev", epoch: 1, conn: ++made, caps: ["errors.v2", "ui.form", "images"] })
        send(ws, { type: "sessions_changed", sessions: sessions(), full: true })
        return
      case "sessions.list":
        return ok({ sessions: sessions() })
      case "chats.list":
        return ok({
          chats: sessions().map((s) => ({ id: s.chat_id ?? s.session_id, title: s.title, cwd: s.cwd, updated_at: 0, pinned: s.pinned })),
        })
      case "ui.load":
        return ok({ pieces: (script.ui ?? []).map((piece, i) => ({ ui_id: `ui-${i}`, piece })) })
      case "session.open": {
        let thread =
          (m.session_id && threads.get(m.session_id)) ||
          (m.chat_id && [...threads.values()].find((t) => t.session.chat_id === m.chat_id)) ||
          undefined
        if (!thread && (m.session_id || m.chat_id)) return fail("not_found", "no such chat")
        if (!thread) {
          const id = `s${threads.size + 1}`
          thread = { session: session(id, "New chat", m.cwd || cwd), transcript: [] }
          threads.set(id, thread)
          for (const other of sockets) send(other, { type: "sessions_changed", sessions: [thread.session] })
        }
        const id = thread.session.session_id
        return ok({ session: thread.session, transcript: thread.transcript, more: false, seq: seqs.get(id) ?? 0 })
      }
      case "session.send":
        if (typeof (m as { text?: unknown }).text !== "string") return fail("bad_request", "session.send needs text")
        if (!threads.has(m.session_id)) return fail("not_found", "no such session")
        ok({})
        // A failed reply is dropped, never an unhandled rejection that ends the process.
        play(m.session_id, m.text).catch(() => {})
        return
      case "session.approve": {
        const go = approvals.get(m.request_id)
        if (!go) return fail("not_found", "no such request")
        approvals.delete(m.request_id)
        ok({})
        go()
        return
      }
      case "session.detach":
      case "session.answer":
      case "session.interrupt":
      case "session.set_model":
      case "session.set_mode":
      case "ui.reply":
      case "ui.form.reply":
        return ok({})
      case "commands.list":
        return ok({ commands: [{ name: "model", description: "Switch the model", source: "h7", runs: true }] })
      case "command.run":
        return ok({ handled: false })
      case "backends.list":
        return ok({ backends: [{ id: "claude", name: "Claude Code", enabled: true, experimental: false }] })
      default:
        return fail("bad_request", `the mock does not script ${(m as { type: string }).type}`)
    }
  }

  const connected = (ws: WebSocket) => {
    if (options.closeWith !== undefined) return ws.close(options.closeWith, "could not reach h7-server")
    sockets.add(ws)
    let hello = false
    ws.on("close", () => sockets.delete(ws))
    // ws closes the socket itself on a protocol error (1009 for too large);
    // an unheard "error" event would end the process.
    ws.on("error", () => {})
    ws.on("message", (data, binary) => {
      if (binary) return ws.close(1003, "text messages only")
      let parsed: unknown
      try {
        parsed = JSON.parse(data.toString())
      } catch {
        return send(ws, { type: "error", code: "bad_request", message: "not JSON" })
      }
      // null, arrays, numbers and strings are JSON but not messages: refused,
      // never read (reading `.type` off null would throw and end the process).
      if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed))
        return send(ws, { type: "error", code: "bad_request", message: "a message is a JSON object" })
      const m = parsed as ClientMessage
      received.push(m)
      if (!hello && m.type !== "hello") return ws.close(4001, "the first message must be hello")
      if (hello && m.type === "hello") return ws.close(4001, "hello was already said")
      hello = true
      const hold = options.hold
      if (hold)
        void Promise.resolve()
          .then(() => hold(m))
          .then(() => answer(ws, m))
          .catch(() => {})
      else answer(ws, m)
    })
  }

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject)
    server.listen(options.port ?? 0, "127.0.0.1", () => resolve())
  })
  const address = server.address()
  port = typeof address === "object" && address ? address.port : 0

  return {
    port,
    token,
    url: `http://127.0.0.1:${port}/#token=${token}`,
    server,
    received,
    push: (message) => sockets.forEach((ws) => send(ws, message)),
    drop: (code = 4000, reason = "") => sockets.forEach((ws) => ws.close(code, reason)),
    close: () =>
      new Promise<void>((resolve) => {
        sockets.forEach((ws) => ws.terminate())
        wss.close()
        server.close(() => resolve())
      }),
  }
}
