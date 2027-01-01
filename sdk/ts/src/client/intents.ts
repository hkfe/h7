// Intents (contract spec 5.6): one-shot requests from the server or a plugin
// to this window. The SDK reads them from the attach stream and from command
// and key replies, acts on each id once, and calls the client's
// IntentSurface. A view the client cannot show is declined: the SDK tells the
// server, raises a warning and shows a one-line reply in this window. Notes
// go to a ToastQueue the client draws; the SDK expires them on its own clock.
//
// Asks (intents 1.1.0, plugin API v3 9.1): a multi answer is a JSON list of
// ids, choices may sit under a group heading and be found by keywords, a
// text answer must match the ask's pattern, and a preview mount of the
// asking plugin hears the highlighted id. The SDK checks each answer before
// it sends it; the server checks it again. A paged ask (one with a source)
// lists no choices: the window pages them from the plugin with
// plugin.ask_page, and its answer is checked against the pages it got.
//
// The replaceable picker (plugin API v3 9.3, model/picker.ts): when the
// setting ui/picker names a plugin, a pick or multi a plugin sent is drawn
// by that plugin's picker mount, fed through plugin.ui_event. It only
// draws; the window answers, and the SDK checks each id as for any ask.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { type Clock, realClock, type Timer } from "../clock.js"
import { H7Error } from "../errors.js"
import { CODES, Codes } from "../gen/errors.js"
import { Action as RunAction, type RunReply } from "../gen/pb/h7/svc/commands_pb.js"
import {
  type Ask,
  type AskChoice,
  AskForm,
  type CommandReply,
  CommandReplySchema,
  ClosedRemoteSchema,
  DeclineReason,
  DeclineReasonSchema,
  DeclineRemoteSchema,
  type Intent,
  IntentKind,
  IntentKindSchema,
  IntentSchema,
  type Note,
  Outcome,
  type Reply,
  ReplySchema,
  Tone,
  type View,
  ViewKind,
} from "../gen/pb/h7/svc/intents_pb.js"
import {
  AskPageReplySchema,
  AskPageRequestSchema,
  KeyReplySchema,
  KeyRequestSchema,
  UiEventReplySchema,
  UiEventRequestSchema,
} from "../gen/pb/h7/svc/plugin_pb.js"
import { PICKER_MOUNT, type PickerFault, ProvidedPicker, providerDraws } from "../model/picker.js"
import { Signal } from "../signal.js"
import type { H7Client } from "./client.js"
import type { ClientWarning, Warnings } from "./warnings.js"

/** The surface did what the intent asked. */
export interface Done {
  readonly done: true
}

export const DONE: Done = Object.freeze({ done: true })

/** The window cannot do it. Only physical limits; a client never declines by choice (spec 5.6). */
export interface Declined {
  readonly declined: DeclineReason
  /** A few words for the person and the plugin log, such as "the terminal is 40 columns wide". */
  readonly detail: string
}

/**
 * What the person did with an ask: an answer, the ids ticked in a multi, or
 * they closed it without one (the prompt stays open for other windows).
 */
export type AskResult = { readonly answer: string } | { readonly answers: readonly string[] } | { readonly cancelled: true }

/** The choices of an ask under one group heading, in the ask's order. */
export interface AskGroup {
  /** The heading; undefined for choices with no group. */
  readonly group?: string
  readonly choices: readonly AskChoice[]
}

/**
 * An ask's choices by group, each group where its first choice is. Choices
 * with no group form a group with no heading, and it comes first, so none
 * of them reads as a member of the group above it. A list with no group at
 * all is one such group.
 */
export function askGroups(choices: readonly AskChoice[]): AskGroup[] {
  const groups: { group?: string; choices: AskChoice[] }[] = []
  for (const c of choices) {
    const name = c.group || undefined
    let g = groups.find((x) => x.group === name)
    if (!g) groups.push((g = name === undefined ? { choices: [] } : { group: name, choices: [] }))
    g.choices.push(c)
  }
  const none = groups.findIndex((g) => g.group === undefined)
  if (none > 0) groups.unshift(...groups.splice(none, 1))
  return groups
}

