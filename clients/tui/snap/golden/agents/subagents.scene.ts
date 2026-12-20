// Todos and a batch of two subagents, one asking to run Bash (qa/golden/scenarios/agents/subagents.toml).
import type { Scene } from "../../scene"
import { answer } from "../approve"

export default {
  name: "golden-agents-subagents",
  size: [100, 40],
  world: "golden",
  async play(s) {
    await answer(s, "split the work", "enter")
  },
} satisfies Scene
