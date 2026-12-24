// The approvals plugin's deny list refuses the call (qa/golden/scenarios/approvals/narrowed.toml).
import { type Scene, statusShows } from "../../scene"
import { told } from "../approve"

export default {
  name: "golden-approvals-narrowed",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await s.send("write it")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    await statusShows(s, "haiku 5.5", "$")
    // The plugin's refusal, with no card: fake-claude was told deny, for
    // the request it sent (write-refused.jsonl). No event carries that
    // id, so the capture alone would not see another.
    if (s.app.cards.length > 0) throw new Error("a card was shown")
    const got = told(s.world.cwd)
    const want = got.asked.map((requestId) => ({ behavior: "deny", requestId }))
    if (want.length !== 1 || JSON.stringify(got.answers) !== JSON.stringify(want)) {
      throw new Error(`fake-claude was told ${JSON.stringify(got.answers)}, not ${JSON.stringify(want)}`)
    }
  },
} satisfies Scene
