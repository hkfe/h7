// The offer near the limit in a very narrow window.
import { offered } from "../limit"
import type { Scene } from "../scene"

export default {
  name: "limit-near-40",
  size: [40, 24],
  world: "acme",
  async play(s) {
    await offered(s, "near")
  },
} satisfies Scene
