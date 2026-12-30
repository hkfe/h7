// The `/` commands on H7 0.6: the server's list (the catalog's), and those
// the page runs itself, which 0.5's plugins had.

import type { Catalog } from "@h7/client"

import type { Command, Source } from "../../protocol"

const own = (name: string, description: string): Command => ({ name, description, source: "h7", runs: true })

/**
 * The page's own commands (src/state/sends.ts and composer.ts run them):
 * each does what its button does. A name that is not here yet, but that the
 * terminal has, is refused as typed (`NOT_YET` in src/state/complete.ts).
 */
const OWN: readonly Command[] = [
  own("clear", "Start a new chat in this thread's folder"),
  own("resume", "Open another chat"),
  own("model", "Choose the thread's model and effort"),
  own("backend", "Carry on in this chat with another coding agent"),
  own("mode", "Choose what is asked before it is done"),
]

/** A catalog command's source as the page's `/` menu tells them apart: H7's own run on the server. */
function sourceOf(source: string): Source {
  if (source === "builtin") return "h7"
  if (source === "skill" || source.startsWith("skill:")) return "skill"
  if (source === "plugin" || source.startsWith("plugin:")) return "plugin"
  return "claude"
}

/**
 * The catalog's commands, in its order, as the `/` menu lists them. One
 * entry of each name runs (the others are shadowed): a built-in, which
 * the server runs (commands.run takes it first), else the first listed.
 * The page's own come last, where the server lists none of the name.
 */
export function commandsOf(catalog: Catalog, thread: string | undefined): Command[] {
  const listed = catalog.commands(thread ? { where: thread } : {})
  const winner = new Map<string, (typeof listed)[number]>()
  for (const c of listed) {
    const had = winner.get(c.name)
    if (!had || (c.source === "builtin" && had.source !== "builtin")) winner.set(c.name, c)
  }
  const out: Command[] = listed.map((c) => ({
    name: c.name,
    description: c.description,
    source: sourceOf(c.source),
    ...(c.argsHint ? { detail: c.argsHint } : {}),
    runs: winner.get(c.name) === c,
  }))
  for (const own of OWN) if (!winner.has(own.name)) out.push({ ...own })
  return out
}
