// The accents the person picked (spec 9.3 client space): a palette and
// working-line words, kept across windows in `<h7 home>/tui/accents.json`.
// A pick names the accent by its plugin and id (`themes/ember`), not by its
// address, so it holds on any server; one whose accent is not mounted
// (yet) stays picked and applies once it comes.

import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import { dirname } from "node:path"

import type { AccentView } from "@h7/client"

/** The picked palette and words, each `plugin/id`. */
export interface AccentPicks {
  palette?: string
  words?: string
}

/** Where picks are kept. */
export interface AccentStore {
  load(): AccentPicks
  save(picks: AccentPicks): void
}

/** How a pick names `accent`: its plugin and its id. */
export function accentKey(accent: Pick<AccentView, "pluginName" | "id">): string {
  return `${accent.pluginName}/${accent.id}`
}

const isKey = (v: unknown): v is string => typeof v === "string" && /^[^/]+\/[^/]+$/.test(v) && v.length <= 512

/**
 * Picks kept in the file at `path`. A file that is missing or cannot be
 * read is no picks; a failed write only loses the pick for the next window.
 */
export function fileAccentStore(path: string): AccentStore {
  return {
    load() {
      try {
        const got = JSON.parse(readFileSync(path, "utf8")) as Record<string, unknown>
        const out: AccentPicks = {}
        if (isKey(got.palette)) out.palette = got.palette
        if (isKey(got.words)) out.words = got.words
        return out
      } catch {
        return {}
      }
    },
    save(picks) {
      try {
        mkdirSync(dirname(path), { recursive: true })
        // Written whole, then moved: another window never reads half.
        writeFileSync(`${path}.tmp`, JSON.stringify(picks))
        renameSync(`${path}.tmp`, path)
      } catch {
        // A read-only home: the pick holds for this window only.
      }
    },
  }
}
