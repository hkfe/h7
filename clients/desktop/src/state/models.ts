// Choosing the model and the effort. On H7 0.6 the lists are the server's
// catalog (its models, and the effort Option of the model chosen), drawn
// here in a float of the same shape, and a choice is `catalog.select`. On
// the 0.5 link they are the models plugin's own list, a float it opens in
// this window after `/model`; what may be sent to it is the Rust core's to
// say (src-tauri/src/gate/floats.rs), and this follows it. Either way a
// row is chosen by its id, never by its place. The other plugins' floats
// are ./surfaces.ts's, which also closes those nobody can see here.
//
// The selection moves here only, and goes to the server with the choice:
// an echo that comes late cannot turn it back.

import { type Catalog, type ModelEntry, OptionKind } from "@h7/client"

import type { ViewNode } from "../protocol"
import { type Entry, entriesOf, movedTo, selectedAt } from "../view/list"
import type { FloatView, View, ViewMessage } from "../view/store"
import type { App } from "./app"

/** The view ids of the plugin's list, up to the window's number. */
export const MODEL_FLOAT = "models/pick#"

/** The id of the list drawn here from the catalog (H7 0.6): no plugin has it. */
export const CATALOG_FLOAT = `${MODEL_FLOAT}catalog`

/** The model Option a model's effort is (the SDK's `ui.pick_effort` target). */
const EFFORT = "effort"

/** Where the plugin draws the list: under the title. */
const LIST = [1]

/** The permission modes no list of models or efforts has: `/mode` draws its own in the same float. */
const MODES = ["acceptedits", "auto", "bypasspermissions", "dontask", "plan"]

/** The words after the name of the row in use. */
const IN_USE = "(current)"

/** A row, with its words taken apart as the plugin puts them: `2. opus The most capable (current)`. */
export interface PickRow extends Entry {
  /** The number that chooses it; a heading has none. */
  n: number | undefined
  name: string
  about: string
  /** The thread runs on it. */
  inUse: boolean
}

/** What a list is of; the agents' is the catalog's only. */
type Title = "model" | "effort" | "agent"

/** The agents a thread can go on with in place; the server moves a thread to no other. */
const IN_PLACE = ["claude", "codex"]

/** The list as it can be chosen from. */
export interface PickList {
  title: Title
  items: PickRow[]
  /** The index of the selected item; -1 when none can be. */
  at: number
}

/** The texts in `node`, in their order. */
function textsOf(node: ViewNode | undefined): string[] {
  const own = typeof node?.p?.text === "string" ? [node.p.text] : []
  return [...own, ...(node?.c ?? []).flatMap(textsOf)]
}

function rowOf(entry: Entry, content: ViewNode | undefined): PickRow {
  const texts = textsOf(content)
  const n = entry.heading ? undefined : /^(\d+)\.$/.exec(texts[0] ?? "")?.[1]
  if (n !== undefined) texts.shift()
  const inUse = texts.at(-1) === IN_USE
  if (inUse) texts.pop()
  const [name = entry.id, ...about] = texts
  return { ...entry, n: n === undefined ? undefined : Number(n), name, about: about.join(" "), inUse }
}

/** The list float `view` shows; none when it is not that of the models or the efforts. */
export function pickList(view: View): PickList | undefined {
  const [title, list, ...more] = view.tree.c ?? []
  const said = title?.p.text
  if (!view.view.startsWith(MODEL_FLOAT) || view.tree.t !== "Column" || more.length > 0) return undefined
  if (title?.t !== "Text" || (said !== "model" && said !== "effort" && (said !== "agent" || view.view !== CATALOG_FLOAT)) || list?.t !== "List") return undefined
  const items = entriesOf(list.p.items).map((entry) => rowOf(entry, list.c?.[entry.index]))
  if (items.some((item) => MODES.includes(item.id.toLowerCase()))) return undefined
  return { title: said, items, at: selectedAt(items, list.p.selected) }
}

/** The parts of a KeyboardEvent the list reads. */
export type PickKey = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "repeat" | "isComposing">

/** The digit of `e`, 1 to 9, also where the row above the letters needs shift for it (AZERTY). */
export function digit(e: Pick<PickKey, "key" | "code">): number | undefined {
  const found = /^[1-9]$/.exec(e.key)?.[0] ?? /^Digit([1-9])$/.exec(e.code)?.[1]
  return found === undefined ? undefined : Number(found)
}

/** One row of a list drawn from the catalog. */
interface Row {
  id: string
  label: string
  help: string
}

/** The list float of `title`, as the models plugin draws it: a number, the label (the current one bold), what it is, `(current)`. */
export function listTree(title: Title, rows: readonly Row[], current: string | undefined): ViewNode {
  const text = (said: string, color: string, more: object = {}): ViewNode => ({ t: "Text", p: { text: said, color, ...more } })
  const row = ({ id, label, help }: Row, i: number): ViewNode => {
    const now = id === current
    const parts = [text(`${i + 1}.`, "t3"), text(label, now ? "accent" : "t1", { bold: now }), ...(help ? [text(help, "t3")] : [])]
    return { t: "Row", p: { gap: 1 }, c: now ? [...parts, text("(current)", "accent")] : parts }
  }
  const list: ViewNode = { t: "List", p: { items: rows.map(({ id }) => ({ id })), selected: current }, c: rows.map(row) }
  return { t: "Column", p: {}, c: [text(title, "t2"), list] }
}

