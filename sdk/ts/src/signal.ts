// A changed signal (spec 9.3): handlers run in order; one that throws is
// reported through Signal.onError (asynchronously by default) and does not
// stop the others.

export class Signal<T> {
  /** Where a throwing handler's error goes; tests replace it. */
  static onError: (e: unknown) => void = (e) =>
    queueMicrotask(() => {
      throw e
    })

  private readonly handlers = new Set<(v: T) => void>()

  connect(fn: (v: T) => void): () => void {
    this.handlers.add(fn)
    return () => void this.handlers.delete(fn)
  }

  fire(v: T): void {
    for (const fn of [...this.handlers]) {
      try {
        fn(v)
      } catch (e) {
        Signal.onError(e)
      }
    }
  }

  /** The next value (that `pred` accepts). */
  next(pred: (v: T) => boolean = () => true): Promise<T> {
    return new Promise((resolve) => {
      const stop = this.connect((v) => {
        if (!pred(v)) return
        stop()
        resolve(v)
      })
    })
  }

  get size(): number {
    return this.handlers.size
  }
}
