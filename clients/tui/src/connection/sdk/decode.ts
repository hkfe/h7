// Log entries as the TUI's events (Plan 12 Task 12 fills this in once the
// thread service's schema is merged). Until then no entry is shown.

import type { Decoders } from "./types"

export function logDecoders(): Decoders {
  return { decode: () => [] }
}
