// The server's feature capabilities (client parity, design section 4): the
// hello reply lists them and a client shows only listed features. Build it
// from `Peer.offered` (every feature the server listed), never from
// `Peer.features`, which is only what both sides offer.

export class Capabilities {
  private readonly set: ReadonlySet<string>

  private constructor(private readonly list: readonly string[]) {
    this.set = new Set(list)
  }

  /** The capabilities the server listed, in its order, each id once. */
  static from(list: readonly string[]): Capabilities {
    return new Capabilities(Object.freeze([...new Set(list)]))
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

  get ids(): readonly string[] {
    return this.list
  }
}
