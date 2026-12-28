// The Rust core's rules for answers (`src-tauri/src/gate/asks.rs`,
// `gate/settings.rs` and the dialogs of `bridge.rs`), for the mock server:
// what the page may answer, when, and what the user is asked first in a
// system dialog. Same words in a refusal, as src/state/asks.ts reads them.
// ../src-tauri/tests/server.rs and server.e2e.test.ts test the real ones.

import type { ClientMessage, ErrorCode, Event, ServerMessage, UiLoadResult } from "../src/protocol"
import { trustedFolder } from "../src/state/trust"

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

type Reply<T extends ClientMessage["type"]> = Extract<ClientMessage, { type: T }>
type Pick = Extract<Extract<ServerMessage, { type: "ui" }>["piece"], { kind: "pick" }>

/** How long an ask takes no answer after it came up: `GUARD` in dialogs.rs. */
const GUARD_MS = 1000
/** How much of an edit the dialog shows: `ROOM` in gate/asks.rs, near enough. */
const ROOM = 1000
/** The longest rule or folder it shows whole: `FOLDER` in gate/text.rs, near enough. */
const FOLDER = 300

const no = (message: string, code: ErrorCode = "forbidden"): Refused => ({ code, message })

/** A lasting yes is only to what the dialog shows whole. */
const tooLong = (what: "rule" | "folder", text: string) => (text.length > FOLDER ? no(`the ${what} is too long for the system's dialog to show whole: answer in the terminal window`) : undefined)

// The server's words (server/h7-server/src/plugins.rs, `ask_trust`).
const CLAUDE = "Its Claude settings (.claude/settings, .mcp.json) can run hooks and MCP servers, with your account; until then Claude runs there without them."
const LOAD = [
  { label: "Trust this folder", description: "load them now and from now on (saved in trusted.json)" },
  { label: "Don't load them", description: "until H7 restarts", current: true },
]

/** The server's question whether to trust `folder`. */
export const trustPick = (folder: string): Pick => ({ kind: "pick", title: `Trust ${folder}? ${CLAUDE}`, options: LOAD })

interface Open {
  what: AskEvent
  shown: number
}

/** What one connection may answer. */
export class AskGate {
  /** The thread the window is on, its open asks oldest first. */
  private thread: { id: string; folder: string; open: Open[]; older?: Event[]; newest: Event[] } | undefined
  private readonly picks = new Map<string, { what: Pick; shown: number; folder: string }>()
  /** The opens and detaches without a whole answer yet. */
  private readonly opens = new Set<number>()
  private readonly detaches = new Map<number, string>()
  private readonly loads = new Set<number>()

  constructor(private readonly now: () => number) {}

  /** `m` goes to the server. */
  sent(m: ClientMessage) {
    if (m.type === "session.open") this.opens.add(m.id)
    else if (m.type === "session.detach") this.detaches.set(m.id, m.session_id)
    else if (m.type === "ui.load") this.loads.add(m.id)
  }

  /** Learns from a message of the server, before the page gets it. */
  heard(message: ServerMessage) {
    if (message.type === "error" && message.id !== undefined) {
      this.opens.delete(message.id)
      this.detaches.delete(message.id)
    } else if (message.type === "ok") {
      if (this.loads.delete(message.id)) for (const { ui_id, piece } of (message.result as UiLoadResult).pieces) this.heard({ type: "ui", ui_id, piece })
      this.left(this.detaches.get(message.id))
      this.detaches.delete(message.id)
      if (this.opens.has(message.id)) this.opened(message.id, message.result as { session: { session_id: string; cwd: string }; transcript: Event[]; more?: boolean })
    } else if (message.type === "transcript" && this.opens.has(message.id)) {
      const { thread } = this
      if (!thread || thread.id !== message.session_id || !thread.older) return
      thread.older.push(...message.events)
      if (!message.last) return
      this.opens.delete(message.id)
      const all = [...thread.older, ...thread.newest]
      thread.older = undefined
      this.replay(all)
    } else if (message.type === "event" && message.session_id === this.thread?.id) this.follow([message.event])
    else if (message.type === "sessions_changed") message.removed?.forEach((id) => this.left(id))
    else if (message.type === "ui") {
      const { ui_id, piece } = message
      if (piece.kind === "answered") this.picks.delete(piece.ui_id)
      if (piece.kind !== "pick") return
      // The page has the core's words (words.test.ts), an agent's question too.
      const folder = trustedFolder(piece)
      if (folder === undefined) this.picks.delete(ui_id)
      else this.picks.set(ui_id, { what: piece, shown: this.now(), folder })
    }
  }

