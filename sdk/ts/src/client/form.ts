// A generic form over the server's Options (client parity design sections
// 1 to 3): a filtered choice list for one Option, a form over a whole Option
// list, and the two calls that send its changes. Only non-drawing logic is
// here; a client keeps its own keys and drawing, and every client uses the
// same rules.
//
// Rules this file keeps:
// - The server owns every list and all wording. This file writes no text a
//   person reads: labels, help and reasons are drawn as the server sent
//   them, and errors are the server's H7Error, unchanged.
// - The server's order is kept; nothing is sorted.
// - Values are not checked here. A number field sends what was typed and the
//   server answers h7/catalog_bad_value with its own message and next step.
// - An emptied text or number field commits "" (the empty string). For
//   catalog.select and catalog.set, "" clears the option, so its default
//   applies again (catalog schema, #1303). A client may show that as the
//   default's value: current() gives "" until the server's new list arrives.
// - An Option of a kind this SDK does not know is read-only. The form takes
//   the catalog's decoded Options (kind "unknown" for such a kind, already
//   warned about with its address when it was decoded) as well as raw
//   generated Options. Only for a raw Option with an unknown kind number does
//   the form raise unknown_option_kind itself, so one Option gives one
//   warning (design section 4).
// - The server's whole new list replaces the old one (design section 2):
//   an open choice list is rebuilt from the new Option, so it never offers a
//   choice the server took away.

import type { MessageInitShape } from "@bufbuild/protobuf"

import { asH7, type H7Error } from "../errors.js"
import { type Choice, type Option, OptionKind, type SelectRequestSchema } from "../gen/pb/h7/svc/catalog_pb.js"
import { settingKey } from "./catalog.js"
import type { Warnings } from "./warnings.js"

/** One row of a choice list: a choice, maybe disabled with the server's reason. */
export interface ListChoice {
  value: string
  label: string
  help: string
  enabled?: boolean
  reason?: string
  /** More words the filter finds it by (an ask choice's keywords). */
  keywords?: readonly string[]
}

/** What a choice list is over: a choice Option, or models put in the same shape. */
export interface Choosable {
  id: string
  value?: string
  default?: string
  enabled: boolean
  reason?: string
  choices: readonly (ListChoice | Choice)[]
}

/** A model as far as a choice list needs it (the catalog's models() entries fit). */
export interface ModelLike {
  id: string
  label: string
  help?: string
  enabled?: boolean
  reason?: string
}

/** Why something cannot be chosen or changed. `reason` is present only when the server sent one. */
export interface Refusal {
  kind: "refused"
  reason?: string
}

/** What enter does in a choice list. */
export type ChoiceResult = { kind: "chosen"; id: string; value: string } | Refusal

const refusal = (reason: string | undefined): Refusal => (reason ? { kind: "refused", reason } : { kind: "refused" })

const rowOf = (c: ListChoice | Choice): ListChoice => {
  const row: ListChoice = { value: c.value, label: c.label, help: c.help }
  if ("enabled" in c && c.enabled !== undefined) row.enabled = c.enabled
  if ("reason" in c && c.reason !== undefined) row.reason = c.reason
  if ("keywords" in c && c.keywords !== undefined && c.keywords.length > 0) row.keywords = c.keywords
  return row
}

/**
 * An Option as the form takes it: the generated Option, or the catalog's
 * decoded Option whose kind is "unknown" for a kind this SDK does not know.
 */
export type FormOption = Omit<Option, "kind"> & { readonly kind: OptionKind | "unknown" }

/** A filtered list over one Option's choices. It starts on the current value (value, else default). */
export class ChoiceList {
  readonly id: string
  /** Every choice, in the server's order. */
  readonly all: readonly ListChoice[]
  private text = ""
  private at = 0

  constructor(private readonly option: Choosable) {
    this.id = option.id
    this.all = option.choices.map(rowOf)
    const current = option.value ?? option.default
    this.at = Math.max(0, this.all.findIndex((c) => c.value === current))
  }

  /** A choice list over models: `current` is the model id now in use. */
  static fromModels(id: string, models: readonly ModelLike[], current?: string): ChoiceList {
    const choices = models.map((m) => {
      const row: ListChoice = { value: m.id, label: m.label, help: m.help ?? "" }
      if (m.enabled !== undefined) row.enabled = m.enabled
      if (m.reason !== undefined) row.reason = m.reason
      return row
    })
    return new ChoiceList({ id, enabled: true, choices, ...(current === undefined ? {} : { value: current }) })
  }

