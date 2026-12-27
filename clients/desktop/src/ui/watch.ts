// The state's watches as Solid signals.

import { type Accessor, createMemo, createSignal, onCleanup } from "solid-js"

import type { Watch } from "../state/watch"

/**
 * Goes up after each change of `watch`, for what changes in place (a tool,
 * say): call it, then read. A component that is given another watch must be
 * made anew (`keyed`): this one listens to the first.
 */
export function tick(watch: Watch): Accessor<number> {
  const [rev, setRev] = createSignal(0)
  onCleanup(watch.on(() => setRev((n) => n + 1)))
  return rev
}

/** `get` again after each change of `watch`; what reads it runs again only when the value is another. */
export function read<T>(watch: Watch, get: () => T): Accessor<T> {
  const rev = tick(watch)
  return createMemo(() => (rev(), get()))
}

/** The time, again every `ms`, for "4m" and "0:36". It stops with the component: make it only where something runs. */
export function nowEvery(ms = 1000): Accessor<number> {
  const [now, setNow] = createSignal(Date.now())
  const timer = setInterval(() => setNow(Date.now()), ms)
  onCleanup(() => clearInterval(timer))
  return now
}