/** The models a thread can be moved to, in the catalog's order: none hidden, none of a provider that is off. */
export function modelRows(catalog: Catalog, thread: string): (Row & { model: ModelEntry })[] {
  return catalog
    .models({ thread })
    .filter((model) => !model.hidden && model.enabled)
    .map((model) => ({ id: `${model.provider}/${model.id}`, label: model.label || model.id, help: model.help, model }))
}

/** The agents a thread can be moved to, in the catalog's order, each off one with how to turn it on. */
export function agentRows(catalog: Catalog, current: string): (Row & { enabled: boolean })[] {
  return catalog
    .providers()
    .filter(({ id }) => IN_PLACE.includes(id))
    .map(({ id, label, enabled, reason }) => {
      const help = id === current ? "" : enabled ? "takes over this chat from your next message" : `off: ${reason ?? "turn it on in config.toml's [backends]"}`
      return { id, label: label || id, help, enabled }
    })
}

/** The efforts of `model`, as its effort Option lists them; none when it has no such Option. */
export function effortRows(model: ModelEntry): Row[] {
  const option = model.options.find((o) => o.id === EFFORT && o.kind === OptionKind.CHOICE && o.enabled)
  return (option?.choices ?? []).map((c) => ({ id: c.value, label: c.label || c.value, help: c.help }))
}

export class ModelPicker {
  /** The thread the list was opened for: what is chosen is for that one, whatever shows. */
  private thread: string | undefined
  /** A choice is on its way: a second Enter must not choose in the list that comes next. */
  private chosen = false
  /** Closed while a choice was on its way: the list that comes next is not wanted. */
  private unwanted = false
  /** Counts the catalog's lists opened: a choice's answer acts only on the list it was made in. */
  private opened = 0

  constructor(private readonly app: App) {
    app.session.watch.on(() => this.follow())
  }

  /** The list's float while it is open. */
  get float(): FloatView | undefined {
    return this.app.views.floats().findLast((view) => pickList(view) !== undefined)
  }

  /** A view message was taken in. */
  viewed(message: ViewMessage) {
    if (message.type === "view.mount" && message.surface.kind === "float") this.mounted(message.view)
  }

  private mounted(id: string) {
    const view = this.app.views.get(id)
    const list = view && pickList(view)
    if (!list) return
    // The effort's list follows the choice of a model; the model's begins anew.
    const follows = list.title === "effort" && this.thread !== undefined
    if (!follows) this.thread = this.app.session.info?.session_id
    this.chosen = false
    if (follows && this.unwanted) this.close()
    this.unwanted = false
    this.follow()
  }

  /** Closes the list once another thread was asked for or shows, or a subagent's page, which has no model to choose. */
  follow() {
    const { info, viewing, switching } = this.app.session
    if (info?.session_id !== this.thread || viewing !== undefined || switching !== undefined) this.close()
  }

