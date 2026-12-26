// Keys for the option picker and the settings form (client parity design
// sections 1 to 3). Only key handling lives here: the list, the form draft,
// the pick rules and the refusals are the SDK's (`ChoiceList`, `OptionForm`
// from @h7/client), and every label, help and reason is the server's. A key
// gives a step: nothing, close, a refusal with the server's reason, or the
// catalog call the pick or the save means. The caller sends that call (for
// the form: `saveSettings` or `selectOptions` from @h7/client, which send
// exactly these calls and mark what the server took). `ui/options` draws.
//
// One picker serves the model, effort, mode and permission mode: a thread
// option (an entry of `effortOptions(thread)`, whose value the SDK fills in
// from the thread's selection) gives `catalog.select` with an options map,
// a model gives `catalog.select` with the provider and model, and a setting
// gives `catalog.set`. The empty string as a value means "clear": the server
// puts the option back to its default (catalog schema). An emptied text or
// number field in the form sends "" for that reason.

import {
  ChoiceList,
  type DecodedOption,
  type FormOption,
  type ModelEntry,
  type OptionChange,
  OptionForm,
  type Refusal,
  type Selection,
  type Warnings,
} from "@h7/client"

import type { Key } from "../input/key"

/** Rows a page key moves when the caller does not say. */
export const PAGE_ROWS = 8

/** A catalog call a key means: the request as the generated CatalogClient takes it. */
export type CatalogCall =
  | { method: "select"; request: { thread: string; provider?: string; model?: string; options?: Record<string, string> } }
  | { method: "set"; request: { id: string; value: string } }

/** What a key did. `send` carries the calls to make; a refusal has the server's reason, when it sent one. */
export type OptionStep = { kind: "none" } | { kind: "close" } | { kind: "send"; calls: CatalogCall[] } | Refusal

const NONE: OptionStep = { kind: "none" }
const CLOSE: OptionStep = { kind: "close" }

/** Up, down and the page keys as a move; undefined for any other key. */
function move(key: Key, page: number): number | undefined {
  if (key.ctrl || key.alt) return undefined
  switch (key.name) {
    case "up":
      return -1
    case "down":
      return 1
    case "pageup":
      return -page
    case "pagedown":
      return page
    case "home":
      return -Infinity
    case "end":
      return Infinity
    default:
      return undefined
  }
}

/** A typed character (no ctrl or alt), for a filter or a field. */
const typed = (key: Key): string | undefined => (key.name === "char" && !key.ctrl && !key.alt ? key.char : undefined)

/** One change as the call it goes out with: a setting is `set`, a thread option is part of one `select`. */
function calls(changes: readonly OptionChange[], thread: string | undefined): CatalogCall[] {
  if (changes.length === 0) return []
  if (thread === undefined) return changes.map((c) => ({ method: "set", request: { id: c.id, value: c.value } }))
  const options: Record<string, string> = {}
  for (const c of changes) options[c.id] = c.value
  return [{ method: "select", request: { thread, options } }]
}

/**
 * A choice picker: the SDK's ChoiceList plus what a pick sends. It is the
 * same for every choice the server describes; only the call differs.
 */
export class OptionPicker {
  private constructor(
    /** The list, its filter and its highlight (the SDK's). */
    readonly list: ChoiceList,
    /** The title the server gave (the Option's label); none for models. */
    readonly title: string,
    /** The server's reason when the whole option cannot be changed. */
    readonly reason: string | undefined,
    /** The value in use when the picker opened (the thread's, else the default), marked in the list. */
    readonly current: string | undefined,
    private readonly send: (value: string) => CatalogCall,
    private readonly page: number,
  ) {}

  /**
   * A thread option (effort, mode, permission mode or any other choice
   * option of the thread's model), as `effortOptions(thread)` gives it:
   * its value is the thread's current one, so the list starts there.
   */
  static forThreadOption(option: DecodedOption, thread: string, page = PAGE_ROWS): OptionPicker {
    return new OptionPicker(new ChoiceList(option), option.label, option.enabled ? undefined : option.reason, option.value ?? option.default, (value) => ({
      method: "select",
      request: { thread, options: { [option.id]: value } },
    }), page)
  }

