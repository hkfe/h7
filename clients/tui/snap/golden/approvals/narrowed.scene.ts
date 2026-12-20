// The approvals plugin's deny list refuses the call (qa/golden/scenarios/approvals/narrowed.toml).
import { readFileSync } from "node:fs"
import { join } from "node:path"

import type { Scene } from "../../scene"
import { answers } from "../approve"

export default {
  name: "golden-approvals-narrowed",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await s.send("write it")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    // The plugin's refusal, with no card: fake-claude was told deny.
    if (s.app.cards.length > 0) throw new Error("a card was shown")
    const told = answers(readFileSync(join(s.world.cwd, "fake-claude.log"), "utf8"))
    if (told.map((t) => t.behavior).join() !== "deny") throw new Error(`fake-claude was told ${JSON.stringify(told)}, not deny`)
  },
} satisfies Scene
