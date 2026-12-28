// A chat after one turn: tools, an edit and the answer; the status line
// shows the model, how full the context is and what the thread cost.
import type { Scene } from "../scene"
import { AFTER_TURN, FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "chat",
  size: [100, 30],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    for (const [prop, value] of AFTER_TURN) s.set(THREAD, "Thread", prop, value)
    s.say(...FIRST_STEP, ...REST)
    await s.until(() => s.app.title() === "Fix the token expiry check", "the chat's title")
    await s.until(() => JSON.stringify(s.app.transcript.items).includes("All 14 auth tests pass"), "the answer")
    await s.until(() => s.app.threadUsage()?.costUsd !== undefined, "the thread's cost")
  },
} satisfies Scene
