// The trust card (plugin API v3 spec 17.3): what a plugin may do and what
// checked it, one card on every listing, install and update. The server
// builds it (plugins.TrustCard, on each plugins.list PluginInfo as `card`);
// a client only lays its lines out. Every badge comes from a check, none
// from a form the author fills in. The lines and their words are the
// host's (server/plugins/host/src/trust_card.rs `lines`), so every client
// says the same thing.

/** The label of a plugin that starts nothing outside the sandbox. */
export const SANDBOXED = "sandboxed"

/**
 * The label of a plugin the agent wrote and the person installed (plugin
 * API v3 spec 17.5). It stays while the plugin is installed, kept or not.
 */
export const AGENT_WRITTEN = "agent-written"

/** One entry of a line: a hook point, a tool or a job, with the plugin's own words on it. */
export interface TrustEntryLike {
  readonly label: string
  readonly detail: string
}

/** The plugins schema's TrustCard, as the generated client decodes it. */
export interface TrustCardLike {
  readonly name: string
  readonly version: string
  readonly canDo: readonly string[]
  readonly network: readonly string[]
  readonly programs: readonly string[]
  readonly outsideSandbox: readonly string[]
  readonly hooks: readonly TrustEntryLike[]
  readonly tools: readonly TrustEntryLike[]
  readonly jobs: readonly TrustEntryLike[]
  /** For an update: the installed version adds and drops are from. */
  readonly since: string
  readonly adds: readonly string[]
  readonly drops: readonly string[]
  readonly authors: readonly string[]
  readonly verified: boolean
  readonly scan: string
  readonly quality: string
  readonly worksWith: readonly string[]
  readonly commit: string
  readonly attestation: string
  readonly labels: readonly string[]
}

/** Whether the agent wrote the plugin: its card has the agent-written label. */
export function agentWritten(card: TrustCardLike): boolean {
  return card.labels.includes(AGENT_WRITTEN)
}

/** One line of the card: its title and its words. */
export interface TrustLine {
  readonly title: string
  readonly text: string
}

/** What the checks found, in words: `scan passed; gold; works with H7 0.6.0; built by H7 CI from abc1234`. */
export function trustChecks(card: TrustCardLike): string {
  const parts: string[] = []
  if (card.scan) parts.push(`scan ${card.scan}`)
  if (card.quality) parts.push(card.quality)
  if (card.worksWith.length > 0) parts.push(`works with H7 ${card.worksWith.join(", ")}`)
  if (card.commit) parts.push(`built by H7 CI from ${[...card.commit].slice(0, 12).join("")}`)
  return parts.join("; ")
}

function each(items: readonly TrustEntryLike[]): string {
  return items.map((e) => (e.detail ? `${e.label} (${e.detail})` : e.label)).join("; ")
}

/** The card's lines in the spec's order; a line with nothing to say is left out. */
export function trustLines(card: TrustCardLike): TrustLine[] {
  const lines: TrustLine[] = [
    { title: "What it can do", text: card.canDo.join(" ") },
    { title: "Network", text: card.network.join(", ") },
    { title: "Programs", text: card.programs.join(", ") },
    { title: "Outside the sandbox", text: card.outsideSandbox.join("; ") },
    { title: "Hooks", text: each(card.hooks) },
    { title: "Model tools", text: each(card.tools) },
    { title: "Jobs", text: each(card.jobs) },
  ]
  if (card.since) {
    const parts: string[] = []
    if (card.adds.length > 0) parts.push(`adds: ${card.adds.join("; ")}`)
    if (card.drops.length > 0) parts.push(`drops: ${card.drops.join("; ")}`)
    lines.push({ title: "Since your version", text: `${card.since}: ${parts.length > 0 ? parts.join(". ") : "no change"}` })
  }
  const authors = card.authors.join(", ")
  const author = card.verified ? (authors ? `${authors}, verified` : "verified") : authors
  lines.push({ title: "Author", text: author })
  lines.push({ title: "Checks", text: trustChecks(card) })
  lines.push({ title: "Labels", text: card.labels.join(", ") })
  return lines.filter((l) => l.text !== "")
}
