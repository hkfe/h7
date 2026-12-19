// The pager over the whole window: the chat's newest tool, opened whole
// with alt+o. (Not the edit: its page shows the file's whole path, which
// differs in each world.)
import { char } from "../../src/input/key"
import type { Scene } from "../scene"

export default {
  name: "pager",
  size: [100, 30],
  world: "acme",
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.send("Tokens that expire at exactly `exp` are still accepted. Fix it.")
    await s.until(() => s.app.title() === "Fake answer", "the chat's title")
    s.press(char("o", { alt: true }))
    await s.until(() => s.app.pager !== undefined, "the pager")
  },
} satisfies Scene
