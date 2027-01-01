// Shared setup of the model tests: a client on a FakeGateway, and recorded
// fixtures replayed into it. A fixture (test/fixtures/model/*.json) is a list
// of steps, each a tree change or a log entry as the server sent it:
//
//   { "set": [address, nodeType, prop, value] }   value: a plain JSON value,
//       or { "queued": [{ id, rev, text, images }] } for Thread.queued,
//       or { "route": { backend, model?, account? } } for a thread.Route prop
//   { "remove": [address, nodeType] }
//   { "log": { "kind": "thread.text", "event": { ...protobuf JSON... }, "timeMs": 1000 } }
//   { "mark": "name" }   a point a test reads the models at

import { readFileSync } from "node:fs"
import { join } from "node:path"

import { create, fromJson, type JsonValue, toBinary } from "@bufbuild/protobuf"
import { Address, fullAddressOf, H7Client, newSeed, type Prop, signerFromSeed } from "@h7/client"
import { KINDS } from "@h7/client/gen"
import { RouteSchema } from "@h7/client/pb/h7/svc/thread_pb"
import { QueuedMessageSchema } from "@h7/client/pb/h7/svc/tree_pb"
import { FakeGateway } from "@h7/client/testing"

export const NODE = Address.parse("h7://you/laptop")
export const T1 = "h7://you/laptop/thread/1"

const open: H7Client[] = []

export async function closeAll(): Promise<void> {
  for (const c of open.splice(0)) await c.close()
}

export async function setup(features: string[] = []): Promise<{ gw: FakeGateway; c: H7Client }> {
  const gw = await FakeGateway.create(NODE)
  gw.features = features
  const c = await H7Client.connect({ endpoint: "mem:", client: NODE.child("client", "tui-1"), signer: await signerFromSeed(newSeed()), dial: gw.dial, addressOf: fullAddressOf(NODE) })
  open.push(c)
  return { gw, c }
}

/** Lets every queued message between the client and the gateway go through. */
export async function flush(): Promise<void> {
  for (let i = 0; i < 10; i++) await new Promise<void>((resolve) => setImmediate(resolve))
}

type Step =
  | { set: [string, string, string, JsonValue] }
  | { remove: [string, string] }
  | { log: { kind: string; event: JsonValue; timeMs?: number; thread?: string } }
  | { mark: string }

const kinds = KINDS as Record<string, { schema: Parameters<typeof fromJson>[0] }>

/** A log entry's payload: the event as protobuf JSON, encoded with the schema KINDS names. */
export function payload(kind: string, event: JsonValue): Uint8Array {
  const spec = kinds[kind]
  if (!spec) return new TextEncoder().encode(JSON.stringify(event))
  return toBinary(spec.schema, fromJson(spec.schema, event))
}

function value(v: JsonValue): Prop {
  if (v !== null && typeof v === "object" && !Array.isArray(v) && "queued" in v) {
    const items = v.queued as { id: string; rev: number; text: string; images?: number }[]
    return items.map((q) => toBinary(QueuedMessageSchema, create(QueuedMessageSchema, { id: q.id, rev: BigInt(q.rev), text: q.text, images: q.images ?? 0 })))
  }
  if (v !== null && typeof v === "object" && !Array.isArray(v) && "route" in v) {
    return toBinary(RouteSchema, fromJson(RouteSchema, v.route as JsonValue))
  }
  return v as Prop
}

/** A recorded fixture, from test/fixtures/<dir>/<name>.json. */
export function fixture(name: string, dir = "model"): Step[] {
  return JSON.parse(readFileSync(join(import.meta.dir, "..", "fixtures", dir, `${name}.json`), "utf8")) as Step[]
}

/**
 * Replays a fixture's steps into the gateway, calling `at` with each mark's
 * name once everything before it reached the client.
 */
export async function replay(gw: FakeGateway, steps: readonly Step[], at: (mark: string) => void = () => {}): Promise<void> {
  for (const s of steps) {
    if ("set" in s) gw.set(s.set[0], s.set[1], s.set[2], value(s.set[3]), threadOf(s.set[0]))
    else if ("remove" in s) gw.remove(s.remove[0], s.remove[1], threadOf(s.remove[0]))
    else if ("log" in s) gw.append(s.log.thread ?? T1, s.log.kind, payload(s.log.kind, s.log.event), undefined, s.log.timeMs === undefined ? {} : { timeMs: s.log.timeMs })
    else {
      await flush()
      at(s.mark)
    }
  }
  await flush()
}

function threadOf(address: string): string | undefined {
  return /^(h7:\/\/[^/]+\/[^/]+\/thread\/[^/]+)/.exec(address)?.[1]
}