  private left(id: string | undefined) {
    if (id !== undefined && this.thread?.id === id) this.thread = undefined
  }

  private opened(id: number, { session, transcript, more }: { session: { session_id: string; cwd: string }; transcript: Event[]; more?: boolean }) {
    const same = this.thread?.id === session.session_id ? this.thread : undefined
    this.thread = { id: session.session_id, folder: session.cwd, open: same?.open ?? [], newest: [] }
    if (more) {
      this.thread.older = []
      this.thread.newest = transcript
      return
    }
    this.opens.delete(id)
    // On the thread already, the reply has nothing it has not.
    if (!same || transcript.length > 0) this.replay(transcript)
  }

  /** Takes a whole transcript in place of what was heard: what was heard before is not new. */
  private replay(events: Event[]) {
    const { thread } = this
    if (!thread) return
    const before = thread.open
    thread.open = []
    this.apply(events)
    for (const ask of thread.open) ask.shown = before.find((b) => JSON.stringify(b.what) === JSON.stringify(ask.what))?.shown ?? ask.shown
    this.front(before[0]?.what.request_id)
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

  private apply(events: Event[]) {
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

  /** `session.seen`: of the open asks only the oldest is on the screen. */
  seen(m: Reply<"session.seen">): Refused | undefined {
    const front = this.thread?.id === m.session_id ? this.thread.open[0]?.what.request_id : undefined
    return front === m.request_id ? undefined : no("that ask is not on the screen")
  }

  /** `ui.reply`: only to the server's question whether to trust a folder. */
  pick(m: Reply<"ui.reply">): Refused | Dialog | undefined {
    const pick = this.picks.get(m.ui_id)
    if (!pick) return no("the app answers only an open question whether to trust a folder")
    const early = this.early(pick.shown)
    if (early) return early
    if (m.value === 1 || m.value === null) return undefined
    if (m.value !== 0) return no("the question has no such option")
    const long = tooLong("folder", pick.folder)
    if (long) return long
    return { title: "Trust this folder?", text: `${pick.folder}\n\n${pick.what.title.slice(`Trust ${pick.folder}? `.length)}\n\nIt stays trusted from now on.`, yes: "Trust folder", about: JSON.stringify(pick.what) }
  }
}

/** `session.set_mode`: never the mode without approvals; what asks less asks the user first. */
export function modeRule(mode: string, title: string, folder: string): Refused | Dialog | undefined {
  if (mode === "default" || mode === "plan") return undefined
  if (mode === "bypassPermissions") return no("approvals cannot be turned off from the app")
  const edits = mode === "acceptEdits"
  if (!edits && mode !== "auto") return no("the app may not set this mode")
  const may = edits ? "The agent may then change files in that folder, and run some commands there, without asking you." : "Most of what the agent does, commands included, then runs without asking you."
  return { title: edits ? "Accept edits without asking?" : "Turn on auto mode?", text: `${title}\n${folder}\n\n${may} It stays so there until the mode is changed.`, yes: "Turn on", about: folder }
}

/** Asked before the first message to a thread in bypass mode (`settings::bypass`), or, if not `sure`, to one that Claude's own settings may start in it (`settings::may_bypass`). */
export const bypassDialog = (session: string, title: string, folder: string, sure = true): Dialog => ({
  title: sure ? "Write to a thread without approvals?" : "Write to a thread that may not ask you?",
  text: `${title}\n${folder}\n\n${sure ? "It is in bypass mode: the agent" : "It may run without asking, because Claude's own settings decide, and they name bypass mode: the agent then"} changes files and runs commands without asking you, there and elsewhere on this machine. You are asked this once, until the mode is changed or H7 is closed.`,
  yes: "Send",
  about: `bypass ${session}`,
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

/** Asked before the page first uses `plugin`, one of the user's own (`gate/plugins.rs`). */
export const pluginDialog = (plugin: string, wants: string): Dialog => ({
  title: "Use a plugin that is not H7's own?",
  text: `│ ${plugin}\n\n${wants}\n\nFrom this window it can then do all that it was allowed when it was installed, in every thread. That may be to run programs, to change files, or to turn approvals off. You are asked this once for this plugin, until H7 is closed.`,
  yes: "Use it",
  about: `plugin ${plugin}`,
})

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
