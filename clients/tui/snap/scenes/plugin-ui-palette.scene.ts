// Plugin UI (spec 9.6): a plugin's palette picked from the alt+l list, over
// the chat with the plugin's sidebar and card.
import { char } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import { TOAST_SHOW_MS } from "../../src/state/plugin_ui"
import type { Scene } from "../scene"
import { setAccents, setSlots } from "../plugin_ui"
import { FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "plugin-ui-palette",
  size: [130, 40],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(...FIRST_STEP, ...REST)
    setSlots(s.set, THREAD)
    setAccents(s.set)
    await s.until(() => s.app.uiMounts().length === 6 && s.app.uiMounts().every((m) => m.root !== undefined), "the mounts")
    await s.until(() => s.app.pluginAccents().length === 2 && s.app.pluginAccents().every((a) => a.label !== ""), "the accents")
    s.advance(TOAST_SHOW_MS)
    s.press(char("l", { alt: true }))
    s.advance(GUARD_MS)
    // The list: the screens and the mounts that take keys, the words (calm), then the palette (tide).
    const at = s.app.browserEntries().findIndex((e) => e.title.startsWith("Palette:"))
    for (let i = 0; i < at; i++) s.press({ name: "down" })
    s.press({ name: "enter" })
    s.press({ name: "escape" })
    await s.until(() => s.app.accentPicks.palette !== undefined, "the palette")
  },
} satisfies Scene
