// Fakes for the tests of the 0.6 link's adapter (as the TUI's,
// clients/tui/test/sdk_fakes.ts): service ports that record calls, log
// decoders (thread.text as plain text; test.event as one JSON v8 Event, so
// a test can put any event in a thread's log), and an H7Client over
// FakeGateway.

import { Address, H7Client, newSeed, signerFromSeed } from "@h7/client"
import { FakeGateway } from "@h7/client/testing"

import type { Decoders, Delta, Ports } from "../src/connection/sdk/types"
import type { Event } from "../src/protocol"

export const NODE = Address.parse("h7://you/laptop")
export const T1 = "h7://you/laptop/thread/1"

export const decoders: Decoders = {
  decode: (e) => {
    if (e.kind === "thread.text") return [{ kind: "text", text: new TextDecoder().decode(e.payload) } as Event]
    if (e.kind === "test.event") return [JSON.parse(new TextDecoder().decode(e.payload)) as Event]
    return []
  },
}

/** Puts one v8 Event in a thread's log, as the thread actor would log it. */
export function say(gw: FakeGateway, event: Event, thread = T1): void {
  gw.append(thread, "test.event", new TextEncoder().encode(JSON.stringify(event)))
}

export function fakePorts(calls: string[]): Ports & { delta: (d: Delta) => void } {
  let deltaFn: ((d: Delta) => void) | undefined
  const none = async () => {}
  return {
    listChats: async () => [],
    open: async (req) => {
      calls.push(`open ${req.cwd}`)
      return { thread: req.thread ?? T1 }
    },
    detach: async (t) => void calls.push(`detach ${t}`),
    close: none,
    send: async (req) => {
      calls.push(`send ${req.text}`)
      return {}
    },
    chipRemove: none,
    approve: async (req) => void calls.push(`approve ${req.requestId} ${req.decision}`),
    seen: none,
    answer: none,
    interrupt: async () => void calls.push("interrupt"),
    queue: async () => ({}),
    select: async (req) => void calls.push(`select ${req.thread} ${JSON.stringify(req)}`),
    set: async (id, value) => void calls.push(`set ${id} ${value}`),
    runCommand: async () => ({ handled: true }),
    stop: async () => void calls.push("stop"),
    viewEvent: async () => ({}),
    onDelta: (fn) => {
      deltaFn = fn
      return () => (deltaFn = undefined)
    },
    delta: (d) => deltaFn?.(d),
  }
}

/** An H7Client on a FakeGateway, redialing fast. */
export async function fakeClient(gw: FakeGateway): Promise<H7Client> {
  return H7Client.connect({
    endpoint: "mem:",
    client: NODE.child("client", "desktop"),
    signer: await signerFromSeed(newSeed()),
    dial: gw.dial,
    wire: { redialInitialMs: 5, redialMaxMs: 20 },
  })
}
