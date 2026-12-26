// The window's state, apart from Solid: the link to h7-server, the threads
// the server holds and the plugin views. It is the part of the TUI's App
// (clients/tui/src/state/app.ts) the base needs, by the same names.

import type { SessionsChangedMessage, ViewMessage } from "../connection/client"
import type { Link } from "../connection/link"
import type { SessionInfo } from "../protocol"
import { Views } from "../view/store"

/**
 * The link as the window shows it. `reconnecting`: it dropped and a new one
 * is tried; `stopped`: the server was stopped on purpose, so the window
 * waits for one to appear; `gone`: none came back.
 */
export type LinkStatus = "connected" | "reconnecting" | "stopped" | "gone"

/**
 * The folder of the thread the smoke run opens: a page does not know the
 * home folder. It is a folder on every system (on Windows, the root of the
 * server's drive), and nothing ever runs in that thread.
 */
const SMOKE_FOLDER = "/"

/** The model the smoke run gives its thread; it is never asked anything. */
const SMOKE_MODEL = "opus"

/** What a thread is called in lists: its name, or its chat's title. */
export function label(session: SessionInfo): string {
  return session.name || session.title || "new chat"
}

export class App {
  status: LinkStatus = "connected"
  /** Why the link is gone. */
  reason: string | undefined
  /** The server last connected to; kept while the link is down. */
  serverVersion = ""
  protocol = 0
  /** The plugin views of the connection. */
  views = new Views()
  /** Whether the server answered `sessions.list` on this connection. */
  listed = false
  /** Every session the server holds, by id. */
  private threads = new Map<string, SessionInfo>()
  /** Sessions the server said are gone: a late record of one does not bring it back. */
  private gone = new Set<string>()
  /** How often the link dropped: work begun before a drop stops after it. */
  private drops = 0
  private listeners: (() => void)[] = []

  constructor(readonly link: Link) {
    this.connected()
    link.onSessions((message) => this.sessionsChanged(message))
    link.onView((message) => this.view(message))
    link.onLost((stopped) => this.lost(stopped))
    link.onBack(() => void this.reconnected())
    link.onGone((error) => this.givenUp(error))
  }

  /** The threads the server holds, in the order they came. */
  get sessions(): SessionInfo[] {
    return [...this.threads.values()]
  }

  /** Called after every change. */
  onChange(listener: () => void) {
    this.listeners.push(listener)
  }

  changed() {
    this.listeners.forEach((listener) => listener())
  }

  /** Asks for the threads the server holds. */
  async list() {
    const drop = this.drops
    const { sessions } = await this.link.request({ type: "sessions.list" })
    if (drop !== this.drops) return
    for (const info of sessions) this.keepRecord(info)
    this.listed = true
    this.changed()
  }

  /**
   * Puts the window on a new thread, for the smoke run only: opening the
   * app must not make chats. The status plugin draws only in a window on a
   * thread whose model is known, so this sets one. The server keeps no
   * thread nobody wrote in: this one ends with the window.
   */
  async openForSmoke() {
    const { session } = await this.link.request({ type: "session.open", cwd: SMOKE_FOLDER })
    await this.link.request({ type: "session.set_model", session_id: session.session_id, model: SMOKE_MODEL })
  }

  /** Takes over what the new connection says of its server. */
  private connected() {
    this.serverVersion = this.link.serverVersion
    this.protocol = this.link.protocol
  }

  /** The connection dropped: the window says so and waits for it to come back; `stopped`: on purpose. */
  private lost(stopped: boolean) {
    this.drops++
    this.status = stopped ? "stopped" : "reconnecting"
    // The views were the connection's: the next one mounts its own.
    this.views.clear()
    this.listed = false
    this.changed()
  }

  /** The connection is back: the same server, or a new one after a restart. */
  private async reconnected() {
    this.status = "connected"
    this.connected()
    this.changed()
    // A failure is another drop, which tries again; the list comes with `sessions_changed` too.
    await this.list().catch(() => {})
  }

  /** No connection came back: the window says why, and the user may try again. */
  private givenUp(error: Error) {
    this.status = "gone"
    this.reason = error.message
    this.changed()
  }

  /** A plugin view mounted, patched or unmounted; one a patch did not fit is asked for again. */
  private view(message: ViewMessage) {
    const resync = this.views.take(message)
    if (resync !== undefined) {
      // A failure leaves the view as it was: a later patch asks again.
      this.link.request({ type: "view.resync", view: resync }).catch(() => this.views.resyncFailed(resync))
    }
    this.changed()
  }

  /** Sessions came, changed or went: the store keeps the newest record of each. */
  private sessionsChanged(message: SessionsChangedMessage) {
    if (message.full) {
      this.threads.clear()
      this.gone.clear()
    }
    for (const info of message.sessions) this.keepRecord(info)
    for (const id of message.removed ?? []) {
      this.threads.delete(id)
      this.gone.add(id)
    }
    this.changed()
  }

  /** Keeps `info` if it is newer than what the store has. */
  private keepRecord(info: SessionInfo) {
    if (this.gone.has(info.session_id)) return
    const known = this.threads.get(info.session_id)
    if (known && (known.rev ?? 0) > (info.rev ?? 0)) return
    this.threads.set(info.session_id, info)
  }
}
