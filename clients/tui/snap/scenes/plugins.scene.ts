// The plugin manager (/plugins): every plugin H7 seeded, its state,
// version, tier, load time and what it does.
import type { Scene } from "../scene"

export default {
  name: "plugins",
  size: [100, 30],
  world: "acme",
  // The versions follow H7's (a release bumps them); the load times
  // differ from run to run.
  mask: [
    { row: 4, col: 21, rows: 20, cols: 6 },
    { row: 4, col: 48, rows: 20, cols: 7 },
  ],
  async play(s) {
    await s.until(() => s.app.recent.length === 4, "the recent chats")
    await s.until(() => s.app.commandList().some((c) => c.name === "plugins"), "the /plugins command")
    s.type("/plugins")
    s.press({ name: "enter" })
    // The manager's full screen (plugin API v2), its list from Plugins.All.
    await s.until(() => s.app.views.screens().some((v) => v.view.startsWith("manager/plugins#")), "the manager")
    await s.until(() => JSON.stringify(s.app.views.screens()).includes("motion"), "the plugin list")
    // The registry read ends: the stage names no index, so Browse says "?".
    await s.until(() => JSON.stringify(s.app.views.screens()).includes('"badge":"?"'), "the registry read")
  },
} satisfies Scene
