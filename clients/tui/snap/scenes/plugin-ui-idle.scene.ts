// Plugin UI (spec 9.6): an idle screen, a screensaver, once the window has
// been idle a while.
import { IDLE_SCREEN_MS } from "../../src/state/plugin_ui"
import type { Scene } from "../scene"
import { setIdle } from "../plugin_ui"

export default {
  name: "plugin-ui-idle",
  size: [100, 24],
  async play(s) {
    setIdle(s.set)
    await s.until(() => s.app.uiMounts().some((m) => m.root !== undefined), "the screen")
    s.app.timers()
    s.advance(IDLE_SCREEN_MS)
    s.app.timers()
    await s.until(() => s.app.idleMount() !== undefined, "the idle screen")
  },
} satisfies Scene
