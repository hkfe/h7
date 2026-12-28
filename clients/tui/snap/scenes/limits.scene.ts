// The status line near the account's limits: the 5-hour and weekly windows
// the backend reported, and what waits on the server's own limits.
import type { Scene } from "../scene"
import { AFTER_TURN, FIRST_STEP, NODE, REST, THREAD } from "../world"

export default {
  name: "limits",
  size: [100, 16],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    for (const [prop, value] of AFTER_TURN) s.set(THREAD, "Thread", prop, value)
    s.say(...FIRST_STEP, ...REST, { kind: "limits", session: 0.97, weekly: 0.83, limited: false })
    s.set(`${NODE}/limits/main`, "Limits", "rate_waiting", 3n)
    await s.until(() => s.app.usageLimits?.session === 0.97, "the limits")
    await s.until(() => s.app.serverWaits === 3, "the waits")
    await s.until(() => s.app.threadUsage()?.costUsd !== undefined, "the thread's cost")
  },
} satisfies Scene
