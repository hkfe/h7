// The plugin manager (/plugins): every plugin H7 seeded, its state,
// version and what it does.
import type { Scene } from "../scene"

export default {
  name: "plugins",
  size: [100, 30],
  world: "acme",
  // The versions follow H7's (a release bumps them); the load times
  // differ from run to run.
  mask: [
    { row: 2, col: 17, rows: 26, cols: 6 },
    { row: 2, col: 30, rows: 26, cols: 9 },
  ],
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.until(() => s.app.commands.some((c) => c.name === "plugins"), "the /plugins command")
    s.type("/plugins")
    s.press({ name: "enter" })
    await s.until(() => s.app.listOf("plugins") !== undefined, "the plugin list")
  },
} satisfies Scene
