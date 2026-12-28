// Plugin UI (spec 9.6): a screen mount with every component, opened from
// the alt+l list, the focus on its input with text typed.
import { char } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import type { Scene } from "../scene"
import { GALLERY, setGallery } from "../plugin_ui"

export default {
  name: "plugin-ui-gallery",
  size: [130, 66],
  async play(s) {
    setGallery(s.set)
    await s.until(() => s.app.uiMounts().some((m) => m.address === GALLERY && m.root !== undefined), "the gallery")
    s.press(char("l", { alt: true }))
    s.advance(GUARD_MS)
    await s.snap("list")
    s.press({ name: "enter" })
    for (let i = 0; i < 5; i++) s.press({ name: "tab" })
    s.type("Fix the expiry check")
  },
} satisfies Scene
