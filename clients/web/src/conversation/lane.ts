// The conversation lane's own state, one per core, shared by its three
// pieces (the thread list, the transcript, the composer): the stored
// chats of the gateway's folder, which threads have news, the open
// thread's timeline, what was sent while a turn ran, drafts per thread,
// and the slash commands. All of it derives from the core and the
// server's messages; nothing here is kept across a reload.

import { batch, createComputed, createEffect, createMemo, createRoot, createSignal, on, untrack } from "solid-js"
import { createStore, produce, reconcile, unwrap } from "solid-js/store"

import type { Chat, Command, Event, SessionInfo } from "../protocol"
import type { Core, Thread } from "../core/store"
import { apply, build, type Timeline, timeline } from "./timeline"

/** One row of the thread list: a live session, a stored chat, or both. */
export interface Entry {
  /** session_id when live, else the chat id. */
  key: string
  title: string
  session?: SessionInfo
  chat?: Chat
  cwd: string
  pinned: boolean
  /** Unix ms of its last change, when known. */
  at?: number
  busy: boolean
  waiting: boolean
  unread: boolean
}

/** A message sent while a turn ran: shown under the transcript until the server plays it. */
export interface Queued {
  text: string
  images: number
  /**
   * How many `user` events with this text came before it: those in the
   * thread when it was queued, and the copies with the same text queued
   * ahead of it. A thread read whole that has more has played it.
   */
  before: number
}

/** How many of `events` are the user's message `text`. */
const said = (events: readonly Event[], text: string) => events.reduce((n, e) => n + Number(e.kind === "user" && e.text === text), 0)

/** An image to send with the next message. */
export interface Image {
  name: string
  media_type: string
  /** Base64, no `data:` prefix. */
  data: string
}

/** The words a session's row shows: its name, Claude's title, or "New chat". */
export function titleOf(session: { name?: string; title?: string } | undefined): string {
  return session?.name?.trim() || session?.title?.trim() || "New chat"
}

/** The draft key of a thread: its chat when it has one (it outlives the session), else its session. */
const draftKey = (thread: Thread | undefined) => (thread ? (thread.session.chat_id ?? thread.session.session_id) : "")

export type Lane = ReturnType<typeof makeLane>