/** True when what was typed finds `choice`: in its label, id, detail or keywords, any case. */
export function askChoiceMatches(choice: AskChoice, typed: string): boolean {
  const t = typed.toLowerCase()
  if (t === "") return true
  return [choice.label, choice.id, choice.detail ?? "", ...choice.keywords].some((w) => w.toLowerCase().includes(t))
}

/** A multi answer as it goes on the wire: a JSON list of ids. */
export function multiAnswer(ids: readonly string[]): string {
  return JSON.stringify(ids)
}

/**
 * Why `text` is not an answer to a text ask with a pattern, as the server
 * would say it; undefined when it matches as a whole, or the ask has no
 * pattern. A pattern this client cannot read is left to the server.
 */
export function patternProblem(ask: Pick<Ask, "pattern">, text: string): string | undefined {
  if (ask.pattern === undefined || ask.pattern === "") return undefined
  let re: RegExp
  try {
    re = new RegExp(`^(?:${ask.pattern})$`, "u")
  } catch {
    return undefined
  }
  return re.test(text) ? undefined : `the answer does not match the pattern ${ask.pattern}`
}

/**
 * Why `result` is not an answer to `ask`: a pick's or a multi's id that is
 * not one of its choices, a multi answered with one id, or a text that does
 * not match the pattern. Undefined when it is fine to send. A paged ask's
 * choices are the ids of the pages the window got (`paged`).
 */
export function askProblem(ask: Ask, result: AskResult, paged?: ReadonlySet<string>): string | undefined {
  if ("cancelled" in result) return undefined
  const ids = ask.source ? (paged ?? new Set<string>()) : new Set(ask.choices.map((c) => c.id))
  if ("answers" in result) {
    if (ask.form !== AskForm.MULTI) return "only a multi is answered with a list"
    const bad = result.answers.find((id) => !ids.has(id))
    return bad === undefined ? undefined : `${JSON.stringify(bad)} is not one of the ask's choices`
  }
  if (ask.form === AskForm.MULTI) return "a multi is answered with a list"
  if (ask.form === AskForm.PICK && (ids.size > 0 || ask.source) && !ids.has(result.answer)) return `${JSON.stringify(result.answer)} is not one of the ask's choices`
  return patternProblem(ask, result.answer)
}

/**
 * What a preview mount hears when the highlight moves: a select at its root
 * with the choice's id. Provisional: a mount takes a select only at a node
 * with a select handler, so a preview whose root is not one does not hear
 * it yet. The event shape waits on an owner decision (an `ask_highlight`
 * kind, or a Luau preview callback given the id).
 */
export const PREVIEW_EVENT = { path: "", kind: "select" } as const

/** One page of a paged ask's choices: at most ASK_PAGE_MAX, and whether a next page has more. */
export interface AskPage {
  readonly choices: readonly AskChoice[]
  readonly more: boolean
}

/** Pages a paged ask's choices from the asking plugin. Page 0 is the first. */
export interface AskPages {
  page(query: string, page: number): Promise<AskPage>
}

/** The most choices one page holds, and an ask lists inline. */
export const ASK_PAGE_MAX = 200

/**
 * Pages `pages` for `query` from the first page until one says there is no
 * more, or `max` choices came: the choices in order, and whether more were
 * left. For a client that lists a paged ask whole.
 */
export async function loadAskPages(pages: AskPages, query: string, max: number): Promise<AskPage> {
  const choices: AskChoice[] = []
  for (let n = 0; ; n++) {
    const page = await pages.page(query, n)
    choices.push(...page.choices)
    if (!page.more || page.choices.length === 0) return { choices, more: false }
    if (choices.length >= max) return { choices: choices.slice(0, max), more: true }
  }
}

