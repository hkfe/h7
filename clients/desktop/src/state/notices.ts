// The server's notices the user can clear (`notices.clear`): those of
// its notices service. Others go when what they are about does.

import { noticeIdOf } from "@h7/client"

import { plainNotice } from "../view/notice_words"
import type { App } from "./app"

export const clearable = (id: string | undefined): id is string => id !== undefined && noticeIdOf(id) !== undefined

interface Said {
  text: string
  id?: string
}

/**
 * Whether two notices are the server's two copies of one: the notices
 * service has it as it was said, the server's limits after the address of
 * the part that said it.
 */
export function copies(a: Said, b: Said): boolean {
  if (a.id === undefined || b.id === undefined || a.id === b.id) return false
  const line = plainNotice(a.text)
  if (line !== undefined) return line === plainNotice(b.text)
  if (clearable(a.id) === clearable(b.id)) return false
  const [service, other] = clearable(a.id) ? [a, b] : [b, a]
  const bare = /^h7:\/\/\S+: ([\s\S]*)$/.exec(other.text)?.[1]
  return bare !== undefined && bare === service.text
}

/** Clears notice `id` for every window; it goes once the server says it did. */
export async function clearNotice({ link, tells }: Pick<App, "link" | "tells">, id: string): Promise<void> {
  try {
    if (!(await link.clearNotice(id))) tells.tell("This notice cannot be cleared", "warn")
  } catch (error) {
    tells.tell(`Could not clear the notice: ${(error as Error).message}`, "warn")
  }
}
