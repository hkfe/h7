// Choosing the model, the effort and the agent. The lists are the server's
// catalog (its models, and the effort Option of the model chosen), and a
// choice is `catalog.select`. A row is chosen by its id, never by its place.
//
// The selection moves here only, and goes to the server with the choice:
// an echo that comes late cannot turn it back.

import { type Catalog, type ModelEntry, OptionKind } from "@h7/client"

import type { PageCatalog } from "../connection/sdk/catalog"
import { accountRows, moveTo } from "./accounts"
import type { App } from "./app"
import { Watch } from "./watch"

/** The model Option a model's effort is (the SDK's `ui.pick_effort` target). */
const EFFORT = "effort"

/** How many rows page up and page down move. */
const PAGE = 10

/** What a list is of. */
export type Title = "model" | "effort" | "agent" | "account"

/** One row of a list. */
export interface Row {
  id: string
  label: string
  help: string
}

/** A list that is open. It is replaced, never changed in place. */
export interface PickList {
  title: Title
  rows: readonly Row[]
  /** The id of the row the thread runs on, if one is. */
  current: string | undefined
  /** The index of the selected row. */
  at: number
}

/** The parts of a KeyboardEvent the list reads. */
export type PickKey = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "repeat" | "isComposing">

/** The digit of `e`, 1 to 9, also where the row above the letters needs shift for it (AZERTY). */
export function digit(e: Pick<PickKey, "key" | "code">): number | undefined {
  const found = /^[1-9]$/.exec(e.key)?.[0] ?? /^Digit([1-9])$/.exec(e.code)?.[1]
  return found === undefined ? undefined : Number(found)
}

/** The index key `key` (a KeyboardEvent's) moves to from `at` among `count` rows: at an end the same one. `undefined` when the key moves nothing. */
function movedTo(count: number, at: number, key: string): number | undefined {
  const to: Record<string, number> = { ArrowUp: at - 1, k: at - 1, ArrowDown: at + 1, j: at + 1, PageUp: at - PAGE, PageDown: at + PAGE, Home: 0, End: count - 1 }
  return Object.hasOwn(to, key) ? Math.min(count - 1, Math.max(0, to[key]!)) : undefined
}

/** The models a thread can be moved to, in the catalog's order: none hidden, none of a provider that is off. */
export function modelRows(catalog: Catalog, thread: string): (Row & { model: ModelEntry })[] {
  return catalog
    .models({ thread })
    .filter((model) => !model.hidden && model.enabled)
    .map((model) => ({ id: `${model.provider}/${model.id}`, label: model.label || model.id, help: model.help, model }))
}

/** The agents a thread can be moved to, in the catalog's order, with the one it is on; each off one with how to turn it on. */
export function agentRows(catalog: PageCatalog, current: string): (Row & { enabled: boolean })[] {
  return catalog
    .providers()
    .filter(({ id }) => id === current || catalog.takesOver(id))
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
  /** The list opened, closed or moved in. */
  readonly watch = new Watch()
  /** The list while it is open. */
  list: PickList | undefined
  /** The thread the list was opened for: what is chosen is for that one, whatever shows. */
  private thread: string | undefined
  /** A choice is on its way: a second Enter must not choose in the list that comes next. */
  private chosen = false
  /** Counts the lists opened: a choice's answer acts only on the list it was made in. */
  private opened = 0

  constructor(private readonly app: App) {
    app.session.watch.on(() => this.follow())
    app.link.onAccounts(() => this.accountsChanged())
  }

  /** Closes the list once another thread was asked for or shows, or a subagent's page, which has no model to choose. */
  private follow() {
    const { info, viewing, switching } = this.app.session
    if (info?.session_id !== this.thread || viewing !== undefined || switching !== undefined) this.close()
  }

  /** The accounts were read again while their list is open: the rows say it, and the one selected stays so. */
  private accountsChanged() {
    const { list, thread } = this
    const { accounts } = this.app.link
    const login = thread === undefined ? undefined : this.app.link.loginOf(thread)
    if (list?.title !== "account" || this.chosen || accounts === undefined || login === undefined) return
    const rows = accountRows(accounts, login)
    const at = rows.findIndex(({ id }) => id === list.rows[list.at]?.id)
    // Gone: nothing is selected, so Enter takes no other in its place.
    this.show({ ...list, rows, current: login, at })
  }

  /** What a key does to the list; false when the list leaves it to the window. */
  key(e: PickKey): boolean {
    const { list } = this
    if (!list || e.isComposing || e.ctrlKey || e.metaKey || e.altKey) return false
    if (e.key === "Escape") {
      this.close()
      return true
    }
    if (e.key === "Enter") {
      // Held down, it would go on into the next list.
      const row = list.rows[list.at]
      if (row && !e.repeat) void this.choose(row.id)
      return true
    }
    const to = movedTo(list.rows.length, list.at, e.key)
    if (to !== undefined) {
      if (!this.chosen) this.show({ ...list, at: to })
      return true
    }
    const n = digit(e)
    const row = n === undefined || e.repeat ? undefined : list.rows[n - 1]
    if (row) void this.choose(row.id)
    // A letter meant for nothing here must not reach what is under the list.
    return e.key.length === 1
  }

  private show(list: PickList | undefined) {
    this.list = list
    this.watch.changed()
  }

  /** Opens the list of `title` for the thread shown, over any list open. */
  open(title: Title, rows: readonly Row[], current: string | undefined) {
    const thread = this.app.session.info?.session_id
    if (thread === undefined) return
    this.thread = thread
    this.chosen = false
    this.opened++
    this.show({ title, rows, current, at: Math.max(0, rows.findIndex(({ id }) => id === current)) })
  }

  /** Closes the list, if it is open; nothing is chosen. */
  close() {
    if (this.list) this.show(undefined)
  }

  /** Chooses the row `id`: `catalog.select` sets it, and after a model with efforts their list opens. It never rejects: a failure is told. */
  async choose(id: string): Promise<void> {
    const { list, thread } = this
    if (!list || this.chosen) return
    this.chosen = true
    this.show({ ...list, at: Math.max(0, list.rows.findIndex((row) => row.id === id)) })
    const { title } = list
    const { link } = this.app
    // Another list opened meanwhile (closed, opened again, chosen in): this answer is not its.
    const mine = this.opened
    const still = () => this.opened === mine && this.list !== undefined
    try {
      const { catalog } = link
      if (thread === undefined) throw new Error("the list has changed")
      if (title === "account") {
        // Also the one it is on: somebody else may have signed in there since.
        await moveTo(this.app, thread, id)
        if (still()) this.close()
        return
      }
      if (title === "agent") {
        const now = catalog.selection(thread)?.provider ?? ""
        const agent = agentRows(catalog, now).find((one) => one.id === id)
        if (!agent) throw new Error("the list has changed")
        if (!agent.enabled) throw new Error(`${agent.label} is ${agent.help}`)
        // The core asks the user first. What was done, the server says in the thread.
        if (id !== now) await link.swapAgent(thread, id)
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
        this.open("effort", efforts, current)
        return
      }
      await link.select(thread, { options: { [EFFORT]: id } })
      if (still()) this.close()
    } catch (error) {
      if (this.opened === mine) this.chosen = false
      this.app.tells.tell(`Could not set the ${title}: ${(error as Error).message}`, "warn")
    }
  }
}

