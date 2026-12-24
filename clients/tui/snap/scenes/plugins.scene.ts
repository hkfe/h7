// The plugin manager (/plugins): a full screen of every plugin H7 seeded,
// its state, version and what it does.
import { frameText, screen } from "../../src/ui/screen"
import type { Scene } from "../scene"

export default {
  name: "plugins",
  size: [100, 30],
  world: "acme",
  // The load times differ from run to run.
  mask: [{ row: 5, col: 52, rows: 24, cols: 9 }],
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.until(() => s.app.commands.some((c) => c.name === "plugins"), "the /plugins command")
    s.type("/plugins")
    s.press({ name: "enter" })
    const shown = () => frameText(screen(s.app, 100, 30)).join("\n")
    try {
      await s.until(() => s.app.views.screens().some((v) => v.view.startsWith("manager/")), "the manager's screen")
    } catch (e) {
      const views = [...s.app.views.screens(), ...s.app.views.floats(), ...s.app.views.splits()].map((v) => v.view)
      const cmd = JSON.stringify(s.app.commands.find((c) => c.name === "plugins"))
      throw new Error(`${e}\nviews: ${JSON.stringify(views)}\ncommand: ${cmd}\n${shown()}`)
    }
    await s.until(() => /Installed \d+/.test(shown()) && shown().includes("worktrees"), "the plugin list")
  },
} satisfies Scene
