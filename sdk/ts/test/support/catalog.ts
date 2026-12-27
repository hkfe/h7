// Fixture builders for the catalog selector tests: tree batches with catalog
// nodes, fed to a real Replica. Option and Command items are encoded bytes,
// as the server writes them, unless a test passes a dict on purpose.

import { create, type MessageInitShape, toBinary } from "@bufbuild/protobuf"

import { modelSegment } from "../../src/client/catalog"
import { CommandSchema, OptionKind, OptionSchema } from "../../src/gen/pb/h7/svc/catalog_pb"
import { TreeBatchSchema } from "../../src/gen/pb/h7/svc/gateway_pb"
import { Replica } from "../../src/replica/replica"
import { generatedNodeTypes } from "../../src/replica/types"
import { type Prop, toPbValue } from "../../src/replica/value"

export const NODE = "h7://you/laptop"
export const CATALOG = `${NODE}/catalog/main`
export const THREAD = `${NODE}/thread/t1`
export const SELECTION = `${THREAD}/selection/current`
/** The catalog of another machine, for tests that hold more than one. */
export const catalogOf = (node: string) => `${node}/catalog/main`
export const providerAt = (p: string, at = CATALOG) => `${at}/provider/${p}`
/** A Model node's address: its last segment is the model id encoded, as the server writes it. */
export const modelAt = (p: string, m: string, at = CATALOG) => `${providerAt(p, at)}/model/${modelSegment(m)}`

const types = generatedNodeTypes()

export function newReplica(): Replica {
  return new Replica(types)
}

/** An Option item as encoded bytes. */
export function optionBytes(o: MessageInitShape<typeof OptionSchema>): Uint8Array {
  return toBinary(OptionSchema, create(OptionSchema, { enabled: true, source: "builtin", ...o }))
}

/** A choice Option item as encoded bytes, with one choice per value. */
export function choiceOption(id: string, values: string[], extra: MessageInitShape<typeof OptionSchema> = {}): Uint8Array {
  return optionBytes({
    id,
    label: id,
    kind: OptionKind.CHOICE,
    choices: values.map((value) => ({ value, label: value, help: "" })),
    ...extra,
  })
}

export function commandBytes(c: MessageInitShape<typeof CommandSchema>): Uint8Array {
  return toBinary(CommandSchema, create(CommandSchema, c))
}

export type Delta = NonNullable<MessageInitShape<typeof TreeBatchSchema>["deltas"]>[number]

/** Set (or, with no value, clear) one property. */
export function set(node: string, type: string, prop: string, value?: Prop): Delta {
  const n = types.propNumber(type, prop) ?? 99
  return { set: { node, nodeType: type, prop: n, ...(value === undefined ? {} : { value: toPbValue(value) }), srcSeq: 1n } }
}

/** Set every property of one node. */
export function node(address: string, type: string, props: Record<string, Prop>): Delta[] {
  return Object.entries(props).map(([k, v]) => set(address, type, k, v))
}

export function removed(address: string): Delta {
  return { removed: { node: address } }
}

export function provider(id: string, props: Record<string, Prop> = {}, at = CATALOG): Delta[] {
  return node(providerAt(id, at), "Provider", { label: id, enabled: true, order: 0, ...props })
}

export function model(p: string, id: string, props: Record<string, Prop> = {}, at = CATALOG): Delta[] {
  return node(modelAt(p, id, at), "Model", { id, label: id, help: "", options: [], default: false, order: 0, ...props })
}

export function selection(provider: string, model: string, options: Record<string, string> = {}, thread = THREAD): Delta[] {
  return node(`${thread}/selection/current`, "Selection", { provider, model, options })
}

/** Apply one batch of deltas (a full batch when `full`). */
export function apply(r: Replica, deltas: Delta[], full = false): void {
  r.apply(create(TreeBatchSchema, { full, deltas }))
}
