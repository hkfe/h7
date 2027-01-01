// What a folder's `.h7/config.toml` proposes (plugin API v3 spec 11.3), as a
// question of the server's: every value by plugin, then one pick that takes
// all of them, one, or none. The server writes the words of each value; one
// it refuses is listed with its reason, and cannot be picked. The same as in
// the TUI (clients/tui/src/ui/pack.ts).

import { type Pack, packAnswer } from "@h7/client"

/** The label that accepts nothing: no dialog asks again about it. */
export const ACCEPT_NONE = "Accept none"

export interface PackPick {
  title: string
  /** What each answer is sent as, with its label. */
  answers: { id: string; label: string }[]
}

export function packPick(pack: Pack): PackPick {
  const lines = [pack.question]
  for (const { plugin, items } of pack.groups) {
    lines.push(plugin || "(no plugin)", ...items.map(({ label, detail }) => `  ${label}  ${detail}`.trimEnd()))
  }
  const items = pack.groups.flatMap((group) => group.items).filter((item) => !item.refused)
  const several = items.length > 1
  return {
    title: lines.join("\n"),
    answers: [
      ...(several ? [{ id: packAnswer(pack, pack.open), label: `Accept all ${items.length}` }] : []),
      ...items.map(({ id, label }) => ({ id: packAnswer(pack, [id]), label: `${several ? "Only" : "Accept"} ${label || id}` })),
      { id: packAnswer(pack, []), label: ACCEPT_NONE },
    ],
  }
}
