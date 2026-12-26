// The state tree's dynamic Value (Plan 8 tree.toml) as plain JS values.
//
// Lossy by design: `addr` and `text` both read as a string, and the 64-bit
// integers (`int`, `uint`, `time`) read as a number when they fit 2^53, so a
// round trip keeps values, not flavours. toPbValue exists for tests and the
// fake gateway: clients never write tree state (spec 9.3). The package root
// exports it (and markToPb) so FakeGateway users and other packages' tests
// can build tree batches without a deep import.

import { create } from "@bufbuild/protobuf"

import { type Value, ValueSchema } from "../gen/pb/h7/svc/tree_pb.js"

export type Prop = null | boolean | number | bigint | string | Uint8Array | readonly Prop[] | { readonly [key: string]: Prop }

const MIN = BigInt(Number.MIN_SAFE_INTEGER)
const MAX = BigInt(Number.MAX_SAFE_INTEGER)
const int = (v: bigint): number | bigint => (v >= MIN && v <= MAX ? Number(v) : v)

/** The first set field wins, in field order (as Plan 8's value_from_pb). No field set is null. */
export function fromPbValue(v: Value | undefined): Prop {
  if (!v) return null
  if (v.flag !== undefined) return v.flag
  if (v.int !== undefined) return int(v.int)
  if (v.uint !== undefined) return int(v.uint)
  if (v.real !== undefined) return v.real
  if (v.text !== undefined) return v.text
  if (v.raw !== undefined) return v.raw
  if (v.addr !== undefined) return v.addr
  if (v.time !== undefined) return int(v.time)
  if (v.items !== undefined) return v.items.items.map(fromPbValue)
  if (v.dict !== undefined) return Object.fromEntries(Object.entries(v.dict.entries).map(([k, x]) => [k, fromPbValue(x)]))
  return null
}

/**
 * A safe integer number other than -0 becomes `int`; any other number
 * (-0, fractions, NaN, infinities, integers past 2^53) becomes `real`.
 * A bigint becomes `int` when negative, else `uint`; one outside the 64-bit range fails when encoded.
 */
export function toPbValue(p: Prop): Value {
  if (p === null) return create(ValueSchema, {})
  if (typeof p === "boolean") return create(ValueSchema, { flag: p })
  if (typeof p === "bigint") return create(ValueSchema, p < 0n ? { int: p } : { uint: p })
  if (typeof p === "number") return create(ValueSchema, Number.isSafeInteger(p) && !Object.is(p, -0) ? { int: BigInt(p) } : { real: p })
  if (typeof p === "string") return create(ValueSchema, { text: p })
  if (p instanceof Uint8Array) return create(ValueSchema, { raw: p })
  if (Array.isArray(p)) return create(ValueSchema, { items: { items: p.map(toPbValue) } })
  const entries: { [k: string]: Value } = {}
  for (const [k, x] of Object.entries(p as { readonly [key: string]: Prop })) entries[k] = toPbValue(x)
  return create(ValueSchema, { dict: { entries } })
}
