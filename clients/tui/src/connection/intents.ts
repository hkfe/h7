// Intents in the TUI (contract spec 5.6): the window's IntentSurface.
// @h7/client reads each intent once (from the attach stream and from
// command and key replies) and calls this; it turns each into a UI piece
// the App draws: `view` opens, focuses or closes a view, `pick` asks,
// `reply` is a line under the input. Notes are the SDK's ToastQueue,
// which SdkServer sends whole as a `notes` piece.
//
// A pick carries what intents 1.1.0 adds: each choice's group and
// keywords, multi (ticks, answered as a list of ids), a text's pattern
// (the App checks it before it answers) and the preview mount, which
// hears the highlighted id through the SDK. A paged ask (one with a
// source) is paged from its plugin first, up to PAGED_ROWS choices, and
// then shows as a pick that filters what came; its title says when more
// were left.
//
// A pick or multi a picker provider draws (plugin API v3 9.3) carries the
// provider's mount: the App draws it in place of its own rows, and still
// moves, filters and answers over the ask's own choices. When the
// provider fails later, a `pick_native` piece puts the rows back.
//
// A mount or thread an intent names may reach the replica after the intent
// (the plugin wrote the mount, then replied): it waits for it up to
// VIEW_WAIT_MS, then says so in this window. The TUI declines nothing
// (spec 5.6): a picker it cannot open now (no such option in the catalog,
// or no chat open for it) is done, with a line in this window saying why.

import { create } from "@bufbuild/protobuf"
import {
  type Ask,
  type AskChoice,
  AskForm,
  askGroups,
  type AskPages,
  type AskResult,
  DeclineReason,
  type Declined,
  DONE,
  type Done,
  type IntentSurface,
  loadAskPages,
  type Note,
  problemOf,
  type ProblemWarnings,
  type ProvidedPicker,
  type Reply,
  Tone,
  type View,
  ViewKind,
} from "@h7/client"

import { ReplySchema } from "@h7/client/pb/h7/svc/intents_pb"

import type { IntentOp, IntentView, PickOption, Tone as TuiTone } from "../model"
import type { UiMessage } from "./port"
import { shownProblem } from "./problem"

/** How long an intent waits for the mount or thread it names to reach the replica. */
export const VIEW_WAIT_MS = 3_000

/** The most choices of a paged ask the TUI lists; the person filters them. */
export const PAGED_ROWS = 1_000

/** What the surface needs of the window's link to the server. */
export interface IntentWindow {
  /** The address of `plugin`'s mount `id`; undefined while the replica has none. */
  mountAddress(plugin: string, id: string): string | undefined
  /** True when the replica has the thread. */
  hasThread(address: string): boolean
  /** Why a picker over catalog option `option` cannot open here now; undefined when it can. */
  pickerProblem(option: string): string | undefined
  /** A plugin's log lines, oldest first. */
  pluginLog(plugin: string): Promise<string[]>
  /** An ask for the prompt at `prompt` came to this window: it pops up here, not as a card in its chat. */
  asked(prompt: string): void
  /** A pack view (plugin API v3 spec 11.3) for the Prompt at `prompt`: shown here, or taken away on close. */
  pack(prompt: string, op: IntentOp): void
  ui(message: UiMessage): void
}

export interface TuiIntentsOptions {
  waitMs?: number
  setTimer?: (fn: () => void, ms: number) => { cancel(): void }
  /** Where a reply's code this client does not know is reported, once per code (error codes spec 10.3). */
  warnings?: ProblemWarnings
}

const realTimer = (fn: () => void, ms: number) => {
  const t = setTimeout(fn, ms)
  return { cancel: () => clearTimeout(t) }
}

/** The one key a view has in this window: `mount:<address>`, `picker:model`, `settings`. */
export function viewKey(view: IntentView): string {
  switch (view.kind) {
    case "mount":
      return `mount:${view.address}`
    case "thread":
      return `thread:${view.thread}`
    case "picker":
      return `picker:${view.option}`
    case "log":
      return `log:${view.plugin}`
    default:
      return view.kind
  }
}

export function toneOf(tone: Tone): TuiTone {
  switch (tone) {
    case Tone.OK:
      return "ok"
    case Tone.WARN:
      return "warn"
    case Tone.ERROR:
      return "error"
    default:
      return "normal"
  }
}

