// What stands around the chat shown on H7 0.6 (src/connection/sdk/facts.ts):
// what it used, the plan's limits and the context that goes with the next
// message. On the 0.5 link `on` is false, and the session and the plugins'
// views say what they know.

import type { ContextChip, PlanLimits, ThreadFacts, Used } from "../connection/sdk/facts"
import type { ServerLink as Link } from "../connection/link"
import type { Session } from "./session"
import type { Tells } from "./tells"
import { Watch } from "./watch"

const NONE: ThreadFacts = { used: {}, limits: undefined, chips: [] }

const same = (a: object | undefined, b: object | undefined): boolean => {
  if (a === undefined || b === undefined) return a === b
  const [one, other] = [a as Record<string, unknown>, b as Record<string, unknown>]
  const keys = Object.keys(one)
  return keys.length === Object.keys(other).length && keys.every((key) => one[key] === other[key])
}

export class Facts {
  /** Anything below changed. Each is replaced, never changed in place, and only when it is another. */
  readonly watch = new Watch()
  used: Used = NONE.used
  limits: PlanLimits | undefined
  chips: readonly ContextChip[] = NONE.chips
  /** How many calls wait on the server's limits. */
  waits = 0
  /** The chips on their way out, by thread and id. */
  private readonly going = new Set<string>()

  constructor(
    private readonly link: Link,
    private readonly session: Session,
    private readonly tells: Tells,
  ) {
    if (!link.facts) return
    link.facts.onChange(() => this.look())
    let shown: string | undefined
    session.watch.on(() => {
      if (session.info?.session_id === shown) return
      shown = session.info?.session_id
      this.look()
    })
    this.look()
  }

  /** The server says these itself. */
  get on(): boolean {
    return this.link.facts !== undefined
  }

  private look() {
    const { facts } = this.link
    const thread = this.session.info?.session_id
    if (!facts) return
    const { used, limits, chips } = thread === undefined ? NONE : facts.of(thread)
    const waits = facts.waits
    let changed = waits !== this.waits
    this.waits = waits
    if (!same(this.used, used)) (this.used = used), (changed = true)
    if (!same(this.limits, limits)) (this.limits = limits), (changed = true)
    if (chips.length !== this.chips.length || chips.some((chip, i) => !same(chip, this.chips[i]))) {
      // One that did not change stays the same object: its row stays.
      this.chips = chips.map((chip) => this.chips.find((old) => same(old, chip)) ?? chip)
      changed = true
    }
    if (changed) this.watch.changed()
  }

  /** Takes a chip off the thread shown; it goes once the server says so. */
  async remove(chip: ContextChip): Promise<void> {
    const thread = this.session.info?.session_id
    if (thread === undefined || !this.link.removeContext) return
    const key = `${thread}\n${chip.id}`
    if (this.going.has(key)) return
    this.going.add(key)
    try {
      await this.link.removeContext(thread, chip.id)
    } catch (error) {
      this.tells.tell(`Could not remove ${chip.title || "the context"}: ${(error as Error).message}`, "warn")
    } finally {
      this.going.delete(key)
    }
  }
}

/** A part of what is said of the plan's limits; `level`: `near` from 80 %, `full` from 95 % and while no turn is taken. */
export interface LimitPart {
  text: string
  level?: "near" | "full"
}

const DAY = 24 * 3_600_000

/** `14:05`; one more than a day off has its day too. */
function at(ms: number, now: number): string {
  const time = new Date(ms).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })
  return ms - now < DAY ? time : `${new Date(ms).toLocaleDateString("en-GB", { weekday: "short", day: "numeric", month: "short" })} ${time}`
}

/** What is said of the plan's limits: `5h 42%`, `week 18%`, or `limited · resets 14:05`; nothing of a limit whose reset has passed. */
export function limitParts(limits: PlanLimits | undefined, now: number): LimitPart[] {
  if (!limits) return []
  const { session, weekly, limited, resetsAt } = limits
  if (limited) return resetsAt !== undefined && resetsAt <= now ? [] : [{ text: `limited${resetsAt === undefined ? "" : ` · resets ${at(resetsAt, now)}`}`, level: "full" }]
  const part = (name: string, used: number | undefined): LimitPart[] => {
    if (used === undefined) return []
    const level = used >= 0.95 ? "full" : used >= 0.8 ? "near" : undefined
    return [{ text: `${name} ${Math.round(Math.min(1, Math.max(0, used)) * 100)}%`, ...(level ? { level } : {}) }]
  }
  return [...part("5h", session), ...part("week", weekly)]
}
