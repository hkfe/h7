// An approval answered Yes (qa/golden/scenarios/approvals/allowed.toml).
import type { Scene } from "../../scene"
import { answer } from "../approve"

export default {
  name: "golden-approvals-allowed",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await answer(s, "write it", "enter")
  },
} satisfies Scene
