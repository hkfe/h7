// This window's IntentSurface (contract spec 5.6). The SDK's IntentHandler
// reads each intent once, from the attach stream and from command replies,
// and calls this. The rules are the TUI's (clients/tui/src/connection/intents.ts).
//
// A mount or thread may reach the replica after the intent that names it: it
// is waited for up to VIEW_WAIT_MS, then the window says so. No view is
// declined but one of a kind this window does not know.

import { type Action, type Ask, AskForm, askGroups, type AskResult, type CommandReply, DeclineReason, type Declined, DONE, type Done, type H7Client, IntentHandler, type IntentSurface, Outcome, problemOf, type Reply, Tone, type View, ViewKind } from "@h7/client"

import type { Level, UiPiece } from "../../model"
import { shownProblem } from "../problem"
import { type IntentLink, viewKey, type WindowNote, type WindowView } from "../intents"

/** How long an intent waits for the mount or thread it names. */
export const VIEW_WAIT_MS = 3_000

/** What the surface needs of the link. */
export interface IntentHost {
  /** The address of `plugin`'s mount `id`; none while the tree has none. */
  mountAddress(plugin: string, id: string): string | undefined
  hasThread(address: string): boolean
  /** What a plugin's log says. */
  readLog(plugin: string): Promise<string>
  /** An ask came to this window, with the ids its answers are sent as; `ended`: it is over here. */
  asked(prompt: string, asked: AskedHere, ended: () => void): void
  /** The server asks what of a folder's settings to take, at `prompt`; or that question is to go. */
  pack(prompt: string, does: "open" | "close"): void
  /** Words of the window's own channel; `thread`: whose chat they belong in. */
  say(piece: Extract<UiPiece, { kind: "notice" }>, thread?: string): void
}

/** A question for this window. */
export interface AskedHere {
  title: string
  answers: readonly { id: string; label: string; group?: string }[]
  /** The mount of the asking plugin that shows the highlighted answer. */
  preview?: { plugin: string; mount: string }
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

  readLog(plugin: string): Promise<string> {
    return this.host.readLog(plugin)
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
   * itself (Prompts.reply): so there is none for the SDK to send. Until the
   * question is over, the SDK knows it, and tells its preview what is
   * highlighted.
   */
  ask({ prompt, form, question, choices, preview }: Ask): Promise<AskResult> {
    const picks = askGroups(choices).flatMap(({ group, choices }) =>
      choices.map(({ id, label, detail }) => ({ id, label: detail ? `${label || id}: ${detail}` : label || id, ...(group === undefined ? {} : { group }) })),
    )
    const shows = preview?.plugin && preview.mount ? { preview: { plugin: preview.plugin, mount: preview.mount } } : {}
    const answers = form === AskForm.CONFIRM ? YES_NO : form === AskForm.TEXT ? [] : picks
    return new Promise((resolve) => this.host.asked(prompt, { title: question, answers, ...shows }, () => resolve({ cancelled: true })))
  }

  /** Answer `id` of the question at `prompt` is highlighted: its preview hears it. */
  highlight(prompt: string, id: string): void {
    void this.handler.highlight(prompt, id)
  }

  reply({ text, tone, next, problem, ...reply }: Reply): Done {
    const code = reply.code || problem?.code
    const words = code ? shownProblem(problemOf({ code, message: text, next: next ?? "", problem })) : { text: next ? `${text}\n${next}` : text }
    if (text !== "") this.host.say({ kind: "notice", ...words, level: levelOf(tone) }, this.answering)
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
      case ViewKind.PACK:
        // With a Prompt it is a question, as the server's others are.
        if (!view.prompt) return this.show(does, view, { kind: "pack" })
        this.host.pack(view.prompt, does)
        return DONE
      case ViewKind.LOG:
        return this.show(does, view, { kind: "log", plugin: view.pluginLog ?? "" })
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
