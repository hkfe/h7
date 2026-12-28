// A pick-list with a filter: the chat picker (Ctrl+R, /resume) and
// plugin pick-lists.

import type { Chat } from "../model"
import { byFolder, folderKey } from "./folders"

export class Picker<T> {
  filter = ""
  selected = 0

  constructor(
    readonly items: T[],
    private matches: (item: T, filter: string) => boolean,
  ) {}

  /** The items matching the filter. */
  visible(): T[] {
    const filter = this.filter.toLowerCase()
    return filter ? this.items.filter((item) => this.matches(item, filter)) : this.items
  }

  chosen(): T | undefined {
    return this.visible()[this.selected]
  }

  /** The chosen item's index in `items`. */
  chosenIndex(): number | undefined {
    const chosen = this.chosen()
    return chosen === undefined ? undefined : this.items.indexOf(chosen)
  }

  typeChar(c: string) {
    this.filter += c
    this.selected = 0
  }

  backspace() {
    this.filter = [...this.filter].slice(0, -1).join("")
    this.selected = 0
  }

  moveBy(step: number) {
    const count = this.visible().length
    if (count > 0) this.selected = Math.min(count - 1, Math.max(0, this.selected + step))
  }
}

/** The title a chat shows: its H7 name, else its title. */
export const chatTitle = (chat: Chat) => chat.name || chat.title

/**
 * The chats grouped by folder, the window's folder (`here`) first, then
 * each folder where its first chat is; within a folder, in the order given.
 */
export function byChatFolder(chats: readonly Chat[], here?: string): Chat[] {
  const groups = byFolder(chats, (c) => c.cwd)
  const mine = here === undefined ? -1 : groups.findIndex((g) => folderKey(g.folder) === folderKey(here))
  if (mine > 0) groups.unshift(...groups.splice(mine, 1))
  return groups.flatMap((g) => g.items)
}

/** A picker over chats, grouped by folder (`here` first), matching title, id prefix or folder. */
export function chatPicker(chats: Chat[], here?: string): Picker<Chat> {
  return new Picker(
    byChatFolder(chats, here),
    (chat, filter) =>
      chatTitle(chat).toLowerCase().includes(filter) ||
      chat.id.startsWith(filter) ||
      chat.cwd.toLowerCase().includes(filter),
  )
}

/** How long ago, in words for lists: now, 2m, 1h, yesterday, 3d, 2w. */
export function ago(time: string | number, now = Date.now()): string {
  const then = new Date(time).getTime()
  const secs = Number.isNaN(then) ? 0 : Math.max(0, Math.floor((now - then) / 1000))
  if (secs < 60) return "now"
  if (secs < 3600) return `${Math.floor(secs / 60)}m`
  if (secs < 86400) return `${Math.floor(secs / 3600)}h`
  if (secs < 2 * 86400) return "yesterday"
  if (secs < 14 * 86400) return `${Math.floor(secs / 86400)}d`
  return `${Math.floor(secs / (7 * 86400))}w`
}

/** 12s, 3m 05s, 1h 02m 03s. */
export function duration(ms: number): string {
  const secs = Math.floor(ms / 1000)
  const two = (n: number) => String(n).padStart(2, "0")
  if (secs < 60) return `${secs}s`
  if (secs < 3600) return `${Math.floor(secs / 60)}m ${two(secs % 60)}s`
  return `${Math.floor(secs / 3600)}h ${two(Math.floor((secs % 3600) / 60))}m ${two(secs % 60)}s`
}
