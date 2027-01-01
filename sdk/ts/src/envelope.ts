// The ProtoWire envelope (spec 5, Plan 1A's envelope.proto) as a plain
// value, its Protobuf bytes through protobuf-es, and the link control
// envelopes (Plan 3 decision 6: ack and busy answer the envelope they name).

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { Address } from "./address.js"
import { H7Error } from "./errors.js"
import type { MsgIdGen } from "./msgid.js"
import { EnvelopeSchema, Kind as PbKind } from "./gen/pb/envelope_pb.js"
import { BusySchema } from "./gen/pb/h7/wire/v1/link_pb.js"
import { Codes } from "./gen/errors.js"

export const PROTOWIRE_VERSION = 1

export type Kind = "call" | "reply" | "event" | "stream_open" | "stream_chunk" | "stream_close" | "ack" | "busy" | "cancel"
export type Grant = { kind: "none" } | { kind: "token"; token: Uint8Array } | { kind: "ref"; ref: bigint }

export interface Envelope {
  ver: number
  kind: Kind
  id: Uint8Array
  from: Address
  to: Address
  grant: Grant
  cause?: Uint8Array
  payload: Uint8Array
}

const TO_PB: Record<Kind, PbKind> = {
  call: PbKind.CALL,
  reply: PbKind.REPLY,
  event: PbKind.EVENT,
  stream_open: PbKind.STREAM_OPEN,
  stream_chunk: PbKind.STREAM_CHUNK,
  stream_close: PbKind.STREAM_CLOSE,
  ack: PbKind.ACK,
  busy: PbKind.BUSY,
  cancel: PbKind.CANCEL,
}
const FROM_PB = new Map<PbKind, Kind>(Object.entries(TO_PB).map(([k, v]) => [v, k as Kind]))

export function envelope(
  kind: Kind,
  from: Address,
  to: Address,
  payload: Uint8Array,
  gen: MsgIdGen,
  opts: { cause?: Uint8Array; grant?: Grant; ver?: number } = {},
): Envelope {
  const env: Envelope = { ver: opts.ver ?? PROTOWIRE_VERSION, kind, id: gen.next(), from, to, grant: opts.grant ?? { kind: "none" }, payload }
  if (opts.cause) env.cause = opts.cause
  return env
}

export function encodeEnvelope(env: Envelope): Uint8Array {
  const grant =
    env.grant.kind === "token"
      ? { case: "grantToken" as const, value: env.grant.token }
      : env.grant.kind === "ref"
        ? { case: "grantRef" as const, value: env.grant.ref }
        : { case: undefined }
  return toBinary(
    EnvelopeSchema,
    create(EnvelopeSchema, {
      ver: env.ver,
      kind: TO_PB[env.kind],
      id: env.id,
      from: env.from.toString(),
      to: env.to.toString(),
      grant,
      cause: env.cause ?? new Uint8Array(),
      payload: env.payload,
    }),
  )
}

export function decodeEnvelope(bytes: Uint8Array): Envelope {
  let pb
  try {
    pb = fromBinary(EnvelopeSchema, bytes)
  } catch (e) {
    throw H7Error.sdk(Codes.SDK_DECODE, (e as Error).message)
  }
  const kind = FROM_PB.get(pb.kind)
  if (!kind) throw H7Error.sdk(Codes.SDK_DECODE, `envelope kind ${pb.kind}`)
  if (pb.id.length !== 16) throw H7Error.sdk(Codes.SDK_DECODE, `message id of ${pb.id.length} bytes`)
  if (pb.cause.length !== 0 && pb.cause.length !== 16) throw H7Error.sdk(Codes.SDK_DECODE, `cause of ${pb.cause.length} bytes`)
  const grant: Grant =
    pb.grant.case === "grantToken"
      ? { kind: "token", token: pb.grant.value }
      : pb.grant.case === "grantRef"
        ? { kind: "ref", ref: pb.grant.value }
        : { kind: "none" }
  const env: Envelope = { ver: pb.ver, kind, id: pb.id, from: Address.parse(pb.from), to: Address.parse(pb.to), grant, payload: pb.payload }
  if (pb.cause.length === 16) env.cause = pb.cause
  return env
}

export function isControl(kind: Kind): boolean {
  return kind === "ack" || kind === "busy"
}

function answer(env: Envelope, kind: Kind, payload: Uint8Array, gen: MsgIdGen): Envelope {
  return { ver: env.ver, kind, id: gen.next(), from: env.to, to: env.from, grant: { kind: "none" }, cause: env.id, payload }
}

export function ackFor(env: Envelope, gen: MsgIdGen): Envelope {
  return answer(env, "ack", new Uint8Array(), gen)
}

/** A busy answer. A negative, NaN or infinite `retryAfterMs` sends 0. */
export function busyFor(env: Envelope, retryAfterMs: number, gen: MsgIdGen): Envelope {
  const ms = Number.isFinite(retryAfterMs) ? Math.max(0, Math.ceil(retryAfterMs)) : 0
  const body = toBinary(BusySchema, create(BusySchema, { retryAfterMs: BigInt(ms) }))
  return answer(env, "busy", body, gen)
}

export function busyRetryAfter(busy: Envelope): number {
  try {
    return Number(fromBinary(BusySchema, busy.payload).retryAfterMs)
  } catch (e) {
    throw H7Error.sdk(Codes.SDK_DECODE, `busy payload: ${(e as Error).message}`)
  }
}

export function laneOf(env: Envelope): string {
  return `${env.from} ${env.to}`
}
