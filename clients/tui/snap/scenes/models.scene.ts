// The model picker: the catalog's models, and under them the backends
// config.toml has not turned on, dimmed, each with how to turn it on.
import type { Scene } from "../scene"
import { NODE, THREAD } from "../world"

const CATALOG = `${NODE}/catalog/main`
const CLAUDE = `${CATALOG}/provider/claude`

export default {
  name: "models",
  size: [100, 16],
  async play(s) {
    s.set(THREAD, "Thread", "title", "Fix the token expiry check")
    s.set(CLAUDE, "Provider", "enabled", true)
    s.set(`${CLAUDE}/model/opus`, "Model", "label", "Opus 5.5")
    s.set(`${CLAUDE}/model/opus`, "Model", "help", "The most capable model")
    s.set(`${CLAUDE}/model/sonnet`, "Model", "label", "Sonnet 5")
    s.set(`${CLAUDE}/model/sonnet`, "Model", "help", "Fast and capable")
    s.set(`${THREAD}/selection/current`, "Selection", "provider", "claude")
    s.set(`${THREAD}/selection/current`, "Selection", "model", "opus")
    await s.until(() => s.app.selectionLabels().model === "Opus 5.5", "the thread's model")
    s.app.runAction("actions.pick_model")
    await s.until(() => s.app.picker?.kind === "option" && s.app.picker.off !== undefined, "the backends that are off")
  },
} satisfies Scene
