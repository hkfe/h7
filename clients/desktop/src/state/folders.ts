// The folder the next new thread starts in: one the server named on this
// connection, or one the user picked in the system's dialog. The Rust core
// takes no other.

import type { Native } from "../connection/native"
import { folderOf, type Threads } from "./threads"
import { Watch } from "./watch"

/** The most folders to choose from: past it, the system's dialog finds the rest. */
const MOST = 12

export class Folders {
  /** `picking` or `problem` changed; `current` and `list` come with `threads.watch`. */
  readonly watch = new Watch()
  /** The system's dialog is up. */
  picking = false
  /** Why no folder was picked, if not because the user cancelled. */
  problem: string | undefined
  /** Picked in the dialog, the latest first: the core knows them as long as the app runs. */
  private picked: readonly string[] = []
  /** Where a thread starts while none was shown and no folder chosen. */
  private first: string | undefined
  /** The dialog's answer, for whoever takes this one's place meanwhile. */
  private asked: Promise<string | null> | undefined

  constructor(
    private readonly threads: Threads,
    private readonly native: Native,
  ) {}

  /** The folders to offer, no folder twice: the current one, the picked ones, then the latest used. */
  list(): string[] {
    const now = this.current()
    const seen = new Set<string>()
    const all = [...(now === undefined ? [] : [now]), ...this.picked, ...this.used()]
    return all.filter((cwd) => !seen.has(folderOf(cwd)) && seen.add(folderOf(cwd))).slice(0, MOST)
  }

  /** Where a new thread starts now: in the folder chosen, or of the thread shown last; none until a folder is known. */
  current(): string | undefined {
    const { threads } = this
    if (threads.folder) return threads.folder
    if (this.first !== undefined) return this.first
    const latest = this.picked[0] ?? this.used()[0]
    // Once all is listed it stays: work in another window must not move it under the user's hands.
    if (threads.chatsListed || threads.chatsProblem !== undefined) this.first = latest
    return latest
  }

  /** The folders of the threads and the chats, the latest used first. A plugin's background threads are not the user's. */
  private used(): string[] {
    const { sessions, chats } = this.threads
    const own = sessions.filter((s) => !s.background)
    const used = [...own.map((s) => ({ cwd: s.cwd, at: s.since_ms ?? 0 })), ...(chats ?? []).map((c) => ({ cwd: c.cwd, at: c.updated_at }))]
    return used.filter((u) => u.cwd !== "").sort((a, b) => b.at - a.at).map((u) => u.cwd)
  }

  /** The next thread starts in `folder`; the home screen lists its chats. */
  choose(folder: string) {
    this.threads.folder = folder
    this.problem = undefined
    this.watch.changed()
    this.threads.watch.changed()
  }

  /** Asks for a folder in the system's dialog. It never rejects. */
  async pick(): Promise<void> {
    if (this.picking) return
    this.asked = this.native.pickFolder()
    await this.answered(this.asked)
  }

  private async answered(asked: Promise<string | null>): Promise<void> {
    this.picking = true
    this.problem = undefined
    this.watch.changed()
    try {
      const folder = await asked
      if (folder !== null) {
        this.picked = [folder, ...this.picked.filter((one) => one !== folder)]
        this.choose(folder)
      }
    } catch (error) {
      this.problem = typeof error === "string" ? error : ((error as { message?: string } | null)?.message ?? "no folder was picked")
    }
    this.picking = false
    this.asked = undefined
    this.watch.changed()
  }

  /** Takes the place of `old`, whose connection is gone for good; also of its dialog, if that is still up. */
  takeOver(old: Folders) {
    this.threads.folder ??= old.threads.folder
    this.picked = old.picked
    this.first = old.first
    this.problem = old.problem
    if (old.asked) void this.answered(old.asked)
  }
}
