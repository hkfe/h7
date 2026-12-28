// The window's own commands (0.5's models, backend and chats plugins, built
// in on 0.6): first in the `/` menu, then /backend's list of the coding
// agents, the current one marked, each saying what choosing it does.
import { key } from "../../src/input/key"
import type { Scene } from "../scene"
import { THREAD } from "../world"

export default {
  name: "commands",
  size: [100, 18],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "backend", "claude")
    s.type("/")
    await s.until(() => (s.app.menu()?.length ?? 0) >= 6, "the menu")
    await s.snap("menu")
    s.type("backend")
    s.press(key("enter"))
    await s.until(() => s.app.picker?.kind === "pick", "the agents")
  },
} satisfies Scene
