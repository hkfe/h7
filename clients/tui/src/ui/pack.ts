// The pack view in the TUI (plugin API v3 spec 11.3): what a repo's
// .h7/config.toml proposes. The list goes under the input as one reply,
// every value by plugin, a refused one with the server's reason; then one
// pick answers it: every value that can apply, one of them, or none. The
// SDK's packOf reads the Prompt node; the server writes every word.

import { type Pack, packAnswer } from "@h7/client"

import type { PickOption } from "../model"

/** The pick that answers a pack: its options, and the answer each one sends. */
export interface PackPick {
  readonly title: string
  readonly options: PickOption[]
  readonly answers: string[]
}

/** The pack as lines: the question, then each plugin and its values. */
export function packText(pack: Pack): string {
  const lines = [pack.question]
  for (const group of pack.groups) {
    lines.push(group.plugin === "" ? "(no plugin)" : group.plugin)
    for (const item of group.items) lines.push(`  ${item.label}  ${item.detail}`)
  }
  return lines.join("\n")
}

/** The pick for `pack`: accept all that can apply, only one of them, or none. */
export function packPick(pack: Pack): PackPick {
  const items = pack.groups.flatMap((g) => g.items).filter((i) => !i.refused)
  const options: PickOption[] = []
  const answers: string[] = []
  if (items.length > 1) {
    options.push({ label: `Accept all ${items.length}` })
    answers.push(packAnswer(pack, pack.open))
  }
  for (const item of items) {
    options.push({ label: items.length > 1 ? `Only ${item.id}` : `Accept ${item.id}`, description: item.detail })
    answers.push(packAnswer(pack, [item.id]))
  }
  options.push({ label: "Accept none" })
  answers.push("[]")
  return { title: "This folder proposes settings", options, answers }
}
