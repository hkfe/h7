// A turn that thought first: each finished thought's line ends in its first
// words (0.5's thinking plugin, now the window's own), and one the model
// kept to itself shows only how long it took.
import type { Scene } from "../scene"
import { ASK, THREAD } from "../world"

export default {
  name: "thinking",
  size: [100, 16],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(
      { kind: "user", text: ASK },
      { kind: "thinking", id: "th1", text: "The user wants me to find where the expiry is compared. Probably in src/auth/token.ts.", duration_ms: 3_000 },
      { kind: "text", text: "Let me find where the expiry is checked." },
      { kind: "thinking", id: "th2", text: "The check uses > so a token still passes during the second it expires, and the tests never hit that second.", duration_ms: 7_000 },
      { kind: "thinking", id: "th3", text: "", duration_ms: 2_000 },
      { kind: "text", text: "The check uses `>`, so a token still passes during the second it expires." },
    )
    await s.until(() => JSON.stringify(s.app.transcript.items).includes("during the second it expires.\""), "the answer")
    // Past the words' fade in.
    s.advance(1_000)
  },
} satisfies Scene
