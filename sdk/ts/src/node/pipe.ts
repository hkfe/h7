// The local pipe (Plan 3 Task 6): a Windows named pipe (`pipe:<name>`) or a
// Unix domain socket (`pipe:<path>`), varint-length-delimited frames.
//
// End of stream is one empty frame (a single 0x00 byte), as the server's
// pipe transport does (server/wire/src/transport/pipe.rs): Windows named
// pipes cannot half-close, so a bare end() never reads as EOF there.

import { connect } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { decodeEnvelope, encodeEnvelope, type Envelope } from "../envelope.js"
import { H7Error } from "../errors.js"
import { encodeFrame, FrameReader } from "../frame.js"
import { AsyncQueue } from "../queue.js"
import { DEFAULT_WIRE, type WireConfig } from "../wire/config.js"
import { type Conn, queueConn } from "../wire/conn.js"

/** Where a Unix server puts a socket named without a path (the server's place()). */
function runDir(): string {
  const xdg = process.env.XDG_RUNTIME_DIR
  if (xdg) return join(xdg, "h7")
  return join(tmpdir(), `h7-${process.geteuid?.() ?? 0}`)
}

/**
 * The OS path for a pipe target. Windows: a name becomes \\.\pipe\<name>.
 * Unix: a path is kept; a bare name becomes <run dir>/<name>.sock, the
 * socket a server given the same name listens on.
 */
export function pipePath(target: string, platform: NodeJS.Platform = process.platform): string {
  if (platform === "win32") return target.startsWith("\\\\") ? target : `\\\\.\\pipe\\${target}`
  if (target.includes("/")) return target
  return join(runDir(), `${target}.sock`)
}

export async function dialPipe(endpoint: string, cfg: WireConfig = DEFAULT_WIRE): Promise<Conn> {
  if (!endpoint.startsWith("pipe:")) throw H7Error.sdk("h7/sdk_closed", `${endpoint} is not a pipe endpoint`)
  const path = pipePath(endpoint.slice(5))
  const sock = connect({ path })
  await new Promise<void>((resolve, reject) => {
    sock.once("connect", () => resolve())
    sock.once("error", (e) => reject(H7Error.sdk("h7/sdk_closed", `${path}: ${e.message}`)))
  })
  const incoming = new AsyncQueue<Envelope>()
  const reader = new FrameReader(cfg.maxFrame)
  sock.on("data", (chunk: Buffer) => {
    if (incoming.closed) return
    try {
      for (const f of reader.push(new Uint8Array(chunk))) {
        if (f.length === 0) {
          // The peer's end-of-stream marker.
          incoming.close()
          sock.end()
          return
        }
        incoming.push(decodeEnvelope(f))
      }
    } catch {
      incoming.close()
      sock.destroy()
    }
  })
  sock.on("error", () => incoming.close())
  sock.on("close", () => incoming.close())
  return queueConn(
    { transport: "pipe", remote: path },
    (env) =>
      new Promise<void>((resolve, reject) => {
        const bytes = encodeEnvelope(env)
        if (bytes.length > cfg.maxFrame) return reject(H7Error.sdk("h7/sdk_frame_too_large", `${bytes.length} bytes, the limit is ${cfg.maxFrame}`))
        sock.write(encodeFrame(bytes), (e) => (e ? reject(H7Error.sdk("h7/sdk_closed", e.message)) : resolve()))
      }),
    incoming,
    () => {
      // Send the end-of-stream marker, then release the handle once it is flushed.
      if (sock.destroyed) return
      sock.end(Uint8Array.of(0), () => sock.destroy())
    },
  )
}
