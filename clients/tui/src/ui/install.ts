// The install and update prompt card: what a plugin may do, in plain
// words, before it is installed or updated (spec §4.5, §9.4). The server
// builds the prompt (server/h7-server/src/pkg/prompt.rs); this only draws
// it, in the same ember box as an approval.
//
// ╭─ Install git 1.2.0 ──────────────────────────────── community ──╮
// │ Basic: reads its own settings; keeps its own data                │
// │ Exec   Runs these programs on your computer: gh, git  powerful   │
// │        why: "follows your PR's checks"                           │
// │ Git    Reads the git status, branches and worktrees of your      │
// │        threads' folders                                          │
// │ Allow without asking: diff_summary, status [x]                   │
// ╰─────────── enter install · space allow without asking · esc cancel ──╯
//
// An update marks each line: + added, - removed, and the powerful
// services it keeps unmarked. Basic services share one line.

import { type Line, type Style, cutTo, span, width, wrap, wrapHanging } from "../view/text"
import { emberBox } from "./cards"

/** How a service shows (apis.toml `[sensitivity]`). */
export type Sensitivity = "basic" | "sensitive" | "powerful"

/** One line: a service, or the basic services (`service` empty). */
export interface PromptLine {
  service: string
  rows: string[]
  why: string | null
  sensitivity: Sensitivity
  change: "same" | "added" | "removed"
}

/** One plugin: the one asked for first, then what it needs. */
export interface PromptPart {
  name: string
  version: string
  from: string | null
  /** null: a local folder, not from the registry. */
  tier: "official" | "verified" | "community" | null
  explicit: boolean
  lines: PromptLine[]
  read_only: string[]
}

/** The prompt as the server sends it. */
export interface InstallPrompt {
  kind: "install" | "update"
  parts: PromptPart[]
  /** The user must say yes; an update that only removes does not ask. */
  needed: boolean
}

const T1: Style = { fg: "t1" }
const T2: Style = { fg: "t2" }
const T3: Style = { fg: "t3" }
const ACCB: Style = { fg: "accent", bold: true }
const POWER: Style = { fg: "gold", bold: true }
const ADD: Style = { fg: "add_fg" }
const DEL: Style = { fg: "del_fg" }
const UNVERIFIED: Style = { fg: "err" }

const TIER: Record<string, string> = { official: "◆ official", verified: "✓ verified", community: "community" }

/** The tier as `/plugins` shows it; a local folder says so. */
export function tierLabel(tier: PromptPart["tier"]): Line {
  if (tier === null) return [span("unverified: not from the registry", UNVERIFIED)]
  return [span(TIER[tier] ?? tier, T2)]
}

/** A part's head: `Install git 1.2.0`, `Update x 1.0.0 → 1.1.0`, or `Also installs lib 1.3.0`. */
export function partTitle(kind: InstallPrompt["kind"], part: PromptPart, first: boolean): string {
  const version = part.from ? `${part.from} → ${part.version}` : part.version
  if (first) return `${kind === "install" ? "Install" : "Update"} ${part.name} ${version}`
  return `Also ${part.from ? "updates" : "installs"} ${part.name} ${version}`
}

const lowerFirst = (text: string) => (/^.[a-z]/.test(text) ? text[0]!.toLowerCase() + text.slice(1) : text)

