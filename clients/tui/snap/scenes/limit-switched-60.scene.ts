// The offer was accepted: the notice that the thread is on Codex.
import { offered } from "../limit"
import type { Scene } from "../scene"

export default {
  name: "limit-switched-60",
  size: [60, 24],
  world: "acme",
  async play(s) {
    await offered(s, "near")
    // A list that just opened takes no key for a moment.
    s.advance(5_000)
    s.press({ name: "down" })
    s.press({ name: "enter" })
    await s.until(() => JSON.stringify(s.app.transcript.rows(200)).includes("This thread is on Codex CLI now"), "the notice")
  },
} satisfies Scene
