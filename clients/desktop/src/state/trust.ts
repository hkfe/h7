// The server's question whether to trust a folder. The protocol does not
// say whose a pick-list is, so it is known by its words, all of them, as
// the Rust core knows it (`trust` in src-tauri/src/gate/asks.rs, which has
// the last word): what a plugin asks in part of them is not shown in front
// of the cards as the server's. test/words.test.ts holds the two together.

import type { UiMessage } from "../connection/client"

type Pick = Extract<UiMessage["piece"], { kind: "pick" }>

const CLAUDE = "Its Claude settings (.claude/settings, .mcp.json) can run hooks and MCP servers, with your account; until then Claude runs there without them."
const CLAUDE_ENV = " Its .h7/env.toml would set the PATH and variables Claude runs with."
const ENV = "Its .h7/env.toml would set the PATH and variables Claude runs with; until then it is not read."
const AGENT = " runs only in a folder you trust: the folder's own settings can run programs, with your account."
const AGENT_CLAUDE = " Its Claude settings (.claude/settings, .mcp.json) would load too."
const AGENT_ENV = " Its .h7/env.toml would set the PATH and variables agents run with."
const TRUST = "Trust this folder"
const LOAD = [
  [TRUST, "load them now and from now on (saved in trusted.json)"],
  ["Don't load them", "until H7 restarts"],
] as const
const START = [
  [TRUST, "from now on (saved in trusted.json)"],
  ["Not now", "asked again at the next message"],
] as const
/** The same, where the agent is to take over a thread. */
const TAKE = [START[0], ["Not now", "the thread stays on its agent"]] as const

/** Every text above, for the test. */
export const TRUST_WORDS = { CLAUDE, CLAUDE_ENV, ENV, AGENT, AGENT_CLAUDE, AGENT_ENV, LOAD, START, TAKE }

/** Whether `options` are of the question that only has the folder's own settings load: nothing waits for its answer, and an open one is asked again. */
export const onlyLoads = (options: readonly { label: string }[]) => options[1]?.label === LOAD[1][0]

/** `text` without `end`; none if it does not end so. */
const before = (text: string, end: string): string | undefined => (text.endsWith(end) ? text.slice(0, text.length - end.length) : undefined)

/** The folder that `pick` asks to trust; none if it is not the server's question. */
export function trustedFolder({ title, options }: Pick): string | undefined {
  const are = (known: typeof LOAD | typeof START | typeof TAKE) => options.length === known.length && known.every(([label, about], i) => options[i]!.label === label && options[i]!.description === about)
  if (!title.startsWith("Trust ")) return undefined
  const asked = title.slice("Trust ".length)
  // Read from the end: a folder's name may have any of these words.
  if (are(LOAD)) {
    const both = before(asked, CLAUDE_ENV)
    const rest = both === undefined ? (before(asked, CLAUDE) ?? before(asked, ENV)) : before(both, CLAUDE)
    return (rest && before(rest, "? ")) || undefined
  }
  if (!are(START) && !are(TAKE)) return undefined
  const plain = before(asked, AGENT_ENV) ?? asked
  const rest = before(before(plain, AGENT_CLAUDE) ?? plain, AGENT) ?? ""
  const at = rest.lastIndexOf("? ")
  // An agent is named after it.
  return at > 0 && at + 2 < rest.length ? rest.slice(0, at) : undefined
}
