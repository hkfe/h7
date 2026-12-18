// The home screen of a folder with earlier chats.
import type { Scene } from "../scene"

export default {
  name: "home",
  size: [100, 30],
  world: "acme",
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
  },
} satisfies Scene