/** What a client implements to honour intents. Every client does every ViewKind (spec 10). */
export interface IntentSurface {
  /** Show a view and move focus to it. Opening an open view brings it forward. */
  open(view: View): Done | Declined
  /** Bring an open view forward; a view that is not open is opened. */
  focus(view: View): Done | Declined
  /** Close a view. Closing a closed view is done, not an error. */
  close(view: View): Done | Declined
  /**
   * Ask the person; the SDK answers the prompt with the result. A paged ask
   * (its `source` set) has no choices: `pages` gives them, a page at a time.
   * With `picker`, the provider's picker mount draws the choices in place
   * of the window's own rows (it drew once already): the window still
   * moves and confirms, and tells it what is typed and highlighted
   * (IntentHandler.query and highlight). For a paged ask, the window
   * hands it the choices it listed (`picker.listed`), so both show the
   * same rows. When `picker.fellBack` fires, the window draws its own rows
   * from then on.
   */
  ask(ask: Ask, pages?: AskPages, picker?: ProvidedPicker): Promise<AskResult> | Declined
  /** Text for whoever ran a command or pressed a key, in this window. */
  reply(reply: Reply): Done
  /** A note was queued (see IntentHandler.toasts); the client draws the queue. */
  notify(note: Note): Done
}

const isDeclined = (r: unknown): r is Declined => typeof r === "object" && r !== null && "declined" in r

const KNOWN_KINDS: ReadonlySet<number> = new Set([IntentKind.OPEN, IntentKind.FOCUS, IntentKind.CLOSE, IntentKind.ASK, IntentKind.REPLY, IntentKind.NOTIFY])

/** The schema's name of an enum value (`open`, `no_room`), or its number for one this client does not know. */
function enumName(schema: typeof IntentKindSchema | typeof DeclineReasonSchema, n: number): string {
  return schema.values.find((e) => e.number === n)?.localName.toLowerCase() ?? String(n)
}

/** The schema's message, filled. */
function errorText(code: keyof typeof CODES, fields: Record<string, string>): string {
  return CODES[code].message.replace(/\{(\w+)\}/g, (all, k: string) => fields[k] ?? all)
}

/**
 * The reply of `commands.run`. A server before commands 1.4 sends no
 * `reply`: it reads as `handled`, built from `text` and `action` (spec 5.2).
 * `/quit` has no intent; the client still reads `action` for it.
 */
export function commandReplyOf(run: RunReply): CommandReply {
  if (run.reply) return run.reply
  const intents: Intent[] = []
  if (run.action === RunAction.HELP) {
    intents.push(create(IntentSchema, { kind: IntentKind.OPEN, from: "server", view: { kind: ViewKind.HELP } }))
  } else if (run.text !== "") {
    intents.push(create(IntentSchema, { kind: IntentKind.REPLY, from: "server", reply: { text: run.text, tone: Tone.NORMAL } }))
  }
  return create(CommandReplySchema, { outcome: Outcome.HANDLED, intents })
}

/** One note in the queue. */
export interface Toast {
  /** The queue's own id, for dismiss. */
  readonly id: number
  readonly text: string
  readonly tone: Tone
  readonly group?: string
  /** When it came, on the queue's clock: toasts and toast mounts show in this order (see Presentation). */
  readonly since: number
  /** When it goes, on the queue's clock. */
  readonly expiresAt: number
}

/** A ttl of 0 means this (spec 5.2). */
export const NOTE_TTL_MS = 5_000
/** No note lasts longer. */
export const NOTE_MAX_TTL_MS = 60_000
/** At most this many notes show; a fifth drops the oldest. */
export const NOTE_CAP = 4

/**
 * Short notes that go away by themselves (spec 5.8). Expiry comes from the
 * note's `ttl_ms` on the SDK clock. A note of a group replaces the older one
 * of that group. At most NOTE_CAP show, oldest first.
 */