  /** What a key does to the list; false when the list leaves it to the window. */
  key(e: PickKey): boolean {
    const view = this.float
    const list = view && pickList(view)
    if (!list || e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return false
    if (e.key === "Escape") {
      this.close()
      return true
    }
    if (e.key === "Enter") {
      // Held down, it would go on into the next list.
      const item = list.items[list.at]
      if (item && !e.repeat) void this.choose(item.id)
      return true
    }
    const to = movedTo(list.items, list.at, e.key)
    if (to) {
      if (!this.chosen) this.select(view, to.id)
      return true
    }
    const n = digit(e)
    const item = n === undefined || e.repeat ? undefined : list.items.find((one) => one.n === n)
    if (item) void this.choose(item.id)
    // A letter meant for nothing here must not reach what is under the list.
    return e.key.length === 1
  }

  /** Moves the highlight to `id`, here only. */
  private select(view: View, id: string) {
    this.app.views.setProps(view.view, LIST, { selected: id })
    this.app.viewsWatch.changed()
  }

  /** Opens the catalog's list of `title` for the thread shown, over any list open (H7 0.6). */
  openCatalog(title: Title, rows: readonly Row[], current: string | undefined) {
    const thread = this.app.session.info?.session_id
    if (thread === undefined) return
    this.thread = thread
    this.chosen = false
    this.unwanted = false
    this.opened++
    const message: ViewMessage = {
      type: "view.mount",
      view: CATALOG_FLOAT,
      window: 0,
      surface: { kind: "float", focus: true },
      rev: 1,
      tree: listTree(title, rows, current),
    }
    // A list open before is replaced, as a plugin's next list would be.
    this.app.views.close(CATALOG_FLOAT)
    this.app.views.take(message)
    this.app.viewsWatch.changed()
  }

  /** Chooses `id`: the plugin sets it, or `catalog.select` does; after a model may come the effort. It never rejects: a failure is told. */
  async choose(id: string): Promise<void> {
    const view = this.float
    const list = view && pickList(view)
    if (!list || this.chosen) return
    this.chosen = true
    this.select(view, id)
    if (view.view === CATALOG_FLOAT) return this.chooseInCatalog(list.title, id)
    try {
      const { stale } = await this.app.link.request({ type: "view.event", view: view.view, node: LIST, event: "select", value: id, rev: view.rev })
      const now = this.float
      // Closed, or another list by now: the Enter is not for that one.
      if (!now || pickList(now)?.title !== list.title || !this.chosen) return
      if (stale) throw new Error("the list has changed")
      await this.app.link.request({ type: "view.event", view: now.view, node: [], event: "key", value: "enter", rev: now.rev })
    } catch (error) {
      this.chosen = false
      this.app.tells.tell(`Could not set the ${list.title}: ${(error as Error).message}`, "warn")
    }
  }

  /** Closes the list, if it is open; nothing is chosen. */
  close() {
    const view = this.float
    if (this.chosen) this.unwanted = true
    if (view) this.shut(view)
  }

  /** Sets what was chosen in the catalog's list; after a model with efforts, their list opens. */
  private async chooseInCatalog(title: Title, id: string): Promise<void> {
    const { link } = this.app
    const thread = this.thread
    const catalog = link.catalog
    // Another list opened meanwhile (closed, opened again, chosen in): this answer is not its.
    const mine = this.opened
    const still = () => this.opened === mine && this.chosen && this.float?.view === CATALOG_FLOAT
    try {
      if (!catalog || !link.select || thread === undefined) throw new Error("the server lists no models")
      if (title === "agent") {
        const now = catalog.selection(thread)?.provider ?? ""
        const agent = agentRows(catalog, now).find((one) => one.id === id)
        if (!agent) throw new Error("the list has changed")
        if (!agent.enabled) throw new Error(`${agent.label} is ${agent.help}`)
        // The core asks the user first. What was done, the server says in the thread.
        if (id !== now) await link.swapAgent!(thread, id)
        if (still()) this.close()
        return
      }
      if (title === "model") {
        const row = modelRows(catalog, thread).find((one) => one.id === id)
        if (!row) throw new Error("the list has changed")
        await link.select(thread, { provider: row.model.provider, model: row.model.id, options: {} })
        if (!still()) return
        const efforts = effortRows(row.model)
        if (efforts.length === 0) return this.close()
        // The thread's effort, if the model has it; else the model's default.
        const had = catalog.selection(thread)?.options[EFFORT]
        const current = efforts.some((one) => one.id === had) ? had : row.model.options.find((o) => o.id === EFFORT)?.default
        this.openCatalog("effort", efforts, current)
        return
      }
      await link.select(thread, { options: { [EFFORT]: id } })
      if (still()) this.close()
    } catch (error) {
      if (this.opened === mine) this.chosen = false
      this.app.tells.tell(`Could not set the ${title}: ${(error as Error).message}`, "warn")
    }
  }

  /** Closes float `view` here at once, and tells its plugin; the catalog's list has none to tell. */
  private shut(view: View) {
    this.app.views.close(view.view)
    this.app.viewsWatch.changed()
    if (view.view === CATALOG_FLOAT) {
      this.app.views.take({ type: "view.unmount", view: CATALOG_FLOAT })
      return
    }
    // It fails when the float has just gone: then it is closed.
    this.app.link.request({ type: "view.event", view: view.view, node: [], event: "key", value: "esc", rev: view.rev }).catch(() => {})
  }
}

/** Opens the list of coding agents this thread can go on with (`/backend`). */
export function pickAgent(app: App): void {
  const { info } = app.session
  const { catalog } = app.link
  if (!info || !catalog) return
  const now = catalog.selection(info.session_id)?.provider ?? ""
  if (!IN_PLACE.includes(now)) return app.tells.tell("A chat on this agent cannot change it: only one on Claude Code or Codex can", "warn")
  app.models.openCatalog("agent", agentRows(catalog, now), now)
}

/** Opens the list (`/model`). It never rejects: a failure is told. */
export async function pickModel(app: App): Promise<void> {
  const { info } = app.session
  if (!info) return
  const { catalog } = app.link
  if (catalog) {
    const rows = modelRows(catalog, info.session_id)
    if (rows.length === 0) return app.tells.tell("The server lists no models for this thread", "warn")
    const now = catalog.selection(info.session_id)
    return app.models.openCatalog("model", rows, now ? `${now.provider}/${now.model}` : undefined)
  }
  try {
    const { handled } = await app.link.request({ type: "command.run", session_id: info.session_id, cwd: info.cwd, name: "model", args: "" })
    // Another thread shows by now: the list, which came before the answer, was for the one left.
    if (app.session.info?.session_id !== info.session_id) return app.models.close()
    // As when the user turned the plugin off.
    if (!handled) app.tells.tell("The models plugin is off: choose the model in the terminal window", "warn")
  } catch (error) {
    app.tells.tell(`Could not list the models: ${(error as Error).message}`, "warn")
  }
}
