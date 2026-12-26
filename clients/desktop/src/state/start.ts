// The window's connection from the start: the first one, and the one the
// user asks for once the link has given up. The app shown stays until the
// new connection is up, so its chat can still be read.

import type { Link } from "../connection/link"
import type { App } from "./app"
import { Watch } from "./watch"

export class Start {
  /** Any field below changed. */
  readonly watch = new Watch()
  /** None until the first connection is up. */
  app: App | undefined
  /** Why the last try failed; none while one runs. */
  failed: string | undefined
  /** A connection is being made. */
  trying = false

  /** `connect` starts the server if none listens; `make` puts an app on the link. */
  constructor(
    private readonly connect: () => Promise<Link>,
    private readonly make: (link: Link) => App,
  ) {}

  /** Connects from the start; asked again meanwhile, it does nothing. It never rejects. */
  async begin(): Promise<void> {
    if (this.trying) return
    this.trying = true
    this.failed = undefined
    this.watch.changed()
    let app: App
    try {
      app = this.make(await this.connect())
    } catch (error) {
      this.trying = false
      // Unless the link shown came back by itself meanwhile.
      if (this.app?.status !== "connected") this.failed = (error as Error).message
      this.watch.changed()
      return
    }
    // Why a try failed says nothing of a connection lost after it.
    app.link.onBack(() => {
      if (this.failed === undefined) return
      this.failed = undefined
      this.watch.changed()
    })
    const old = this.app
    // The new app opens the thread as after a drop.
    if (old) {
      app.session.takeOver(old.session)
      app.asks.takeOver(old.asks)
    }
    old?.link.close()
    this.app = app
    this.trying = false
    this.watch.changed()
    await app.enter()
  }
}
