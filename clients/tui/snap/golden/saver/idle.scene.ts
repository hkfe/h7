// Five idle minutes, then the saver's screen (qa/golden/scenarios/saver/idle.toml).
import type { Scene } from "../../scene"

export default {
  name: "golden-saver-idle",
  size: [60, 20],
  world: "golden",
  async play(s) {
    await s.until(() => s.app.bindings.some((b) => b.key === "idle"), "the idle key")
    s.app.animate()
    s.advance(300_000)
    s.app.animate()
    await s.until(() => s.app.views.screens().some((v) => v.view.startsWith("saver/saver#")), "the saver")
  },
} satisfies Scene