export class ToastQueue {
  /** Fires with the whole queue after each change. */
  readonly changed = new Signal<readonly Toast[]>()
  private items: { toast: Toast; timer: Timer }[] = []
  private nextId = 1

  constructor(private readonly clock: Clock = realClock) {}

  push(note: Note): Toast {
    const ttl = note.ttlMs === 0 ? NOTE_TTL_MS : Math.min(note.ttlMs, NOTE_MAX_TTL_MS)
    const now = this.clock.now()
    const toast: Toast = {
      id: this.nextId++,
      text: note.text,
      tone: note.tone,
      ...(note.group ? { group: note.group } : {}),
      since: now,
      expiresAt: now + ttl,
    }
    if (toast.group !== undefined) this.drop((t) => t.group === toast.group)
    const timer = this.clock.setTimer(() => this.dismiss(toast.id), ttl)
    this.items.push({ toast, timer })
    if (this.items.length > NOTE_CAP) this.drop((_, i) => i < this.items.length - NOTE_CAP)
    this.changed.fire(this.current())
    return toast
  }

  /** The notes to draw now, oldest first. */
  current(): readonly Toast[] {
    return this.items.map((i) => i.toast)
  }

  /** The person closed one before it expired. */
  dismiss(id: number): void {
    if (this.drop((t) => t.id === id)) this.changed.fire(this.current())
  }

  /** Drop every note and stop their timers. */
  clear(): void {
    if (this.drop(() => true)) this.changed.fire(this.current())
  }

  private drop(pred: (t: Toast, i: number) => boolean): boolean {
    const keep: typeof this.items = []
    this.items.forEach((item, i) => {
      if (pred(item.toast, i)) item.timer.cancel()
      else keep.push(item)
    })
    const dropped = keep.length !== this.items.length
    this.items = keep
    return dropped
  }
}

/** How many intent ids a window remembers, to act on each once. */
export const SEEN_INTENTS = 1024

/** Who draws pick and multi asks in this window (plugin API v3 9.3). */
export interface PickerHost {
  /** The plugin the setting ui/picker names (see pickerPlugin); undefined for the window's own picker. */
  provider(): string | undefined
  /** Calls `drew` each time `plugin`'s mount `mount` draws in the replica; returns its stop. */
  watch(plugin: string, mount: string, drew: () => void): () => void
  /** Whether `plugin`'s mount `mount` has a tree in the replica now. */
  drawn(plugin: string, mount: string): boolean
}

export interface IntentHandlerOptions {
  /** How this window names itself in a decline line ("tui"). Default: the client address's id. */
  name?: string
  /** Where declines and unknown kinds are raised, as well as the client's own sink (H7Client.warnings). */
  warnings?: Warnings
  /** The notes' clock, and the picker provider's draw wait (default realClock; tests pass fakeClock()). */
  clock?: Clock
  /** Lets a picker provider draw pick and multi asks; without it, the window draws every ask. */
  picker?: PickerHost
}

/**
 * Reads intents for one window and hands them to its IntentSurface. It
 * listens to the attach stream's intents; pass command and key replies to
 * `handle` (runCommand) or use `pressAction`, which does.
 */
export class IntentHandler {
  readonly toasts: ToastQueue
  private readonly seen = new Set<string>()
  /** Asks shown and not yet answered, by prompt: their preview hears the highlight. */
  private readonly asking = new Map<string, Ask>()
  /** The ids each paged ask's pages gave, by prompt, while it is shown. */
  private readonly paged = new Map<string, Set<string>>()
  /** Asks a picker provider draws, by prompt. */
  private readonly pickers = new Map<string, ProvidedPicker>()
  private readonly clock: Clock
  private readonly stop: () => void
  private readonly name: string

  constructor(
    private readonly client: H7Client,
    private readonly surface: IntentSurface,
    private readonly opts: IntentHandlerOptions = {},
  ) {
    this.clock = opts.clock ?? realClock
    this.toasts = new ToastQueue(this.clock)
    this.name = opts.name ?? client.address.id ?? "this window"
    this.stop = client.intents.connect((i) => this.act(i))
  }