  /**
   * The same list over a new version of its Option (the server sent a new
   * whole list): the filter is kept, and the highlight stays on the same
   * value when that value is still offered, else it goes to the start.
   */
  rebuilt(option: Choosable): ChoiceList {
    const next = new ChoiceList(option)
    next.text = this.text
    const value = this.highlighted()?.value
    next.at = Math.max(0, next.choices.findIndex((c) => c.value === value))
    return next
  }

  /** What was typed to filter the list. */
  get filter(): string {
    return this.text
  }

  /** The choices that match the filter (label, value, help or keywords, any case), in the server's order. */
  get choices(): ListChoice[] {
    const f = this.text.toLowerCase()
    if (f === "") return [...this.all]
    return this.all.filter((c) => [c.label, c.value, c.help, ...(c.keywords ?? [])].some((w) => w.toLowerCase().includes(f)))
  }

  /** The place of the highlighted choice in `choices`. */
  get selected(): number {
    return this.at
  }

  /** The highlighted choice; none when the filter matches nothing. */
  highlighted(): ListChoice | undefined {
    return this.choices[this.at]
  }

  moveBy(step: number): void {
    const n = this.choices.length
    this.at = n === 0 ? 0 : Math.min(n - 1, Math.max(0, this.at + step))
  }

  typeChar(c: string): void {
    this.text += c
    this.at = 0
  }

  backspace(): void {
    this.text = [...this.text].slice(0, -1).join("")
    this.at = 0
  }

  /** The highlighted value, or a refusal for a disabled option or choice; nothing when the filter matches nothing. */
  enter(): ChoiceResult | undefined {
    if (!this.option.enabled) return refusal(this.option.reason)
    const choice = this.highlighted()
    if (!choice) return undefined
    if (choice.enabled === false) return refusal(choice.reason)
    return { kind: "chosen", id: this.id, value: choice.value }
  }
}

/** One change to send: an option id and its new value ("" clears it). */
export interface OptionChange {
  id: string
  value: string
}

/** The answer to one change: ok, or the server's error unchanged. */
export type ChangeResult = (OptionChange & { ok: true }) | (OptionChange & { ok: false; error: H7Error })

/**
 * A list Option's value (one item per line) as one line to type: the items,
 * comma separated.
 */
export const listText = (value: string): string => (value === "" ? "" : value.split("\n").join(", "))

/** What was typed for a list Option, as its value: the comma separated items, trimmed, empty ones dropped, one per line. */
export const listValue = (text: string): string =>
  text
    .split(",")
    .map((item) => item.trim())
    .filter((item) => item !== "")
    .join("\n")

const KNOWN = new Set<number>([OptionKind.CHOICE, OptionKind.TOGGLE, OptionKind.TEXT, OptionKind.NUMBER])

/** A kind this SDK knows: choice, toggle, text or number. */
export const knownOptionKind = (option: FormOption): boolean => option.kind !== "unknown" && KNOWN.has(option.kind)

/** An option a person may change: enabled and of a known kind. */
export const optionEditable = (option: FormOption): boolean => option.enabled && knownOptionKind(option)

/** The server's value with "" read as unset: "" is how a clear is sent. */
const serverValue = (option: FormOption): string => option.value ?? ""

export interface OptionFormOptions {
  /** Where unknown_option_kind goes (design section 4). */
  warnings?: Warnings
}

/** A form over the server's whole Option list. Edits stay local until sent. */
export class OptionForm {
  private list: FormOption[] = []
  private sel: string | undefined
  private readonly edited = new Map<string, string>()
  /** Edits the server accepted, by id with the value sent: the next whole list drops them, whatever value it holds. */
  private readonly accepted = new Map<string, string>()
  private typing: { id: string; text: string } | undefined
  private chooser: ChoiceList | undefined
  private readonly warnings: Warnings | undefined

  constructor(options: readonly FormOption[], opts: OptionFormOptions = {}) {
    this.warnings = opts.warnings
    this.take(options)
    this.sel = this.list[0]?.id
  }

  /** The options, in the server's order. */
  get options(): readonly FormOption[] {
    return this.list
  }

  /** The id of the selected option. */
  get selected(): string | undefined {
    return this.sel
  }

  /** The local edits by option id. */
  get edits(): ReadonlyMap<string, string> {
    return this.edited
  }

  /** The text or number being typed, if any. */
  get editing(): { readonly id: string; readonly text: string } | undefined {
    return this.typing
  }

  /** The choice list a choice option opened, if any. */
  get picking(): ChoiceList | undefined {
    return this.chooser
  }

