// This window's IntentSurface (contract spec 5.6). The SDK's IntentHandler
// reads each intent once, from the attach stream and from command replies,
// and calls this. The rules are the TUI's (clients/tui/src/connection/intents.ts).
//
// A mount or thread may reach the replica after the intent that names it: it
// is waited for up to VIEW_WAIT_MS, then the window says so. No view is
// declined but one of a kind this window does not know.

import { type Action, type Ask, AskForm, type AskResult, type CommandReply, DeclineReason, type Declined, DONE, type Done, type H7Client, IntentHandler, type IntentSurface, Outcome, type Reply, Tone, type View, ViewKind } from "@h7/client"

import type { Level, UiPiece } from "../../model"
import { type IntentLink, viewKey, type WindowNote, type WindowView } from "../intents"

/** How long an intent waits for the mount or thread it names. */
export const VIEW_WAIT_MS = 3_000

/** What the surface needs of the link. */
export interface IntentHost {
  /** The address of `plugin`'s mount `id`; none while the tree has none. */
  mountAddress(plugin: string, id: string): string | undefined
  hasThread(address: string): boolean
  /** Shows a plugin's log. */
  showLog(plugin: string): Promise<void>
  /** An ask came to this window, with the ids its answers are sent as. */
  asked(prompt: string, title: string, answers: readonly { id: string; label: string }[]): void
  /** Words of the window's own channel; `thread`: whose chat they belong in. */
  say(piece: Extract<UiPiece, { kind: "notice" }>, thread?: string): void
}

const LEVELS: Partial<Record<Tone, Level>> = { [Tone.WARN]: "warn", [Tone.ERROR]: "error" }
const levelOf = (tone: Tone): Level => LEVELS[tone] ?? "info"

const YES_NO = [
  { id: "yes", label: "Yes" },
  { id: "no", label: "No" },
]

/** Whether the server leaves the line to the thread's agent: it was no command after all. */
export const forAgent = (reply: CommandReply | undefined): boolean => reply?.outcome === Outcome.SEND_TO_AGENT

export class Intents implements IntentSurface, IntentLink {
  private readonly handler: IntentHandler
  /** The views intents opened, as they were named. */
  private readonly opened = new Map<string, View>()
  /** The opens that wait for their mount or thread, by its name. */
  private readonly waiting = new Map<string, { view: View; timer: ReturnType<typeof setTimeout> }>()
  private readonly viewFns = new Set<(does: "open" | "close", view: WindowView) => void>()
  private readonly noteFns = new Set<() => void>()
  /** The thread of the command whose reply is read now. */
  private answering: string | undefined

  constructor(
    client: H7Client,
    private readonly host: IntentHost,
    private readonly waitMs = VIEW_WAIT_MS,
  ) {
    this.handler = new IntentHandler(client, this, { name: "the app" })
    this.handler.toasts.changed.connect(() => {
      for (const fn of this.noteFns) fn()
    })
  }

  /** Does what the reply of a command run in `thread` says. */
  handle(reply: CommandReply, thread: string | undefined): void {
    this.answering = thread
    try {
      this.handler.handle(reply)
    } finally {
      this.answering = undefined
    }
  }

  /** Has its plugin run `action`, about `thread`, and does what it answers. */
  async press(action: Action, thread: string | undefined): Promise<void> {
    await this.handler.pressAction(action, thread)
  }

  /** The tree changed: a view that waited may be there. */
  changed(): void {
    for (const [name, { view, timer }] of [...this.waiting]) {
      const found = this.find(view)
      if (!found) continue
      clearTimeout(timer)
      this.waiting.delete(name)
      this.show("open", view, found)
    }
  }

  dispose(): void {
    for (const { timer } of this.waiting.values()) clearTimeout(timer)
    this.waiting.clear()
    this.handler.dispose()
  }

  // The page's side.

  onView(handler: (does: "open" | "close", view: WindowView) => void): void {
    this.viewFns.add(handler)
  }

  closed(view: WindowView): void {
    const named = this.opened.get(viewKey(view))
    if (!named) return
    this.opened.delete(viewKey(view))
    this.handler.closed(named)
  }

