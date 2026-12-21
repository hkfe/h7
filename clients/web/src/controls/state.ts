// The controls' own state, one per core: the notices shown, the pick and
// the form the server asked this page to show, whether the settings are
// open, and the asks this page answered and waits to hear resolved. It
// listens to the core's UI pieces and to the open thread's live events.

import { createEffect, createMemo, createRoot, createSignal, on } from "solid-js"
import { createStore, produce } from "solid-js/store"

import type { Level, UiPiece } from "../protocol"
import { ServerError } from "../core/client"
import type { Core } from "../core/store"
import { type Ask, pendingAsks } from "./asks"

/** Whether the element takes typing: a key pressed in it is text, not a command. */
export const editable = (el: Element | null) =>
  !!el && (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement || (el as HTMLElement).isContentEditable)

type PickPiece = Extract<UiPiece, { kind: "pick" }>
type FormPiece = Extract<UiPiece, { kind: "form" }>

export interface Notice {
  id: number
  level: Level
  lines: string[]
  at: number
}

export interface Shown<P> {
  ui_id: string
  session_id?: string
  piece: P
}

/** Timings, here so tests can shorten them. */
export const TIMING = {
  /** An approval card's keys do nothing this long after it shows: a key meant for something else does not answer it. */
  guardMs: 400,
  /** How long a notice stays, by level; errors stay until dismissed. */
  noticeMs: { info: 6000, warn: 10000, error: 0 } as Record<Level, number>,
  /** Notices this close together, of one level, are one notice (a command's lines). */
  joinMs: 150,
}

/** At most this many notices show; older ones go. */
export const MAX_NOTICES = 5

export type Controls = ReturnType<typeof createControls>

function createControls(core: Core) {
  const [notices, setNotices] = createStore<Notice[]>([])
  const [pick, setPick] = createSignal<Shown<PickPiece> | undefined>()
  const [form, setForm] = createSignal<Shown<FormPiece> | undefined>()
  const [settingsOpen, setSettingsOpen] = createSignal(false)
  const [answered, setAnswered] = createSignal<ReadonlySet<string>>(new Set())
  let nextId = 1
  const timers = new Map<number, ReturnType<typeof setTimeout>>()

  const dismiss = (id: number) => {
    clearTimeout(timers.get(id))
    timers.delete(id)
    setNotices((list) => list.filter((n) => n.id !== id))
  }

  const arm = (notice: Notice) => {
    clearTimeout(timers.get(notice.id))
    const ms = TIMING.noticeMs[notice.level]
    if (ms > 0) timers.set(notice.id, setTimeout(() => dismiss(notice.id), ms))
  }

  /** Shows a notice; a line said again is not shown twice. */
  const notify = (text: string, level: Level = "info") => {
    const now = Date.now()
    const last = notices[notices.length - 1]
    if (last && last.level === level && now - last.at <= TIMING.joinMs) {
      if (last.lines[last.lines.length - 1] === text) return
      setNotices(
        produce((list) => {
          const n = list[list.length - 1]!
          n.lines.push(text)
          n.at = now
        }),
      )
      return arm(notices[notices.length - 1]!)
    }
    const notice: Notice = { id: nextId++, level, lines: [text], at: now }
    setNotices(produce((list) => void list.push(notice)))
    while (notices.length > MAX_NOTICES) dismiss(notices[0]!.id)
    arm(notice)
  }

  /** Says a failed request plainly: what failed, and why. */
  const failed = (what: string, error: unknown) => {
    const why = error instanceof Error ? error.message : String(error)
    notify(`${what}: ${why}`, "error")
  }

  core.onPiece(({ ui_id, session_id, piece }) => {
    switch (piece.kind) {
      case "notice":
        return notify(piece.text, piece.level)
      case "action":
        if (piece.name === "toast" && piece.arg) return notify(piece.arg)
        if (piece.name === "open_session" && piece.arg) return void core.open({ session_id: piece.arg }).catch((e) => failed("Could not open the chat", e))
        if (piece.name === "open_chat" && piece.arg) return void core.open({ chat_id: piece.arg }).catch((e) => failed("Could not open the chat", e))
        return
      case "pick":
        return setPick({ ui_id, session_id, piece })
      case "answered":
        if (pick()?.ui_id === piece.ui_id) setPick(undefined)
        return
      case "form":
        setForm({ ui_id, session_id, piece })
        setSettingsOpen(true)
        return
      case "close":
        if (form()?.piece.key === piece.key) setForm(undefined)
        return
    }
  })

  // The open thread's notices, as they come: not the ones its transcript
  // already held (a thread opened, or read again after a reconnect).
  createRoot(() => {
    let seen: unknown
    let count = 0
    createEffect(
      on(
        () => [core.thread(), core.thread()?.events.length ?? 0] as const,
        ([thread, length]) => {
          if (thread !== seen) {
            seen = thread
            count = length
            setAnswered(new Set<string>())
            return
          }
          const events = thread?.events ?? []
          for (let i = count; i < length; i++) {
            const event = events[i]
            if (event?.kind === "notice") notify(event.text, event.level)
          }
          count = length
        },
      ),
    )
  })

  /** Marks an ask answered here (its card goes), or not (it comes back). */
  const markAnswered = (requestId: string, yes: boolean) => {
    const next = new Set(answered())
    if (yes) next.add(requestId)
    else next.delete(requestId)
    setAnswered(next)
  }

  /** Sends an approval's or a question's answer; the card goes at once and comes back if the answer could not go. */
  const answer = async (requestId: string, send: (sessionId: string) => Promise<unknown>): Promise<boolean> => {
    const thread = core.thread()
    if (!thread) return false
    if (core.status() !== "open") {
      notify("Reconnecting to h7-server: answer once it is back", "warn")
      return false
    }
    markAnswered(requestId, true)
    try {
      await send(thread.session.session_id)
      return true
    } catch (error) {
      // Answered elsewhere, or withdrawn: nothing waits on it any more.
      if (error instanceof ServerError && error.code === "not_found") notify("That request is no longer waiting", "warn")
      else {
        markAnswered(requestId, false)
        failed("Could not send the answer", error)
      }
      return false
    }
  }

  /** The open thread's asks still waiting on this page, oldest first. */
  const asks = createMemo<Ask[]>(() => {
    const thread = core.thread()
    return thread ? pendingAsks(thread.events, answered()) : []
  })

  return {
    core,
    asks,
    notices: () => notices,
    notify,
    failed,
    dismiss,
    pick,
    closePick: () => setPick(undefined),
    form,
    closeForm: () => setForm(undefined),
    settingsOpen,
    setSettingsOpen,
    answered,
    answer,
  }
}

const made = new WeakMap<Core, Controls>()

/** The controls of `core`, made the first time they are asked for. */
export function controlsFor(core: Core): Controls {
  let controls = made.get(core)
  if (!controls) {
    controls = createRoot(() => createControls(core))
    made.set(core, controls)
  }
  return controls
}