  /** The option with `id`. */
  get(id: string | undefined): FormOption | undefined {
    return id === undefined ? undefined : this.list.find((o) => o.id === id)
  }

  /** The value to show: the edit, else the server's value, else the default. */
  current(option: FormOption): string | undefined {
    return this.edited.get(option.id) ?? option.value ?? option.default
  }

  /** Moves the selection, or the highlight of an open choice list; does nothing while typing. */
  moveBy(step: number): void {
    if (this.chooser) return this.chooser.moveBy(step)
    if (this.typing || this.list.length === 0) return
    const at = Math.max(0, this.list.findIndex((o) => o.id === this.sel))
    this.sel = this.list[Math.min(this.list.length - 1, Math.max(0, at + step))]?.id
  }

  /**
   * Enter on the selected option: a toggle flips between "true" and "false",
   * a choice opens a ChoiceList, text and number start typing. A disabled
   * option gives a refusal; an unknown kind does nothing (it is read-only).
   */
  activate(): Refusal | undefined {
    const option = this.get(this.sel)
    if (!option || this.typing || this.chooser) return undefined
    if (!option.enabled) return refusal(option.reason)
    switch (option.kind) {
      case OptionKind.TOGGLE:
        this.set(option, this.current(option) === "true" ? "false" : "true")
        return undefined
      case OptionKind.CHOICE:
        // A list of choices is typed: its items, comma separated.
        if (option.list) this.typing = { id: option.id, text: listText(this.current(option) ?? "") }
        else this.chooser = new ChoiceList(this.choosable(option))
        return undefined
      case OptionKind.TEXT:
      case OptionKind.NUMBER:
        // A secret is typed afresh: its value is never shown, not even an edit.
        if (option.secret) {
          this.typing = { id: option.id, text: "" }
          return undefined
        }
        this.typing = { id: option.id, text: option.list ? listText(this.current(option) ?? "") : (this.current(option) ?? "") }
        return undefined
      default:
        return undefined
    }
  }

  typeChar(c: string): void {
    if (this.chooser) this.chooser.typeChar(c)
    else if (this.typing) this.typing = { ...this.typing, text: this.typing.text + c }
  }

  backspace(): void {
    if (this.chooser) this.chooser.backspace()
    else if (this.typing) this.typing = { ...this.typing, text: [...this.typing.text].slice(0, -1).join("") }
  }

  /**
   * Enter while typing or picking: keep the value as an edit. The text is
   * kept as typed, with no check; "" means clear. A refused choice keeps the
   * list open and gives the refusal.
   */
  commit(): Refusal | undefined {
    if (this.chooser) {
      const result = this.chooser.enter()
      if (!result) return undefined
      if (result.kind === "refused") return result
      const option = this.get(result.id)
      if (option) this.set(option, result.value)
      this.chooser = undefined
      return undefined
    }
    const typing = this.typing
    const option = this.get(typing?.id)
    if (!typing || !option) return undefined
    this.set(option, option.list ? listValue(typing.text) : typing.text)
    this.typing = undefined
    return undefined
  }

  /** Esc while typing or picking: drop what was typed or picked. */
  cancel(): void {
    this.typing = undefined
    this.chooser = undefined
  }

  /** Puts back the server's value for the selected option. */
  reset(): void {
    if (this.sel === undefined) return
    this.edited.delete(this.sel)
    this.accepted.delete(this.sel)
  }

  /** The changes to send, in the server's order. */
  changes(): OptionChange[] {
    return this.list.flatMap((o) => {
      const value = this.edited.get(o.id)
      return value === undefined ? [] : [{ id: o.id, value }]
    })
  }

  /**
   * The server's whole new list replaces the old one (no merging). An edit is
   * kept only while its option still exists, is editable, was not accepted
   * by the server, and still differs from the server's value. An open editor
   * or choice list closes when its option went away or is no longer editable;
   * an open choice list whose option is still there is rebuilt from the new
   * Option, keeping its filter and, when still offered, its highlighted value.
   */
  adopt(options: readonly FormOption[]): void {
    this.take(options)
    for (const [id, value] of [...this.edited]) {
      const option = this.get(id)
      if (!option || !optionEditable(option) || this.accepted.get(id) === value || serverValue(option) === value) this.edited.delete(id)
    }
    this.accepted.clear()
    if (!this.get(this.sel)) this.sel = this.list[0]?.id
    const openId = this.typing?.id ?? this.chooser?.id
    if (openId !== undefined) {
      const open = this.get(openId)
      if (!open || !optionEditable(open)) this.cancel()
      else if (this.chooser) this.chooser = this.chooser.rebuilt(this.choosable(open))
    }
  }

