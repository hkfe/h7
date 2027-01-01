// Context chips as the state holds them: what one is called, and its
// whole body in the pager. The box over the composer is drawn in \`ui/chips\`.

import type { Chip } from "../model"
import { Pager, type PageRow } from "./pager"

/** What a chip is called: `git: PR #212 · 2 failing checks` (a 0.6 chip names no plugin: its title alone). */
export const chipLabel = (chip: Chip): string => (chip.plugin ? `${chip.plugin}: ${chip.title}` : chip.title)

/** A chip's whole body, in the pager. */
export function chipPage(chip: Chip): Pager {
  const rows: PageRow[] = chip.body.split("\n").map((text) => ({ text }))
  const pager = new Pager(chipLabel(chip), rows)
  pager.tag = chip.sticky ? "context · sticky" : "context"
  return pager
}
