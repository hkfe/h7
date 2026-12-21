// `h7 web`'s server: the built app, /api/info and /ws on 127.0.0.1, with
// the Host, Origin and token checks of docs/design/web-client.md.

import { randomBytes } from "node:crypto"
import { createServer, type Server } from "node:http"

import { WebSocketServer, type WebSocket } from "ws"

import { MAX_LINE } from "../../../protocol/ts/lines.ts"
import { START_TIMEOUT_MS, startDetached, type Started, type StartOptions } from "../../../protocol/ts/start.ts"
import { bridge, CLOSE } from "./bridge.ts"
import { allowedOrigins, bearer, hostOk, offeredToken, refuseUpgrade, requestPath, sameToken, SECURITY_HEADERS, serveFile, SUBPROTOCOL } from "./http.ts"

/** The ports tried without `--port`: 7700, then 7701 to 7709, then one the system picks (0). */
export const PORTS = [7700, 7701, 7702, 7703, 7704, 7705, 7706, 7707, 7708, 7709, 0]

export interface GatewayOptions {
  /** Exactly this port (`--port N`); else the first free of `ports`. */
  port?: number
  ports?: number[]
  /** The per-run token; 32 random bytes by default. */
  token?: string
  /** The built app's folder (web/app/, or clients/web/dist/app/). */
  root: string
  /** What /api/info says: the folder `h7 web` was started in, and the H7 version. */
  cwd: string
  version: string
  /** The home's server: its pipe or socket, and its key. */
  address: string
  key: string
  /** How h7-server is started when nothing listens (path, log, the start itself). */
  starting?: Omit<StartOptions, "address">
  say?: (line: string) => void
}

export interface Gateway {
  port: number
  token: string
  /** The link to open: the token rides in the fragment, never in a request. */
  url: string
  server: Server
  /** Closes every page's socket and pipe, and stops listening. */
  close(): Promise<void>
}

/** A fresh token: 32 bytes from `crypto`, base64url. */
export function newToken(): string {
  return randomBytes(32).toString("base64url")
}

function listen(server: Server, port: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const failed = (error: Error) => {
      server.removeListener("listening", ok)
      reject(error)
    }
    const ok = () => {
      server.removeListener("error", failed)
      resolve()
    }
    server.once("error", failed)
    server.once("listening", ok)
    // 127.0.0.1 only: never 0.0.0.0 or ::.
    server.listen(port, "127.0.0.1")
  })
}

export async function startGateway(options: GatewayOptions): Promise<Gateway> {
  const token = options.token ?? newToken()
  const say = options.say ?? ((line: string) => void process.stderr.write(`${line}\n`))
  const sockets = new Set<WebSocket>()
  let port = 0

  // Several pages opening at once start one server, not one each.
  const start = options.starting?.start ?? startDetached
  let lastStart: { at: number; started: Started | void } | undefined
  const startOnce = (path: string): Started | void => {
    if (lastStart && Date.now() - lastStart.at < (options.starting?.timeoutMs ?? START_TIMEOUT_MS)) return lastStart.started
    lastStart = { at: Date.now(), started: start(path) }
    return lastStart.started
  }

  const wss = new WebSocketServer({
    noServer: true,
    // The protocol's line limit; a longer message closes with 1009.
    maxPayload: MAX_LINE,
    handleProtocols: (protocols) => (protocols.has(SUBPROTOCOL) ? SUBPROTOCOL : false),
  })

  const server = createServer((req, res) => {
    if (!hostOk(req, port)) {
      res.writeHead(421, { "content-type": "text/plain", ...SECURITY_HEADERS }).end("wrong Host")
      return
    }
    const path = requestPath(req.url)
    // A path that cannot be parsed or decoded (`//[`, `/%E0`): 400, never a throw.
    if (path === undefined) {
      res.writeHead(400, { "content-type": "text/plain", ...SECURITY_HEADERS }).end("bad request path")
      return
    }
    if (path === "/api" || path.startsWith("/api/")) {
      const origin = req.headers.origin
      if (origin !== undefined && !allowedOrigins(port).includes(origin)) {
        res.writeHead(403, { "content-type": "text/plain", ...SECURITY_HEADERS }).end("wrong Origin")
        return
      }
      if (!sameToken(bearer(req.headers.authorization), token)) {
        res.writeHead(401, { "content-type": "text/plain", ...SECURITY_HEADERS }).end("bad token")
        return
      }
      if (path !== "/api/info" || req.method !== "GET") {
        res.writeHead(404, { "content-type": "text/plain", ...SECURITY_HEADERS }).end("no such API")
        return
      }
      res.writeHead(200, { "content-type": "application/json", ...SECURITY_HEADERS })
      res.end(JSON.stringify({ cwd: options.cwd, version: options.version }))
      return
    }
    if (path === "/ws") {
      res.writeHead(426, { "content-type": "text/plain", ...SECURITY_HEADERS }).end("a WebSocket only")
      return
    }
    serveFile(options.root, req, res)
  })

  server.on("upgrade", (req, socket, head) => {
    let url: URL
    try {
      url = new URL(req.url ?? "/", "http://x")
    } catch {
      return refuseUpgrade(socket, "400 Bad Request")
    }
    if (url.pathname !== "/ws") return refuseUpgrade(socket, "404 Not Found")
    if (!hostOk(req, port)) return refuseUpgrade(socket, "421 Misdirected Request")
    if (!allowedOrigins(port).includes(req.headers.origin ?? "")) return refuseUpgrade(socket, "403 Forbidden")
    const offered = offeredToken(req.headers["sec-websocket-protocol"])
    if (!offered.v1 || !sameToken(offered.token, token)) return refuseUpgrade(socket, "401 Unauthorized")
    wss.handleUpgrade(req, socket, head, (ws) => {
      sockets.add(ws)
      ws.on("close", () => sockets.delete(ws))
      bridge(ws, {
        address: options.address,
        key: options.key,
        start: url.searchParams.get("start") !== "0",
        starting: { ...options.starting, start: startOnce },
        say,
      })
    })
  })
  // A page that drops mid-upgrade, or a client that sends junk: not a crash.
  server.on("clientError", (_error, socket) => socket.destroy())

  if (options.port !== undefined) {
    await listen(server, options.port)
  } else {
    let last: Error | undefined
    for (const candidate of options.ports ?? PORTS) {
      try {
        await listen(server, candidate)
        last = undefined
        break
      } catch (error) {
        last = error as Error
        if ((error as NodeJS.ErrnoException).code !== "EADDRINUSE") throw error
      }
    }
    if (last) throw last
  }
  const address = server.address()
  port = typeof address === "object" && address ? address.port : 0

  return {
    port,
    token,
    url: `http://127.0.0.1:${port}/#token=${token}`,
    server,
    close: async () => {
      // Each page hears why, and each one's pipe connection is closed with it.
      for (const ws of sockets) ws.close(CLOSE.goingAway, "h7 web stopped")
      const end = Date.now() + 500
      while (sockets.size > 0 && Date.now() < end) await new Promise((r) => setTimeout(r, 10))
      // Pages that do not answer the close in time are cut.
      for (const ws of sockets) ws.terminate()
      wss.close()
      await new Promise<void>((resolve) => {
        server.close(() => resolve())
        server.closeAllConnections()
      })
    },
  }
}
