// What the server and the plugins ask of this window (src/connection/intents.ts):
// a view opens where the user would have opened it, and once the user leaves
// it, its plugin is told.

import { type IntentLink, viewKey, type WindowView } from "../connection/intents"
import type { App } from "./app"
import { pickAgent, pickEffort, pickModel } from "./models"
import { Watch } from "./watch"
import { LIST } from "./plugin_ui"

/** The panels that intents open; the window has others. */
export type IntentPanel = "keys" | "settings" | "log" | "pack"

/** What the window does for it (src/ui/window.tsx). */
export interface WindowPlaces {
  /** Closes what lies over the thread's place. */
  clear(): void
  show(panel: IntentPanel): void
  /** The panel that shows, if any. */
  panel(): string | undefined
}

export class IntentViews {
  /** Set by the window. */
  places: WindowPlaces | undefined
  /** The plugin whose log the panel shows, and what it says once it is read. */
  log: { plugin: string; text?: string; problem?: string } | undefined
  readonly watch = new Watch()
  /** The views opened, and whether each was on the screen yet: a thread takes a moment. */
  private readonly opened = new Map<string, { view: WindowView; seen: boolean }>()

  constructor(
    private readonly app: App,
    private readonly link: IntentLink | undefined,
  ) {
    link?.onView((does, view) => (does === "open" ? this.open(view) : this.close(view)))
    for (const { watch } of [app.pluginUi, app.models, app.session]) watch.on(() => this.look())
  }

  /** Also a button of the window's own (src/ui/notice.tsx): no plugin is told when that view closes. */
  open(view: WindowView) {
    const { app, places } = this
    switch (view.kind) {
      case "mount":
        places?.clear()
        app.pluginUi.show(view.address, app.composer.draft.text === "")
        break
      case "thread":
        places?.clear()
        app.pluginUi.leave()
        app.showThread(view.thread)
        break
      case "plugins":
        places?.clear()
        app.pluginUi.open()
        break
      case "settings":
        places?.show("settings")
        break
      case "help":
        places?.show("keys")
        break
      case "pack":
        places?.show("pack")
        break
      case "log":
        this.readLog(view.plugin)
        places?.show("log")
        break
      case "picker":
        if (!this.pick(view.option)) return
    }
    this.opened.set(viewKey(view), { view, seen: false })
    this.look()
  }

  /** The views on the screen that intents opened, by `viewKey`. */
  shown(): string[] {
    return [...this.opened].flatMap(([key, { view }]) => (this.shows(view) ? [key] : []))
  }

  /** Reads `plugin`'s log for the panel, anew each time it is asked for. */
  private readLog(plugin: string) {
    const mine = (this.log = { plugin })
    const put = (more: { text: string } | { problem: string }) => {
      if (this.log !== mine) return
      this.log = { plugin, ...more }
      this.watch.changed()
    }
    this.watch.changed()
    void this.link?.readLog(plugin).then((text) => put({ text }), (error: Error) => put({ problem: error.message }))
  }

  /** Opens the list of `option`; false when nothing here can be closed again. */
  private pick(option: string): boolean {
    const { app, places } = this
    const { catalog } = app.link
    if (catalog.settings().some((one) => one.id === option)) {
      places?.show("settings")
      return places !== undefined
    }
    const say = (why: string) => (app.tells.tell(`Could not open the list of ${option}: ${why}`, "warn"), false)
    if (!app.session.info) return say("no chat is open")
    places?.clear()
    if (option === "backend") pickAgent(app)
    else if (option === "model") pickModel(app)
    else if (option === "effort") pickEffort(app)
    else if (option === "mode") app.modeAsked.changed()
    else return say("this chat has none")
    return app.models.list !== undefined
  }

  private close(view: WindowView) {
    const { app } = this
    const shows = this.shows(view)
    // First: the plugin closed it, not the user.
    this.opened.delete(viewKey(view))
    if (!shows) return
    if (view.kind === "mount" || view.kind === "plugins") app.pluginUi.leave()
    else if (view.kind === "thread") app.newThread()
    else if (view.kind === "picker" && app.models.list) app.models.close()
    else this.places?.clear()
  }

  /** Whether `view` is on the screen. */
  private shows(view: WindowView): boolean {
    const { app } = this
    switch (view.kind) {
      case "mount":
        return app.pluginUi.page === view.address
      case "thread":
        return app.session.info?.session_id === view.thread
      case "plugins":
        return app.pluginUi.page === LIST
      case "settings":
        return this.places?.panel() === "settings"
      case "help":
        return this.places?.panel() === "keys"
      case "pack":
        return this.places?.panel() === "pack"
      case "log":
        return this.places?.panel() === "log" && this.log?.plugin === view.plugin
      case "picker":
        return app.models.list !== undefined || this.places?.panel() === "settings"
    }
  }

  /** Something changed on the screen: what went from it was closed by the user. */
  look() {
    for (const [key, one] of [...this.opened]) {
      if (this.shows(one.view)) one.seen = true
      else if (one.seen) {
        this.opened.delete(key)
        // One its plugin took away itself was not closed by the user.
        if (one.view.kind !== "mount" || this.app.pluginUi.mount(one.view.address)) this.link?.closed(one.view)
      }
    }
  }
}
