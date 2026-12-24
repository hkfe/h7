// Two messages queued while a turn runs, the last one picked with Up.
import { key } from "../../src/input/key"
import { type Scene, statusShows } from "../scene"

export default {
  name: "queue",
  size: [100, 30],
  world: "acme",
  // Claude stops after its first step, so the turn still runs for the frame.
  chaos: { pause_after_lines: 2 },
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    s.type("Tokens that expire at exactly `exp` are still accepted. Fix it.")
    s.press(key("enter"))
    await s.until(
      () => s.app.session?.busy === true && JSON.stringify(s.app.transcript.items).includes("Let me find where the expiry is checked."),
      "Claude's first step",
    )
    // The status plugin's model, drawn a moment after the turn starts.
    await statusShows(s, "opus 5.5")
    s.type("Then run the whole test suite")
    s.press(key("enter"))
    s.type("Commit and push")
    s.press(key("enter"))
    await s.until(() => s.app.queued().length === 2, "the queued messages")
    // The status plugin's count, which the server sends a moment later.
    await statusShows(s, "2 queued")
    s.press(key("up"))
    // Claude's words shown in full.
    s.advance(5_000)
  },
} satisfies Scene
