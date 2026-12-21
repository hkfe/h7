// A stand-in for `h7 web` and the h7-server behind it, for tests and
// `npm run dev`: the gateway's HTTP side as docs/design/web-client.md has
// it (Host and Origin checks, the token, /api/info, /ws, the built files)
// with a scripted server instead of the pipe. Never shipped.
//
// Runs under Node (type stripping: erasable TypeScript only, `.ts` in
// relative imports) and Bun alike.

import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http"
import { randomBytes } from "node:crypto"

import type { WebSocket } from "ws"

import { allowedHosts, allowedOrigins, offeredToken, requestPath, sameToken, SECURITY_HEADERS, sendFile, serveFile as serveRoot } from "../gateway/http.ts"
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
  /**
   * Adds `e` to a thread as Claude would, with the server's queue rules:
   * a `turn_ended` sends the next queued message (or, with `failSend`,
   * drops them all with a notice); an `ended` drops them all.
   */
  emit(session_id: string, e: Event, options?: { failSend?: boolean }): void
  /** Closes every socket with `code` (a dropped server). */
  drop(code?: number, reason?: string): void
  close(): Promise<void>
}

// The HTTP rules are the real gateway's (gateway/http.ts).
export { allowedHosts, allowedOrigins, offeredToken, requestPath, sameToken, SECURITY_HEADERS, sendFile }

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
    if (!options.root) return void res.writeHead(404).end()
    serveRoot(options.root, req, res)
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

  // The server's queue: a message sent while a turn runs waits for its end.
  const running = new Set([...threads.values()].filter((t) => t.session.busy).map((t) => t.session.session_id))
  const queues = new Map<string, string[]>()

  /** A turn ended: the next queued message goes, as h7-server's `send_queued` does. */
  const turnEnded = (id: string, failSend = false): boolean => {
    running.delete(id)
    const queue = queues.get(id) ?? []
    const next = queue.shift()
    if (next === undefined) return false
    if (failSend) {
      queues.delete(id)
      event(id, { kind: "notice", text: "The queued message was not sent: claude is not running", level: "warn" })
      return false
    }
    play(id, next).catch(() => {})
    return true
  }

  const emit = (id: string, e: Event, how: { failSend?: boolean } = {}) => {
    event(id, e)
    if (e.kind === "turn_ended") turnEnded(id, how.failSend)
    if (e.kind === "ended") {
      running.delete(id)
      if ((queues.get(id) ?? []).length > 0) {
        queues.delete(id)
        event(id, { kind: "notice", text: "Claude stopped: the queued messages were not sent.", level: "warn" })
      }
    }
  }

  const play = async (id: string, text: string) => {
    running.add(id)
    event(id, { kind: "user", text })
    for (const step of script.reply ?? DEFAULT_REPLY) {
      await sleep(options.stepMs ?? 0)
      // The text goes in JSON-escaped (newlines, tabs, quotes and backslashes
      // stay as they were sent); a function replacer, so "$&" in it is literal.
      const escaped = JSON.stringify(text).slice(1, -1)
      const e = JSON.parse(JSON.stringify(step).replaceAll("$TEXT", () => escaped)) as Event
      event(id, e)
      // The next queued message's turn takes over from here.
      if (e.kind === "turn_ended" && turnEnded(id)) return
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
        if (running.has(m.session_id)) {
          queues.set(m.session_id, [...(queues.get(m.session_id) ?? []), m.text])
          event(m.session_id, { kind: "notice", text: "Queued: this message is sent when the current turn ends.", level: "info" })
          // A failed reply is dropped, never an unhandled rejection that ends the process.
        } else play(m.session_id, m.text).catch(() => {})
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
    emit,
    drop: (code = 4000, reason = "") => sockets.forEach((ws) => ws.close(code, reason)),
    close: () =>
      new Promise<void>((resolve) => {
        sockets.forEach((ws) => ws.terminate())
        wss.close()
        server.close(() => resolve())
      }),
  }
}
