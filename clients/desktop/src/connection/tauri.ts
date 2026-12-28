// The app's transport: the Rust core opens the pipe or socket, says hello
// and checks the server's proof; messages come back on a channel.

import { Channel, invoke } from "@tauri-apps/api/core"

import type { ServerMessage } from "../protocol"
import { OpenError, type OpenErrorKind } from "./client"
import type { HelloOk, OpenTransport } from "./transport"

/**
 * What the channel carries. `caught_up` asks to be told once everything
 * before it was taken: the core reads no more from the server until then.
 * `closed` comes once, last.
 */
type FromCore = { type: "message"; message: ServerMessage } | { type: "caught_up" } | { type: "closed"; error?: string }

const KINDS: ReadonlySet<unknown> = new Set<OpenErrorKind>(["nothing_listens", "protocol_mismatch", "not_ours", "denied", "failed"])

/** What a command failed with, in words: its own `message`, or Tauri's text. */
function said(error: unknown): string {
  const message = (error as { message?: unknown } | null | undefined)?.message
  return typeof message === "string" ? message : String(error)
}

/** Why `link_open` refused; a failure of Tauri's own is `failed`. */
export function openError(error: unknown): OpenError {
  const kind = (error as { kind?: unknown } | null | undefined)?.kind
  return new OpenError(KINDS.has(kind) ? (kind as OpenErrorKind) : "failed", said(error))
}

/** Reaches h7-server through the Rust core; `start`: starts it when none listens, and `lacking` hears which programs that server will not find. */
export function tauriTransport(start: boolean, lacking: (programs: string[]) => void = () => {}): OpenTransport {
  return async (declared, handlers) => {
    /** What came before the caller has gone on; undefined once it has. */
    let held: FromCore[] | undefined = []
    let over = false
    let caughtUp = () => {}
    const take = (piece: FromCore) => {
      if (over) return
      if (held) return void held.push(piece)
      if (piece.type === "message") return handlers.message(piece.message)
      if (piece.type === "caught_up") return caughtUp()
      over = true
      // Null too: Rust's None, if it is written out.
      handlers.closed(piece.error == null ? undefined : new Error(piece.error))
    }
    const onMessage = new Channel<FromCore>(take)
    let opened: { link: number; hello: HelloOk; lacks?: string[] }
    try {
      opened = await invoke("link_open", { start, declared, onMessage })
    } catch (error) {
      over = true
      throw openError(error)
    }
    const { link, hello, lacks } = opened
    if (lacks) lacking(lacks)
    // Unanswered, the link would stay silent for good: one that cannot answer ends.
    caughtUp = () => void invoke("link_caught_up", { link }).catch(fail)
    // Closing a link that is gone already is not news.
    const drop = () => void invoke("link_close", { link }).catch(() => undefined)
    const fail = (error: unknown) => {
      if (over) return
      drop()
      take({ type: "closed", error: said(error) })
    }
    /** What waits for the line before it: each goes in a call of its own, and a large one may arrive after a small one made later. */
    const waiting: string[] = []
    let sending = false
    const next = () => {
      const line = over ? undefined : waiting.shift()
      sending = line !== undefined
      if (sending) invoke("link_send", { link, line }).then(next, fail)
    }
    // A task of its own: every `await` on this promise has gone on by then.
    setTimeout(() => {
      const early = held ?? []
      held = undefined
      early.forEach(take)
    })
    return {
      hello,
      send(line) {
        if (over) return
        waiting.push(line)
        if (!sending) next()
      },
      close() {
        if (over) return
        over = true
        drop()
      },
    }
  }
}
