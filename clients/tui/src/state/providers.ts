// Whether the shown thread's coding agent can start, from the catalog's
// providers. A provider the server could not start (its CLI missing, too
// old, or turned off) is in the catalog disabled, with the server's reason
// and its next step. The home screen and `/model` say it, so a first run
// without a working agent says why before the first message fails.

import type { ProviderEntry } from "@h7/client"

/**
 * Why the agent cannot start, in the server's words: the thread's own
 * provider when it has one, else the first when none can start. Nothing
 * when it can, or while the server has listed no providers yet.
 */
export function agentTrouble(providers: readonly ProviderEntry[], selected?: string): string | undefined {
  const off = (p: ProviderEntry) => `${p.label || p.id} cannot start: ${p.reason || "it is off"}`
  if (selected) {
    const mine = providers.find((p) => p.id === selected)
    return mine && !mine.enabled ? off(mine) : undefined
  }
  if (providers.length === 0 || providers.some((p) => p.enabled)) return undefined
  return off(providers[0]!)
}