/** Opens the list of coding agents this thread can go on with (`/backend`). */
export function pickAgent(app: App): void {
  const { info } = app.session
  if (!info) return
  const { catalog } = app.link
  const now = catalog.selection(info.session_id)?.provider ?? ""
  const agents = agentRows(catalog, now)
  if (!agents.some(({ id }) => id !== now)) return app.tells.tell("No other agent here can take this chat over", "warn")
  app.models.open("agent", agents, now)
}

const same = (typed: string) => (one: { value: string; label: string }) => [one.value, one.label].some((name) => name.toLowerCase() === typed.toLowerCase())

/** The effort `typed` names of `model`, by its value or label; it fails with those there are. */
function effortNamed(model: ModelEntry | undefined, typed: string): string {
  const efforts = (model ? effortRows(model) : []).map(({ id, label }) => ({ value: id, label }))
  const found = efforts.find(same(typed))
  if (found) return found.value
  throw new Error(efforts.length > 0 ? `The effort is one of ${efforts.map(({ value }) => value).join(", ")}` : "This model has no efforts")
}

/** The model the thread shown runs on, as the catalog lists it. */
function modelNow({ session, link: { catalog } }: App): ModelEntry | undefined {
  const thread = session.info?.session_id
  const now = thread === undefined ? undefined : catalog.selection(thread)
  return now && catalog.models({ thread: thread! }).find(({ provider, id }) => provider === now.provider && id === now.model)
}

const pick = (app: App, what: string, choice: Parameters<App["link"]["select"]>[1]) => {
  const { info } = app.session
  if (info) void app.link.select(info.session_id, choice).catch((error: Error) => app.tells.tell(`Could not set the ${what}: ${error.message}`, "warn"))
}

/** `/model opus` or `/model opus high`: a model by its id or label, of the thread's agent first, and an effort of it. It fails with why it cannot, before anything is set. */
export function modelTyped(app: App, words: string): () => void {
  const { catalog } = app.link
  const thread = app.session.info?.session_id ?? ""
  const own = catalog.selection(thread)?.provider
  const rows = modelRows(catalog, thread).map(({ model }) => ({ value: model.id, label: model.label, model }))
  rows.sort((a, b) => Number(b.model.provider === own) - Number(a.model.provider === own))
  const named = (typed: string) => rows.find(same(typed))?.model
  const [, first, last] = /^(.*\S)\s+(\S+)$/.exec(words) ?? []
  const whole = named(words)
  const model = whole ?? (first === undefined ? undefined : named(first))
  if (!model) throw new Error(rows.length > 0 ? `There is no model ${words}: /model shows the list` : "The server lists no models for this thread")
  const options: Record<string, string> = whole ? {} : { [EFFORT]: effortNamed(model, last!) }
  return () => pick(app, "model", { provider: model.provider, model: model.id, options })
}

/** `/effort high`. It fails with why it cannot. */
export function effortTyped(app: App, typed: string): () => void {
  const effort = effortNamed(modelNow(app), typed)
  return () => pick(app, "effort", { options: { [EFFORT]: effort } })
}

/** Opens the list of the efforts of the thread's model (`/effort`). */
export function pickEffort(app: App): void {
  const { info } = app.session
  if (!info) return
  const model = modelNow(app)
  const efforts = model ? effortRows(model) : []
  if (efforts.length === 0) return app.tells.tell("This thread's model has no efforts", "warn")
  const had = app.link.catalog.selection(info.session_id)?.options[EFFORT]
  app.models.open("effort", efforts, efforts.some(({ id }) => id === had) ? had : model!.options.find(({ id }) => id === EFFORT)?.default)
}

/** Opens the list of models (`/model`). */
export function pickModel(app: App): void {
  const { info } = app.session
  if (!info) return
  const { catalog } = app.link
  const rows = modelRows(catalog, info.session_id)
  if (rows.length === 0) return app.tells.tell("The server lists no models for this thread", "warn")
  const now = catalog.selection(info.session_id)
  app.models.open("model", rows, now ? `${now.provider}/${now.model}` : undefined)
}
