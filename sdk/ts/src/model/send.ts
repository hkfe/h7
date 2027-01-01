// Sending a message to a thread (contract spec 6.4). The reply is the
// server's own `{ seq, queued }`: the seq of the user_message entry it
// logged, and the queued message's id when it waits behind a running turn.
// The id of the call's envelope is its idempotency key: the server keeps it
// as that entry's LogEntry.cause, so a pending row is matched to the entry
// even when the entry comes before the reply. A client makes up no ids.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { SendReplySchema, SendRequestSchema } from "../gen/pb/h7/svc/thread_pb.js"
import { idHex } from "../msgid.js"
import type { TranscriptReducer } from "./transcript.js"

/** A transport that reports the envelope ids a call goes out in (Rpc is one). */
export interface SendTransport {
  call(service: string, method: string, request: Uint8Array, sent?: (id: Uint8Array) => void): Promise<Uint8Array>
}

export interface SendResult {
  /** The seq of the user_message entry the server logged; 0 when it could not tell. */
  readonly seq: bigint
  /** The queued message's id when it waits behind a running turn. */
  readonly queued?: string
  /** The idempotency key: the hex id of the envelope the server took, as LogEntry.cause holds it. */
  readonly key: string
}

export interface SendOptions {
  readonly images?: readonly Uint8Array[]
  /** Shows the message as a pending row in this transcript until the log holds it (or, once queued, the queue). */
  readonly transcript?: TranscriptReducer
}

/**
 * thread.send at the thread's own address. `t` must route whole addresses
 * (see fullAddressOf). A failed send rejects with the server's error and its
 * pending row goes.
 */
export async function send(t: SendTransport, thread: string, text: string, opts: SendOptions = {}): Promise<SendResult> {
  const images = opts.images ?? []
  const pending = opts.transcript?.pending(text, images.length)
  let key = ""
  const sent = (id: Uint8Array) => {
    key = idHex(id)
    pending?.sent(id)
  }
  try {
    const body = toBinary(SendRequestSchema, create(SendRequestSchema, { text, images: [...images] }))
    const reply = fromBinary(SendReplySchema, await t.call(thread, "send", body, sent))
    // A queued message shows in the thread's queue until a turn's end sends it.
    if (reply.queued) pending?.drop()
    else if (reply.seq > 0n) pending?.settle(reply.seq)
    return { seq: reply.seq, key, ...(reply.queued ? { queued: reply.queued } : {}) }
  } catch (e) {
    pending?.drop()
    throw e
  }
}