function makeLane(core: Core) {
  const [chats, setChats] = createStore<{ list: Chat[] }>({ list: [] })
  const [unread, setUnread] = createSignal<ReadonlySet<string>>(new Set())
  const [commands, setCommands] = createSignal<Command[]>([])
  const [queued, setQueued] = createStore<Record<string, Queued[]>>({})
  const [drafts, setDrafts] = createStore<Record<string, string>>({})
  const [tl, setTl] = createStore<Timeline>(timeline())
  const [error, setError] = createSignal<string | undefined>()
  /** When the open thread's turn started, for the working line's clock. */
  const [turnStart, setTurnStart] = createSignal<number | undefined>()

  const cwd = () => core.info()?.cwd ?? ""

  const loadChats = async () => {
    if (!cwd()) return
    try {
      const { chats: list } = await core.request({ type: "chats.list", cwd: cwd(), scope: "here" })
      setChats("list", reconcile(list, { key: "id" }))
    } catch {
      // No list: the live sessions still show.
    }
  }

  core.connection.onChats((message) => {
    setChats(
      "list",
      produce((list) => {
        const at = list.findIndex((c) => c.id === message.chat.id)
        if (at >= 0) list[at] = message.chat
        else list.unshift(message.chat)
      }),
    )
  })
  // Read again on each (re)connect: what changed meanwhile was not heard.
  createEffect(
    on(
      () => core.status() === "open" && cwd() !== "",
      (ready) => {
        if (ready) void loadChats()
      },
    ),
  )

  // A thread that finished a turn while another was open has news.
  const wasBusy = new Map<string, boolean>()
  createEffect(() => {
    const open = core.thread()?.session.session_id
    const fresh: string[] = []
    for (const s of core.sessions()) {
      const before = wasBusy.get(s.session_id)
      if (before && !s.busy && s.session_id !== open) fresh.push(s.session_id)
      wasBusy.set(s.session_id, s.busy)
    }
    if (fresh.length > 0) setUnread((set) => new Set([...set, ...fresh]))
  })

  // The open thread: read, so its news are seen.
  createEffect(
    on(
      () => core.thread()?.session.session_id,
      (id) => {
        if (!id) return
        setUnread((set) => {
          if (!set.has(id)) return set
          const next = new Set(set)
          next.delete(id)
          return next
        })
      },
    ),
  )

  // The timeline follows the open thread: built whole when another thread
  // (or the same one, read again after a reconnect) opens, then one event
  // at a time.
  /** Puts `next` in place whole: a store set of an object would merge it into the old one. */
  const replace = (next: Timeline) =>
    batch(() => {
      setTl("items", next.items)
      setTl("asks", reconcile(next.asks))
      setTl({ busy: next.busy, tokens: next.tokens, next: next.next })
    })

  const dropQueued = (id: string) => {
    if ((queued[id] ?? []).length > 0) setQueued(id, [])
  }

  /** Drops the copies of `id` whose `user` event is in `events`. */
  const keepUnplayed = (id: string, events: readonly Event[]) => {
    const list = queued[id] ?? []
    const left = list.filter((q) => said(events, q.text) <= q.before)
    if (left.length < list.length) setQueued(id, left)
  }

  /**
   * What `e` says of the messages queued while a turn ran. The server
   * keeps them and, when a turn ends, sends the next one at once (its
   * `user` event comes right after `turn_ended`). It drops them all,
   * with no `user` event, when Claude stops (`ended`), when that send
   * fails (a notice instead) or when the session closes; the page
   * drops its copies then too, or they would say "Queued" forever.
   */
  const settleQueued = (id: string, e: Event, at: { afterTurn: boolean }) => {
    if (e.kind === "user") {
      at.afterTurn = false
      const list = queued[id] ?? []
      const found = list.findIndex((q) => q.text === e.text)
      if (found >= 0) setQueued(id, (l) => l.filter((_, i) => i !== found))
      return
    }
    // Side news that may come between a turn's end and the next send.
    if (e.kind === "agent" || e.kind === "agent_event" || e.kind === "session_updated" || e.kind === "usage") return
    if (e.kind === "ended" || at.afterTurn) dropQueued(id)
    at.afterTurn = e.kind === "turn_ended"
  }

  // The core merges a newly opened thread into the same store object, so
  // a new thread is told by its new events array, not the thread object.
  let source: { events: readonly Event[]; done: number; afterTurn: boolean } | undefined
  createEffect(() => {
    const thread = core.thread()
    const length = thread?.events.length ?? 0
    untrack(() => {
      if (!thread) {
        source = undefined
        replace(timeline())
        setTurnStart(undefined)
        return
      }
      const events = unwrap(thread.events) as Event[]
      if (!source || source.events !== events || length < source.done) {
        replace(build(events, thread.session.busy))
        source = { events, done: events.length, afterTurn: false }
        setTurnStart(tl.busy ? (thread.session.since_ms ?? Date.now()) : undefined)
        // Read again idle: whatever was queued was sent or dropped meanwhile.
        // Busy: the server may have played some while another thread was
        // open (or the socket was down); those are in the events now.
        if (!tl.busy) dropQueued(thread.session.session_id)
        else keepUnplayed(thread.session.session_id, events)
        return
      }
      const fresh = events.slice(source.done, length)
      source.done = length
      batch(() => {
        const wasRunning = tl.busy
        setTl(produce((t) => fresh.forEach((e) => apply(t, e))))
        if (!wasRunning && tl.busy) setTurnStart(Date.now())
        if (!tl.busy) setTurnStart(undefined)
        const id = thread.session.session_id
        for (const e of fresh) settleQueued(id, e, source!)
      })
    })
  })

  // The open thread's slash commands.
  createEffect(
    on(
      () => [core.thread()?.session.session_id, core.status()] as const,
      ([id, status]) => {
        if (status !== "open" || !cwd()) return
        core
          .request({ type: "commands.list", cwd: cwd(), ...(id ? { session_id: id } : {}) })
          .then(({ commands: list }) => {
            if (core.thread()?.session.session_id === id) setCommands(list)
          })
          .catch(() => undefined)
      },
    ),
  )

  /**
   * Where each row sorts, fixed when it first shows: its last change then.
   * A busy thread's record changes with each of its tool calls (and its
   * `since_ms` whenever it starts or stops), and a list that moved under
   * the pointer or the keyboard focus would be unusable.
   */
  const placed = new Map<string, number>()

  /** The thread list: live sessions, then this folder's stored chats that are not live. */
  const rowsNow = (): Entry[] => {
    const live = core.sessions()
    const seen = new Set<string>()
    const news = unread()
    const rows: Entry[] = live.map((s) => {
      if (s.chat_id) seen.add(s.chat_id)
      s.aliases?.forEach((a) => seen.add(a))
      const chat = s.chat_id ? chats.list.find((c) => c.id === s.chat_id) : undefined
      return {
        key: s.session_id,
        title: titleOf(s),
        // Copies: the row store keeps its own, changed field by field.
        session: { ...s },
        chat: chat && { ...chat },
        cwd: s.cwd,
        pinned: s.pinned,
        at: s.since_ms ?? chat?.updated_at,
        busy: s.busy,
        waiting: s.waiting,
        unread: news.has(s.session_id),
      }
    })
    for (const c of chats.list) {
      if (seen.has(c.id)) continue
      rows.push({ key: c.id, title: c.name?.trim() || c.title.trim() || "Untitled chat", chat: { ...c }, cwd: c.cwd, pinned: c.pinned, at: c.updated_at, busy: false, waiting: false, unread: false })
    }
    const place = (row: Entry) => {
      let at = placed.get(row.key)
      if (at === undefined) placed.set(row.key, (at = row.at ?? Number.MAX_SAFE_INTEGER))
      return at
    }
    // Pinned first, then the newest (as first seen).
    return rows.sort((a, b) => Number(b.pinned) - Number(a.pinned) || place(b) - place(a) || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0))
  }
  // Kept in a store reconciled by key, so a row stays the same object
  // (and its <li> the same element, focus and all) while its fields change.
  const [rowStore, setRowStore] = createStore<{ list: Entry[] }>({ list: [] })
  createComputed(() => setRowStore("list", reconcile(rowsNow(), { key: "key" })))
  const entries = (): Entry[] => rowStore.list

  /** The open thread runs a turn: what its events said last (its record when opened). */
  const busy = createMemo(() => core.thread() !== undefined && tl.busy)

  const run = async <T>(what: string, job: () => Promise<T>): Promise<T | undefined> => {
    try {
      setError(undefined)
      return await job()
    } catch (e) {
      setError(`${what}: ${e instanceof Error ? e.message : String(e)}`)
      return undefined
    }
  }

  return {
    core,
    cwd,
    entries,
    commands,
    timeline: tl,
    busy,
    turnStart,
    error,
    setError,
    queued: (id: string | undefined) => (id ? (queued[id] ?? []) : []),
    /** The open thread's draft. */
    draft: () => drafts[draftKey(core.thread())] ?? "",
    setDraft: (text: string) => setDrafts(draftKey(untrack(core.thread)), text),
    loadChats,
    /** Opens a row of the thread list. */
    openEntry: (entry: Entry) =>
      run("Could not open the chat", async () => {
        if (core.thread()?.session.session_id === entry.session?.session_id && entry.session) return
        await core.open(entry.session ? { session_id: entry.session.session_id } : { chat_id: entry.chat!.id })
      }),
    /** A new chat: the empty thread; the first message starts it. */
    newChat: () => run("Could not leave the chat", () => core.leave()),
    /**
     * Renames a thread with the server's /rename (a plugin's). The caller
     * names the session: the open thread may have changed since the rename
     * began, and the name must go to the thread it was typed for.
     */
    rename: (sessionId: string, name: string) =>
      run("Could not rename", async () => {
        const text = name.trim()
        if (!sessionId || !text) return
        const { handled } = await core.request({ type: "command.run", session_id: sessionId, cwd: cwd(), name: "rename", args: text })
        if (!handled) throw new Error("this H7 has no /rename command (it comes with the chats plugin)")
      }),
    /**
     * Sends a message to the open thread (opening a new chat first when
     * none is open). A `/name args` that a plugin handles is run, not sent.
     * While a turn runs, the server keeps the message for after it.
     */
    send: (text: string, images: Image[] = []) =>
      run("Could not send", async () => {
        let thread = core.thread()
        if (!thread) thread = await core.open({ new: true })
        const id = thread.session.session_id
        const command = parseCommand(text)
        if (command && images.length === 0) {
          const { handled } = await core.request({ type: "command.run", session_id: id, cwd: cwd(), name: command.name, args: command.args })
          if (handled) return true
        }
        const running = busy()
        const attachments = images.map((image) => ({ kind: "image" as const, media_type: image.media_type, data: image.data }))
        if (running) {
          const ahead = (queued[id] ?? []).filter((q) => q.text === text).length
          const before = said(unwrap(thread.events) as Event[], text) + ahead
          setQueued(id, (list) => [...(list ?? []), { text, images: images.length, before }])
        }
        else setTurnStart(Date.now())
        try {
          await core.request({ type: "session.send", session_id: id, text, ...(attachments.length > 0 ? { attachments } : {}) })
        } catch (e) {
          if (running) setQueued(id, (list) => list.filter((q) => q.text !== text))
          throw e
        }
        return true
      }),
    /** Stops the open thread's turn. */
    interrupt: () =>
      run("Could not stop", async () => {
        const thread = core.thread()
        if (thread) await core.request({ type: "session.interrupt", session_id: thread.session.session_id })
      }),
  }
}

/** `/name args` as a command; undefined for anything else (`/` alone, a path). */
export function parseCommand(text: string): { name: string; args: string } | undefined {
  const match = /^\/([A-Za-z][\w:.-]*)(?:\s+([\s\S]*))?$/.exec(text.trim())
  return match ? { name: match[1]!, args: (match[2] ?? "").trim() } : undefined
}

const lanes = new WeakMap<Core, Lane>()

/** The lane's state for `core`, made on first use and kept as long as the core. */
export function laneOf(core: Core): Lane {
  let lane = lanes.get(core)
  if (!lane) {
    lane = createRoot(() => makeLane(core))
    lanes.set(core, lane)
  }
  return lane
}
