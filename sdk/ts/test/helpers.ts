// Shared by the remotes/prompts tests: polling and a tapped dial.
// Uses only public exports.

import type { Conn, DialFn, Envelope } from "../src/index"
import { idHex } from "../src/index"

/** Polls `f` every 2 ms until it holds, or throws after `ms`. */
export const until = async (what: string, f: () => boolean, ms = 3000) => {
  const end = Date.now() + ms
  while (!f()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`)
    await Bun.sleep(2)
  }
}

/**
 * Wraps a dial so the client's conns are tapped: what the client sends is
 * recorded, and the node's ack of an envelope `loseAck` picks (decided as it
 * is sent, on that connection only) never reaches the client.
 */
export function tapped(dial: DialFn, loseAck: (env: Envelope) => boolean) {
  const out: { conn: number; env: Envelope }[] = []
  const lost = new Set<string>()
  let conns = 0
  const wrapped: DialFn = async (endpoint, cfg) => {
    const inner: Conn = await dial(endpoint, cfg)
    const n = ++conns
    return {
      info: inner.info,
      send: (env) => {
        out.push({ conn: n, env })
        if (n === 1 && loseAck(env)) lost.add(idHex(env.id))
        return inner.send(env)
      },
      recv: async () => {
        for (;;) {
          const env = await inner.recv()
          if (env && env.kind === "ack" && n === 1 && env.cause && lost.has(idHex(env.cause))) continue
          return env
        }
      },
      close: () => inner.close(),
    }
  }
  return { dial: wrapped, out }
}
