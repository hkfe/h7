// The `/` menu open on the home screen.
import type { Scene } from "../scene"

export default {
  name: "menu",
  size: [100, 30],
  world: "acme",
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.until(() => s.app.commandList().length > 0, "the commands")
    s.type("/")
    await s.until(() => s.app.menu() !== undefined, "the menu")
  },
} satisfies Scene
