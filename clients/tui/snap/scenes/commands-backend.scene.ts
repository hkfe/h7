// /backend alone: the server opens the backend picker, and the window lists
// the catalog's coding agents, the one the thread runs on marked and one
// that is off with the server's reason. A pick is catalog.select.
import { key } from "../../src/input/key"
import type { Scene } from "../scene"
import { NODE, THREAD } from "../world"

const CATALOG = `${NODE}/catalog/main`

export default {
  name: "commands-backend",
  size: [100, 18],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(THREAD, "Thread", "backend", "claude")
    for (const [id, label, order] of [
      ["claude", "Claude Code", 1],
      ["codex", "Codex", 2],
      ["gemini", "Gemini", 3],
    ] as const) {
      s.set(`${CATALOG}/provider/${id}`, "Provider", "label", label)
      s.set(`${CATALOG}/provider/${id}`, "Provider", "order", order)
      s.set(`${CATALOG}/provider/${id}`, "Provider", "enabled", id !== "gemini")
    }
    s.set(`${CATALOG}/provider/gemini`, "Provider", "reason", "experimental: set enabled = true under [backends.gemini] in config.toml")
    await s.until(() => (s.app.server.catalog?.providers().length ?? 0) === 3, "the agents in the catalog")
    s.type("/backend")
    s.press(key("enter"))
    await s.until(() => s.app.picker?.kind === "pick", "the agents")
  },
} satisfies Scene
