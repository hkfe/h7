// Plugin views in the transcript after a turn: a card replaces the test
// run's row, a note sits below the edit, a label follows the message and
// a gutter mark sits left of the answer. Transcript mode is on, its
// cursor on the card.
import { type Scene, statusShows } from "../scene"

const text = (s: string, color?: string) => ({ t: "Text", p: color ? { text: s, color } : { text: s } })

export default {
  name: "rows",
  size: [100, 30],
  world: "acme",
  decorations: [
    {
      plugin: "test",
      id: "card",
      rows: ["tool"],
      tool_kinds: ["run"],
      place: "replace",
      tree: { t: "Box", p: { border: "round", title: "tests" }, c: [text("14 passed · 3 files", "ok")] },
    },
    { plugin: "test", id: "note", rows: ["tool"], tool_kinds: ["edit"], place: "below", tree: text("  reviewed by the test plugin", "t3") },
    { plugin: "test", id: "label", rows: ["user"], place: "label", tree: text("(first ask)", "t3") },
    { plugin: "test", id: "mark", rows: ["assistant"], place: "gutter", tree: text("✓", "ok") },
  ],
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.send("Tokens that expire at exactly `exp` are still accepted. Fix it.")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    await statusShows(s, "opus 5.5", "$0.38")
    await s.until(() => s.app.views.size >= 4, "the decorations")
    s.advance(60_000)
    s.press({ name: "escape" })
    // Up from the answer to the card.
    s.type("k")
  },
} satisfies Scene
