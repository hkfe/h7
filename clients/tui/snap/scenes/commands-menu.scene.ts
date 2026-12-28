// The window's own commands (0.5's models, backend and chats plugins, built
// in on 0.6) come first in the `/` menu.
import type { Scene } from "../scene"
import { THREAD } from "../world"

export default {
  name: "commands-menu",
  size: [100, 18],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.type("/")
    await s.until(() => (s.app.menu()?.length ?? 0) >= 6, "the menu")
  },
} satisfies Scene
