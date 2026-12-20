// /fork on a stored chat: the new thread opens (qa/golden/scenarios/chats/fork.toml).
import { key } from "../../../src/input/key"
import type { Scene } from "../../scene"

export default {
  name: "golden-chats-fork",
  size: [100, 30],
  world: "golden",
  async play(s) {
    await s.app.open("00000000-0000-0000-0000-000000000000")
    const stored = s.app.session?.session_id
    s.type("/fork try2")
    s.press(key("enter"))
    await s.until(() => s.app.session?.session_id !== undefined && s.app.session.session_id !== stored, "the forked thread")
  },
} satisfies Scene