/** A reply as one line: the text, its code, then what to do next. */
export function replyText(reply: Reply): string {
  const code = reply.code ? ` [${reply.code}]` : ""
  return `${reply.text}${code}${reply.next ? `\n${reply.next}` : ""}`
}

const declined = (reason: DeclineReason, detail: string): Declined => ({ declined: reason, detail })

/** A view waiting for its mount or thread to reach the replica. */
interface Waiting {
  op: IntentOp
  view: View
  timer: { cancel(): void }
  /** An intent asked for it (not this window). */
  told: boolean
}

/** An ask shown as a pick: the answers its rows stand for, and who waits on it. */
interface Asking {
  ids: string[]
  resolve: (r: AskResult) => void
}

export class TuiIntents implements IntentSurface {
  /** Views intents opened, by key: closing one by hand tells the server (`closed`). */
  private readonly opened = new Map<string, View>()
  private readonly waiting = new Map<string, Waiting>()
  private readonly asks = new Map<string, Asking>()
  private n = 0
  private readonly waitMs: number
  private readonly setTimer: NonNullable<TuiIntentsOptions["setTimer"]>
  private readonly warnings: ProblemWarnings | undefined

  constructor(
    private readonly window: IntentWindow,
    opts: TuiIntentsOptions = {},
  ) {
    this.waitMs = opts.waitMs ?? VIEW_WAIT_MS
    this.setTimer = opts.setTimer ?? realTimer
    this.warnings = opts.warnings
  }

  open(view: View): Done | Declined {
    return this.view("open", view)
  }

  /**
   * Opens a view this window chose itself (a problem's key hint). No plugin
   * opened it, so closing it by hand tells the server nothing.
   */
  openOwn(view: View): Done | Declined {
    return this.view("open", view, false)
  }

  focus(view: View): Done | Declined {
    return this.view("focus", view)
  }

  close(view: View): Done | Declined {
    return this.view("close", view)
  }

  ask(ask: Ask, pages?: AskPages, picker?: ProvidedPicker): Promise<AskResult> {
    if (!ask.source || !pages) return this.show(ask, ask.choices, picker)
    return loadAskPages(pages, "", PAGED_ROWS).then(
      (page) => {
        // A paged ask that gave nothing has nothing to pick.
        if (page.choices.length === 0) return this.failed(ask, "it has no choices")
        // The provider draws the rows this window lists, and no others.
        picker?.listed(page.choices, page.more)
        // The TUI does not page again as the person types: it says the list is cut.
        return this.show(page.more ? { ...ask, question: `${ask.question} (only the first ${PAGED_ROWS.toLocaleString("en")} are listed)` } : ask, page.choices, picker)
      },
      (error: unknown) => this.failed(ask, error instanceof Error ? error.message : String(error)),
    )
  }

  /** A paged ask whose choices did not come: a line says why, and it stays unanswered here. */
  private failed(ask: Ask, why: string): AskResult {
    this.reply(create(ReplySchema, { text: `could not list the choices of "${ask.question}": ${why}`, tone: Tone.WARN }))
    return { cancelled: true }
  }

