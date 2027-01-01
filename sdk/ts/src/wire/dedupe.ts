// The receiver's bounded dedupe window (Plan 3 decision 5): the last
// `perSender` delivered ids per sender, at most `maxSenders` senders, the
// least recently seen sender forgotten first.
//
// Unlike h7-wire's DedupeWindow, `seen` refreshes a sender's recency too:
// a sender whose duplicates keep arriving is still talking, so it is the
// last one to forget. Both sizes are clamped to at least 1, as in Rust.

// A ring that grows to `perSender` ids, then overwrites its oldest slot.
interface Ring {
  ids: string[]
  pos: number
  set: Set<string>
}

export class DedupeWindow {
  // Map insertion order is recency: the first key is the least recent.
  private readonly senders = new Map<string, Ring>()
  private readonly perSender: number
  private readonly maxSenders: number

  constructor(perSender: number, maxSenders: number) {
    this.perSender = Math.max(1, Math.floor(perSender) || 0)
    this.maxSenders = Math.max(1, Math.floor(maxSenders) || 0)
  }

  seen(from: string, id: string): boolean {
    const s = this.senders.get(from)
    if (!s) return false
    this.touch(from, s)
    return s.set.has(id)
  }

  record(from: string, id: string): void {
    let s = this.senders.get(from)
    if (s) {
      this.touch(from, s)
    } else {
      if (this.senders.size >= this.maxSenders) {
        const oldest = this.senders.keys().next().value
        if (oldest !== undefined) this.senders.delete(oldest)
      }
      s = { ids: [], pos: 0, set: new Set() }
      this.senders.set(from, s)
    }
    if (s.set.has(id)) return
    s.set.add(id)
    if (s.ids.length < this.perSender) {
      s.ids.push(id)
      return
    }
    const old = s.ids[s.pos]
    if (old !== undefined) s.set.delete(old)
    s.ids[s.pos] = id
    s.pos = (s.pos + 1) % this.perSender
  }

  private touch(from: string, s: Ring): void {
    this.senders.delete(from)
    this.senders.set(from, s)
  }
}
