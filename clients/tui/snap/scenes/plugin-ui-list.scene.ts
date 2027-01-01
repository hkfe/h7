// Plugin UI (spec 9.6): the alt+l list with a listed screen, a plugin's
// working-line words and its palette.
import { char } from "../../src/input/key"
import { GUARD_MS } from "../../src/state/app"
import type { Scene } from "../scene"
import { GALLERY, setAccents, setGallery } from "../plugin_ui"

export default {
  name: "plugin-ui-list",
  size: [100, 16],
  async play(s) {
    setGallery(s.set)
    setAccents(s.set)
    await s.until(() => s.app.uiMounts().some((m) => m.address === GALLERY && m.root !== undefined), "the gallery")
    await s.until(() => s.app.pluginAccents().length === 2 && s.app.pluginAccents().every((a) => a.label !== ""), "the accents")
    s.press(char("l", { alt: true }))
    s.advance(GUARD_MS)
  },
} satisfies Scene
