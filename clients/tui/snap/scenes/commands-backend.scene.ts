// /backend (0.5's backend plugin, built in on 0.6): the coding agents, the
// current one marked, each saying what choosing it does or why it is off.
import { key } from "../../src/input/key"
import type { Scene } from "../scene"
import { THREAD } from "../world"

export default {
  name: "commands-backend",
  size: [100, 18],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "backend", "claude")
    s.type("/backend")
    s.press(key("enter"))
    await s.until(() => s.app.picker?.kind === "pick", "the agents")
  },
} satisfies Scene
