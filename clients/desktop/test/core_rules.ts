// The Rust core's rules for answers (src-tauri/src/wire/asks.rs,
// lasting.rs, and the dialogs of src-tauri/src/dialogs.rs), for the mock
// server: what the page may answer, when, and what the user is asked first
// in a system dialog. Same words in a refusal, as src/state/asks.ts reads
// them. The core's own tests test the real ones.

import type { ErrorCode } from "../src/connection/errors"
import type { Request } from "../src/connection/messages"
import type { Event, SessionInfo } from "../src/model"

export interface Refused {
  code: ErrorCode
  message: string
}

/** What a system dialog asks. */
export interface Dialog {
  title: string
  text: string
  yes: string
  /** What the yes is for: it counts only while this is the same. */
  about: string
}

/** How the user answers a dialog; `early`: a yes in its first second. */
export type DialogAnswer = "yes" | "no" | "early"

export type AskEvent = Extract<Event, { kind: "approval_needed" | "question" }>
export const isAsk = (event: Event): event is AskEvent => event.kind === "approval_needed" || event.kind === "question"

type Reply<T extends Request["type"]> = Extract<Request, { type: T }>

/** How long an ask takes no answer after it came up: `GUARD` in dialogs.rs. */
const GUARD_MS = 1000
/** How much of an edit the dialog shows: near enough. */
const ROOM = 1000
/** The longest rule or folder it shows whole: near enough. */
const FOLDER = 300

const no = (message: string, code: ErrorCode = "forbidden"): Refused => ({ code, message })

/** A lasting yes is only to what the dialog shows whole. */
const tooLong = (what: "rule" | "folder", text: string) => (text.length > FOLDER ? no(`the ${what} is too long for the system's dialog to show whole: answer in the terminal window`) : undefined)

interface Open {
  what: AskEvent
  shown: number
}

/** What one window may answer. */
export class AskRules {
  /** The thread the window is on, its open asks oldest first. */
  private thread: { id: string; folder: string; open: Open[] } | undefined

  constructor(private readonly now: () => number) {}

  /** The window opened a thread: its whole transcript takes the place of what was heard, and what was heard before is not new. */
  opened({ session_id, cwd }: SessionInfo, events: readonly Event[]) {
    const before = this.thread?.id === session_id ? this.thread.open : []
    const thread = (this.thread = { id: session_id, folder: cwd, open: [] as Open[] })
    this.apply(events)
    for (const ask of thread.open) ask.shown = before.find((b) => JSON.stringify(b.what) === JSON.stringify(ask.what))?.shown ?? ask.shown
    this.front(before[0]?.what.request_id)
  }

  /** An event of thread `id`, before the page gets it. */
  heard(id: string, event: Event) {
    if (id === this.thread?.id) this.follow([event])
  }

  private follow(events: Event[]) {
    const front = this.thread?.open[0]?.what.request_id
    this.apply(events)
    this.front(front)
  }

  /** One that was behind another comes up only now: its first second starts now. */
  private front(before: string | undefined) {
    const first = this.thread?.open[0]
    if (first && first.what.request_id !== before) first.shown = this.now()
  }

  private apply(events: readonly Event[]) {
    const { thread } = this
    if (!thread) return
    for (const event of events) {
      if (isAsk(event)) {
        const at = thread.open.findIndex((o) => o.what.request_id === event.request_id)
        const ask = { what: structuredClone(event), shown: this.now() }
        if (at < 0) thread.open.push(ask)
        else if (JSON.stringify(thread.open[at]!.what) !== JSON.stringify(event)) thread.open[at] = ask
      } else if (event.kind === "approval_resolved" || event.kind === "approval_cancelled") thread.open = thread.open.filter((o) => o.what.request_id !== event.request_id)
      // A subagent may still ask after the main turn ends.
      else if (event.kind === "turn_ended") thread.open = thread.open.filter((o) => o.what.agent_id !== undefined)
      else if (event.kind === "ended") thread.open = []
    }
  }

  private early(shown: number): Refused | undefined {
    return this.now() - shown < GUARD_MS ? no("it came up less than a second ago: read it, then answer again") : undefined
  }

  private open(session: string, request: string): Open | Refused {
    const ask = this.thread?.id === session ? this.thread.open.find((o) => o.what.request_id === request) : undefined
    return ask ?? no("nothing waits for this answer: it was answered or withdrawn")
  }

