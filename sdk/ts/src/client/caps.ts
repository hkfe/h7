// The server's feature capabilities (client parity, design section 4): a
// client shows only listed features. They come from three places (contract
// spec 6.4): the hello reply (`Peer.offered`, every feature the server
// listed, never `Peer.features`, which is only what both sides offer),
// `AttachInfo.features` (the node's service capabilities, fixed for the
// server's life), and the `capability` prop of each running plugin, which
// comes and goes as plugins start and stop. LiveCapabilities merges all three.

import type { Replica } from "../replica/replica.js"
import { Signal } from "../signal.js"
import type { TreeSub } from "./streams.js"

export class Capabilities {
  private readonly set: ReadonlySet<string>

  private constructor(private readonly list: readonly string[]) {
    this.set = new Set(list)
  }

  /** The capabilities the server listed, in its order, each id once. */
  static from(list: readonly string[]): Capabilities {
    return new Capabilities(Object.freeze([...new Set(list)]))
  }

  /** Every id of every list, in order of first appearance. */
  static union(...lists: readonly (readonly string[])[]): Capabilities {
    return Capabilities.from(lists.flat())
  }

  has(id: string): boolean {
    return this.set.has(id)
  }

  /**
   * Keeps items whose capability id is listed. `idOf` returns null for an item
   * that is not gated; any other value (undefined from a typo, say) is an id
   * that must be listed, so a mistake hides the item instead of showing it.
   */
  filter<T>(items: readonly T[], idOf: (t: T) => string | null): T[] {
    return items.filter((item) => {
      const id = idOf(item)
      return id === null || this.set.has(id)
    })
  }

  /** True when both list the same ids in the same order. */
  equals(other: Capabilities): boolean {
    return this.list.length === other.list.length && this.list.every((id, i) => other.list[i] === id)
  }

  get ids(): readonly string[] {
    return this.list
  }
}

/** The plugins' tree pattern LiveCapabilities follows: the Plugin nodes only. */
export const PLUGINS_PATTERN = "plugin/*"

/** The `capability` of every Plugin node that has one (a running plugin), sorted. */
export function pluginCapabilities(replica: Replica): string[] {
  const out: string[] = []
  for (const n of replica.ofType("Plugin")) {
    const c = n.props.get("capability")
    if (typeof c === "string" && c !== "") out.push(c)
  }
  return out.sort()
}

/** What LiveCapabilities needs of the client (H7Client is one). */
export interface CapsSource {
  readonly capabilities: Capabilities
  readonly capabilitiesChanged: Signal<Capabilities>
  tree(pattern: string): TreeSub
}

/**
 * The server's capabilities and the running plugins' as one set, kept up to
 * date: `changed` fires when the set changes (a redial reached another
 * server, or a plugin started or stopped).
 */
export class LiveCapabilities {
  readonly changed = new Signal<Capabilities>()
  private readonly sub: TreeSub
  private readonly stops: (() => void)[] = []
  private now: Capabilities

  constructor(private readonly source: CapsSource) {
    this.sub = source.tree(PLUGINS_PATTERN)
    this.now = this.compute()
    this.stops.push(source.capabilitiesChanged.connect(() => this.update()))
    this.stops.push(this.sub.replica.changed.connect(() => this.update()))
  }

  get current(): Capabilities {
    return this.now
  }

  has(id: string): boolean {
    return this.now.has(id)
  }

  close(): void {
    for (const stop of this.stops.splice(0)) stop()
    this.sub.close()
  }

  private compute(): Capabilities {
    return Capabilities.union(this.source.capabilities.ids, pluginCapabilities(this.sub.replica))
  }

  private update(): void {
    const next = this.compute()
    if (next.equals(this.now)) return
    this.now = next
    this.changed.fire(next)
  }
}
