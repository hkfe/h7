// Golden scenes' shared steps: a prompt whose turn stops at an approval.
import { readFileSync } from "node:fs"
import { join } from "node:path"

import { key } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import type { Stage } from "../scene"

/** What H7 answered fake-claude's permission requests, in order (`fake-claude.log` in the chat's folder): each decision and the request it answered. */
export function answers(log: string): { behavior: string; requestId: string }[] {
  const out: { behavior: string; requestId: string }[] = []
  for (const line of log.split("\n")) {
    try {
      const message = JSON.parse(line)
      const behavior = message?.type === "control_response" ? message.response?.response?.behavior : undefined
      if (typeof behavior === "string") out.push({ behavior, requestId: String(message.response.request_id) })
    } catch {}
  }
  return out
}

/**
 * Sends `text`, takes the pending card's frame (`<name>.pending.snap`), and
 * answers it: Enter (Yes) or Esc (No). Fails unless fake-claude was told
 * what that answer means (allow or deny), for that card's request.
 */
export async function answer(s: Stage, text: string, with_: "enter" | "escape") {
  s.type(text)
  s.press(key("enter"))
  await s.until(() => s.app.cards.length > 0, "the approval")
  const card = s.app.cards[0]!
  if (card.kind !== "approval") throw new Error(`the card asks ${card.kind}, not an approval`)
  // A subagent's card: its agent waits, and the status line says so,
  // after the card came (the agent's event, then the plugin's piece).
  const agent = card.agentId
  if (agent !== undefined) {
    await s.until(() => s.app.agents.get(agent)?.state === "waiting", "the agent's waiting")
    await s.until(() => JSON.stringify([...s.app.segments.values()]).includes("waiting"), "the status line's waiting")
  }
  await s.snap("pending")
  // A card takes no answer for its first moment.
  s.advance(GUARD_MS)
  s.press(key(with_))
  await s.until(() => s.app.cards.length === 0 && s.app.session?.busy === false, "the turn's end")
  // The title comes from a call of its own, after the turn.
  await s.until(() => s.app.title() === "Fake answer", "the chat's title")
  const told = answers(readFileSync(join(s.world.cwd, "fake-claude.log"), "utf8"))
  const want = { behavior: with_ === "enter" ? "allow" : "deny", requestId: card.requestId }
  if (JSON.stringify(told) !== JSON.stringify([want])) throw new Error(`fake-claude was told ${JSON.stringify(told)}, not ${JSON.stringify([want])}`)
}
