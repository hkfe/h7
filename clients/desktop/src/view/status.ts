// The status plugin's line without the model it begins with: the TUI has
// no other place for the model, but here the message box names it. And the
// same line shorter, where there is little room.

import type { ViewNode } from "../protocol"
import { shortModel } from "./words"

const wordsOf = (node: ViewNode | undefined): string | undefined => (node?.t === "Text" && typeof node.p.text === "string" ? node.p.text.trim() : undefined)
/** `GPT-6 Codex` and `gpt-6-codex` are the same model. */
const plain = (name: string) => name.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "")

/** `opus 5.5 high · 33% · $1.84` as `33% · $1.84`; none when the model is all it says. Any other line is left as it is. */
export function withoutModel(tree: ViewNode, model: string | undefined, effort: string | undefined): ViewNode | undefined {
  const parts = tree.t === "Row" ? tree.c ?? [] : []
  const first = plain(wordsOf(parts[0]) ?? "")
  if (first === "" || (first !== plain(shortModel(model)) && first !== plain(model ?? ""))) return tree
  let at = 1
  if (effort && wordsOf(parts[at]) === effort) at++
  if (["·", "│"].includes(wordsOf(parts[at]) ?? "")) at++
  return at < parts.length ? { ...tree, c: parts.slice(at) } : undefined
}

/** Between two parts of the line. */
const isDot = (node: ViewNode) => ["·", "│"].includes(wordsOf(node) ?? "")

/** `── 33% · $1.84` without its bar and of no more than `most` parts, the first ones, each whole. */
export function shortened(tree: ViewNode, most: number): ViewNode {
  if (tree.t !== "Row" || !tree.c) return tree
  const kept: ViewNode[] = []
  let parts = 1
  for (const node of tree.c) {
    if (isDot(node) && ++parts > most) break
    if (!/^─+$/.test(wordsOf(node) ?? "")) kept.push(node)
  }
  return { ...tree, c: kept }
}