  /**
   * Marks changes the server accepted. Each change is the id and the value
   * that was sent: an edit made again while the send was in flight has
   * another value, so it is not marked and stays. saveSettings and
   * selectOptions (when given the form) call it; the next adopt drops the
   * marked edits.
   */
  /** Drops the edit of `id`: a secret once stored, which the form never shows again. */
  forget(id: string): void {
    this.edited.delete(id)
    this.accepted.delete(id)
  }

  accept(changes: readonly OptionChange[]): void {
    for (const c of changes) if (this.edited.get(c.id) === c.value) this.accepted.set(c.id, c.value)
  }

  private choosable(option: FormOption): Choosable {
    const value = this.current(option)
    return { ...option, ...(value === undefined ? {} : { value }) }
  }

  private take(options: readonly FormOption[]): void {
    this.list = [...options]
    if (!this.warnings) return
    for (const o of this.list) {
      // A decoded Option ("unknown") was already warned about when it was decoded.
      if (o.kind !== "unknown" && !KNOWN.has(o.kind)) this.warnings.warn({ kind: "unknown_option_kind", detail: String(o.kind) })
    }
  }

  private set(option: FormOption, value: string): void {
    this.accepted.delete(option.id)
    if (value === serverValue(option)) this.edited.delete(option.id)
    else this.edited.set(option.id, value)
  }
}

/**
 * The one catalog call saveSettings makes. The generated CatalogClient
 * has it; a client that sends settings through its own port gives an
 * adapter with only `set`.
 */
export interface SettingsCatalog {
  set(change: OptionChange): Promise<unknown>
  /**
   * secrets.set_plugin: a plugin's secret setting (an Option with `secret`
   * and source `plugin:<name>`). Without it a secret's change fails.
   */
  setSecret?(plugin: string, key: string, value: string): Promise<unknown>
}

/**
 * Sends each change of a settings form with catalog.set, in the server's
 * order. Every change gets its own result; a failed one carries the
 * server's H7Error unchanged and its edit stays in the form. Accepted edits
 * stay shown until the server's new settings list is adopted.
 */
export async function saveSettings(form: OptionForm, catalog: SettingsCatalog): Promise<ChangeResult[]> {
  const results: ChangeResult[] = []
  for (const change of form.changes()) {
    const option = form.options.find((o) => o.id === change.id)
    try {
      if (option?.secret) {
        // A secret never goes through catalog.set: it goes to the vault, and its edit is forgotten.
        // The vault keeps it under the plugin's own key: `token`, not `notes/token`.
        const plugin = option.source.startsWith("plugin:") ? option.source.slice("plugin:".length) : ""
        const key = settingKey(option)
        if (!plugin || key === undefined || !catalog.setSecret) throw new Error(`${option.label} is a secret this window cannot store`)
        await catalog.setSecret(plugin, key, change.value)
        form.forget(change.id)
        results.push({ id: change.id, value: "", ok: true })
        continue
      }
      await catalog.set(change)
      results.push({ ...change, ok: true })
    } catch (e) {
      // A secret's result never carries its value.
      results.push({ id: change.id, value: option?.secret ? "" : change.value, ok: false, error: asH7(e) })
    }
  }
  form.accept(results.filter((r) => r.ok))
  return results
}

/** The one catalog call selectOptions makes. The generated CatalogClient has it. */
export interface SelectCatalog {
  select(request: MessageInitShape<typeof SelectRequestSchema>): Promise<unknown>
}

/**
 * Sends a thread's option changes (effort, mode and other model options)
 * with one catalog.select and its options map; "" clears an option. The
 * server takes all of them or none, so each change gets the same result:
 * ok, or the server's H7Error unchanged. Nothing is sent for no changes.
 * When `form` is given, accepted changes are marked in it (as saveSettings
 * does), so the next adopt drops them even if the server stored the value
 * in another form.
 */
export async function selectOptions(thread: string, changes: readonly OptionChange[], catalog: SelectCatalog, form?: OptionForm): Promise<ChangeResult[]> {
  if (changes.length === 0) return []
  const options: Record<string, string> = {}
  for (const c of changes) options[c.id] = c.value
  const request: MessageInitShape<typeof SelectRequestSchema> = { thread, options }
  try {
    await catalog.select(request)
    form?.accept(changes)
    return changes.map((c) => ({ id: c.id, value: c.value, ok: true as const }))
  } catch (e) {
    const error = asH7(e)
    return changes.map((c) => ({ id: c.id, value: c.value, ok: false as const, error }))
  }
}
