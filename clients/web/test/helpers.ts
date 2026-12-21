// Shared test helpers: a socket factory for the mock gateway (Node's own
// WebSocket sends no Origin; `ws` lets the test say the page's).

import { WebSocket as WS } from "../mock/ws"

import type { Socket, SocketFactory } from "../src/core/client"

export function socketsFor(port: number, origin = `http://127.0.0.1:${port}`): SocketFactory {
  return (url, protocols) => new WS(url, protocols, { origin }) as unknown as Socket
}

export async function until(check: () => boolean, ms = 3000): Promise<void> {
  const end = Date.now() + ms
  while (!check()) {
    if (Date.now() > end) throw new Error("timed out")
    await new Promise((r) => setTimeout(r, 10))
  }
}
