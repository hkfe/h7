// A stored chat opened again, then a turn (qa/golden/scenarios/chats/reopened.toml).
import { type Scene, statusShows } from "../../scene"

export default {
  name: "golden-chats-reopened",
  size: [100, 30],
  world: "golden",
  chat: "00000000-0000-0000-0000-000000000000",
  async play(s) {
    await s.send("more")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    await statusShows(s, "haiku 5.5", "35k context")
  },
} satisfies Scene
