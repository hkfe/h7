// A stand-in for h7-server on a real pipe (Windows) or socket: JSON lines,
// the hello with its proof, a few requests. Never a real server or claude.

import { randomBytes } from "node:crypto"
import { createServer, type Server, type Socket } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { serverProof } from "../../../../protocol/ts/address.ts"
import { encode, LineReader } from "../../../../protocol/ts/lines.ts"

export interface Fake {
  address: string
  key: string
  /** Every message the server read, in order. */
  received: Record<string, unknown>[]
  connections: Set<Socket>
  /** Writes a raw line to every connection. */
  push(line: string): void
  /** Closes every connection (a stopped server). */
  drop(): void
  close(): Promise<void>
}

/** A fresh address: a named pipe on Windows, a socket in the temp folder elsewhere. */
export function freshAddress(): string {
  const name = `h7-gw-test-${randomBytes(6).toString("hex")}`
  return process.platform === "win32" ? `\\\\.\\pipe\\${name}` : join(tmpdir(), `${name}.sock`)
}

export interface FakeOptions {
  address?: string
  key?: string
  /** "wrong": answers the hello with a proof made from another key (a squatter on the pipe). */
  proof?: "right" | "wrong" | "none"
}

export async function startFake(options: FakeOptions = {}): Promise<Fake> {
  const address = options.address ?? freshAddress()
  const key = options.key ?? randomBytes(32).toString("hex")
  const received: Record<string, unknown>[] = []
  const connections = new Set<Socket>()
  const server: Server = createServer((socket) => {
    connections.add(socket)
    socket.on("close", () => connections.delete(socket))
    socket.on("error", () => undefined)
    const reader = new LineReader()
    socket.on("data", (chunk: Buffer) => {
      for (const line of reader.push(chunk)) {
        const m = JSON.parse(line) as Record<string, unknown> & { type: string; id?: number; nonce?: string }
        received.push(m)
        if (m.type === "hello") {
          const proof =
            options.proof === "none" ? undefined : serverProof(options.proof === "wrong" ? "0".repeat(64) : key, m.nonce ?? "")
          socket.write(encode({ type: "hello_ok", id: m.id, protocol: 7, server_version: "fake", epoch: 1, conn: 1, caps: [], proof }))
          socket.write(encode({ type: "sessions_changed", sessions: [], full: true }))
        } else if (m.type === "sessions.list") {
          socket.write(encode({ type: "ok", id: m.id, result: { sessions: [] } }))
        } else {
          socket.write(encode({ type: "ok", id: m.id, result: {} }))
        }
      }
    })
  })
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject)
    server.listen(address, () => resolve())
  })
  return {
    address,
    key,
    received,
    connections,
    push: (line) => connections.forEach((c) => c.write(line.endsWith("\n") ? line : `${line}\n`)),
    drop: () => connections.forEach((c) => c.destroy()),
    close: () =>
      new Promise<void>((resolve) => {
        connections.forEach((c) => c.destroy())
        server.close(() => resolve())
      }),
  }
}
