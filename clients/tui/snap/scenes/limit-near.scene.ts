// Claude is near its usage limit: the offer to go on with Codex.
import { offered } from "../limit"
import type { Scene } from "../scene"

export default {
  name: "limit-near",
  size: [100, 30],
  world: "acme",
  async play(s) {
    await offered(s, "near")
  },
} satisfies Scene
