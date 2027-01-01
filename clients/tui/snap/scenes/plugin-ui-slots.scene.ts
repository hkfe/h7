// Plugin UI (spec 9.6) in the chat: a sidebar, a status segment, a toast,
// a decoration under the first message and a card at the end.
import type { Scene } from "../scene"
import { setSlots } from "../plugin_ui"
import { FIRST_STEP, REST, THREAD } from "../world"

export default {
  name: "plugin-ui-slots",
  size: [130, 40],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.say(...FIRST_STEP, ...REST)
    setSlots(s.set, THREAD)
    await s.until(() => s.app.uiMounts().length === 6 && s.app.uiMounts().every((m) => m.root !== undefined), "the mounts")
  },
} satisfies Scene
