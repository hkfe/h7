// A chat after one turn: tools, an edit and the answer.
import type { Scene } from "../scene"

export default {
  name: "chat",
  size: [100, 30],
  world: "acme",
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.send("Tokens that expire at exactly `exp` are still accepted. Fix it.")
    // The chat keeps its first message as its title: autotitle runs on the
    // plugin API v2 runtime, which this server does not load yet.
    await s.until(() => s.app.worked !== undefined, "the end of the turn")
  },
} satisfies Scene
