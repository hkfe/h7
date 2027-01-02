// The trust card in the TUI (plugin API v3 spec 17.3): what a plugin may
// do and what checked it. The server builds the card and the SDK's
// trustLines words it, as the host does; this lays the lines out, a title
// column then the words, wrapped under themselves.
//
//   Trust card: notes 1.0.0
//   What it can do  Send HTTP requests to the hosts it lists.
//   Network         api.example.com
//   Author          Ann, verified
//   Checks          scan passed; gold; built by H7 CI from 0123456789ab
//   Labels          sandboxed
//
// A plugin the agent wrote (spec 17.5) says so in its heading too:
//
//   Trust card: notes 0.1.0  agent-written

import { AGENT_WRITTEN, agentWritten, type TrustCardLike, trustLines } from "@h7/client"

import { type Line, type Style, oneRow, plain, span, wrapHanging } from "../view/text"

const T1: Style = { fg: "t1" }
const T3: Style = { fg: "t3" }
const ACCB: Style = { fg: "accent", bold: true }
const WARN: Style = { fg: "warn" }

/** The card as lines at most `columns` wide: a heading, then one line per card line. */
export function trustCard(card: TrustCardLike, columns: number): Line[] {
  const lines = trustLines(card)
  const titles = Math.max(0, ...lines.map((l) => l.title.length)) + 2
  const heading: Line = [span("Trust card: ", T3), span(oneRow(`${card.name} ${card.version}`), ACCB)]
  if (agentWritten(card)) heading.push(span(`  ${AGENT_WRITTEN}`, WARN))
  const out: Line[] = [heading]
  for (const l of lines) {
    out.push(...wrapHanging([span(l.title.padEnd(titles), T3), span(oneRow(l.text), T1)], columns))
  }
  return out
}

/** The card as plain text, for the command line. */
export function trustText(card: TrustCardLike, columns = 80): string {
  return trustCard(card, columns)
    .map((l) => plain(l).trimEnd())
    .join("\n")
}
