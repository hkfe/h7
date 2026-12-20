// A stored chat opened again, then a turn (qa/golden/scenarios/chats/reopened.toml).
import type { Scene } from "../../scene"

export default {
  name: "golden-chats-reopened",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await s.app.open("00000000-0000-0000-0000-000000000000")
    await s.send("more")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
  },
} satisfies Scene
