// The pack view (plugin API v3 spec 11.3 and 17.7): what a repo's
// .h7/config.toml proposes, as the Prompt node an `open { kind = pack }`
// intent names. The server writes every word: each value's label, and as
// its detail what it was, that it is new, or why it is never applied. A
// value the server refuses is in `choices_detail` but not in `choices`, so
// a client draws it greyed and cannot send it. The answer is a multi
// answer: the JSON list of the ids accepted.

import { fromBinary } from "@bufbuild/protobuf"

import { AskChoiceSchema } from "../gen/pb/h7/svc/intents_pb.js"
import type { ReplicaNode } from "../replica/replica.js"

/** One value a folder proposes. */
export interface PackItem {
  /** `<plugin>/<key>`: what the answer names. */
  readonly id: string
  /** The plugin it belongs to: the heading it is listed under. */
  readonly plugin: string
  /** The server's line: `key = value`. */
  readonly label: string
  /** The server's word on it: what it was, that it is new, or why it is refused. */
  readonly detail: string
  /** True when the server never applies it: draw it greyed; it cannot be picked. */
  readonly refused: boolean
}

/** One plugin's values, in the server's order. */
export interface PackGroup {
  readonly plugin: string
  readonly items: readonly PackItem[]
}

/** A pack view's Prompt node. */
export interface Pack {
  readonly address: string
  /** The server's question, naming the folder. */
  readonly question: string
  /** Every value, by plugin, refused ones included. */
  readonly groups: readonly PackGroup[]
  /** The ids that may be accepted. */
  readonly open: readonly string[]
  /** True while the prompt waits for an answer. */
  readonly waiting: boolean
}

function details(p: unknown): { id: string; label: string; detail?: string; group?: string }[] {
  if (!Array.isArray(p)) return []
  return p.flatMap((d) => {
    if (!(d instanceof Uint8Array)) return []
    try {
      return [fromBinary(AskChoiceSchema, d)]
    } catch {
      return []
    }
  })
}

/** The pack the Prompt node `node` holds; undefined when it is no Prompt. */
export function packOf(node: ReplicaNode | undefined): Pack | undefined {
  if (!node || node.type !== "Prompt") return undefined
  const ids = node.props.get("choices")
  const open = (Array.isArray(ids) ? ids : []).filter((s): s is string => typeof s === "string")
  const groups: { plugin: string; items: PackItem[] }[] = []
  for (const c of details(node.props.get("choices_detail"))) {
    const plugin = c.group ?? ""
    let group = groups.find((g) => g.plugin === plugin)
    if (!group) {
      group = { plugin, items: [] }
      groups.push(group)
    }
    group.items.push({ id: c.id, plugin, label: c.label, detail: c.detail ?? "", refused: !open.includes(c.id) })
  }
  const question = node.props.get("question")
  return {
    address: node.address,
    question: typeof question === "string" ? question : "",
    groups,
    open,
    waiting: node.props.get("status") === "open",
  }
}

/** The answer that accepts `ids` of `pack`: a JSON list, refused ids left out. */
export function packAnswer(pack: Pack, ids: Iterable<string>): string {
  const want = new Set(ids)
  return JSON.stringify(pack.open.filter((id) => want.has(id)))
}
