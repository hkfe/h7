// A transport over a plain socket, for the tests: what the Rust core does
// for the app, without starting a server.

import { createHash, randomBytes } from "node:crypto"
import { existsSync, linkSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { connect } from "node:net"
import { join } from "node:path"

import { CLIENT_VERSION, OpenError } from "../src/connection/client"
import { encode } from "../src/connection/lines"
import type { Declared, HelloOk, OpenTransport } from "../src/connection/transport"
import { type ClientDeclaration, MIN_PROTOCOL, PROTOCOL, type ServerMessage } from "../src/protocol"

/** Lines longer than this are an error and close the connection. */
export const MAX_LINE = 16 * 1024 * 1024

/** Splits incoming bytes into lines. */
export class LineReader {
  private parts: Buffer[] = []
  private size = 0

  /** The complete lines in `chunk`; throws when a line is too long. */
  push(chunk: Buffer): string[] {
    const lines: string[] = []
    let start = 0
    for (let at = chunk.indexOf(10); at !== -1; at = chunk.indexOf(10, start)) {
      this.add(chunk.subarray(start, at))
      lines.push(Buffer.concat(this.parts).toString("utf8").replace(/\r$/, ""))
      this.parts = []
      this.size = 0
      start = at + 1
    }
    if (start < chunk.length) this.add(chunk.subarray(start))
    return lines.filter((line) => line.length > 0)
  }

  private add(part: Buffer) {
    this.size += part.length
    if (this.size > MAX_LINE) throw new Error("a line is longer than 16 MiB")
    this.parts.push(part)
  }
}

/** The home's canonical path (created if missing), without a `\\?\` prefix, as h7-protocol has it. */
function canonicalHome(home: string): string {
  mkdirSync(home, { recursive: true })
  const path = realpathSync.native(home)
  if (path.startsWith("\\\\?\\UNC\\")) return `\\\\${path.slice(8)}`
  if (path.startsWith("\\\\?\\")) return path.slice(4)
  return path
}

/** Where the server for `home` listens: a named pipe on Windows, `<canonical home>/h7.sock` elsewhere. */
export function serverAddress(home: string, platform: NodeJS.Platform = process.platform): string {
  const canonical = canonicalHome(home)
  if (platform !== "win32") return join(canonical, "h7.sock")
  const hash = createHash("sha256").update(canonical.toLowerCase(), "utf8").digest("hex")
  return `\\\\.\\pipe\\h7-${hash.slice(0, 12)}`
}

/** The home's server key (64 hex characters), made by whichever of the server and a client comes first. */
export function serverKey(home: string): string {
  const canonical = canonicalHome(home)
  const path = join(canonical, "server-key")
  if (!existsSync(path)) {
    const tmp = join(canonical, `server-key.${process.pid}.tmp`)
    writeFileSync(tmp, randomBytes(32).toString("hex"), { mode: 0o600 })
    // A link appears whole and fails if another made the key first.
    try {
      linkSync(tmp, path)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error
    } finally {
      rmSync(tmp, { force: true })
    }
  }
  return readFileSync(path, "utf8").trim()
}

/** What our server answers to `nonce`, as h7-protocol's `transport::proof`. */
export function serverProof(key: string, nonce: string): string {
  return createHash("sha256").update(`h7-server-proof\n${key}\n${nonce}\n`, "utf8").digest("hex")
}

const OS: Record<string, string> = { win32: "windows", darwin: "macos", linux: "linux" }
const ARCH: Record<string, string> = { x64: "x86_64", arm64: "aarch64", ia32: "x86" }

/** One id for this process, kept across its reconnects. */
const INSTANCE = randomBytes(8).toString("hex")

function declaration(declared: Declared): ClientDeclaration {
  return {
    kind: "desktop",
    name: "h7-desktop",
    version: CLIENT_VERSION,
    platform: { os: OS[process.platform] ?? process.platform, arch: ARCH[process.arch] ?? process.arch },
    instance: INSTANCE,
    pid: process.pid,
    ...declared,
  }
}

/** A socket's error as a transport says it. */
function openError(error: NodeJS.ErrnoException, address: string): OpenError {
  if (error.code === "ENOENT" || error.code === "ECONNREFUSED") return new OpenError("nothing_listens", `nothing listens at ${address}`)
  if (error.code === "EPERM" || error.code === "EACCES") return new OpenError("denied", `cannot open ${address} (${error.code})`)
  return new OpenError("failed", error.message)
}

/** Why the server's reply to hello is not one to go on with, if it is not. */
function helloError(reply: ServerMessage, key: string, nonce: string): OpenError | undefined {
  if (reply.type === "error" && reply.code === "protocol_mismatch") {
    return new OpenError("protocol_mismatch", `h7-server is another version (${reply.message}); stop it with \`h7 stop\` and start h7 again`)
  }
  if (reply.type === "error") return new OpenError("failed", reply.message)
  if (reply.type !== "hello_ok") return new OpenError("failed", `the server answered hello with ${reply.type}`)
  if (reply.proof !== serverProof(key, nonce)) return new OpenError("not_ours", "the program listening is not your h7-server")
  if (reply.protocol < MIN_PROTOCOL || reply.protocol > PROTOCOL) {
    return new OpenError("failed", `the server chose protocol ${reply.protocol}, outside the ${MIN_PROTOCOL} to ${PROTOCOL} this client asked for`)
  }
  return undefined
}

/** Connects to the server of `home`, never starting one; hello may take `handshakeMs`. */
export function socketTransport(home: string, handshakeMs = 15_000): OpenTransport {
  return (declared, handlers) =>
    new Promise((resolve, reject) => {
      const address = serverAddress(home)
      const key = serverKey(home)
      const nonce = randomBytes(16).toString("hex")
      const socket = connect(address)
      const reader = new LineReader()
      let greeted = false
      let over = false
      /** Calls for the handlers that came before the caller has gone on; undefined once it has. */
      let held: (() => void)[] | undefined = []
      const hand = (call: () => void) => {
        if (held) held.push(call)
        else call()
      }
      const refuse = (error: OpenError) => {
        over = true
        clearTimeout(timer)
        socket.destroy()
        reject(error)
      }
      const timer = setTimeout(() => refuse(new OpenError("failed", `h7-server at ${address} did not answer hello within ${handshakeMs} ms`)), handshakeMs)
      const end = (error?: Error) => {
        if (over) return
        if (!greeted) return refuse(error ? openError(error, address) : new OpenError("failed", "the server closed the connection"))
        hand(() => {
          if (over) return
          over = true
          handlers.closed(error)
        })
      }
      const greet = (reply: ServerMessage) => {
        const error = helloError(reply, key, nonce)
        if (error) return refuse(error)
        greeted = true
        clearTimeout(timer)
        resolve({
          hello: reply as unknown as HelloOk,
          send: (line) => void socket.write(line),
          close() {
            over = true
            socket.end()
          },
        })
        // A task of its own: every `await` on the promise has gone on by then.
        setTimeout(() => {
          const early = held ?? []
          held = undefined
          early.forEach((call) => call())
        })
      }
      socket.on("connect", () => {
        const hello = { type: "hello", id: 1, protocol: PROTOCOL, min_protocol: MIN_PROTOCOL, client: "h7-desktop", version: CLIENT_VERSION, nonce }
        socket.write(encode({ ...hello, declaration: declaration(declared) }))
      })
      socket.on("data", (chunk: Buffer) => {
        let lines: string[]
        try {
          lines = reader.push(chunk)
        } catch (error) {
          end(error as Error)
          return void socket.destroy()
        }
        for (const line of lines) {
          if (over) return
          const message = JSON.parse(line) as ServerMessage
          if (greeted) hand(() => void (over || handlers.message(message)))
          else greet(message)
        }
      })
      socket.on("error", (error) => end(error))
      socket.on("close", () => end())
    })
}
