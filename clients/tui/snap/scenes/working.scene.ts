// A turn still running after Claude's first step, with an approval card
// for the edit it wants to make.
import type { Scene } from "../scene"
import { CWD, FIRST_STEP, THREAD } from "../world"

export default {
  name: "working",
  size: [100, 30],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "status", "running")
    s.set(THREAD, "Thread", "busy", true)
    s.say(...FIRST_STEP, {
      kind: "approval_needed",
      request_id: "r1",
      tool: "Edit",
      input: { file_path: `${CWD}/src/auth/token.ts`, old_string: "  if (now > payload.exp) throw new TokenExpired()", new_string: "  if (now >= payload.exp) throw new TokenExpired()" },
    })
    await s.until(() => s.app.cards.length > 0, "the approval card")
    s.advance(12_000)
  },
} satisfies Scene
