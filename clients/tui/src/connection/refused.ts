// What the TUI shows when the server ends the link for good (client parity,
// design section 4: a version mismatch is refused, never warned). The SDK
// decides which codes end the link (`FATAL_CODES`); the TUI keeps no list of
// its own and adds no words of its own.

import { FATAL_CODES, type H7Error } from "@h7/client"

/** The error's message and, when not empty, its `next` on its own line, both
 * exactly as the SDK gives them. Undefined for any code the SDK does not
 * treat as fatal, so the caller can show its usual lost-connection text. */
export function refusalText(error: Pick<H7Error, "code" | "message" | "next">): string | undefined {
  if (!FATAL_CODES.has(error.code)) return undefined
  return error.next ? `${error.message}\n${error.next}` : error.message
}
