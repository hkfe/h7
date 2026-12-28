// A running subagent's live card under its Task row (0.5's agents plugin
// card, built in on 0.6): who, for how long, and what it spent.
import type { Scene } from "../scene"
import { ASK, THREAD } from "../world"

export default {
  name: "agents-card",
  size: [100, 20],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "status", "running")
    s.say(
      { kind: "user", text: ASK },
      { kind: "text", text: "I'll have an agent audit every place the expiry is compared." },
      { kind: "tool_call", id: "toolu_1", name: "Task", input: { description: "audit the token checks", prompt: "Find every comparison against payload.exp", subagent_type: "Explore" } },
    )
    s.set(`${THREAD}/agent/toolu_1`, "Agent", "name", "audit the token checks")
    s.set(`${THREAD}/agent/toolu_1`, "Agent", "status", "running")
    s.set(`${THREAD}/agent/toolu_1`, "Agent", "tokens", 4100n)
    await s.until(() => s.app.transcript.items.some((i) => i.kind === "tool"), "the Task row")
    await s.until(() => s.app.agents.get("toolu_1")?.tokens === 4100, "the agent")
  },
} satisfies Scene
