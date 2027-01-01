// The local pipe (Plan 3 Task 6): a Windows named pipe (`pipe:<name>`) or a
// Unix domain socket (`pipe:<path>`), varint-length-delimited frames.
//
// End of stream is one empty frame (a single 0x00 byte), as the server's
// pipe transport does (server/wire/src/transport/pipe.rs): Windows named
// pipes cannot half-close, so a bare end() never reads as EOF there. Either
// side's marker ends the link, and this side answers the peer's with its own.

import { statSync } from "node:fs"
import { connect } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { decodeEnvelope, encodeEnvelope, type Envelope } from "../envelope.js"
import { H7Error } from "../errors.js"
import { encodeFrame, FrameReader } from "../frame.js"
import { AsyncQueue } from "../queue.js"
import { DEFAULT_WIRE, type WireConfig } from "../wire/config.js"
import { type Conn, INBOX_CAP, queueConn } from "../wire/conn.js"
import { Codes } from "../gen/errors.js"

/** Where a Unix server puts a socket named without a path (the server's place()). */
function runDir(): string {
  const xdg = process.env.XDG_RUNTIME_DIR
  if (xdg) return join(xdg, "h7")
  return join(tmpdir(), `h7-${process.geteuid?.() ?? 0}`)
}

/**
 * The OS path for a pipe target. Windows: a name becomes \\.\pipe\<name>.
 * Unix: a path is kept; a bare name becomes <run dir>/<name>.sock, the
 * socket a server given the same name listens on. An empty target is
 * refused, as the server refuses it.
 */
export function pipePath(target: string, platform: NodeJS.Platform = process.platform): string {
  if (target === "") throw H7Error.sdk(Codes.SDK_CLOSED, "empty pipe endpoint")
  if (platform === "win32") return target.startsWith("\\\\") ? target : `\\\\.\\pipe\\${target}`
  if (target.includes("/")) return target
  return join(runDir(), `${target}.sock`)
}

/**
 * Unix bare names: the run dir must be this user's and private (0700), the
 * check the server makes before it binds there (private_parent). Otherwise
 * another user who made the directory first could plant a socket in it.
 */
function checkRunDir(target: string): void {
  if (process.platform === "win32" || target.includes("/")) return
  const dir = runDir()
  const uid = process.geteuid?.()
  let ok = false
  try {
    const st = statSync(dir)
    ok = st.isDirectory() && (uid === undefined || st.uid === uid) && (st.mode & 0o077) === 0
  } catch {
    ok = false
  }
  if (!ok) throw H7Error.sdk(Codes.SDK_CLOSED, `socket directory ${dir} must be a directory owned by this user with mode 0700`)
}

export async function dialPipe(endpoint: string, cfg: WireConfig = DEFAULT_WIRE): Promise<Conn> {
  if (!endpoint.startsWith("pipe:")) throw H7Error.sdk(Codes.SDK_CLOSED, `${endpoint} is not a pipe endpoint`)
  const target = endpoint.slice(5)
  const path = pipePath(target)
  checkRunDir(target)
  const sock = connect({ path })
  await new Promise<void>((resolve, reject) => {
    sock.once("connect", () => resolve())
    sock.once("error", (e) => reject(H7Error.sdk(Codes.SDK_CLOSED, `${path}: ${e.message}`)))
  })
  const incoming = new AsyncQueue<Envelope>(INBOX_CAP)
  const reader = new FrameReader(cfg.maxFrame)
  let ended = false
  let closedBy: H7Error | undefined
  // Send this side's end marker once, then release the handle when it is flushed.
  const end = () => {
    if (ended || sock.destroyed) return
    ended = true
    sock.end(Uint8Array.of(0), () => sock.destroy())
  }
  const refuse = (e: H7Error) => {
    closedBy ??= e
    incoming.close()
    sock.destroy()
  }
  sock.on("data", (chunk: Buffer) => {
    if (incoming.closed) return
    try {
      for (const f of reader.push(new Uint8Array(chunk))) {
        if (f.length === 0) {
          // The peer's end-of-stream marker: answer with ours.
          incoming.close()
          end()
          return
        }
        if (!incoming.push(decodeEnvelope(f))) return refuse(H7Error.sdk(Codes.SDK_PROTOCOL, `more than ${INBOX_CAP} envelopes unread`))
      }
    } catch (e) {
      refuse(e instanceof H7Error ? e : H7Error.sdk(Codes.SDK_BAD_FRAME, String(e)))
    }
  })
  sock.on("error", () => incoming.close())
  sock.on("close", () => incoming.close())
  return queueConn(
    { transport: "pipe", remote: path },
    (env) =>
      new Promise<void>((resolve, reject) => {
        const bytes = encodeEnvelope(env)
        if (bytes.length > cfg.maxFrame) return reject(H7Error.sdk(Codes.SDK_FRAME_TOO_LARGE, `${bytes.length} bytes, the limit is ${cfg.maxFrame}`))
        sock.write(encodeFrame(bytes), (e) => (e ? reject(H7Error.sdk(Codes.SDK_CLOSED, e.message)) : resolve()))
      }),
    incoming,
    end,
    () => closedBy,
  )
}
