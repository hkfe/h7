// Plugin UI (spec 9.6) in the chat: a sidebar, a status segment, a toast,
// a decoration under the first message and a card at the end; then the
// toast gone and a plugin's palette picked from the alt+l list.
import { char } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import { TOAST_SHOW_MS } from "../../src/state/plugin_ui"
import type { Scene } from "../scene"
import { setAccents, setSlots } from "../plugin_ui"
import { FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "plugin-ui-slots",
  size: [130, 40],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(...FIRST_STEP, ...REST)
    setSlots(s.set, THREAD)
    setAccents(s.set)
    await s.until(() => s.app.uiMounts().length === 6 && s.app.uiMounts().every((m) => m.root !== undefined), "the mounts")
    await s.until(() => s.app.pluginAccents().length === 2 && s.app.pluginAccents().every((a) => a.label !== ""), "the accents")
    await s.snap("toast")
    s.advance(TOAST_SHOW_MS)
    s.press(char("l", { alt: true }))
    s.advance(GUARD_MS)
    await s.snap("list")
    // The list: the palette (tide) after the words (calm).
    s.press({ name: "down" })
    s.press({ name: "enter" })
    s.press({ name: "escape" })
  },
} satisfies Scene
