// The server's notices the user can clear (H7 0.6 `notices.clear`): those of
// its notices service. Others go when what they are about does.

import { noticeIdOf } from "@h7/client"

import type { App } from "./app"

export const clearable = (id: string | undefined): id is string => id !== undefined && noticeIdOf(id) !== undefined

/** Clears notice `id` for every window; it goes once the server says it did. */
export async function clearNotice({ link, tells }: Pick<App, "link" | "tells">, id: string): Promise<void> {
  try {
    if (!(await link.clearNotice?.(id))) tells.tell("This notice cannot be cleared", "warn")
  } catch (error) {
    tells.tell(`Could not clear the notice: ${(error as Error).message}`, "warn")
  }
}
