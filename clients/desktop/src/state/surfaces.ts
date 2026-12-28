// The plugins' floats and screens in this window: which are shown,
// which one has the keys, and what goes to their plugins. The models' list
// has rules of its own (./models).
//
// What may be sent is the Rust core's to say (src-tauri/src/gate); `KNOWN`
// follows it. Those of the user's own plugins show too: the core asks the
// user about such a plugin once. Another one of H7's, and any split, is
// closed at once: nothing the user cannot see stays open.
//
// Every patch makes the events sent before it stale. So one event at a time
// goes out, a value typed meanwhile waits and only its newest is sent, and
// a key that acts on the values goes last. A value the plugin did not take
// goes again before the next Enter, which waits until it is taken: Enter
// never acts on another value than the one that shows.

import type { ViewNode } from "../protocol"
import { type KeyResult, nodeAt } from "../view/collections"
import { entriesOf, selectedAt } from "../view/list"
import type { FloatView, ScreenView, View, ViewMessage } from "../view/store"
import { oneLine } from "../view/unseen"
import type { App } from "./app"
import { pickList } from "./models"
import { ownView } from "./plugins"

/** What a view may do here, by its id up to `#w`. */
export interface Known {
  kind: "float" | "screen"
  /** What it is called where the plugin gives it no title. */
  name: string
  /** The keys that go to the plugin, before any node of the view has them. Esc always closes. */
  keys: readonly string[]
  /** Its rows are chosen one by one (`activate`). Without this, by the key `enter` if it has that, else only highlighted. */
  activates?: true
  /** Of a plugin of the user's own: a press on a row is that, whatever keys it takes. */
  own?: true
  /** What is said for a key the plugin takes and the core does not let through. */
  elsewhere?: string
  /** The command that opens it, for a view about the thread it was run in: it closes when another shows. */
  command?: string
  /** The longest text its field takes, in UTF-16 units. */
  most?: number
  /** Why Enter would change nothing now, if so: then it is not sent, and the system does not ask for nothing. */
  idle?: (tree: ViewNode) => string | undefined
}

/** The core's most for a name is 1024 bytes, and a unit is at most three. H7 keeps far less of it. */
const MAX_NAME = Math.floor(1024 / 3)

/** The agent chosen in the backend plugin's list is the thread's own, or off. Read off its row: one drawn otherwise is asked about. */
function idleAgent(tree: ViewNode): string | undefined {
  const list = tree.c?.[1]
  if (list?.t !== "List") return undefined
  const items = entriesOf(list.p.items)
  const row = list.c?.[items[selectedAt(items, list.p.selected)]?.index ?? -1]
  const [, name = "", ...about] = (row?.c ?? []).map(({ p }) => (typeof p.text === "string" ? oneLine(p.text) : ""))
  if (about.at(-1) === "(current)") return `This thread is on ${name} already`
  return about[0]?.startsWith("off: ") ? `${name} is ${about[0]}` : undefined
}

const TERMINAL = "Plugins are installed, updated, removed, reloaded, turned on or off and set up in the terminal window only"

export const KNOWN: Record<string, Known> = {
  "usage/usage": { kind: "screen", name: "Usage", keys: ["tab", "enter", "r"] },
  "usage/turns": { kind: "screen", name: "Recent turns", keys: [] },
  "chats/rename": { kind: "float", name: "Rename this chat", keys: ["enter"], command: "rename", most: MAX_NAME },
  "worktrees/worktrees": { kind: "float", name: "Worktrees", keys: [], activates: true },
  "backend/pick": { kind: "float", name: "Coding agent", keys: ["enter"], command: "backend", idle: idleAgent },
  "manager/plugins": { kind: "screen", name: "Plugins", keys: ["tab", "shift+tab", "1", "2", "3", "4", "5", "/", "enter", "backspace", "l", "c", "o", "p", "e", "w", "?", "q"], elsewhere: TERMINAL },
  "manager/plugin": { kind: "screen", name: "Plugin", keys: ["tab", "l", "c", "q"], elsewhere: TERMINAL },
  "dispatch/confirm": { kind: "float", name: "Report a problem", keys: ["enter"] },
  "dispatch/status": { kind: "float", name: "Reports", keys: [], activates: true },
}

/** The decorations drawn on rows, by view id up to `#w`, and whether a press goes to the plugin. */
export const DECORATIONS: Record<string, { activates: boolean }> = {
  // A press opens the subagent's page, as on the app's own row: nothing is sent.
  "agents/subagent-card": { activates: false },
  "approvals/matched": { activates: true },
  "thinking/about": { activates: false },
}

/** The plugins whose commands are nothing to Claude when they are off: the words are not sent to it. */
const PLUGINS: Record<string, string> = { usage: "usage", rename: "chats", wt: "worktrees", backend: "backend", plugins: "manager", dispatch: "dispatch" }

