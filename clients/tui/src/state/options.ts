// Keys for the option picker and the settings form (client parity design
// sections 1 to 3). Only key handling lives here. The list, the form draft,
// the pick rules, what a pick or a save sends and the refusals are the
// SDK's (`OptionPick`, `OptionForm`, `saveSettings`, `selectOptions` from
// @h7/client), and every label, help and reason is the server's. A key gives
// a step: nothing, close, a refusal with the server's reason, a picked value
// (send it with `OptionPicker.send`), or save (send it with
// `SettingsForm.save`). `ui/options` draws.
//
// One picker serves the model, effort, mode, permission mode and any setting
// of kind choice (the SDK's `OptionPick`). On any change the server writes
// the whole list again: give the picker the catalog with `adopt`, and the
// form the new options with `form.adopt`.
//
// Keys (local to this client; the registry has no action ids for them yet,
// so they are a parity gap until the schema adds them):
// - picker: up, down, page up, page down, home and end move; typing filters
//   (home and end move the list, as the filter has no text cursor);
//   backspace widens the filter; enter picks; esc closes.
// - form: up, down and the page keys move; enter changes the selected option
//   (or keeps what was typed or picked); esc drops an edit or closes;
//   with unsaved edits, esc or ctrl+c asks first and the second one closes
//   (any other key keeps the form);
//   ctrl+r puts back the server's value; ctrl+s saves. A settings form
//   for one chat (`chat`) also has ctrl+t, which saves the edits for this
//   chat only, and ctrl+g, which resets the selected setting's value for
//   this chat, so the global value applies again.

import {
  type ChangeResult,
  type DecodedOption,
  type FormOption,
  type LayerCatalog,
  type ModelEntry,
  OptionForm,
  OptionPick,
  type PickCatalog,
  type PickResult,
  type PickSource,
  type PickTarget,
  type Refusal,
  resetRequest,
  type Selection,
  saveSettings,
  saveThreadSettings,
  type SelectCatalog,
  selectOptions,
  SettingLayer,
  type SettingsCatalog,
  type Warnings,
} from "@h7/client"

import type { Key } from "../input/key"

/** Rows a page key moves when the caller does not say. */
export const PAGE_ROWS = 8

/**
 * What a key did: nothing, close, a refusal (with the server's reason when
 * it sent one), a picked value, save, save for this chat, or reset one
 * setting's value for this chat.
 */
export type OptionStep =
  | { kind: "none" }
  | { kind: "close" }
  | { kind: "pick"; value: string }
  | { kind: "save" }
  | { kind: "save_chat" }
  | { kind: "reset_chat"; id: string }
  | Refusal

const NONE: OptionStep = { kind: "none" }
const CLOSE: OptionStep = { kind: "close" }

/**
 * The catalog calls a save needs: `set` for settings, `select` for a
 * thread form. The generated CatalogClient has both; the App gives an
 * adapter over its port.
 */
export type SaveCatalog = SettingsCatalog & SelectCatalog

/**
 * What the model picker marks (routes spec 11): the model the thread runs
 * on, the one it waits to move to, and each model's provider, by the
 * model's value in the list.
 */
export interface RouteMarks {
  applied?: string
  pending?: string
  providers: Readonly<Record<string, string>>
}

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

/** A choice picker: the SDK's OptionPick plus its keys. */
export class OptionPicker {
  /** The last refusal, with the server's reason when it sent one; cleared by the next key. */
  refusal: Refusal | undefined

  constructor(
    private held: OptionPick,
    private readonly page = PAGE_ROWS,
  ) {}

  /** A thread option, as `effortOptions(thread)` gives it. */
  static forThreadOption(option: DecodedOption, thread: string, page = PAGE_ROWS): OptionPicker {
    return new OptionPicker(OptionPick.forThreadOption(option, thread), page)
  }

  /** A setting of kind choice, as `settings()` gives it. */
  static forSetting(option: DecodedOption, page = PAGE_ROWS): OptionPicker {
    return new OptionPicker(OptionPick.forSetting(option), page)
  }

  /** The models (`models({ thread })`), starting on the selection's model. */
  static forModels(models: readonly ModelEntry[], thread: string, selection?: Selection, page = PAGE_ROWS): OptionPicker {
    return new OptionPicker(OptionPick.forModels(models, thread, selection), page)
  }

  /** A picker read from the catalog; nothing when the catalog has no such option. */
  static open(catalog: PickSource, target: PickTarget, page = PAGE_ROWS): OptionPicker | undefined {
    const pick = OptionPick.open(catalog, target)
    return pick ? new OptionPicker(pick, page) : undefined
  }

  /** The SDK picker: its list, title, reason and the value in use. */
  get pick(): OptionPick {
    return this.held
  }

  /**
   * Takes the server's new whole list from the catalog. False when the
   * option is gone: close the picker then.
   */
  adopt(catalog: PickSource): boolean {
    const next = this.held.rebuilt(catalog)
    if (!next) return false
    this.held = next
    return true
  }

