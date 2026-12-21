// The HTTP rules of `h7 web` (docs/design/web-client.md, "Checks"): which
// Host and Origin it answers to, the token, the security headers and the
// built files. The mock gateway (mock/gateway.ts) uses the same code.
//
// Erasable TypeScript, `node:` modules only: runs under Node and Bun.

import { timingSafeEqual } from "node:crypto"
import { createReadStream, statSync } from "node:fs"
import type { IncomingMessage, ServerResponse } from "node:http"
import type { Duplex } from "node:stream"
import { basename, extname, join, relative, resolve, isAbsolute } from "node:path"

/** The WebSocket subprotocol of the contract; the token rides as a second one. */
export const SUBPROTOCOL = "h7.v1"
export const TOKEN_PREFIX = "h7.token."

export const TYPES: Record<string, string> = {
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

/** The Origin values its WebSocket (and API) accept. */
export function allowedOrigins(port: number): string[] {
  return allowedHosts(port).map((host) => `http://${host}`)
}

/** The Host check: stops DNS rebinding (a page of evil.example that resolves to 127.0.0.1). */
export function hostOk(req: IncomingMessage, port: number): boolean {
  return allowedHosts(port).includes(req.headers.host ?? "")
}

/** The token from a WebSocket's offered subprotocols, `h7.v1, h7.token.<t>`. */
export function offeredToken(header: string | undefined): { v1: boolean; token?: string } {
  const offered = (header ?? "").split(",").map((p) => p.trim())
  const token = offered.find((p) => p.startsWith(TOKEN_PREFIX))?.slice(TOKEN_PREFIX.length)
  return { v1: offered.includes(SUBPROTOCOL), token }
}

/** The token of an `Authorization: Bearer <token>` header. */
export function bearer(header: string | undefined): string | undefined {
  return header?.startsWith("Bearer ") ? header.slice("Bearer ".length) : undefined
}

/** Equal tokens, compared in time that does not depend on where they differ. */
export function sameToken(a: string | undefined, b: string): boolean {
  if (a === undefined) return false
  const x = Buffer.from(a, "utf8")
  const y = Buffer.from(b, "utf8")
  // The length is not the secret: every token is 43 characters.
  return x.length === y.length && timingSafeEqual(x, y)
}

/** Answers a WebSocket upgrade with an HTTP status, before any WebSocket exists. */
export function refuseUpgrade(socket: Duplex, status: string) {
  socket.end(`HTTP/1.1 ${status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n`)
  socket.destroy()
}

function plain(res: ServerResponse, status: number, text: string) {
  res.writeHead(status, { "content-type": "text/plain; charset=utf-8", ...SECURITY_HEADERS }).end(text)
}

/**
 * The decoded path of a request URL, or `undefined` when it cannot be parsed
 * or decoded (`/%E0`, `//[`): such a request gets 400. A throw here would
 * be uncaught in the request listener and end the process, and any web page
 * can make the browser send one (`<img src=http://127.0.0.1:<port>/%E0>`).
 */
export function requestPath(url: string | undefined): string | undefined {
  try {
    return decodeURIComponent(new URL(url ?? "/", "http://x").pathname)
  } catch {
    return undefined
  }
}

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
    const missing = err.code === "ENOENT" || err.code === "ENOTDIR" || err.code === "EISDIR"
    if (missing && basename(file) === "index.html") return plain(res, 404, "the web app is not built: run `npm run build` in clients/web")
    plain(res, missing ? 404 : 500, missing ? "not found" : "cannot read the file")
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

/**
 * Serves `root`'s files (the built app): a path is resolved inside `root`
 * and nothing outside it is served; an unknown path gets `index.html` (the
 * app routes itself). Never throws.
 */
export function serveFile(root: string, req: IncomingMessage, res: ServerResponse) {
  if (req.method !== "GET" && req.method !== "HEAD") return plain(res, 405, "GET only")
  const path = requestPath(req.url)
  if (path === undefined || path.includes("\0")) return plain(res, 400, "bad path")
  const base = resolve(root)
  let file = resolve(base, `.${path.startsWith("/") ? path : `/${path}`}`)
  const inside = relative(base, file)
  if (inside.startsWith("..") || isAbsolute(inside)) return plain(res, 403, "outside the app")
  if (!isFile(file)) file = join(base, "index.html")
  sendFile(file, req, res)
}