/** The bundled plugin that `/command` is of, if it is one that opens a view here. */
export const pluginOf = (command: string): string | undefined => (Object.hasOwn(PLUGINS, command) ? PLUGINS[command] : undefined)

/** `usage/usage` of `usage/usage#w3#float`. */
export const nameOf = (view: string): string => view.split("#w", 1)[0]!

/** The rule for `view`; none when it is not shown here. */
export function knownOf(view: View): Known | undefined {
  const name = nameOf(view.view)
  const own = ownView(name)
  const { surface } = view
  if (own !== undefined && (surface.kind === "float" || surface.kind === "screen")) return { kind: surface.kind, name: own, keys: surface.keys ?? [], activates: true, own: true }
  const known = Object.hasOwn(KNOWN, name) ? KNOWN[name] : undefined
  return known?.kind === view.surface.kind ? known : undefined
}

/** The rule for decoration `view`; none when it is not drawn here. */
export function decorates(view: View): { activates: boolean } | undefined {
  const name = nameOf(view.view)
  return view.surface.kind === "decoration" && Object.hasOwn(DECORATIONS, name) ? DECORATIONS[name] : undefined
}

export type Surface = FloatView | ScreenView

/** How often one event is sent again because the view changed under it. */
const TRIES = 3

/** Whether `a` and `b` are values of the same field or selection. */
const sameValue = (a: KeyResult, b: KeyResult) => a.event?.event === b.event?.event && a.path.join() === b.path.join()

export class Surfaces {
  /** What waits to be sent, by view, the oldest first. */
  private readonly waiting = new Map<string, KeyResult[]>()
  /** The values that show here and that the plugin did not take, by view: at most one of each field or selection. */
  private readonly owed = new Map<string, KeyResult[]>()
  /** The thread each command was last run in. */
  private readonly ran = new Map<string, string>()
  /** The thread each view is about, for those that are about one. */
  private readonly threads = new Map<string, string | undefined>()

  constructor(private readonly app: App) {
    app.session.watch.on(() => this.follow())
  }

  /** The views that show, from the bottom up: a screen lies over every float. */
  get open(): Surface[] {
    const { views } = this.app
    return [...views.floats(), ...views.screens()].filter(knownOf)
  }

  /** The view that has the keys: the newest screen, else the newest float; not the models' list. */
  get top(): Surface | undefined {
    return this.open.at(-1)
  }

  /** `/command` is run in thread `session_id`: what it opens is about that one, whatever shows by then. */
  runs(command: string, session_id: string) {
    this.ran.set(command, session_id)
  }

  /** A view message was taken in; `resynced`: a mount this page asked for, of the view as it was. */
  viewed(message: ViewMessage, resynced = false): void {
    const { views, session } = this.app
    const id = message.view
    const fresh = message.type === "view.mount" && !resynced
    // What waited was for the view before this one.
    if (message.type === "view.unmount" || fresh) this.forget(id)
    this.settle(id)
    // An older value the server says again must not undo what was typed since.
    for (const { path, set } of [...(this.owed.get(id) ?? []), ...(this.waiting.get(id) ?? [])]) if (set) views.setProps(id, path, set)
    if (message.type === "view.unmount") return void this.threads.delete(id)
    const view = views.get(id)
    const command = view && knownOf(view)?.command
    if (fresh && command !== undefined) this.threads.set(id, this.ran.get(command) ?? session.info?.session_id)
    this.shut()
    this.follow()
  }

  /** Does what a key or a press in view `id` did: here at once, and at its plugin in turn. */
  act(id: string, did: KeyResult): void {
    if (did.set && this.app.views.setProps(id, did.path, did.set)) this.app.viewsWatch.changed()
    if (!did.event) return
    if (did.event.event === "activate") {
      const view = this.app.views.get(id)
      const known = view && knownOf(view)
      if (!known?.own && known?.keys.includes("enter")) return this.press(id, "enter")
      if (!known?.activates) return
    }
    this.queue(id, did)
  }

  /** Whether `key` goes to the plugin of `view` before any node has it: only one the plugin asked for too. */
  hears(view: Surface, key: string): boolean {
    return (knownOf(view)?.keys.includes(key) && view.surface.keys?.includes(key)) === true
  }

  /** Sends surface key `key` of view `id`, after all that waits. */
  press(id: string, key: string): void {
    const view = this.app.views.get(id)
    if (!view || !this.hears(view as Surface, key)) return
    // One Enter that waits, for the user's yes in a dialog say, is enough.
    if (key === "enter" && this.waiting.get(id)?.some(({ event }) => event?.event === "key" && event.value === key)) return
    if (key === "enter") {
      const why = knownOf(view)?.idle?.(view.tree)
      if (why !== undefined) return this.app.tells.tell(why)
      for (const did of this.owed.get(id) ?? []) this.queue(id, did)
      this.owed.delete(id)
    }
    this.queue(id, { path: [], event: { event: "key", value: key } })
  }

