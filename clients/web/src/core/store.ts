// The state every lane reads: the connection's status, what the gateway
// said of itself, the palette, the server's sessions and the one open
// thread (its session and its events, the transcript then live ones in
// order). Lanes keep their own state in their own folder and derive from
// this; they change this only through the functions here.

import { createContext, createSignal, useContext } from "solid-js"
import { createStore, produce, reconcile } from "solid-js/store"

import type { Event, SessionInfo, UiPiece } from "../protocol"
import type { Results } from "./client"
import { Connection, type Info, type Status } from "./connection"
import { applyPalette, FALLBACK, type Palette, type Styled, themeColors } from "./theme"

/** The open thread. `events` is the transcript, then each live event as it comes. */
export interface Thread {
  session: SessionInfo
  events: Event[]
  /** The last live event's `seq`: a reconnect's events at or before it are not new. */
  seq: number
}

/** A UI piece, from `ui.load` or live. */
export interface Piece {
  ui_id: string
  session_id?: string
  piece: UiPiece
}

/** Which thread to open: one by id, a stored chat, or a new chat in the gateway's folder. */
export type OpenTarget = { session_id: string } | { chat_id: string } | { new: true }

export interface CoreOptions {
  /** Where palettes go: the document element by default. */
  root?: Styled
}

export type Core = ReturnType<typeof createCore>

export function createCore(connection: Connection, options: CoreOptions = {}) {
  const [status, setStatus] = createSignal<Status>(connection.status)
  const [detail, setDetail] = createSignal(connection.detail)
  const [info, setInfo] = createSignal<Info | undefined>()
  const [palette, setPalette] = createSignal<Palette>(FALLBACK)
  const [themeName, setThemeName] = createSignal("ember")
  const [state, setState] = createStore<{ sessions: SessionInfo[]; thread: Thread | undefined }>({
    sessions: [],
    thread: undefined,
  })
  const pieceHandlers: ((piece: Piece) => void)[] = []
  const root = options.root ?? (typeof document === "undefined" ? undefined : document.documentElement)

  const usePalette = (next: Palette, name: string) => {
    setPalette(next)
    setThemeName(name)
    if (root) applyPalette(next, root)
  }
  usePalette(FALLBACK, "ember")

  const piece = (item: Piece) => {
    if (item.piece.kind === "theme") usePalette(themeColors(item.piece.colors).palette, item.piece.name)
    pieceHandlers.forEach((h) => h(item))
  }

  connection.onStatus((s, d) => {
    setStatus(s)
    setDetail(d)
  })

  connection.onSessions((message) => {
    if (message.full) setState("sessions", reconcile(message.sessions, { key: "session_id" }))
    else {
      setState(
        "sessions",
        produce((list) => {
          const gone = new Set(message.removed ?? [])
          for (let i = list.length - 1; i >= 0; i--) if (gone.has(list[i]!.session_id)) list.splice(i, 1)
          for (const s of message.sessions) {
            const at = list.findIndex((x) => x.session_id === s.session_id)
            if (at >= 0) list[at] = s
            else list.push(s)
          }
        }),
      )
    }
  })

  connection.onEvent((message) => {
    const thread = state.thread
    if (!thread || message.session_id !== thread.session.session_id || message.seq <= thread.seq) return
    setState(
      "thread",
      produce((t) => {
        if (!t) return
        t.seq = message.seq
        t.events.push(message.event)
        if (message.event.kind === "session_updated") t.session = message.event.session
      }),
    )
  })

  connection.onUi((message) => piece({ ui_id: message.ui_id, session_id: message.session_id, piece: message.piece }))

  /** The pieces `ui.load` gives for the gateway's folder (the theme, keys, status). */
  const loadUi = async () => {
    const cwd = info()?.cwd
    if (cwd === undefined) return
    const { pieces } = await connection.request({ type: "ui.load", cwd })
    pieces.forEach((p) => piece({ ui_id: p.ui_id, piece: p.piece }))
  }

  // Only the latest open() makes its thread the open one: an earlier one
  // still in flight (a click during a reconnect's re-open) is superseded,
  // and what it attached is detached once nothing is opening any more.
  let latest = 0
  let opening = 0
  const strays = new Set<string>()
  const detach = (session_id: string) => void connection.request({ type: "session.detach", session_id }).catch(() => undefined)
  const sweep = () => {
    if (opening > 0) return
    const current = state.thread?.session.session_id
    for (const id of strays) if (id !== current) detach(id)
    strays.clear()
  }

  /**
   * Opens a thread (leaving the open one) and makes it the open thread. The
   * thread is set the moment `session.open` answers, before anything else
   * is awaited, so its live events after `seq` are never missed; the old
   * thread is detached without waiting. A result superseded by a later
   * open() (or leave()) is returned but not made the open thread.
   */
  const open = async (target: OpenTarget): Promise<Thread> => {
    const mine = ++latest
    const cwd = info()?.cwd ?? ""
    const ids = "session_id" in target ? { session_id: target.session_id } : "chat_id" in target ? { chat_id: target.chat_id } : {}
    opening++
    let opened: Results["session.open"]
    try {
      opened = await connection.request({ type: "session.open", cwd, ...ids })
    } catch (error) {
      opening--
      sweep()
      throw error
    }
    opening--
    const thread: Thread = { session: opened.session, events: [...opened.transcript], seq: opened.seq }
    const id = opened.session.session_id
    if (mine !== latest) {
      strays.add(id)
      sweep()
      return thread
    }
    const before = state.thread?.session.session_id
    setState("thread", thread)
    if (before && before !== id) strays.add(before)
    sweep()
    return thread
  }

  /** Leaves the open thread: the main column shows its empty state. */
  const leave = async () => {
    latest++
    const before = state.thread?.session.session_id
    setState("thread", undefined)
    if (before) strays.add(before)
    sweep()
  }

  connection.onOpen((_client, first) => {
    void loadUi().catch(() => undefined)
    // A reconnect: the open thread is read again whole (its transcript has what was missed).
    const thread = state.thread
    if (!first && thread) {
      const id = thread.session.session_id
      const chat = thread.session.chat_id
      void open({ session_id: id })
        .catch(() => (chat ? open({ chat_id: chat }) : Promise.reject(new Error("gone"))))
        // Left only if nothing else was opened meanwhile.
        .catch(() => (state.thread?.session.session_id === id ? leave() : undefined))
    }
  })

  connection.onInfo((got) => setInfo(got))

  /** Reads the gateway's info (again on the backoff while it cannot be reached), then connects. */
  const start = () => connection.begin()

  return {
    connection,
    status,
    detail,
    info,
    palette,
    themeName,
    /** The server's sessions, any window's. */
    sessions: () => state.sessions,
    /** The open thread, or undefined. */
    thread: () => state.thread,
    /** Every UI piece, `ui.load`'s and live ones; the theme is applied before handlers run. */
    onPiece: (handler: (piece: Piece) => void) => void pieceHandlers.push(handler),
    open,
    leave,
    start,
    request: connection.request.bind(connection),
  }
}

export const CoreContext = createContext<Core>()

/** The core, inside the app shell. */
export function useCore(): Core {
  const core = useContext(CoreContext)
  if (!core) throw new Error("useCore: outside <CoreContext.Provider>")
  return core
}
