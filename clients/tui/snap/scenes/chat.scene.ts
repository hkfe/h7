// A chat after one turn: tools, an edit and the answer.
import { type Scene, statusShows } from "../scene"

export default {
  name: "chat",
  size: [100, 30],
  world: "acme",
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.send("Tokens that expire at exactly `exp` are still accepted. Fix it.")
    // The title comes from a call of its own, after the turn.
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    await statusShows(s, "opus 5.5", "$0.38")
  },
} satisfies Scene