  /** Stop listening to the attach stream and drop every note. */
  dispose(): void {
    this.stop()
    this.toasts.clear()
  }

  /**
   * Does a command or key reply's intents in order and returns it. A reply
   * of `commands.run` from a server before 1.4 reads as `handled` (see
   * commandReplyOf). `send_to_agent` is for the caller: it sends `message`.
   */
  handle(reply: CommandReply | RunReply): CommandReply {
    const r = reply.$typeName === "h7.svc.intents.CommandReply" ? reply : commandReplyOf(reply)
    for (const i of r.intents) this.act(i)
    return r
  }

  /**
   * Runs a plugin action (a catalog Action with source plugin:<name>):
   * `plugin.key` at the plugin, with the part of the id after its name. The
   * gateway stamps the caller. Its reply is handled like a command's. A key
   * the plugin did not run fails h7/plugin_command_unhandled.
   */
  async pressAction(action: { readonly id: string; readonly source: string }, thread?: string): Promise<CommandReply> {
    const plugin = action.source.startsWith("plugin:") ? action.source.slice("plugin:".length) : ""
    if (plugin === "" || !action.id.startsWith(`${plugin}.`)) {
      throw H7Error.sdk(Codes.SDK_NOT_PLUGIN_ACTION, action.id)
    }
    const name = action.id.slice(plugin.length + 1)
    const req = create(KeyRequestSchema, { action: name, ...(thread ? { thread } : {}) })
    const at = this.client.node.child("plugin", plugin).toString()
    const out = fromBinary(KeyReplySchema, await this.client.transport.call(at, "key", toBinary(KeyRequestSchema, req)))
    if (out.reply) return this.handle(out.reply)
    if (!out.ran) {
      const code = Codes.PLUGIN_COMMAND_UNHANDLED
      throw new H7Error(code, errorText(code, { name: plugin, what: name }), { next: CODES[code].next })
    }
    return create(CommandReplySchema, { outcome: Outcome.HANDLED })
  }

  /**
   * The highlight of the ask for `prompt` moved to choice `id`: a picker
   * provider that draws it hears ask_highlight, and its preview mount, if
   * it has one, is sent it as a select at its root (PREVIEW_EVENT) through
   * plugin.ui_event. True when the preview handled it. A preview that
   * answers no select, an ask gone or an id not among its choices sends
   * nothing more and is false. The preview's event shape is provisional
   * (see PREVIEW_EVENT): most previews do not hear it yet.
   */
  async highlight(prompt: string, id: string): Promise<boolean> {
    const ask = this.asking.get(prompt)
    const known = ask?.source ? this.paged.get(prompt)?.has(id) === true : ask?.choices.some((c) => c.id === id) === true
    if (!ask || !known) return false
    this.pickers.get(prompt)?.highlight(id)
    const preview = ask.preview
    if (!preview?.plugin || !preview.mount) return false
    try {
      return await this.uiEvent(preview.plugin, preview.mount, PREVIEW_EVENT.path, PREVIEW_EVENT.kind, id)
    } catch (e) {
      if (!(e instanceof H7Error && e.code === Codes.PLUGIN_UI_UNKNOWN)) Signal.onError(e)
      return false
    }
  }

  /** The person typed `text` in the filter of the ask for `prompt`: a picker provider that draws it hears ask_query. */
  query(prompt: string, text: string): void {
    this.pickers.get(prompt)?.query(text)
  }

  /** plugin.ui_event at `plugin`'s mount; true when it handled it. */
  private async uiEvent(plugin: string, mount: string, path: string, kind: string, value: string): Promise<boolean> {
    const req = create(UiEventRequestSchema, { mount, path, kind, value })
    const at = this.client.node.child("plugin", plugin).toString()
    return fromBinary(UiEventReplySchema, await this.client.transport.call(at, "ui_event", toBinary(UiEventRequestSchema, req))).handled
  }

