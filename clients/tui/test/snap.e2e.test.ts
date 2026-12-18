// The snapshot scenes (snap/scenes) against the real h7-server and
// fake-claude: each plays twice, in two fresh worlds, to the same frame.
// Skipped unless H7_SERVER is the path of a built h7-server with
// fake-claude next to it. With SNAP_OUT set, the frames are written there
// (CI uploads them; `h7-snap check` compares them with the baselines).

import { expect, test } from "bun:test"
import { mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"

import { loadScenes, play } from "../snap/stage"

const SERVER = process.env.H7_SERVER
const OUT = process.env.SNAP_OUT

test.skipIf(!SERVER)(
  "every scene draws the same frame twice",
  async () => {
    const scenes = await loadScenes()
    expect(scenes.map((s) => s.name)).toEqual(expect.arrayContaining(["chat", "home", "menu"]))
    for (const scene of scenes) {
      const first = await play(SERVER!, scene)
      const second = await play(SERVER!, scene)
      if (OUT) {
        mkdirSync(OUT, { recursive: true })
        writeFileSync(join(OUT, `${scene.name}.snap`), first)
      }
      expect(`${scene.name}\n${second}`).toBe(`${scene.name}\n${first}`)
    }
  },
  120_000,
)