  /** Closes view `id` here at once, and tells its plugin. What waits for it is dropped. */
  close(id: string): void {
    const view = this.app.views.get(id)
    if (!view) return
    this.forget(id)
    this.threads.delete(id)
    this.app.views.close(id)
    this.app.viewsWatch.changed()
    // It fails when the view has just gone: then it is closed.
    this.app.link.request({ type: "view.event", view: id, node: [], event: "key", value: "esc", rev: view.rev }).catch(() => {})
  }

  /** Closes all that show, the one on top first. */
  closeAll(): void {
    for (const { view } of this.open.reverse()) this.close(view)
  }

  /** Presses decoration `id`. */
  activate(id: string): void {
    const view = this.app.views.get(id)
    if (!view || !decorates(view)?.activates) return
    this.app.link.request({ type: "view.event", view: id, node: [], event: "activate", rev: view.rev }).catch((error: Error) => this.failed(error))
  }

  /** The connection dropped: nothing that waited goes to the next server. */
  lost(): void {
    this.waiting.clear()
    this.owed.clear()
    this.threads.clear()
    this.ran.clear()
  }

  /** Closes what this window does not show, and says so. */
  private shut() {
    const { views } = this.app
    for (const view of [...views.floats(), ...views.splits(), ...views.screens()]) {
      if (knownOf(view) || pickList(view)) continue
      this.close(view.view)
      this.app.tells.tell(`This window does not show what the plugin ${nameOf(view.view).split("/", 1)[0]} opened: open it in the terminal window`, "warn")
    }
  }

  /** Closes a view about one thread once another was asked for or shows, or a subagent's page. */
  private follow() {
    const { info, viewing, switching } = this.app.session
    for (const [id, thread] of [...this.threads]) if (thread !== info?.session_id || viewing !== undefined || switching !== undefined) this.close(id)
  }

  /** Drops what waits for view `id`, and what it did not take. */
  private forget(id: string) {
    this.waiting.delete(id)
    this.owed.delete(id)
  }

  /** The plugin drew view `id`: a selection it did not take is gone if it drew another. What was typed stays. */
  private settle(id: string) {
    const owed = this.owed.get(id)
    const tree = this.app.views.get(id)?.tree
    if (!owed || !tree) return
    const shows = ({ path, set }: KeyResult) => Object.entries(set ?? {}).every(([prop, value]) => nodeAt(tree, path)?.p[prop] === value)
    this.owed.set(id, owed.filter((did) => did.event?.event === "change" || shows(did)))
  }

  private queue(id: string, did: KeyResult) {
    // A newer value takes the place of the one not taken.
    const owed = this.owed.get(id)
    if (owed) this.owed.set(id, owed.filter((one) => !sameValue(one, did)))
    const line = this.waiting.get(id)
    if (!line) {
      this.waiting.set(id, [did])
      return void this.send(id)
    }
    const last = line.at(-1)!
    // The first is on its way already. Only the newest value of a field or a selection counts.
    if (line.length > 1 && did.set && sameValue(last, did)) line[line.length - 1] = did
    else line.push(did)
  }

  /** Sends what waits for view `id`, one after the other. It never rejects: a failure is told. */
  private async send(id: string): Promise<void> {
    const line = this.waiting.get(id)!
    // Not closed or opened anew meanwhile (`viewed`), nor gone with the connection.
    const open = () => this.waiting.get(id) === line && this.app.views.get(id) !== undefined
    while (line.length > 0 && open()) {
      try {
        await this.say(id, line[0]!)
        line.shift()
      } catch (error) {
        if (!open()) break
        this.failed(error as Error)
        const did = line.shift()!
        // A key behind it was for what did not come about; a value still shows here, so it is sent.
        line.splice(0, line.length, ...line.filter(({ set }) => set))
        if (did.set && !line.some((one) => sameValue(one, did))) this.owed.set(id, [...(this.owed.get(id) ?? []), did])
      }
    }
    if (this.waiting.get(id) === line) this.waiting.delete(id)
  }

  /** Sends one event of view `id`, again when the view changed under it. */
  private async say(id: string, { path, event }: KeyResult): Promise<void> {
    for (let tries = 0; tries < TRIES; tries++) {
      const view = this.app.views.get(id)
      if (!view) return
      const { stale } = await this.app.link.request({ type: "view.event", view: id, node: path, event: event!.event, value: event!.value, rev: view.rev })
      if (!stale) return
    }
    throw new Error("it keeps changing")
  }

  private failed({ message }: Error) {
    // The user's own no in the core's dialog: the view stays as it is.
    if (message.startsWith("declined")) return
    this.app.tells.tell(`The plugin did not get that: ${message}`, "warn")
  }
}