  /**
   * One page of the paged ask for `prompt`: plugin.ask_page at its plugin,
   * with what the person typed (empty for all) and the page, from 0. The
   * gateway stamps the caller. Its ids count as the ask's choices until it
   * ends. An ask gone, or one with no source, fails h7/prompt_unknown.
   */
  async askPage(prompt: string, query: string, page: number): Promise<AskPage> {
    const ask = this.asking.get(prompt)
    if (!ask?.source) {
      const code = Codes.PROMPT_UNKNOWN
      throw new H7Error(code, CODES[code].message, { next: CODES[code].next })
    }
    const req = create(AskPageRequestSchema, { prompt, query, page })
    const at = this.client.node.child("plugin", ask.source).toString()
    const out = fromBinary(AskPageReplySchema, await this.client.transport.call(at, "ask_page", toBinary(AskPageRequestSchema, req)))
    const seen = this.paged.get(prompt)
    if (seen) for (const c of out.choices) seen.add(c.id)
    return { choices: out.choices, more: out.more }
  }

  /** The person closed a view a plugin opened (esc, a close button, switching away). */
  closed(view: View): void {
    this.client.transport.fire("intents", "closed", toBinary(ClosedRemoteSchema, create(ClosedRemoteSchema, { view })), false)
  }

  private act(i: Intent): void {
    // Ids the SDK made for an older server's reply are empty: not tracked.
    if (i.id !== "") {
      if (this.seen.has(i.id)) return
      this.seen.add(i.id)
      if (this.seen.size > SEEN_INTENTS) this.seen.delete(this.seen.values().next().value as string)
    }
    try {
      this.run(i)
    } catch (e) {
      Signal.onError(e)
    }
  }

  private run(i: Intent): void {
    if (!KNOWN_KINDS.has(i.kind)) {
      this.warn({ kind: "unknown_intent", detail: enumName(IntentKindSchema, i.kind) })
      return this.decline(i, { declined: DeclineReason.TOO_OLD, detail: "this client does not know it" })
    }
    // A kind whose part this client cannot read: a newer server moved it.
    const missing = (what: string) => this.decline(i, { declined: DeclineReason.TOO_OLD, detail: `it has no ${what}` })
    switch (i.kind) {
      case IntentKind.OPEN:
      case IntentKind.FOCUS:
      case IntentKind.CLOSE: {
        if (!i.view) return missing("view")
        const r = i.kind === IntentKind.OPEN ? this.surface.open(i.view) : i.kind === IntentKind.FOCUS ? this.surface.focus(i.view) : this.surface.close(i.view)
        if (isDeclined(r)) this.decline(i, r)
        return
      }
      case IntentKind.ASK: {
        if (!i.ask) return missing("ask")
        // Known before the surface draws it, so its first highlight reaches the preview.
        const ask = i.ask
        this.asking.set(ask.prompt, ask)
        if (ask.source) this.paged.set(ask.prompt, new Set())
        const pages: AskPages | undefined = ask.source ? { page: (query, page) => this.askPage(ask.prompt, query, page) } : undefined
        const provider = this.opts.picker?.provider()
        if (provider !== undefined && providerDraws(ask, i.from)) {
          void this.provided(i, ask, pages, provider)
          return
        }
        return this.present(i, ask, pages)
      }
      case IntentKind.REPLY:
        if (!i.reply) return missing("reply")
        this.surface.reply(i.reply)
        return
      case IntentKind.NOTIFY:
        if (!i.note) return missing("note")
        this.toasts.push(i.note)
        this.surface.notify(i.note)
        return
    }
  }