  /** `session.approve`: refused, or asked in a dialog first; neither passes. */
  approve(m: Reply<"session.approve">): Refused | Dialog | undefined {
    const ask = this.open(m.session_id, m.request_id)
    if ("code" in ask) return ask
    // A question is dismissed with a deny, and only so.
    if (ask.what.kind === "question" && m.decision !== "deny") return no("this is not how that ask is answered")
    const early = this.early(ask.shown)
    if (early) return early
    const given = { input: m.input !== undefined, scope: m.scope !== undefined, reason: m.reason !== undefined }
    const goes = { allow: "input", always: "scope", deny: "reason" }[m.decision]
    if (Object.entries(given).some(([name, there]) => there && name !== goes)) return no("an input goes with allow only, a scope with always, a reason with deny")
    const { what } = ask
    if (what.kind === "question" || m.decision === "deny") return undefined
    const about = JSON.stringify([what, this.thread!.folder])
    const folder = `In the folder\n${this.thread!.folder}`
    if (m.decision === "always") {
      const offered = what.always !== undefined && (m.scope === undefined || (what.always_scopes ?? ["session"]).includes(m.scope))
      if (!offered) return no('"don\'t ask again" is not offered so for this')
      if (m.scope === undefined || m.scope === "session") return undefined
      const long = tooLong("rule", what.always!) ?? (m.scope === "folder" ? tooLong("folder", this.thread!.folder) : undefined)
      if (long) return long
      const place = m.scope === "folder" ? "in every thread of this folder" : "in every folder"
      return { title: "Allow this without asking again?", text: `From now on this runs without asking, ${place}:\n${what.always}\n\nNow it is for ${what.tool}, with\n${fields(what.input)}\n\n${folder}`, yes: "Always allow", about }
    }
    if (m.input === undefined) return undefined
    if (what.cut) return no("this input was too large to show whole, so it cannot be edited")
    if (JSON.stringify(m.input) === JSON.stringify(what.input)) return undefined
    if (!isRecord(what.input) || !isRecord(m.input)) return no("an edited input has named fields")
    const was = what.input
    if (!Object.keys(m.input).every((name) => name in was)) return no("an edit changes only the fields that were asked for")
    const changed = Object.entries(m.input).filter(([name, value]) => JSON.stringify(value) !== JSON.stringify(was[name]))
    if (fields(Object.fromEntries(changed)).length > ROOM) return no("the edited input changes more than can be shown")
    return { title: "Run this edited input?", text: `This is not what was asked for: it was edited in the app. ${what.tool} would run with\n${fields(m.input)}\n\n${folder}`, yes: "Run edited", about }
  }

  /** `session.answer`: each question asked has an answer, and nothing else does. True if one is in words of the page's own. */
  answer(m: Reply<"session.answer">): Refused | boolean {
    const ask = this.open(m.session_id, m.request_id)
    if ("code" in ask) return ask
    const { what } = ask
    if (what.kind !== "question") return no("this is not how that ask is answered")
    const early = this.early(ask.shown)
    if (early) return early
    const asked = new Set(what.questions.map((q) => q.question))
    const given = Object.keys(m.answers)
    if (given.length !== asked.size || !given.every((q) => asked.has(q))) return no("an answer is for each question asked, and for no other")
    let own = false
    for (const question of what.questions) {
      const answer = m.answers[question.question]!
      const labels = question.options.map((o) => o.label)
      if (chosen(labels, question.multi_select, answer)) continue
      if (what.cut) return no("a question too long to show whole takes only its options")
      if (!answer.trim()) return no("an answer is empty")
      own = true
    }
    return own
  }
}

/** `catalog.select` of a mode: never the one without approvals; what asks less asks the user first. */
export function modeRule(mode: string, { title, cwd: folder }: SessionInfo): Refused | Dialog | undefined {
  if (mode === "default" || mode === "plan") return undefined
  if (mode === "bypassPermissions") return no("approvals cannot be turned off from the app")
  const edits = mode === "acceptEdits"
  if (!edits && mode !== "auto") return no("the app may not set this mode")
  const may = edits ? "The agent may then change files in that folder, and run some commands there, without asking you." : "Most of what the agent does, commands included, then runs without asking you."
  return { title: edits ? "Accept edits without asking?" : "Turn on auto mode?", text: `${title}\n${folder}\n\n${may} It stays so there until the mode is changed.`, yes: "Turn on", about: folder }
}

/** Asked before the first message to a thread in bypass mode. */
export const bypassDialog = ({ session_id, title, cwd }: SessionInfo): Dialog => ({
  title: "Write to a thread without approvals?",
  text: `${title}\n${cwd}\n\nIt is in bypass mode: the agent changes files and runs commands without asking you, there and elsewhere on this machine. You are asked this once, until the mode is changed or H7 is closed.`,
  yes: "Send",
  about: `bypass ${session_id}`,
})

/** The core's one dialog at a time, and the pause after noes in a row. */
export class Dialogs {
  /** Every dialog that came up, in order. */
  readonly shown: Dialog[] = []
  private up = false
  private noes = 0
  private last = Number.NEGATIVE_INFINITY

  constructor(private readonly now: () => number) {}

  /** Asks `dialog`, which `ask` answers: why it did not come up or was no yes, if so. */
  async confirm(dialog: Dialog, ask: (dialog: Dialog) => DialogAnswer | Promise<DialogAnswer>): Promise<Refused | undefined> {
    if (this.up) return no("another dialog waits for an answer already", "busy")
    // One no may have been a slip: the next dialog comes at once.
    const pause = this.noes < 2 ? 0 : Math.min(30_000, 1000 * 2 ** Math.min(this.noes - 2, 5))
    if (this.now() - this.last < pause) return no("too many dialogs were declined: wait a moment", "busy")
    this.up = true
    this.shown.push(dialog)
    const answer = await ask(dialog)
    this.up = false
    if (answer === "yes" || this.now() - this.last >= 120_000) this.noes = 0
    if (answer === "yes") return undefined
    this.noes++
    this.last = this.now()
    return no(answer === "no" ? "declined in the system's dialog" : "answered less than a second after it came up: ask again")
  }
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

const fields = (input: unknown): string =>
  isRecord(input) ? Object.entries(input).map(([name, value]) => `${name}:\n${typeof value === "string" ? value : JSON.stringify(value)}`).join("\n") : JSON.stringify(input)

/** Whether `answer` is an option, or of a multi-select several in their order. */
function chosen(labels: string[], multi: boolean, answer: string): boolean {
  if (!multi) return labels.includes(answer)
  // What may be left of the answer: a label can have a comma of its own.
  let left = [answer]
  for (const label of labels) {
    if (left.includes(label)) return true
    left = [...left, ...left.filter((rest) => rest.startsWith(`${label}, `)).map((rest) => rest.slice(label.length + 2))]
  }
  return false
}
