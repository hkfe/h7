// A turn that calls each kind of tool once (qa/golden/scenarios/transcript/tool-kinds.toml),
// its batch unfolded: a row for each tool, as its own renderer draws it.
import type { Scene } from "../../scene"

export default {
  name: "golden-transcript-tool-kinds",
  size: [100, 60],
  world: "golden",
  async play(s) {
    await s.send("use every tool")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    const batches = s.app.transcript.foldedBatches()
    if (batches.length === 0) throw new Error("the tools are not in a folded batch")
    for (const batch of batches) s.app.toggle(batch)
    await s.until(() => batches.every((b) => s.app.isExpanded(b)), "the batch unfolded")
  },
} satisfies Scene
