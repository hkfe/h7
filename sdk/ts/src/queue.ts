// A bounded async FIFO: push never blocks (false when full or closed),
// next waits for an item, and resolves undefined once closed and drained.

export class AsyncQueue<T> {
  private items: T[] = []
  private waiters: ((v: T | undefined) => void)[] = []
  private shut = false

  constructor(readonly cap = Number.POSITIVE_INFINITY) {}

  push(v: T): boolean {
    if (this.shut) return false
    const waiter = this.waiters.shift()
    if (waiter) {
      waiter(v)
      return true
    }
    if (this.items.length >= this.cap) return false
    this.items.push(v)
    return true
  }

  next(): Promise<T | undefined> {
    if (this.items.length > 0) return Promise.resolve(this.items.shift())
    if (this.shut) return Promise.resolve(undefined)
    return new Promise((resolve) => this.waiters.push(resolve))
  }

  close(): void {
    this.shut = true
    for (const w of this.waiters.splice(0)) w(undefined)
  }

  get size(): number {
    return this.items.length
  }

  get closed(): boolean {
    return this.shut
  }
}
