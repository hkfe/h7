// A plain turn: one prompt, one reply (qa/golden/scenarios/transcript/text.toml).
import { type Scene, statusShows } from "../../scene"

export default {
  name: "golden-transcript-text",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await s.send("ping")
    // The title comes from a call of its own, after the turn.
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    await statusShows(s, "fable 5.2", "$")
  },
} satisfies Scene
