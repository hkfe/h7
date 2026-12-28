// Unsent drafts on disk, through the Rust core (src-tauri/src/drafts.rs):
// what each is there, and when it is written. Which draft belongs to which
// thread is the composer's.

import type { Native } from "../connection/native"
import type { Chip, Draft } from "./attachments"

/** A draft and what finds its thread again. */
export interface OnDisk {
  readonly draft: Draft
  /** The chat's id; none for a thread nobody wrote in yet, nor on the home screen. */
  readonly chat_id?: string
  readonly session_id?: string
  /** It is in no box: Up brings it back. Its own id. */
  readonly up?: string
  /** What the thread was called. */
  readonly label: string
}

/** The home screen's draft: no id has this name. */
const HOME_NAME = "_home"
/** Written this long after the first change that is not: typing on does not put it off. One with a lot to write, later. */
const PAUSE_MS = 300
const LONG_PAUSE_MS = 2000
const LONG = 100_000

/** The name `one` has on disk. */
export const nameOf = (one: OnDisk): string => (one.up === undefined ? fileOf(one.chat_id ?? one.session_id ?? HOME_NAME) : `_up-${one.up}`)

/** `id` as part of a file's name, as the core takes it. On H7 0.6 it is the thread's address: its last part tells it from the others. */
function fileOf(id: string): string {
  const own = id.startsWith("h7://") ? id.slice(id.lastIndexOf("/") + 1) : id
  return own.replace(/[^A-Za-z0-9_-]/g, (c) => `_${c.codePointAt(0)!.toString(16)}`)
}

const same = (a: OnDisk | undefined, b: OnDisk) => a !== undefined && a.draft === b.draft && a.session_id === b.session_id && a.label === b.label

export class DraftsOnDisk {
  /** What is on disk, or will be once `write` is done. */
  private kept = new Map<string, OnDisk>()
  /** The names whose file is not yet what `kept` says. */
  private readonly changed = new Set<string>()
  private timer: ReturnType<typeof setTimeout> | undefined
  private writing: Promise<void> | undefined
  /** Nothing is taken off the disk before what is there was read. */
  private loaded = false

  /** `failed` is told once that drafts cannot be kept. */
  constructor(
    private readonly native: Pick<Native, "loadDrafts" | "keepDraft">,
    public failed: (why: string) => void = () => {},
  ) {}

  /** What the last window left. It never rejects. */
  async load(): Promise<OnDisk[]> {
    let files: { name: string; text: string }[] = []
    try {
      files = await this.native.loadDrafts()
    } catch (error) {
      this.failed(`Drafts are not kept on disk: ${(error as Error).message}`)
    }
    const found: OnDisk[] = []
    for (const { name, text } of files) {
      const one = read(text)
      // One of a newer version stays there as it is.
      if (!one || nameOf(one) !== name) continue
      found.push(one)
      if (!this.kept.has(name)) this.kept.set(name, one)
    }
    this.loaded = true
    return found
  }

  /** From now on exactly `all` are kept. */
  keep(all: Iterable<OnDisk>) {
    if (!this.loaded) return
    const now = new Map<string, OnDisk>()
    for (const one of all) if (!now.has(nameOf(one))) now.set(nameOf(one), one)
    let size = 0
    let gone = false
    for (const [name, one] of now) {
      if (same(this.kept.get(name), one)) continue
      this.changed.add(name)
      size += one.draft.chips.reduce((sum, chip) => sum + (chip.kind === "image" ? chip.image.data : chip.text).length, one.draft.text.length)
    }
    for (const name of this.kept.keys()) {
      if (now.has(name)) continue
      this.changed.add(name)
      gone = true
    }
    this.kept = now
    if (this.changed.size === 0) return
    // One that was sent goes at once: it must not come back as unsent.
    if (gone) return void this.flush()
    this.timer ??= setTimeout(() => void this.flush(), size > LONG ? LONG_PAUSE_MS : PAUSE_MS)
  }

  /** Writes what is not written yet, now. It never rejects. */
  flush(): Promise<void> {
    clearTimeout(this.timer)
    this.timer = undefined
    this.writing ??= this.write().finally(() => {
      this.writing = undefined
      // It changed as the last was written.
      if (this.changed.size > 0) void this.flush()
    })
    return this.writing
  }

  /** One after the other: an older text never lands on a newer one. */
  private async write() {
    let failed: string | undefined
    for (let name = first(this.changed); name !== undefined; name = first(this.changed)) {
      this.changed.delete(name)
      const one = this.kept.get(name)
      try {
        await this.native.keepDraft(name, one ? JSON.stringify(one) : null)
      } catch (error) {
        failed ??= (error as Error).message
      }
    }
    if (failed === undefined) return
    this.failed(`This draft is not kept on disk: ${failed}`)
    // Once: with a full disk each word typed would say it again.
    this.failed = () => {}
  }
}

const first = (names: Set<string>): string | undefined => names.values().next().value

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null
const isText = (value: unknown): value is string => typeof value === "string"

/** What a file says, if all of it is what this version writes. */
function read(file: string): OnDisk | undefined {
  let value: unknown
  try {
    value = JSON.parse(file)
  } catch {
    return undefined
  }
  if (!isRecord(value) || !isRecord(value.draft) || !isText(value.label)) return undefined
  const { chat_id, session_id, up, label } = value
  const { text, chips, sent } = value.draft
  if (!isText(text) || !Array.isArray(chips) || !chips.every(isChip)) return undefined
  if ((chat_id !== undefined && !isText(chat_id)) || (session_id !== undefined && !isText(session_id))) return undefined
  if (up !== undefined && !isText(up)) return undefined
  if (sent !== undefined && !(isRecord(sent) && isText(sent.session_id) && isText(sent.id))) return undefined
  return { draft: { text, chips, ...(sent ? { sent: sent as Draft["sent"] } : {}) }, chat_id, session_id, up, label }
}

function isChip(value: unknown): value is Chip {
  if (!isRecord(value) || !isText(value.mark)) return false
  if (value.kind === "text") return isText(value.text)
  return value.kind === "image" && isRecord(value.image) && isText(value.image.media_type) && isText(value.image.data)
}
