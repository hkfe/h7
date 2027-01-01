// A choice picker over the catalog (client parity design sections 2 and 3):
// one picker for a thread option (effort, mode, permission mode or any other
// choice option of the thread's model), a setting of kind choice, or the
// thread's model. It holds the SDK's ChoiceList, knows what a pick sends,
// and takes the server's next whole list. A client keeps only its keys and
// its drawing.
//
// Rules this file keeps:
// - The server owns every list and all wording: the title, help and reasons
//   are the server's, and errors are the server's H7Error, unchanged.
// - The current value is the thread's (from its selection) or the setting's
//   value, else the Option's default, the same rule ChoiceList starts on.
// - Models are keyed by address, so the same model id under two providers
//   stays two rows. A value that is not a listed model sends nothing: on the
//   wire "" means clear, so a pick never falls back to it.
// - On any change the server writes the whole list again (design section 2):
//   `rebuilt` reads the new list from the Catalog, keeps the filter and the
//   highlight when still offered, and gives nothing when the option is gone.

import type { MessageInitShape } from "@bufbuild/protobuf"

import { asH7, type H7Error } from "../errors.js"
import type { CatalogClient } from "../gen/catalog.js"
import type { SelectRequestSchema, SetRequestSchema } from "../gen/pb/h7/svc/catalog_pb.js"
import type { ActionId } from "./actions.js"
import type { Catalog, ModelEntry, Selection } from "./catalog.js"
import { ChoiceList, type Choosable, type ListChoice } from "./form.js"
import type { DecodedOption } from "./option.js"

/** What a pick changes: a thread option, a setting, or the thread's model. */
export type PickTarget =
  | { readonly kind: "option"; readonly thread: string; readonly id: string }
  | { readonly kind: "setting"; readonly id: string }
  | { readonly kind: "model"; readonly thread: string }

/**
 * The thread option each shared pick action opens, by the option's catalog
 * id. `effort` is the backends contract's EFFORT id
 * (server/backends/contract/src/catalog.rs). `mode` is the id the ACP
 * backend gives the permission mode in its legacy fallback; the backends
 * contract has no MODE constant yet, and Claude and Codex send no mode
 * option, so actions.pick_mode opens nothing there (OptionPick.open gives none).
 * This is a map from action id to option id, not a list of choices.
 *
 * TODO(schema): this map is server knowledge written by hand. Move it into
 * the schema (`option = "effort"` / `option = "mode"` on [actions.pick_effort]
 * and [actions.pick_mode] in server/services/schema/actions.toml, generated into
 * ACTIONS) so Rust, TS and Luau share one source, then read it from there.
 */
// h7-lint: mirrors ACTIONS: the option each pick action opens.
export const PICK_OPTIONS: Readonly<Partial<Record<ActionId, string>>> = { "actions.pick_effort": "effort", "actions.pick_mode": "mode" }

/**
 * What a shared pick action opens for `thread`, so every client opens the
 * same picker for the same action: actions.pick_model the thread's model,
 * actions.pick_effort and actions.pick_mode that option of the current model. Any
 * other action opens no picker.
 *
 * A target does not mean the current model has that option. Clients open it
 * with `OptionPick.open`, and hide or disable the action when that gives
 * nothing (for example actions.pick_mode on a model with no mode option).
 */
export function pickTargetFor(action: ActionId, thread: string): PickTarget | undefined {
  // h7-lint: mirrors ACTIONS: the model pick action.
  if (action === "actions.pick_model") return { kind: "model", thread }
  const id = PICK_OPTIONS[action]
  return id === undefined ? undefined : { kind: "option", thread, id }
}

/** The catalog call a pick means, as the generated CatalogClient takes it. */
export type PickRequest =
  | { readonly method: "select"; readonly request: MessageInitShape<typeof SelectRequestSchema> }
  | { readonly method: "set"; readonly request: MessageInitShape<typeof SetRequestSchema> }

/** The answer to a pick: ok, or the server's error unchanged. */
export type PickResult = { readonly ok: true } | { readonly ok: false; readonly error: H7Error }

/** The calls a pick needs; the generated CatalogClient fits. */
export type PickCatalog = Pick<CatalogClient, "select" | "set">

/** The selectors a picker reads its list from; the Catalog fits. */
export type PickSource = Pick<Catalog, "effortOptions" | "settings" | "models" | "selection">

const modelRows = (models: readonly ModelEntry[]): ListChoice[] =>
  models.map((m) => ({ value: m.address, label: m.label, help: m.help, enabled: m.enabled, ...(m.reason === undefined ? {} : { reason: m.reason }) }))

