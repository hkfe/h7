// A chat after one turn: tools, an edit and the answer.
import type { Scene } from "../scene"
import { FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "chat",
  size: [100, 30],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(...FIRST_STEP, ...REST)
    await s.until(() => s.app.title() === "Fix the token expiry check", "the chat's title")
    await s.until(() => JSON.stringify(s.app.transcript.items).includes("All 14 auth tests pass"), "the answer")
  },
} satisfies Scene