  /** A setting of kind choice, as `settings()` gives it. */
  static forSetting(option: DecodedOption, page = PAGE_ROWS): OptionPicker {
    return new OptionPicker(new ChoiceList(option), option.label, option.enabled ? undefined : option.reason, option.value ?? option.default, (value) => ({
      method: "set",
      request: { id: option.id, value },
    }), page)
  }

  /**
   * The models (`models({ thread })`), starting on the thread's current one
   * (`selection(thread)`). A model of a disabled provider is refused with
   * the provider's reason. Each row is keyed by the model's address, so the
   * same model id under two providers stays two rows.
   */
  static forModels(models: readonly ModelEntry[], thread: string, selection?: Selection, page = PAGE_ROWS): OptionPicker {
    const current = models.find((m) => m.provider === selection?.provider && m.id === selection?.model)
    const rows = models.map((m) => ({ ...m, id: m.address }))
    const list = ChoiceList.fromModels("model", rows, current?.address)
    return new OptionPicker(list, "", undefined, current?.address, (address) => {
      const m = models.find((x) => x.address === address)
      return { method: "select", request: { thread, provider: m?.provider ?? "", model: m?.id ?? "" } }
    }, page)
  }

  /** Moves, filters, picks or closes. Enter on a pick gives its call; the caller closes the picker after sending it. */
  key(key: Key): OptionStep {
    const step = move(key, this.page)
    if (step !== undefined) {
      this.list.moveBy(step)
      return NONE
    }
    if (key.name === "escape") return CLOSE
    if (key.name === "enter") {
      const result = this.list.enter()
      if (!result) return NONE
      if (result.kind === "refused") return result
      return { kind: "send", calls: [this.send(result.value)] }
    }
    if (key.name === "backspace") {
      this.list.backspace()
      return NONE
    }
    const c = typed(key)
    if (c !== undefined) this.list.typeChar(c)
    return NONE
  }
}

export interface SettingsFormOptions {
  /** The thread whose options the form edits; without it the form edits settings. */
  thread?: string
  /** Where an Option of a kind this client does not know is reported (design section 4). */
  warnings?: Warnings
  page?: number
}

/**
 * The generic settings form: the SDK's OptionForm plus its keys. Up and down
 * move, enter changes the selected option (or keeps what was typed or
 * picked), esc drops an edit or closes, ctrl+r puts back the server's value,
 * ctrl+s saves. An Option of an unknown kind is a read-only row.
 */
export class SettingsForm {
  /** The form draft (the SDK's). Give it the server's next whole list with `form.adopt`. */
  readonly form: OptionForm
  /** The last refusal, with the server's reason when it sent one; cleared by the next key. */
  refusal: Refusal | undefined
  private readonly thread: string | undefined
  private readonly page: number

  constructor(options: readonly FormOption[], opts: SettingsFormOptions = {}) {
    this.form = new OptionForm(options, opts.warnings ? { warnings: opts.warnings } : {})
    this.thread = opts.thread
    this.page = opts.page ?? PAGE_ROWS
  }

  key(key: Key): OptionStep {
    this.refusal = undefined
    const form = this.form
    const open = form.editing !== undefined || form.picking !== undefined
    if (key.ctrl && key.name === "char" && key.char === "s" && !open) {
      const out = calls(form.changes(), this.thread)
      return out.length === 0 ? NONE : { kind: "send", calls: out }
    }
    if (key.ctrl && key.name === "char" && key.char === "r" && !open) {
      form.reset()
      return NONE
    }
    // While typing, up and down do nothing (the SDK keeps the field open).
    const step = form.editing ? undefined : move(key, this.page)
    if (step !== undefined) {
      form.moveBy(step)
      return NONE
    }
    if (key.name === "escape") {
      if (!open) return CLOSE
      form.cancel()
      return NONE
    }
    if (key.name === "enter") {
      const refused = open ? form.commit() : form.activate()
      this.refusal = refused
      return refused ?? NONE
    }
    if (key.name === "backspace") {
      form.backspace()
      return NONE
    }
    const c = typed(key)
    if (c !== undefined && open) form.typeChar(c)
    return NONE
  }
}