  private show(ask: Ask, listed: readonly AskChoice[], picker?: ProvidedPicker): Promise<AskResult> {
    const confirm = ask.form === AskForm.CONFIRM
    // A group's choices together, each group where its first choice is.
    const choices = confirm ? [{ id: "yes", label: "Yes", detail: undefined }, { id: "no", label: "No", detail: undefined }] : askGroups(listed).flatMap((g) => g.choices)
    const text = !confirm && choices.length === 0
    const options: PickOption[] = choices.map((c) => ({
      label: c.label,
      ...(c.detail ? { description: c.detail } : {}),
      ...(c.id === ask.default ? { current: true } : {}),
      ...("group" in c && c.group ? { group: c.group } : {}),
      ...("keywords" in c && c.keywords.length > 0 ? { keywords: [...c.keywords] } : {}),
    }))
    const preview = ask.preview?.plugin && ask.preview.mount ? { plugin: ask.preview.plugin, mount: ask.preview.mount } : undefined
    const provider = picker && !confirm && !text ? { plugin: picker.plugin, mount: picker.mount } : undefined
    // The provider failed: this window's own rows from now on.
    picker?.fellBack.connect(() => {
      if (this.asks.has(ask.prompt)) this.window.ui({ type: "ui", ui_id: ask.prompt, piece: { kind: "pick_native", ui_id: ask.prompt } })
    })
    return new Promise((resolve) => {
      // Asked again with the same prompt: the older ask is cancelled, the newer one shows.
      this.asks.get(ask.prompt)?.resolve({ cancelled: true })
      this.asks.set(ask.prompt, { ids: choices.map((c) => c.id), resolve })
      this.window.asked(ask.prompt)
      this.window.ui({
        type: "ui",
        ui_id: ask.prompt,
        piece: {
          kind: "pick",
          title: ask.question,
          options,
          ...(text ? { text: true } : {}),
          ...(ask.placeholder ? { placeholder: ask.placeholder } : {}),
          ...(text && ask.default ? { answer: ask.default } : {}),
          ...(ask.form === AskForm.MULTI ? { multi: true } : {}),
          ...(text && ask.pattern ? { pattern: ask.pattern } : {}),
          ...(preview && !text ? { preview } : {}),
          ...(provider ? { provider } : {}),
        },
      })
    })
  }

  reply(reply: Reply): Done {
    const code = reply.code || reply.problem?.code || ""
    // A coded reply is drawn through present() (error codes spec 10.1): its words, details and key hints.
    const shown = code ? shownProblem(problemOf({ code, message: reply.text, next: reply.next ?? "", problem: reply.problem }, this.warnings)) : undefined
    const piece = shown ? { kind: "reply" as const, text: shown.text, tone: toneOf(reply.tone), problem: shown.problem } : { kind: "reply" as const, text: replyText(reply), tone: toneOf(reply.tone) }
    this.window.ui({ type: "ui", ui_id: `h7:reply:${++this.n}`, piece })
    return DONE
  }

  /** The SDK queued the note; SdkServer sends the whole queue on each change. */
  notify(_note: Note): Done {
    return DONE
  }

  /**
   * True when `uiId` is an ask's pick: `value` is the row chosen, `text`
   * what was typed, `values` the rows a multi ticked; none is no answer.
   */
  answered(uiId: string, value: number | null, text?: string, values?: readonly number[]): boolean {
    const asking = this.asks.get(uiId)
    if (!asking) return false
    this.asks.delete(uiId)
    if (values !== undefined) {
      asking.resolve({ answers: values.flatMap((i) => asking.ids[i] ?? []) })
      return true
    }
    const answer = text !== undefined ? text : value === null ? undefined : asking.ids[value]
    asking.resolve(answer === undefined ? { cancelled: true } : { answer })
    return true
  }

  /** The id of row `value` of the ask shown as `uiId`; undefined when it is no ask or has no such row. */
  choiceId(uiId: string, value: number): string | undefined {
    return this.asks.get(uiId)?.ids[value]
  }

  /** True when `address` is an ask's prompt. */
  asking(address: string): boolean {
    return this.asks.has(address)
  }

  /** An ask's prompt closed (answered in any window, timed out, removed): its pick goes from this window. */
  promptGone(address: string): void {
    const asking = this.asks.get(address)
    if (!asking) return
    this.asks.delete(address)
    asking.resolve({ cancelled: true })
    this.window.ui({ type: "ui", ui_id: address, piece: { kind: "answered", ui_id: address } })
  }

  /**
   * The person closed the view with `key` (esc, ctrl+c): the View an intent
   * opened, for `IntentHandler.closed`; undefined when no intent opened it.
   */
  closedByHand(key: string): View | undefined {
    const view = this.opened.get(key)
    this.opened.delete(key)
    return view
  }

  /** The replica changed: a view waiting for its mount or thread opens once it is there. */
  changed(): void {
    for (const [key, w] of [...this.waiting]) {
      const found = this.find(w.view)
      if (!found) continue
      w.timer.cancel()
      this.waiting.delete(key)
      this.send(w.op, w.view, found, w.told)
    }
  }

  /** Stops the waits; asks still shown are left unanswered. */
  dispose(): void {
    for (const w of this.waiting.values()) w.timer.cancel()
    this.waiting.clear()
    for (const a of this.asks.values()) a.resolve({ cancelled: true })
    this.asks.clear()
  }

