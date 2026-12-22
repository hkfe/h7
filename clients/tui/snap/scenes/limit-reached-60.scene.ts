// Claude is at its usage limit: its own words, and the offer under them.
import { offered } from "../limit"
import type { Scene } from "../scene"

export default {
  name: "limit-reached-60",
  size: [60, 24],
  world: "acme",
  async play(s) {
    await offered(s, "reached")
  },
} satisfies Scene