/** The rows of one part, wrapped to `inner` columns. */
function partRows(part: PromptPart, inner: number, column: number, allowReadOnly: boolean): Line[] {
  const out: Line[] = []
  const marks = part.from !== null
  for (const line of part.lines) {
    const mark: Line = !marks ? [] : line.change === "added" ? [span("+ ", ADD)] : line.change === "removed" ? [span("- ", DEL)] : [span("  ")]
    const textStyle = line.change === "removed" ? T3 : T1
    if (line.service === "") {
      out.push(...wrapHanging([...mark, span(`Basic: ${lowerFirst(line.rows[0] ?? "")}`, textStyle)], inner))
      continue
    }
    const indent = column + (mark.length > 0 ? 2 : 0)
    const blank = span(" ".repeat(indent))
    // The text wraps in its own column, right of the names.
    const text = (row: Line): Line[] => wrap(row, Math.max(4, inner - indent))
    const powerful = line.sensitivity === "powerful"
    // A long name (a plugin may name an unknown service anything) is cut
    // so it never runs into the text.
    const name = cutTo(line.service, Math.max(1, column - 1))
    const named = name + " ".repeat(Math.max(1, column - width(name)))
    line.rows.forEach((row, i) => {
      const tail: Line = i === 0 && powerful ? [span("  powerful", POWER)] : []
      text([span(row, textStyle), ...tail]).forEach((piece, j) => {
        out.push(i === 0 && j === 0 ? [...mark, span(named, powerful ? POWER : ACCB), ...piece] : [blank, ...piece])
      })
    })
    if (line.why) for (const piece of text([span(`why: "${line.why}"`, T3)])) out.push([blank, ...piece])
  }
  if (marks && !part.lines.some((l) => l.change === "added")) out.push([span("No new permissions", T3)])
  else if (part.lines.length === 0) out.push([span("Asks for nothing", T3)])
  if (part.read_only.length > 0) {
    out.push(...wrapHanging([span("Allow without asking: ", T1), span(part.read_only.join(", "), T2), span(` [${allowReadOnly ? "x" : " "}]`, ACCB)], inner))
  }
  return out
}

/** The card as drawn: its lines, and whether the user has seen its last row. */
export interface InstallView {
  lines: Line[]
  /** The last row shows: only then may enter install (spec §9.5). */
  seenEnd: boolean
  /** The first row shown, kept in range. */
  top: number
}

/**
 * The card for `prompt`, `columns` wide and at most `max` rows;
 * `allowReadOnly` is the read-only tools offer's box. A card taller than
 * `max` scrolls from `top` and says how many rows are left below, and
 * offers enter only once its last row has shown.
 */
export function installView(prompt: InstallPrompt, allowReadOnly: boolean, columns: number, max = 24, top = 0): InstallView {
  // A space before the right edge, as in the approval card.
  const inner = Math.max(8, columns - 4)
  const names = prompt.parts.flatMap((p) => p.lines.map((l) => width(l.service)))
  const column = Math.min(Math.max(0, ...names) + 3, Math.floor(inner / 3))
  const [first, ...rest] = prompt.parts
  if (!first) return { lines: [], seenEnd: false, top: 0 }
  const rows = partRows(first, inner, column, allowReadOnly)
  for (const part of rest) {
    rows.push([], [span(partTitle(prompt.kind, part, false), ACCB), span("  ", T3), ...tierLabel(part.tier), span(`  for ${first.name}`, T3)])
    rows.push(...partRows(part, inner, column, allowReadOnly))
  }
  // The box keeps `max - 2` rows between its edges; when they do not all
  // fit, one of those says what is left out, never silently dropped.
  const keep = Math.max(1, max - 2)
  let body = rows
  let seenEnd = true
  if (rows.length > keep) {
    const window = keep - 1
    top = Math.max(0, Math.min(top, rows.length - Math.max(1, window)))
    const below = Math.max(0, rows.length - top - window)
    seenEnd = window > 0 && below === 0
    const count = (n: number) => `${n} more ${n === 1 ? "row" : "rows"}`
    const marker: Line = below > 0 ? [span(`${count(below)} below: press down to read on`, T3)] : [span(`${count(top)} above: press up to read them`, T3)]
    body = [...rows.slice(top, top + Math.max(0, window)), marker]
  } else top = 0
  const verb = prompt.kind === "install" ? "install" : "update"
  const offer = prompt.parts.some((p) => p.read_only.length > 0)
  const hint: Line = seenEnd ? [span("enter", T2), span(` ${verb} · `, T3)] : [span("down", T2), span(" read on · ", T3)]
  if (offer && seenEnd) hint.push(span("space", T2), span(" allow without asking · ", T3))
  hint.push(span("esc", T2), span(" cancel", T3))
  const short: Line = seenEnd ? [span("enter", T2), span(` ${verb}`, T3)] : [span("down", T2), span(" read on", T3)]
  const lines = emberBox([span(partTitle(prompt.kind, first, true), ACCB)], tierLabel(first.tier), hint, body, columns, max, {}, short)
  return { lines, seenEnd, top }
}

/** The card's lines from `top` (see [`installView`]). */
export function installCard(prompt: InstallPrompt, allowReadOnly: boolean, columns: number, max = 24, top = 0): Line[] {
  return installView(prompt, allowReadOnly, columns, max, top).lines
}
