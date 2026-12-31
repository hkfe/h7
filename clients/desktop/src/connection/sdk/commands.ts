// The `/` commands: the server's list (the catalog's), and those the page
// runs itself.

import type { Catalog } from "@h7/client"

import type { Command, Source } from "../../model"

const own = (name: string, description: string): Command => ({ name, description, source: "h7", runs: true })

/**
 * The page's own commands (src/state/sends.ts and composer.ts run them):
 * each does what its button does. A name that is not here yet, but that the
 * terminal has, is refused as typed (`NOT_YET` in src/state/complete.ts).
 */
const OWN: readonly Command[] = [
  own("clear", "Start a new chat in this thread's folder"),
  own("resume", "Open another chat"),
  own("quit", "Close the window: the server keeps running"),
  own("model", "Choose the thread's model and effort"),
  own("effort", "Choose how hard the model thinks"),
  own("backend", "Carry on in this chat with another coding agent"),
  own("mode", "Choose what is asked before it is done"),
  own("rename", "Rename this chat"),
  own("pin", "Pin this chat to the top of the lists"),
  own("unpin", "Unpin this chat"),
  own("fork", "Go on in a new chat with the conversation so far"),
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
 * The page's own come last and, but for the server's built-ins, take the
 * place of any listed one of the name, as in the TUI: bundled plugins have
 * `/rename` and `/backend` too.
 */
export function commandsOf(catalog: Catalog, thread: string | undefined): Command[] {
  const listed = catalog.commands(thread ? { where: thread } : {})
  const winner = new Map<string, (typeof listed)[number]>()
  for (const c of listed) {
    const had = winner.get(c.name)
    if (!had || (c.source === "builtin" && had.source !== "builtin")) winner.set(c.name, c)
  }
  const mine = OWN.filter((own) => winner.get(own.name)?.source !== "builtin")
  const names = new Set(mine.map((own) => own.name))
  const out: Command[] = listed.filter((c) => !names.has(c.name)).map((c) => ({
    name: c.name,
    description: c.description,
    source: sourceOf(c.source),
    ...(c.argsHint ? { detail: c.argsHint } : {}),
    runs: winner.get(c.name) === c,
  }))
  return [...out, ...mine.map((own) => ({ ...own }))]
}
