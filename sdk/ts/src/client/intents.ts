// Intents (contract spec 5.6): one-shot requests from the server or a plugin
// to this window. The SDK reads them from the attach stream and from command
// and key replies, acts on each id once, and calls the client's
// IntentSurface. A view the client cannot show is declined: the SDK tells the
// server, raises a warning and shows a one-line reply in this window. Notes
// go to a ToastQueue the client draws; the SDK expires them on its own clock.

import { create, fromBinary, toBinary } from "@bufbuild/protobuf"

import { type Clock, realClock, type Timer } from "../clock.js"
import { H7Error } from "../errors.js"
import { CODES, Codes } from "../gen/errors.js"
import { Action as RunAction, type RunReply } from "../gen/pb/h7/svc/commands_pb.js"
import {
  type Ask,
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
import { KeyReplySchema, KeyRequestSchema } from "../gen/pb/h7/svc/plugin_pb.js"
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

/** What the person did with an ask: an answer, or they closed it without one (the prompt stays open for other windows). */
export type AskResult = { readonly answer: string } | { readonly cancelled: true }

/** What a client implements to honour intents. Every client does every ViewKind (spec 10). */
export interface IntentSurface {
  /** Show a view and move focus to it. Opening an open view brings it forward. */
  open(view: View): Done | Declined
  /** Bring an open view forward; a view that is not open is opened. */
  focus(view: View): Done | Declined
  /** Close a view. Closing a closed view is done, not an error. */
  close(view: View): Done | Declined
  /** Ask the person; the SDK answers the prompt with the result. */
  ask(ask: Ask): Promise<AskResult> | Declined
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

export interface IntentHandlerOptions {
  /** How this window names itself in a decline line ("tui"). Default: the client address's id. */
  name?: string
  /** Where declines and unknown kinds are raised, as well as the client's own sink (H7Client.warnings). */
  warnings?: Warnings
  /** The notes' clock (default realClock; tests pass fakeClock()). */
  clock?: Clock
}

/**
 * Reads intents for one window and hands them to its IntentSurface. It
 * listens to the attach stream's intents; pass command and key replies to
 * `handle` (runCommand) or use `pressAction`, which does.
 */
export class IntentHandler {
  readonly toasts: ToastQueue
  private readonly seen = new Set<string>()
  private readonly stop: () => void
  private readonly name: string

  constructor(
    private readonly client: H7Client,
    private readonly surface: IntentSurface,
    private readonly opts: IntentHandlerOptions = {},
  ) {
    this.toasts = new ToastQueue(opts.clock)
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
        const r = this.surface.ask(i.ask)
        if (isDeclined(r)) return this.decline(i, r)
        void this.answer(i.ask, r)
        return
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

  private async answer(ask: Ask, result: Promise<AskResult>): Promise<void> {
    try {
      const r = await result
      // First answer wins: a lost one needs nothing more here.
      if ("answer" in r) await this.client.answerPrompt(ask.prompt, r.answer)
    } catch (e) {
      Signal.onError(e)
    }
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