  /** Shows an ask in the window, drawn by `picker` when given, and answers it. */
  private present(i: Intent, ask: Ask, pages?: AskPages, picker?: ProvidedPicker): void {
    const r = this.surface.ask(ask, pages, picker)
    if (isDeclined(r)) {
      this.forget(ask)
      return this.decline(i, r)
    }
    void this.answer(ask, r)
  }

  /**
   * A pick or multi the picker provider `plugin` draws: it gets ask_shown,
   * and the window shows the ask once it drew. A fault, or no draw within
   * PICKER_DRAW_MS, and the window draws its own picker, and the fault is
   * reported against the provider.
   */
  private async provided(i: Intent, ask: Ask, pages: AskPages | undefined, plugin: string): Promise<void> {
    const host = this.opts.picker!
    const picker = new ProvidedPicker(
      plugin,
      ask,
      {
        send: (kind, event) => this.uiEvent(plugin, PICKER_MOUNT, "", kind, JSON.stringify(event)),
        watch: (drew) => host.watch(plugin, PICKER_MOUNT, drew),
        drawn: () => host.drawn(plugin, PICKER_MOUNT),
      },
      this.clock,
    )
    const drew = await picker.start()
    // Answered or gone while the provider drew: nothing to show.
    if (this.asking.get(ask.prompt) !== ask) return picker.stop()
    if (drew !== true) {
      this.pickerFault(plugin, ask, drew)
      return this.present(i, ask, pages)
    }
    this.pickers.set(ask.prompt, picker)
    picker.fellBack.connect((why) => {
      if (this.pickers.get(ask.prompt) === picker) this.pickers.delete(ask.prompt)
      this.pickerFault(plugin, ask, why)
    })
    this.present(i, ask, pages, picker)
  }

  /** The window drew its own picker in place of `plugin`'s: the server counts it as the plugin's fault. */
  private pickerFault(plugin: string, ask: Ask, why: PickerFault): void {
    this.warn({ kind: "picker_fault", plugin, address: ask.prompt, detail: why })
  }

  private async answer(ask: Ask, result: Promise<AskResult>): Promise<void> {
    try {
      const r = await result
      if ("cancelled" in r) return
      // The window should have checked it: one it did not is never sent.
      const problem = askProblem(ask, r, this.paged.get(ask.prompt))
      if (problem !== undefined) {
        this.surface.reply(create(ReplySchema, { text: problem, tone: Tone.WARN }))
        return
      }
      // First answer wins: a lost one needs nothing more here.
      await this.client.answerPrompt(ask.prompt, "answers" in r ? multiAnswer(r.answers) : r.answer)
    } catch (e) {
      Signal.onError(e)
    } finally {
      this.forget(ask)
    }
  }

  /** The ask ended here: its preview, its pages and its provider go. */
  private forget(ask: Ask): void {
    if (this.asking.get(ask.prompt) !== ask) return
    this.asking.delete(ask.prompt)
    this.paged.delete(ask.prompt)
    this.pickers.get(ask.prompt)?.stop()
    this.pickers.delete(ask.prompt)
  }

  /** Raises `w` in the handler's warnings and in the client's one sink. */
  private warn(w: ClientWarning): void {
    this.opts.warnings?.warn(w)
    this.client.warnings.warn(w)
  }

  /** Tells the server, raises a warning and shows a line in this window (spec 5.6). */
  private decline(i: Intent, d: Declined): void {
    const kind = enumName(IntentKindSchema, i.kind)
    if (i.id !== "") {
      this.client.transport.fire("intents", "decline", toBinary(DeclineRemoteSchema, create(DeclineRemoteSchema, { intent: i.id, reason: d.declined, detail: d.detail })), false)
    }
    this.warn({ kind: "intent_declined", detail: `${kind}:${enumName(DeclineReasonSchema, d.declined)}` })
    this.surface.reply(create(ReplySchema, { text: errorText(Codes.INTENT_DECLINED, { client: this.name, kind, detail: d.detail }), tone: Tone.WARN, code: Codes.INTENT_DECLINED }))
  }
}
