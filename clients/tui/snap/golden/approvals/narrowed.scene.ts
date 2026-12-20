// The approvals plugin's deny list refuses the call (qa/golden/scenarios/approvals/narrowed.toml).
import type { Scene } from "../../scene"

export default {
  name: "golden-approvals-narrowed",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await s.send("write it")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
  },
} satisfies Scene