  notes(): readonly WindowNote[] {
    return this.handler.toasts.current().map(({ id, text, tone }) => ({ id, text, level: levelOf(tone) }))
  }

  onNotes(handler: () => void): void {
    this.noteFns.add(handler)
  }

  dismiss(id: number): void {
    this.handler.toasts.dismiss(id)
  }

  // The SDK's side.

  open(view: View): Done | Declined {
    return this.view("open", view)
  }

  /** A view that is open comes to the front, one that is not opens: as `open` does. */
  focus(view: View): Done | Declined {
    return this.view("open", view)
  }

  close(view: View): Done | Declined {
    return this.view("close", view)
  }

  /**
   * The question is a card like the server's others, which sends its answer
   * itself (Prompts.reply): so there is none for the SDK to send.
   */
  async ask({ prompt, form, question, choices }: Ask): Promise<AskResult> {
    const picks = choices.map(({ id, label, detail }) => ({ id, label: detail ? `${label || id}: ${detail}` : label || id }))
    this.host.asked(prompt, question, form === AskForm.CONFIRM ? YES_NO : form === AskForm.TEXT ? [] : picks)
    return { cancelled: true }
  }

  reply({ text, tone, code, next }: Reply): Done {
    const head = code ? `${text} [${code}]` : text
    if (text !== "") this.host.say({ kind: "notice", text: next ? `${head}\n${next}` : head, level: levelOf(tone) }, this.answering)
    return DONE
  }

  /** The SDK's queue has it, and says when it changes. */
  notify(): Done {
    return DONE
  }

  private view(does: "open" | "close", view: View): Done | Declined {
    switch (view.kind) {
      case ViewKind.MOUNT:
      case ViewKind.THREAD: {
        const found = this.find(view)
        // An open that still waits for it is over either way.
        this.unwait(nameOf(view))
        if (found) this.show(does, view, found)
        else if (does === "open") this.wait(view)
        return DONE
      }
      case ViewKind.PICKER:
        return this.show(does, view, { kind: "picker", option: view.option ?? "" })
      case ViewKind.SETTINGS:
        return this.show(does, view, { kind: "settings" })
      case ViewKind.PLUGINS:
        return this.show(does, view, { kind: "plugins" })
      case ViewKind.HELP:
        return this.show(does, view, { kind: "help" })
      case ViewKind.LOG: {
        // It is words in the chat: nothing to close.
        const plugin = view.pluginLog ?? ""
        if (does === "open") void this.host.showLog(plugin).catch((e: Error) => this.warn(`Could not read ${plugin}'s log: ${e.message}`))
        return DONE
      }
      default:
        return { declined: DeclineReason.TOO_OLD, detail: `it does not know view kind ${view.kind}` }
    }
  }

  private find(view: View): WindowView | undefined {
    if (view.kind === ViewKind.MOUNT) {
      const address = this.host.mountAddress(view.plugin ?? "", view.mount ?? "")
      return address === undefined ? undefined : { kind: "mount", address }
    }
    const thread = view.thread ?? ""
    return thread !== "" && this.host.hasThread(thread) ? { kind: "thread", thread } : undefined
  }

  private wait(view: View): void {
    const name = nameOf(view)
    const timer = setTimeout(() => {
      this.waiting.delete(name)
      this.warn(`Could not open ${name}: it is not there`)
    }, this.waitMs)
    this.waiting.set(name, { view, timer })
  }

  private unwait(name: string): void {
    clearTimeout(this.waiting.get(name)?.timer)
    this.waiting.delete(name)
  }

  private show(does: "open" | "close", named: View, view: WindowView): Done {
    if (does === "open") this.opened.set(viewKey(view), named)
    else this.opened.delete(viewKey(view))
    for (const fn of this.viewFns) fn(does, view)
    return DONE
  }

  private warn(text: string): void {
    this.host.say({ kind: "notice", text, level: "warn" })
  }
}

/** A mount or thread in words, one for each. */
const nameOf = (view: View): string => (view.kind === ViewKind.MOUNT ? `${view.mount ?? ""} of the plugin ${view.plugin ?? ""}` : `the thread ${view.thread ?? ""}`)
