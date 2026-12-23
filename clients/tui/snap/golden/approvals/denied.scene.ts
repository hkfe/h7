// An approval answered No (Esc) (qa/golden/scenarios/approvals/denied.toml).
import type { Scene } from "../../scene"
import { answer } from "../approve"

export default {
  name: "golden-approvals-denied",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await answer(s, "write it", "escape")
  },
} satisfies Scene
