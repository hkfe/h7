// The pager over the whole window: the chat's newest tool, opened whole
// with ctrl+o.
import { ctrl } from "../../src/input/key"
import type { Scene } from "../scene"
import { FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "pager",
  size: [100, 30],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(...FIRST_STEP, ...REST)
    await s.until(() => JSON.stringify(s.app.transcript.items).includes("All 14 auth tests pass"), "the answer")
    s.press(ctrl("o"))
    await s.until(() => s.app.pager !== undefined, "the pager")
  },
} satisfies Scene
