// The server's feature capabilities (client parity, design section 4): the
// hello reply lists them and a client shows only listed features. Until the
// schema carries an app capability list, the list is the Welcome's features.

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

  /** Keeps items whose capability id is listed; items with no id are not gated and stay. */
  filter<T>(items: readonly T[], idOf: (t: T) => string | undefined): T[] {
    return items.filter((item) => {
      const id = idOf(item)
      return id === undefined || this.set.has(id)
    })
  }

  get ids(): readonly string[] {
    return this.list
  }
}
