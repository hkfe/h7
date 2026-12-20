// A turn that calls each kind of tool once (qa/golden/scenarios/transcript/tool-kinds.toml).
import type { Scene } from "../../scene"

export default {
  name: "golden-transcript-tool-kinds",
  size: [100, 60],
  world: "golden",
  async play(s) {
    await s.send("use every tool")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
  },
} satisfies Scene
