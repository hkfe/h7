// The offer near the limit in a window 60 columns wide.
import { offered } from "../limit"
import type { Scene } from "../scene"

export default {
  name: "limit-near-60",
  size: [60, 24],
  world: "acme",
  async play(s) {
    await offered(s, "near")
  },
} satisfies Scene
