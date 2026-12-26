// How a client reaches h7-server: something that says hello, then carries
// messages both ways. In the app it is the Rust core (./tauri.ts), since a
// page cannot open a pipe; in the tests a plain socket (test/socket.ts).

import type { ServerMessage, ViewCaps } from "../protocol"

/** The server's `hello_ok`, without its proof: the transport checked that. */
export interface HelloOk {
  protocol: number
  server_version: string
  epoch: number
  conn?: number
  caps: string[]
}

/** What this client understands; the transport adds who it is (kind, version, platform, pid). */
export interface Declared {
  caps: string[]
  view?: ViewCaps
}

export interface TransportHandlers {
  /** Each message after `hello_ok`, in the order the server sent them. */
  message: (message: ServerMessage) => void
  /** The connection ended, once; `error` when it failed. Never after `close()`. */
  closed: (error?: Error) => void
}

/** One open connection, hello said and the server's proof checked. */
export interface Transport {
  readonly hello: HelloOk
  /** Writes one line (`encode` in ./lines.ts). Lines go out in the order of the calls. */
  send(line: string): void
  close(): void
}

/**
 * Opens a connection. No handler runs before the promise has resolved and
 * its caller has gone on: messages that come early are held.
 */
export type OpenTransport = (declared: Declared, handlers: TransportHandlers) => Promise<Transport>
