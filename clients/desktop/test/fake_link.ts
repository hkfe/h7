// A link whose answers the test gives, for the page's state apart from any
// server: what the user asks for while an answer is on its way, answers
// that overtake each other, and drops. It speaks what the state layer
// hears (src/connection/link.ts); a whole server is ./mock_h7.ts.

import { type Attached, type EventMessage, type Request, type Results, ServerError, type SessionsChangedMessage, type UiMessage } from "../src/connection/client"
import type { ServerLink } from "../src/connection/link"
import type { Event, SessionInfo, SessionResult } from "../src/protocol"

/** A request as it was sent; `id` is for the answer. */
export type Sent = Request & { id: number }

interface Waiting {
  resolve(result: unknown): void
  reject(error: Error): void
  attached: Attached | undefined
}

export class FakeLink {
  up = true
  serverVersion = "0.6.0"
  epoch = 1
  protocol = 1
  readonly caps: string[] = ["output.delta"]
  readonly conn = 0
  /** Every request, in order. */
  readonly sent: Sent[] = []
  /** Answers a request at once, by its type; the test answers the others. */
  readonly answers = new Map<string, () => unknown>()
  private readonly waiting = new Map<number, Waiting>()
  private readonly handlers = { event: [] as ((m: EventMessage) => void)[], ui: [] as ((m: UiMessage) => void)[], sessions: [] as ((m: SessionsChangedMessage) => void)[], lost: [] as ((stopped: boolean) => void)[], back: [] as (() => void)[], gone: [] as ((error: Error) => void)[] }

  /** As the app takes it: what it lacks no state under test asks of it. */
  get link(): ServerLink {
    return this as unknown as ServerLink
  }

  request<R extends Request>(request: R, attached?: Attached): Promise<Results[R["type"]]> {
    if (!this.up) return Promise.reject(new Error("reconnecting to h7-server"))
    const id = this.sent.length + 1
    this.sent.push({ ...request, id })
    const answer = this.answers.get(request.type)
    return new Promise((resolve, reject) => {
      this.waiting.set(id, { resolve: resolve as (result: unknown) => void, reject, attached })
      if (!answer) return
      queueMicrotask(() => {
        try {
          this.answer(id, answer())
        } catch (error) {
          this.fail(id, error as Error)
        }
      })
    })
  }

  /** The answer to request `id`; a thread's is taken in before what the link says next. */
  answer(id: number, result: unknown) {
    const one = this.waiting.get(id)
    this.waiting.delete(id)
    if ((result as Partial<SessionResult>).session) one?.attached?.(result as SessionResult)
    one?.resolve(result)
  }

  fail(id: number, error: Error) {
    this.waiting.get(id)?.reject(error)
    this.waiting.delete(id)
  }

  /** The requests of `type`, without their ids. */
  requests(type: Request["type"]) {
    return this.sent.filter((m) => m.type === type).map(({ id: _, ...rest }) => rest)
  }

  onEvent = (handler: (m: EventMessage) => void) => void this.handlers.event.push(handler)
  onUi = (handler: (m: UiMessage) => void) => void this.handlers.ui.push(handler)
  onSessions = (handler: (m: SessionsChangedMessage) => void) => void this.handlers.sessions.push(handler)
  onLost = (handler: (stopped: boolean) => void) => void this.handlers.lost.push(handler)
  onBack = (handler: () => void) => void this.handlers.back.push(handler)
  onGone = (handler: (error: Error) => void) => void this.handlers.gone.push(handler)
  onChats = () => {}
  onView = () => {}
  close = () => {}

  event(session_id: string, event: Event) {
    for (const hear of this.handlers.event) hear({ type: "event", session_id, seq: 0, event })
  }

  ui(message: Omit<UiMessage, "type">) {
    for (const hear of this.handlers.ui) hear({ type: "ui", ...message })
  }

  sessions(sessions: SessionInfo[], more: { removed?: string[]; full?: true } = {}) {
    for (const hear of this.handlers.sessions) hear({ type: "sessions_changed", sessions, ...more })
  }

  /** The connection goes: what waits for an answer fails. `stopped`: the server was stopped on purpose. */
  lose(stopped = false) {
    this.up = false
    const waiting = [...this.waiting.values()]
    this.waiting.clear()
    for (const one of waiting) one.reject(new ServerError("unavailable", "the connection closed"))
    for (const hear of this.handlers.lost) hear(stopped)
  }

  /** The next connection. */
  back() {
    this.up = true
    this.epoch++
    for (const hear of this.handlers.back) hear()
  }

  /** None came back. */
  gone(error: Error) {
    for (const hear of this.handlers.gone) hear(error)
  }
}
