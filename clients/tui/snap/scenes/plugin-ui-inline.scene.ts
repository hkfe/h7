// Plugin UI (spec 9.6): a card picked from the alt+l list has the keys in
// the chat, its second button focused and the keys under it.
import { char } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import { TOAST_SHOW_MS } from "../../src/state/plugin_ui"
import type { Scene } from "../scene"
import { setSlots } from "../plugin_ui"
import { FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "plugin-ui-inline",
  size: [130, 40],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(...FIRST_STEP, ...REST)
    setSlots(s.set, THREAD)
    await s.until(() => s.app.uiMounts().length === 6 && s.app.uiMounts().every((m) => m.root !== undefined), "the mounts")
    s.advance(TOAST_SHOW_MS)
    s.press(char("l", { alt: true }))
    s.advance(GUARD_MS)
    const at = s.app.browserEntries().findIndex((e) => e.title === "Card: Review")
    for (let i = 0; i < at; i++) s.press({ name: "down" })
    s.press({ name: "enter" })
    s.press({ name: "tab" })
    await s.until(() => s.app.inlineMount !== undefined, "the card")
  },
} satisfies Scene
