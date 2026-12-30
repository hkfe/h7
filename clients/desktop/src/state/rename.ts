// Renaming the chat shown, from its title in the top bar (../ui/rename.tsx).
// The name goes out as `/rename <name>`: on H7 0.6 a call to the thread, on
// 0.5 the `chats` plugin's. It shows at once,
// and until the thread's record has another; a failure is told and the words
// are back in the field.

import { isStored } from "../connection/read_only"
import type { SessionInfo } from "../protocol"
import { oneLine } from "../view/unseen"
import type { App } from "./app"
import { label } from "./threads"
import { Watch } from "./watch"

/** As many characters as H7 keeps of a name. */
export const MAX_NAME = 80

/** How long the record may take to come once the command ran. */
const KEPT_MS = 3000

/** A name as it is sent: one line, as H7 keeps it; the core refuses a control character. */
export const nameFrom = (typed: string) => typed.replace(/[\p{Cc}\s]+/gu, " ").trim()

/** The chat of `info`, if a name for it would show: a thread without one has nothing to name yet, one a plugin runs has the plugin's name, and one made outside H7 can only be read. */
export const renames = (info: SessionInfo | undefined) => (info && (info.background?.name || isStored(info)) ? undefined : (info?.chat_id ?? undefined))

/** For one chat, as long as it is shown. */
export class Rename {
  /** `shown` or `draft` changed. */
  readonly watch = new Watch()
  /** What the field starts with; none while it is closed. */
  draft: string | undefined
  /** The newest record of the chat. */
  private info: SessionInfo
  /** The title when the field opened: leaving it so changes nothing. */
  private was = ""
  /** The name on its way, and the title the record had before it. */
  private given: { name: string; before: string } | undefined
  /** The last name given, on its way or not. */
  private last: Rename["given"]
  /** The chat is not shown any more: there is no field for the words. */
  private left = false
  private readonly unhear: () => void

  constructor(
    private readonly app: App,
    private readonly chat: string,
  ) {
    this.info = app.session.info!
    this.unhear = app.session.watch.on(() => this.follow())
  }

  get shown(): string {
    return this.given ? oneLine(this.given.name) : label(this.info)
  }

  private follow() {
    const { info } = this.app.session
    if (info?.chat_id !== this.chat) return
    this.info = info
    if (this.given && label(info) !== this.given.before) this.given = undefined
    this.watch.changed()
  }

  open() {
    this.draft = this.was = this.shown
    this.watch.changed()
  }

  cancel() {
    this.draft = undefined
    this.watch.changed()
  }

  /** Sends what the field says; empty or as it was, nothing. It never rejects: a failure is told. */
  async save(typed: string): Promise<void> {
    if (this.draft === undefined) return
    const name = nameFrom(typed)
    this.draft = undefined
    if (name === "" || name === nameFrom(this.was)) return this.watch.changed()
    const given = { name, before: label(this.info) }
    this.given = this.last = given
    this.watch.changed()
    const { session_id, cwd } = this.info
    try {
      const { handled } = await this.app.link.request({ type: "command.run", session_id, cwd, name: "rename", args: name })
      if (!handled) throw new Error("the chats plugin is off")
      // Until then the title would say what is not so.
      setTimeout(() => this.given === given && !this.left && this.failed(given, "H7 did not keep the name"), KEPT_MS)
    } catch (error) {
      this.failed(given, (error as Error).message)
    }
  }

  private failed(given: { name: string; before: string }, why: string) {
    if (this.left) return this.app.tells.tell(`Could not rename the chat to “${oneLine(given.name)}”: ${why}`, "warn")
    this.app.tells.tell(`Could not rename the chat: ${why}`, "warn")
    // Another name was given since: these words are not wanted any more.
    if (this.last !== given) return
    this.given = undefined
    this.was = this.shown
    this.draft ??= given.name
    this.watch.changed()
  }

  /** The chat goes out of sight: what the field says is saved, as when it is left. */
  leave(typed: string | undefined) {
    if (typed !== undefined) void this.save(typed)
    this.left = true
    this.unhear()
  }
}
