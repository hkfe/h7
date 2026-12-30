// Thread and notice actions every client shares (the action ids
// actions.rename_thread, actions.pin_thread, actions.fork_thread and actions.clear_notice): a
// thread is called at its own address (thread.toml), notices at svc/notices.
// The server checks and words everything; these only send the calls and read
// the replies, so no client keeps its own rules for them.

import { Address } from "../address.js"
import { NoticesClient } from "../gen/notices.js"
import { ThreadClient } from "../gen/thread.js"
import type { Transport } from "../gen/transport.js"
import { serviceAddress } from "./rpc.js"

/**
 * ConnectOptions.addressOf that lets a call name a whole address: a service
 * named `h7://...` goes to that address, any other to `svc/<name>` (or the
 * gateway). The thread helpers below need it: a thread is called at its own
 * address.
 */
export function fullAddressOf(node: Address): (service: string) => Address {
  return (service) => (service.startsWith("h7://") ? Address.parse(service) : serviceAddress(node, service))
}

/**
 * A Transport that sends every service call to one actor address (a thread).
 * The transport must route whole addresses (see fullAddressOf).
 */
export function atAddress(t: Transport, address: string): Transport {
  return {
    call: (_s, method, req) => t.call(address, method, req),
    stream: (_s, method, req) => t.stream(address, method, req),
    subscribe: (_s, event, fn) => t.subscribe(address, event, fn),
    fire: (_s, remote, payload, unreliable) => t.fire(address, remote, payload, unreliable),
    invoke: (_s, remote, payload) => t.invoke(address, remote, payload),
    listen: (_s, remote, fn) => t.listen(address, remote, fn),
  }
}

/** The thread service of the thread at `thread`. */
function threadAt(t: Transport, thread: string): ThreadClient {
  return new ThreadClient(atAddress(t, thread))
}

/** thread.rename: the server makes the title one line and refuses an empty one (h7/bad_argument). */
export async function renameThread(t: Transport, thread: string, title: string): Promise<void> {
  await threadAt(t, thread).rename({ title })
}

/** thread.pin: pins (true) or unpins (false) the thread. */
export async function pinThread(t: Transport, thread: string, pinned: boolean): Promise<void> {
  await threadAt(t, thread).pin({ pinned })
}

export interface ForkOptions {
  /** The last entry the fork holds; unset means the whole conversation. */
  atSeq?: bigint
  /** The fork's title; unset means the server's ("fork: <title>"). */
  title?: string
}

/**
 * thread.fork: a new thread that continues this one's conversation. Resolves
 * to the new thread's address. The server refuses with h7/thread_cannot_fork
 * (its message and next step say why) when the backend cannot fork, the thread
 * has no session yet, a turn runs, or atSeq would cut the conversation.
 */
export async function forkThread(t: Transport, thread: string, opts: ForkOptions = {}): Promise<string> {
  const r = await threadAt(t, thread).fork({
    ...(opts.atSeq === undefined ? {} : { atSeq: opts.atSeq }),
    ...(opts.title === undefined ? {} : { title: opts.title }),
  })
  return r.thread
}

/**
 * The notices service id of a Notice node: its id when the node is one the
 * notices service raised (`<node>/svc/notices/notice/<id>`), else undefined. Only
 * those can be cleared; a notice under a thread goes when its cause does.
 */
export function noticeIdOf(address: string): string | undefined {
  const a = Address.tryParse(address)
  if (!a || a.kind !== "notice" || !a.id) return undefined
  const owner = a.parent()
  if (!owner || owner.kind !== "svc" || owner.id !== "notices" || owner.parent()?.isNode() !== true) return undefined
  return a.id
}

/**
 * notices.clear for the Notice node at `address`. False when the node is not
 * one the notices service can clear, or the server says it was not open (or
 * not the caller's to clear).
 */
export async function clearNotice(t: Transport, address: string): Promise<boolean> {
  const id = noticeIdOf(address)
  if (id === undefined) return false
  const r = await new NoticesClient(t).clear({ id })
  return r.cleared
}
