// The subagents' logs that are read: of those that started others (what came
// of these stands there) and of those whose page was opened. The gateway
// follows at most 64 things for a window, and a swarm can be larger, so the
// ones touched longest ago are let go; touched again, one goes on from where
// it was.

import type { H7Client, LogEntry, LogSub, Mark } from "@h7/client"

/** The most that are followed at once. */
export const MOST_LOGS = 24
/** The gateway sends nothing when a log that is followed again has nothing new: after this long it had none. */
const NOTHING_MS = 1000

interface One {
  sub?: LogSub
  /** How far it was read before it was let go. */
  mark?: Mark
  /** It waits for room. */
  wanted: boolean
  /** It was read to its end, or could not be. */
  read: boolean
  /** Since it is followed, all that was missed has come. */
  current: boolean
  /** Called once it was; `why`: it could not be. */
  waits: ((why?: string) => void)[]
}

export class AgentLogs {
  /** By address, the one touched last at the end. */
  private readonly logs = new Map<string, One>()

  constructor(
    private readonly client: Pick<H7Client, "log">,
    private readonly heard: (address: string, entries: readonly LogEntry[], reset: boolean) => void,
  ) {}

  /** Follows the log of `address`, if it is not followed yet; `done` is called once it was read to its end. */
  touch(address: string, done?: (why?: string) => void): void {
    const one: One = this.logs.get(address) ?? { wanted: false, read: false, current: false, waits: [] }
    this.logs.delete(address)
    this.logs.set(address, one)
    one.wanted = !one.sub
    if (done && one.read) done()
    else if (done) one.waits.push(done)
    this.next()
  }

  /** Reads it again from its start. */
  again(address: string, done: (why?: string) => void): void {
    this.drop(address)
    this.touch(address, done)
  }

  isRead(address: string): boolean {
    return this.logs.get(address)?.read === true
  }

  drop(address: string): void {
    const one = this.logs.get(address)
    this.logs.delete(address)
    one?.sub?.close()
    for (const wait of one?.waits.splice(0) ?? []) wait("it was let go")
  }

  /** Lets go of all below `thread`. */
  leave(thread: string): void {
    for (const address of [...this.logs.keys()]) if (address.startsWith(`${thread}/`)) this.drop(address)
  }

  /** Opens those that wait, the one touched last first, as long as there is room. */
  private next(): void {
    let open = [...this.logs.values()].filter((one) => one.sub).length
    for (const [address, one] of [...this.logs].reverse()) {
      if (!one.wanted) continue
      if (open >= MOST_LOGS) {
        const oldest = [...this.logs.values()].find((other) => other.sub && other.current)
        if (!oldest) return
        const head = oldest.sub!.head
        if (head) oldest.mark = head
        oldest.sub!.close()
        oldest.sub = undefined
        open--
      }
      this.open(address, one)
      open++
    }
  }

  private open(address: string, one: One): void {
    const sub = this.client.log(address, ...(one.mark ? [one.mark] : []))
    one.sub = sub
    one.wanted = one.current = false
    const settle = (why?: string) => {
      if (one.current || one.sub !== sub) return
      one.read = one.current = true
      for (const wait of one.waits.splice(0)) wait(why)
      this.next()
    }
    if (one.mark) setTimeout(settle, NOTHING_MS)
    sub.batches.connect((batch) => {
      // Let go, or read again: what still comes is not for this one.
      if (one.sub !== sub || this.logs.get(address) !== one) return
      this.heard(address, batch.entries, batch.reset)
      if (batch.live) settle()
    })
    sub.failed.connect((e) => settle(e.message))
  }
}
