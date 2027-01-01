// The window's connection from the start: the first one, and the one the
// user asks for once the link has given up. The app shown stays until the
// new connection is up, so its chat can still be read.

import type { ServerLink as Link } from "../connection/link"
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
  /** What a server that the Rust core started lacks, until the user has read it: "claude", which it will not find, or "shell", what the login shell sets. */
  lacks: readonly string[] = []
  /** The epoch of the server they are about; none until the connection to it is up. */
  private lacksIn: number | undefined

  /** `connect` starts the server if none listens; `make` puts an app on the link. */
  constructor(
    private readonly connect: () => Promise<Link>,
    private readonly make: (link: Link) => App,
  ) {}

  /** The Rust core started a server, which will not find these; none: it finds all it needs, whatever the one before lacked. */
  lacking(programs: readonly string[]) {
    this.lacks = programs
    this.lacksIn = undefined
    this.watch.changed()
  }

  dismissLacks() {
    if (this.lacks.length === 0) return
    this.lacks = []
    this.watch.changed()
  }

  /** The server of a new connection. Nobody says what another one lacks that this app did not start. */
  private met(epoch: number) {
    this.lacksIn ??= epoch
    if (this.lacksIn !== epoch) this.dismissLacks()
  }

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
    this.met(app.link.epoch)
    app.link.onBack(() => {
      this.met(app.link.epoch)
      // Why a try failed says nothing of a connection lost after it.
      if (this.failed === undefined) return
      this.failed = undefined
      this.watch.changed()
    })
    const old = this.app
    // The new app opens the thread as after a drop.
    if (old) app.takeOver(old)
    old?.link.close()
    this.app = app
    this.trying = false
    this.watch.changed()
    await app.enter()
  }
}