const currentModel = (models: readonly ModelEntry[], selection: Selection | undefined): string | undefined =>
  selection ? models.find((m) => m.provider === selection.provider && m.id === selection.model)?.address : undefined

export class OptionPick {
  /** The list, its filter and its highlight. */
  readonly list: ChoiceList

  private constructor(
    readonly target: PickTarget,
    private readonly over: Choosable,
    /** The server's title (the Option's label); empty for models. */
    readonly title: string,
    /** The server's reason when the whole option cannot be changed. */
    readonly reason: string | undefined,
    /** The value in use (the thread's or the setting's, else the default); a model address for models. */
    readonly current: string | undefined,
    private readonly models: readonly ModelEntry[],
    list?: ChoiceList,
  ) {
    this.list = list ?? new ChoiceList(over)
  }

  /** A thread option as `effortOptions(thread)` gives it: its value is the thread's current one. */
  static forThreadOption(option: DecodedOption, thread: string): OptionPick {
    return OptionPick.ofOption({ kind: "option", thread, id: option.id }, option)
  }

  /** A setting of kind choice, as `settings()` gives it. */
  static forSetting(option: DecodedOption): OptionPick {
    return OptionPick.ofOption({ kind: "setting", id: option.id }, option)
  }

  /**
   * The models (`models({ thread })`), starting on the selection's model
   * (`selection(thread)`). A model of a disabled provider is refused with the
   * provider's reason.
   */
  static forModels(models: readonly ModelEntry[], thread: string, selection?: Selection): OptionPick {
    const current = currentModel(models, selection)
    const over: Choosable = { id: "model", enabled: true, choices: modelRows(models), ...(current === undefined ? {} : { value: current }) }
    return new OptionPick({ kind: "model", thread }, over, "", undefined, current, [...models])
  }

  /** Opens a picker from the catalog; nothing when the catalog has no such option. */
  static open(catalog: PickSource, target: PickTarget): OptionPick | undefined {
    switch (target.kind) {
      case "option": {
        const option = catalog.effortOptions(target.thread).find((o) => o.id === target.id)
        return option ? OptionPick.forThreadOption(option, target.thread) : undefined
      }
      case "setting": {
        const option = catalog.settings().find((o) => o.id === target.id)
        return option ? OptionPick.forSetting(option) : undefined
      }
      case "model":
        return OptionPick.forModels(catalog.models({ thread: target.thread }), target.thread, catalog.selection(target.thread))
    }
  }

  private static ofOption(target: PickTarget, option: DecodedOption): OptionPick {
    return new OptionPick(target, option, option.label, option.enabled ? undefined : option.reason, option.value ?? option.default, [])
  }

  /**
   * The same picker over the server's new whole list, read from the catalog.
   * The filter is kept, and the highlight stays on the same value when it is
   * still offered. Nothing when the option is gone (close the picker then).
   */
  rebuilt(catalog: PickSource): OptionPick | undefined {
    const fresh = OptionPick.open(catalog, this.target)
    if (!fresh) return undefined
    return new OptionPick(this.target, fresh.over, fresh.title, fresh.reason, fresh.current, fresh.models, this.list.rebuilt(fresh.over))
  }
  /** The call a picked value means; nothing when the value is not a listed model. */
  request(value: string): PickRequest | undefined {
    const t = this.target
    switch (t.kind) {
      case "option":
        return { method: "select", request: { thread: t.thread, options: { [t.id]: value } } }
      case "setting":
        return { method: "set", request: { id: t.id, value } }
      case "model": {
        const m = this.models.find((x) => x.address === value)
        if (!m) return undefined
        // Another model of the agent in use: not if the thread has gone to
        // another one since the list was drawn.
        const keeps = this.models.find((x) => x.address === this.current)?.provider === m.provider
        return { method: "select", request: { thread: t.thread, provider: m.provider, model: m.id, ...(keeps ? { keepLogin: true } : {}) } }
      }
    }
  }

  /** Sends a picked value; nothing is sent (and nothing returned) when `request` gives none. */
  async send(value: string, catalog: PickCatalog): Promise<PickResult | undefined> {
    const call = this.request(value)
    if (!call) return undefined
    try {
      if (call.method === "select") await catalog.select(call.request)
      else await catalog.set(call.request)
      return { ok: true }
    } catch (e) {
      return { ok: false, error: asH7(e) }
    }
  }
}