  /** `told`: an intent asked for it, so closing it by hand tells the server. */
  private view(op: IntentOp, view: View, told = true): Done | Declined {
    switch (view.kind) {
      case ViewKind.MOUNT:
      case ViewKind.THREAD: {
        const found = this.find(view)
        if (found) {
          this.send(op, view, found, told)
          return DONE
        }
        // Not there: opening it waits for it; closing it is done, and an open still waiting for it stops.
        if (op === "close") this.unwait(view)
        else this.wait(op, view, told)
        return DONE
      }
      case ViewKind.PICKER: {
        const option = view.option ?? ""
        if (op !== "close") {
          const problem = this.window.pickerProblem(option)
          if (problem !== undefined) {
            this.say(`cannot ${op} the picker for ${option}: ${problem}`, Tone.WARN)
            return DONE
          }
        }
        this.send(op, view, { kind: "picker", option }, told)
        return DONE
      }
      case ViewKind.SETTINGS:
        this.send(op, view, { kind: "settings" }, told)
        return DONE
      case ViewKind.PLUGINS:
        this.send(op, view, { kind: "plugins" }, told)
        return DONE
      case ViewKind.HELP:
        this.send(op, view, { kind: "help" }, told)
        return DONE
      case ViewKind.PACK:
        // A pack with a Prompt (folder settings, spec 11.3) is listed and
        // answered here; without one the window shows what a pack holds.
        if (view.prompt) this.window.pack(view.prompt, op)
        else this.send(op, view, { kind: "pack" }, told)
        return DONE
      case ViewKind.LOG: {
        const plugin = view.pluginLog ?? ""
        if (op === "close") {
          this.send(op, view, { kind: "log", plugin, lines: [] }, told)
          return DONE
        }
        this.window.pluginLog(plugin).then(
          (lines) => this.send(op, view, { kind: "log", plugin, lines }, told),
          (e: unknown) => this.say(`cannot read ${plugin}'s log: ${e instanceof Error ? e.message : String(e)}`, Tone.ERROR),
        )
        return DONE
      }
      default:
        return declined(DeclineReason.TOO_OLD, `this client does not know view kind ${view.kind}`)
    }
  }

  /** The mount or thread `view` names, as this window finds it; undefined while the replica has none. */
  private find(view: View): IntentView | undefined {
    if (view.kind === ViewKind.MOUNT) {
      const address = this.window.mountAddress(view.plugin ?? "", view.mount ?? "")
      return address === undefined ? undefined : { kind: "mount", address }
    }
    const thread = view.thread ?? ""
    return thread !== "" && this.window.hasThread(thread) ? { kind: "thread", thread } : undefined
  }

  /** The key of a wait for the mount or thread `view` names. */
  private waitKey(view: View): string {
    return view.kind === ViewKind.MOUNT ? `mount:${view.plugin ?? ""}/${view.mount ?? ""}` : `thread:${view.thread ?? ""}`
  }

  /** A close for a mount or thread not there yet: an open waiting for it stops. */
  private unwait(view: View): void {
    const key = this.waitKey(view)
    this.waiting.get(key)?.timer.cancel()
    this.waiting.delete(key)
  }

  private wait(op: IntentOp, view: View, told: boolean): void {
    const key = this.waitKey(view)
    this.waiting.get(key)?.timer.cancel()
    const timer = this.setTimer(() => {
      if (this.waiting.get(key)?.timer !== timer) return
      this.waiting.delete(key)
      const what = view.kind === ViewKind.MOUNT ? `${view.plugin ?? ""}'s ${view.mount ?? ""}` : `thread ${view.thread ?? ""}`
      this.say(`cannot ${op} ${what}: it is not there`, Tone.WARN)
    }, this.waitMs)
    this.waiting.set(key, { op, view, timer, told })
  }

  /** A line of this window's own under the input. */
  private say(text: string, tone: Tone): void {
    this.reply(create(ReplySchema, { text, tone }))
  }

  private send(op: IntentOp, view: View, found: IntentView, told: boolean): void {
    const key = viewKey(found)
    if (op === "close") this.opened.delete(key)
    else if (told) this.opened.set(key, view)
    this.window.ui({ type: "ui", ui_id: `h7:intent:${++this.n}`, piece: { kind: "view", op, key, view: found } })
  }
}
