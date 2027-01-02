// The pack view in the TUI (plugin API v3 spec 11.3 and 17.7): what a
// repo's .h7/config.toml and .h7/plugins.lock propose, settings and a team
// pack's plugins and rules. The list goes under the input as one reply,
// every value by heading, a refused one with the server's reason; then one
// pick answers it: every value that can apply, one of them, or none. An
// accepted plugin then asks to install as any install does. The SDK's
// packOf reads the Prompt node; the server writes every word.

import { type Pack, type PackItem, packAnswer } from "@h7/client"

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

/** How a pick row names `item`: a setting by its id, a plugin or rule by the server's line. */
function named(item: PackItem): string {
  return item.kind === "setting" ? item.id : item.label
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
    options.push({ label: items.length > 1 ? `Only ${named(item)}` : `Accept ${named(item)}`, description: item.detail })
    answers.push(packAnswer(pack, [item.id]))
  }
  options.push({ label: "Accept none" })
  answers.push("[]")
  return { title: pack.team ? "This folder proposes a team pack" : "This folder proposes settings", options, answers }
}
