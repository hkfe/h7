// The replaceable picker (plugin API v3 9.3): the provider draws, the
// window answers. A plugin that provides the interface `picker` 1.0 has a
// mount named `picker`; when the setting ui/picker names it, a window
// opens that mount for a pick or multi ask a plugin sent, and feeds it
// through plugin.ui_event: ask_shown, ask_query and ask_highlight. The SDK
// never calls a plugin export. The provider draws rows with choice ids and
// has no way to answer: the person moves and confirms in the window, and
// the IntentHandler checks each confirmed id against the ask before it
// sends it. A provider that faults, or does not draw within
// PICKER_DRAW_MS, gives way to the window's own picker.

import type { Clock, Timer } from "../clock.js"
import { type Ask, type AskChoice, AskForm } from "../gen/pb/h7/svc/intents_pb.js"
import { Signal } from "../signal.js"

/** The builtin setting that picks who draws pick and multi asks. */
export const PICKER_SETTING = "ui/picker"
/** ui/picker's value for the window's own picker, its default. */
export const PICKER_CLIENT = "client"
/** The mount a picker provider draws in (the interface picker 1.0). */
export const PICKER_MOUNT = "picker"
/** How long a provider has to draw an ask before the window draws its own. */
export const PICKER_DRAW_MS = 500

/** The events a window feeds a provider's picker mount with. */
export type PickerEventKind = "ask_shown" | "ask_query" | "ask_highlight"

/** Why a window drew its own picker: the provider failed, or drew nothing in time. */
export type PickerFault = "fault" | "slow"

/** A choice as the picker interface types it. */
export interface PickerChoice {
  readonly Id: string
  readonly Label: string
  readonly Help?: string
  readonly Group?: string
}

/** What a setting list gives: the catalog's options, decoded or not. */
interface SettingLike {
  readonly id: string
  readonly value?: string
  readonly choices: readonly { readonly value: string }[]
}

/**
 * The plugin ui/picker names, when it is one of its choices; undefined for
 * the window's own picker (the default, and a value no longer offered).
 */
export function pickerPlugin(settings: readonly SettingLike[]): string | undefined {
  const o = settings.find((s) => s.id === PICKER_SETTING)
  const v = o?.value
  if (!o || !v || v === PICKER_CLIENT) return undefined
  return o.choices.some((c) => c.value === v) ? v : undefined
}

/**
 * True when a provider may draw this ask: a pick or a multi that a plugin
 * sent. A confirm and a text are always the window's own, so no plugin
 * draws another's yes or no, and so are the server's own asks (consent,
 * install, trust).
 */
export function providerDraws(ask: Ask, from: string): boolean {
  return from.startsWith("plugin:") && (ask.form === AskForm.PICK || ask.form === AskForm.MULTI)
}

export function pickerChoice(c: AskChoice): PickerChoice {
  return { Id: c.id, Label: c.label, ...(c.detail ? { Help: c.detail } : {}), ...(c.group ? { Group: c.group } : {}) }
}

/** The ask_shown event: the ask's choices, or its source for a paged ask. */
export function askShown(ask: Ask): object {
  return {
    Prompt: ask.prompt,
    Form: ask.form === AskForm.MULTI ? "multi" : "pick",
    Question: ask.question,
    ...(ask.source ? { Source: ask.source } : { Choices: ask.choices.map(pickerChoice) }),
  }
}

/** What a provided picker needs of the window and the server. */
export interface PickerFeed {
  /** Sends one event to the provider's picker mount (plugin.ui_event); true when it heard it. */
  send(kind: PickerEventKind, event: object): Promise<boolean>
  /** Calls `drew` each time the provider's picker mount draws; returns its stop. */
  watch(drew: () => void): () => void
  /** Whether the provider's picker mount has a tree now. */
  drawn(): boolean
}

/**
 * One ask a provider draws. `start` sends ask_shown and waits for the
 * first draw. Then the window feeds it what is typed (`query`) and where
 * the highlight is (`highlight`), and for a paged ask the choices it
 * listed (`listed`). A fault after that fires `fellBack` once, and
 * nothing more is sent: the window draws its own picker.
 */
export class ProvidedPicker {
  /** Fires once when the provider fails after it drew. */
  readonly fellBack = new Signal<PickerFault>()
  private stopWatch: (() => void) | undefined
  private done = false

  constructor(
    readonly plugin: string,
    readonly ask: Ask,
    private readonly feed: PickerFeed,
    private readonly clock: Clock,
  ) {}

  /** The mount the window draws in place of its own rows. */
  get mount(): string {
    return PICKER_MOUNT
  }

  /**
   * Sends ask_shown: true once the provider drew, else why the window draws
   * its own picker. The server sends a mount only when its tree changed, so
   * a provider that heard ask_shown and draws the same tree as before (the
   * same choices again, or another window's ask) sends nothing: a mount
   * already drawn when it heard it counts as drawn.
   */
  start(): Promise<true | PickerFault> {
    return new Promise((resolve) => {
      let timer: Timer | undefined
      const settle = (r: true | PickerFault) => {
        if (timer === undefined) return
        timer.cancel()
        timer = undefined
        if (r !== true) this.stop()
        resolve(r)
      }
      timer = this.clock.setTimer(() => settle("slow"), PICKER_DRAW_MS)
      this.stopWatch = this.feed.watch(() => settle(true))
      this.feed.send("ask_shown", askShown(this.ask)).then(
        (heard) => {
          if (!heard) return settle("fault")
          if (this.feed.drawn()) settle(true)
        },
        () => settle("fault"),
      )
    })
  }

  /** The person typed in the window's filter. */
  query(text: string): void {
    this.sendOrFall("ask_query", { Text: text })
  }

  /**
   * The choices the window lists for a paged ask, the ones it moves over
   * and answers from, and whether more were left. The provider draws
   * these, so it never shows a row the window cannot reach.
   */
  listed(choices: readonly AskChoice[], more: boolean): void {
    this.sendOrFall("ask_query", { Text: "", Choices: choices.map(pickerChoice), More: more })
  }

  /** The window's highlight moved to choice `id`. */
  highlight(id: string): void {
    this.sendOrFall("ask_highlight", { Id: id })
  }

  /** The ask ended: nothing more is sent. */
  stop(): void {
    this.done = true
    this.stopWatch?.()
    this.stopWatch = undefined
  }

  private sendOrFall(kind: PickerEventKind, event: object): void {
    if (this.done) return
    const fall = () => {
      if (this.done) return
      this.stop()
      this.fellBack.fire("fault")
    }
    this.feed.send(kind, event).then((heard) => {
      if (!heard) fall()
    }, fall)
  }
}
