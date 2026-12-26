// Test helpers: a small server on a fresh home, a client on it, waiting.

import { mkdtempSync } from "node:fs"
import { createServer, type Server, type Socket } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { Client } from "../src/connection/client"
import { encode } from "../src/connection/lines"
import type { ClientMessage, Event, ServerMessage, SessionInfo } from "../src/protocol"
import { LineReader, serverAddress, serverKey, serverProof, socketTransport } from "./socket"

export function freshHome(): string {
  return mkdtempSync(join(tmpdir(), "h7-test-"))
}

export type Hello = Extract<ClientMessage, { type: "hello" }>
export type Reply = (message: Record<string, unknown>) => void
/** Answers one request (or never does). `reply` adds its id. */
export type Answer = (message: Exclude<ClientMessage, { type: "hello" }>, reply: Reply) => void

export interface TestServerOptions {
  /** Answers every request but hello; `ok` with an empty result by default. */
  answer?: Answer
  /** What `hello_ok` says other than usual (`proof`, `protocol`, `caps`), or a whole other reply (`type`). */
  hello?: (hello: Hello) => Record<string, unknown>
  /** Written in one chunk with `hello_ok`, as the server's first list is. */
  greeting?: ServerMessage[]
}

/** A session's record, idle and empty but for `change`. */
export function sessionInfo(session_id: string, change: Partial<SessionInfo> = {}): SessionInfo {
  return { session_id, rev: 1, title: "", pinned: false, cwd: "/w", mode: "default", busy: false, waiting: false, attached_clients: 1, ...change }
}

/** A stand-in for h7-server: it says hello as it does and answers as the test says. */
export class TestServer {
  private static epochs = 0
  private readonly epoch = ++TestServer.epochs
  private server: Server | undefined
  private sockets = new Set<Socket>()
  private connected = 0
  readonly hellos: Hello[] = []
  /** Every request received but hello, in order. */
  readonly received: Exclude<ClientMessage, { type: "hello" }>[] = []

  constructor(
    readonly home: string,
    private options: TestServerOptions = {},
  ) {}

  listen(): Promise<this> {
    return new Promise((resolve, reject) => {
      this.server = createServer((socket) => this.connect(socket))
      this.server.once("error", reject)
      this.server.listen(serverAddress(this.home), () => resolve(this))
    })
  }

  close(): Promise<void> {
    this.drop()
    return new Promise((resolve) => (this.server ? this.server.close(() => resolve()) : resolve()))
  }

  /** Cuts every client off and keeps listening, as when the server lets a window go. */
  drop() {
    for (const socket of this.sockets) socket.destroy()
  }

  /** Says `message` to every client. */
  say(...messages: ServerMessage[]) {
    const lines = messages.map(encode).join("")
    for (const socket of this.sockets) socket.write(lines)
  }

  /** Says the server stops on purpose, then ends, as after `h7 stop`. */
  async stop() {
    this.say({ type: "server_stopping" })
    await Bun.sleep(20)
    await this.close()
  }

  private connect(socket: Socket) {
    this.sockets.add(socket)
    const conn = ++this.connected
    const reader = new LineReader()
    socket.on("error", () => {})
    socket.on("close", () => this.sockets.delete(socket))
    socket.on("data", (chunk: Buffer) => {
      for (const line of reader.push(chunk)) {
        const message = JSON.parse(line) as ClientMessage
        if (message.type === "hello") this.greet(socket, message, conn)
        else {
          this.received.push(message)
          const reply: Reply = (r) => void socket.write(encode({ id: message.id, ...r }))
          if (this.options.answer) this.options.answer(message, reply)
          else reply({ type: "ok", result: {} })
        }
      }
    })
  }

  private greet(socket: Socket, hello: Hello, conn: number) {
    this.hellos.push(hello)
    const usual = {
      type: "hello_ok",
      id: hello.id,
      protocol: hello.protocol,
      server_version: "0.1.0-test",
      epoch: this.epoch,
      conn,
      caps: hello.declaration?.caps ?? [],
      proof: serverProof(serverKey(this.home), hello.nonce ?? ""),
    }
    socket.write([{ ...usual, ...this.options.hello?.(hello) }, ...(this.options.greeting ?? [])].map(encode).join(""))
  }
}

export interface World {
  server: TestServer
  client: Client
  close: () => Promise<void>
}

/** A server on a fresh home and a client on it. */
export async function world(options: TestServerOptions = {}): Promise<World> {
  const server = await new TestServer(freshHome(), options).listen()
  const client = await Client.connect(socketTransport(server.home))
  return {
    server,
    client,
    close: async () => {
      client.close()
      await server.close()
    },
  }
}

/** The text of a `user` or `text` event. */
export const textOf = (event: Event): string => (event.kind === "user" || event.kind === "text" ? event.text : "")

/** Waits until `done` holds, for up to 3 s. */
export async function waitFor(done: () => boolean, what = "the condition"): Promise<void> {
  const deadline = Date.now() + 3000
  while (!done()) {
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(5)
  }
}
