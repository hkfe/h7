// Settings by layer (plugin API v3 spec 11.2): a value resolves thread, then
// folder, then global, then the default. The catalog's settings list says
// which layers may set each setting (`layers`) and where its value comes
// from (`origin`); a thread's own values are in its Selection.options,
// under each setting's id. This file reads them together, so a settings
// form for one thread shows where each value comes from, and builds the
// catalog.set calls that set or reset one layer.
//
// The catalog's list is one for the whole machine, so it carries no
// folder's values: a folder value shows in the form only as a layer that
// may set it.

import type { MessageInitShape } from "@bufbuild/protobuf"

import { asH7 } from "../errors.js"
import { type LayerValue, SettingLayer, type SetRequestSchema } from "../gen/pb/h7/svc/catalog_pb.js"
import type { ChangeResult, FormOption, OptionChange, OptionForm } from "../client/form.js"


/** A setting as the form takes it, with its layers. */
type Layered = Pick<FormOption, "id" | "value" | "origin" | "layers" | "secret">

/** Whether `layer` may set `option`: the server lists it in its layers. */
export function takesLayer(option: Pick<FormOption, "layers">, layer: SettingLayer): boolean {
  return option.layers.some((l) => l.layer === layer)
}

/** The value `option` has in `layer`; undefined when that layer sets none, or the catalog cannot know it. */
export function layerValue(option: Pick<FormOption, "layers">, layer: SettingLayer): string | undefined {
  return option.layers.find((l) => l.layer === layer)?.value
}

/** Where `option`'s value comes from; undefined when its default applies. */
export function originOf(option: Pick<FormOption, "origin">): SettingLayer | undefined {
  return option.origin
}

/**
 * The settings list as one thread sees it: each setting the thread sets for
 * itself (in `threadOptions`, its Selection.options) takes that value, with
 * origin thread and the value in its thread layer. Every other setting is
 * kept as the server sent it. The server's order is kept.
 */
export function settingsFor<O extends Layered>(settings: readonly O[], threadOptions: Readonly<Record<string, string>>): O[] {
  return settings.map((o) => {
    const value = threadOptions[o.id]
    if (value === undefined || o.secret || !takesLayer(o, SettingLayer.THREAD)) return o
    const layers: LayerValue[] = o.layers.map((l) => (l.layer === SettingLayer.THREAD ? { ...l, value } : l))
    return { ...o, value, origin: SettingLayer.THREAD, layers }
  })
}

/**
 * The catalog.set request for one change in `layer` (unset: global). The
 * thread layer names the thread. An empty value clears the setting in that
 * layer, so the layer below applies again.
 */
export function setRequest(change: OptionChange, layer?: SettingLayer, thread?: string): MessageInitShape<typeof SetRequestSchema> {
  return {
    id: change.id,
    value: change.value,
    ...(layer === undefined ? {} : { layer }),
    ...(thread === undefined ? {} : { thread }),
  }
}

/** The catalog.set request that resets `id` in `layer`: the layer below applies again. */
export function resetRequest(id: string, layer: SettingLayer, thread?: string): MessageInitShape<typeof SetRequestSchema> {
  return setRequest({ id, value: "" }, layer, thread)
}

/** The one catalog call saveThreadSettings makes. The generated CatalogClient has it. */
export interface LayerCatalog {
  set(request: MessageInitShape<typeof SetRequestSchema>): Promise<unknown>
}

/**
 * Sends each change of a settings form for one thread with catalog.set in
 * the thread layer, in the server's order. A setting no thread may set, and
 * a secret, is left out: it is not sent and gets no result. Every other
 * change gets its own result; a failed one carries the server's H7Error
 * unchanged and its edit stays in the form.
 */
export async function saveThreadSettings(form: OptionForm, thread: string, catalog: LayerCatalog): Promise<ChangeResult[]> {
  const results: ChangeResult[] = []
  for (const change of form.changes()) {
    const option = form.options.find((o) => o.id === change.id)
    if (!option || option.secret || !takesLayer(option, SettingLayer.THREAD)) continue
    try {
      await catalog.set(setRequest(change, SettingLayer.THREAD, thread))
      results.push({ ...change, ok: true })
    } catch (e) {
      results.push({ ...change, ok: false, error: asH7(e) })
    }
  }
  form.accept(results.filter((r) => r.ok))
  return results
}
