// Events of a service at its own address (`<node>/svc/<key>`), such as
// `accounts.changed`. `Transport.subscribe` only hands on what arrives: the
// service sends its events to those that keep a `subscribe` stream open
// (server/services/host/src/subscribe.rs), and that is done here.

import { type Clock, realClock, type Timer } from "../clock.js"
import { H7Error } from "../errors.js"
import { Codes } from "../gen/errors.js"
import type { Transport } from "../gen/transport.js"

/** How long after the service ended a subscription this asks again. */
export const RESUBSCRIBE_MS = 1_000

/** Ends after which the subscription is opened again, and how long after. */
const AGAIN: Readonly<Record<string, number>> = { [Codes.SDK_RECONNECTED]: 0, [Codes.SVC_BUSY]: RESUBSCRIBE_MS, [Codes.ACTOR_COLD]: RESUBSCRIBE_MS }

/**
 * Runs `fn` for each `event` of `service`, also over a reconnect. Events sent
 * while there was no subscription are lost, so `again` runs whenever it is
 * opened again: read there what the events tell of. A server that refuses the
 * subscription (it does not know the event) sends none. Returns the stop
 * function.
 */
export function followEvent(t: Transport, service: string, event: string, fn: (payload: Uint8Array) => void, again: () => void = () => {}, clock: Clock = realClock): () => void {
  let stopped = false
  let items: AsyncIterator<Uint8Array> | undefined
  let timer: Timer | undefined
  const stop = t.subscribe(service, event, fn)
  const open = async (): Promise<void> => {
    let wait = RESUBSCRIBE_MS
    try {
      items = t.stream(service, "subscribe", new TextEncoder().encode(event))[Symbol.asyncIterator]()
      // It carries no items: it lasts as long as the subscription.
      while (!(await items.next()).done);
    } catch (e) {
      const after = e instanceof H7Error ? AGAIN[e.code] : undefined
      if (after === undefined) return
      wait = after
    }
    if (stopped) return
    timer = clock.setTimer(() => {
      void open()
      again()
    }, wait)
  }
  void open()
  return () => {
    stopped = true
    timer?.cancel()
    stop()
    void items?.return?.()
  }
}