  /** Sends a picked value (the SDK call); nothing when it is not a listed value. */
  send(value: string, catalog: PickCatalog): Promise<PickResult | undefined> {
    return this.held.send(value, catalog)
  }

  /** Moves, filters, picks or closes. Enter on a pick gives its value; the caller sends it and closes the picker. */
  key(key: Key): OptionStep {
    this.refusal = undefined
    const list = this.held.list
    const step = move(key, this.page)
    if (step !== undefined) {
      list.moveBy(step)
      return NONE
    }
    if (key.name === "escape") return CLOSE
    if (key.name === "enter") {
      const result = list.enter()
      if (!result) return NONE
      if (result.kind === "refused") {
        this.refusal = result
        return result
      }
      return { kind: "pick", value: result.value }
    }
    if (key.name === "backspace") {
      list.backspace()
      return NONE
    }
    const c = typed(key)
    if (c !== undefined) list.typeChar(c)
    return NONE
  }
}

export interface SettingsFormOptions {
  /** The thread whose options the form edits; without it the form edits settings. */
  thread?: string
  /** The thread a settings form is open for: its own values show as "this chat", and ctrl+t and ctrl+g save and reset them. */
  chat?: string
  /** Where an Option of a kind this client does not know is reported (design section 4). */
  warnings?: Warnings
  page?: number
}

/**
 * The generic settings form: the SDK's OptionForm plus its keys. An Option
 * of an unknown kind is a read-only row.
 */
export class SettingsForm {
  /** The form draft (the SDK's). Give it the server's next whole list with `form.adopt`. */
  readonly form: OptionForm
  /** The last refusal, with the server's reason when it sent one; cleared by the next key. */
  refusal: Refusal | undefined
  /**
   * Esc or ctrl+c came with unsaved edits: the form asks before it drops
   * them. The next esc or ctrl+c closes; any other key keeps the form.
   */
  asking = false
  /** The thread a settings form is open for, if any (`SettingsFormOptions.chat`). */
  readonly chat: string | undefined
  private readonly thread: string | undefined
  private readonly page: number

  constructor(options: readonly FormOption[], opts: SettingsFormOptions = {}) {
    this.form = new OptionForm(options, opts.warnings ? { warnings: opts.warnings } : {})
    this.thread = opts.thread
    this.chat = opts.chat
    this.page = opts.page ?? PAGE_ROWS
  }

  /**
   * Sends the changes with the SDK: `selectOptions` for a thread form,
   * `saveSettings` for settings. Both mark what the server took, so the
   * next `form.adopt` drops those edits.
   */
  save(catalog: SaveCatalog): Promise<ChangeResult[]> {
    return this.thread === undefined ? saveSettings(this.form, catalog) : selectOptions(this.thread, this.form.changes(), catalog, this.form)
  }

  /**
   * Sends the edits for this chat with the SDK (`saveThreadSettings`, in
   * the thread layer). A setting no thread may set is not sent: its edit
   * stays, for ctrl+s.
   */
  saveChat(catalog: LayerCatalog): Promise<ChangeResult[]> {
    if (this.chat === undefined) return Promise.resolve([])
    return saveThreadSettings(this.form, this.chat, catalog)
  }

  /** The catalog.set request that resets `id` for this chat, so the global value applies again. */
  resetChat(id: string): ReturnType<typeof resetRequest> | undefined {
    return this.chat === undefined ? undefined : resetRequest(id, SettingLayer.THREAD, this.chat)
  }

  /** Unsaved edits: changes not sent yet, or a field still open. */
  dirty(): boolean {
    return this.form.changes().length > 0 || this.form.editing !== undefined || this.form.picking !== undefined
  }

  /**
   * Ctrl+c, or esc with no field open: close, but with unsaved edits ask
   * first (`asking`), so typed values are not lost by one key.
   */
  close(): OptionStep {
    this.refusal = undefined
    if (this.asking || !this.dirty()) return CLOSE
    this.asking = true
    return NONE
  }

  key(key: Key): OptionStep {
    this.refusal = undefined
    const form = this.form
    const open = form.editing !== undefined || form.picking !== undefined
    if (this.asking) {
      if (key.name === "escape") return this.close()
      this.asking = false
    }
    if (key.ctrl && key.name === "char" && key.char === "s" && !open) return form.changes().length === 0 ? NONE : { kind: "save" }
    if (key.ctrl && key.name === "char" && key.char === "r" && !open) {
      form.reset()
      return NONE
    }
    if (this.chat !== undefined && key.ctrl && key.name === "char" && !open) {
      if (key.char === "t") return form.changes().length === 0 ? NONE : { kind: "save_chat" }
      if (key.char === "g") {
        // Only a value set for this chat has anything to reset.
        const option = form.options.find((o) => o.id === form.selected)
        return option?.origin === SettingLayer.THREAD ? { kind: "reset_chat", id: option.id } : NONE
      }
    }
    // While typing, up and down do nothing (the SDK keeps the field open).
    const step = form.editing ? undefined : move(key, this.page)
    if (step !== undefined) {
      form.moveBy(step)
      return NONE
    }
    if (key.name === "escape") {
      if (!open) return this.close()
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
