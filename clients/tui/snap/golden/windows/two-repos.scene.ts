// Two windows, each on a repository of its own (qa/golden/scenarios/windows/two-repos.toml):
// two-repos.snap is alpha's, two-repos.2.snap beta's.
import { dirname, join } from "node:path"

import { type Scene, statusShows } from "../../scene"

export default {
  name: "golden-windows-two-repos",
  size: [100, 30],
  world: "golden",
  cwd: "alpha",
  async play(s) {
    const beta = await s.window(join(dirname(s.world.cwd), "beta"))
    await s.send("ping")
    await s.until(() => s.app.title() === "Fake answer", "alpha's title")
    await statusShows(s, "fable 5.2", "$")
    await beta.send("read it")
    await beta.until(() => beta.app.title() === "Fake answer", "beta's title")
    await statusShows(beta, "fable 5.2", "$")
  },
} satisfies Scene
