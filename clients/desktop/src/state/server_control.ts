// The server itself: stopping it, and the update it waits for. The Rust
// core asks the user in a system dialog before a stop, naming the chats
// that would stop with it; the app starts no server again by itself
// (../ui/says.ts `linkSays` offers it).

import type { App } from "./app"
import { refusal } from "./asks"
import { Watch } from "./watch"

/** What a stop is refused with when a chat got to work meanwhile (commands.toml). */
const THREADS_BUSY = "h7/command_threads_busy"

export class ServerControl {
  readonly watch = new Watch()
  /** A stop is on its way: the system's dialog waits. */
  stopping = false
  /** The version `h7 update` waits to switch to, once no chat works; none while no update waits. It stays after the server stopped for it. */
  update: string | undefined

  constructor(private readonly app: App) {
    app.link.onUpdate?.((version) => {
      // The server that waited is gone: the update goes on.
      if (version === undefined && !app.link.up) return
      this.update = version
      this.watch.changed()
    })
  }

  get canStop(): boolean {
    return this.app.link.stopServer !== undefined && this.app.status === "connected"
  }

  /** A server is there again: it says its own update. */
  back() {
    if (this.update === undefined) return
    this.update = undefined
    this.watch.changed()
  }

  /** Stops the server, if the user says yes to the core. While no chat works it stops only if that is still so. */
  async stop(): Promise<void> {
    const { link, tells, sessions } = this.app
    if (this.stopping || !this.canStop) return
    this.stopping = true
    this.watch.changed()
    tells.tell("Answer in the system's dialog")
    try {
      await link.stopServer?.(!sessions.some((one) => one.busy || one.waiting))
      tells.clear()
    } catch (error) {
      const said = refusal(error as Error)
      const { details, message } = error as { details?: { code?: unknown }; message: string }
      if (said.kind === "declined") tells.tell("h7-server runs on")
      else if (details?.code === THREADS_BUSY) tells.tell("A chat started to work, so h7-server runs on", "warn")
      else tells.tell(said.kind === "busy" || said.kind === "link" ? said.text : `h7-server was not stopped: ${message}`, "error")
    } finally {
      this.stopping = false
      this.watch.changed()
    }
  }
}
