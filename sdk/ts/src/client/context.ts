// The context service for a client (plugin API v3 23.3): the sources
// plugins provide, a search of one, and an item fetched and attached to the
// next message as a chip. The server checks and words everything; these only
// send the calls and read the replies. model/compose.ts reads the `@` word.

import { ContextClient } from "../gen/context.js"
import type { ContextItem, ContextSource } from "../gen/pb/h7/svc/context_pb.js"
import type { AskChoice } from "../gen/pb/h7/svc/intents_pb.js"
import { ThreadClient } from "../gen/thread.js"
import type { Transport } from "../gen/transport.js"
import type { ContextCalls } from "../model/compose.js"
import { atAddress } from "./threads.js"

/** context.sources: every source the plugins provide, for `thread`. */
export async function contextSources(t: Transport, thread: string): Promise<ContextSource[]> {
  return (await new ContextClient(t).sources({ thread })).sources
}

/** context.search: one source's choices for `query` (empty for what it offers first). */
export async function searchContext(t: Transport, thread: string, source: string, query: string, limit?: number): Promise<AskChoice[]> {
  return (await new ContextClient(t).search({ thread, source, query, ...(limit === undefined ? {} : { limit }) })).choices
}

/** context.fetch: one item, its text cut at 64 KB. */
export async function fetchContext(t: Transport, thread: string, source: string, id: string): Promise<ContextItem> {
  const item = (await new ContextClient(t).fetch({ thread, source, id })).item
  if (!item) throw new Error(`context.fetch of ${id} from ${source} gave no item`)
  return item
}

/**
 * Fetches an item and attaches it to the thread's next message as a chip
 * (thread.attach_context at the thread's own address, so `t` must route
 * whole addresses: see fullAddressOf). The chip is the item's title, kind
 * and text as the server gave them. Resolves to the chip's id.
 */
export async function attachFromContext(t: Transport, thread: string, source: string, id: string): Promise<string> {
  const item = await fetchContext(t, thread, source, id)
  const r = await new ThreadClient(atAddress(t, thread)).attachContext({ title: item.title, kind: item.kind, body: item.text })
  return r.id
}

/** The calls ContextComposer makes, over `t`. */
export function contextCalls(t: Transport): ContextCalls {
  return {
    sources: (thread) => contextSources(t, thread),
    search: (thread, source, query) => searchContext(t, thread, source, query),
    attach: (thread, source, id) => attachFromContext(t, thread, source, id),
  }
}
